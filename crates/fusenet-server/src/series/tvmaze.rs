//! The client of TVmaze: a search, and a show with its episodes and its other titles.
//!
//! Every call reads the base URL from the live settings, so a changed `[series] metadata_url`
//! applies to the next call. The default URL is a public host: a name that resolves to a
//! private address is refused. Any other URL is the operator's own (a TVmaze behind a proxy, a
//! fake in a test) and may be private (`Purpose::Metadata`).

use std::sync::Arc;
use std::time::Duration;

use fusenet_config::DEFAULT_METADATA_URL;
use fusenet_tv::tvmaze::{
    OtherTitle, ReadError, Show, ShowHit, read_episodes, read_search, read_show, read_titles,
};

use crate::outbound::{self, BodyCap, BuildError, Outbound, Purpose, StatusCode, Timeouts, Url};
use crate::plain::Phrase;
use crate::settings::Live;

const TIMEOUTS: Timeouts = Timeouts {
    connect: Duration::from_secs(10),
    idle: Duration::from_secs(15),
    total: Duration::from_secs(60),
};

/// Why TVmaze gave no answer.
#[derive(Debug, thiserror::Error)]
pub enum TvmazeError {
    /// The call was not made or did not finish: nothing answers, the name does not resolve, the
    /// answer is too large, the address is one that is not reached.
    #[error("TVmaze could not be reached: {0}")]
    Unreachable(#[from] outbound::Error),
    /// TVmaze answered 429: it is asked more than it allows.
    #[error("TVmaze says it is asked too often")]
    RateLimited,
    /// TVmaze answered 404: it has no such show.
    #[error("TVmaze has no such show")]
    NotFound,
    /// TVmaze answered with a status that is no answer to the question: a 5xx, a 403.
    #[error("TVmaze answered with HTTP {0}")]
    Status(u16),
    /// The answer is not what TVmaze sends.
    #[error("TVmaze's answer cannot be read: {0}")]
    Malformed(#[from] ReadError),
}

impl TvmazeError {
    /// What the web UI says of it, in the sentences it already has for an indexer or an app that
    /// fails the same way.
    pub fn plain(&self) -> Phrase {
        const WHAT: &str = "TVmaze";
        let answered = |status| Phrase::Answered {
            what: WHAT.to_owned(),
            text: None,
            status,
        };
        match self {
            Self::Unreachable(error) => error.plain(WHAT),
            Self::RateLimited => answered(429),
            Self::NotFound => answered(404),
            Self::Status(status) => answered(*status),
            Self::Malformed(_) => Phrase::Unreadable {
                what: WHAT.to_owned(),
            },
        }
    }
}

/// The client. Cloning shares its connections.
#[derive(Clone)]
pub struct Tvmaze {
    inner: Arc<Inner>,
}

struct Inner {
    live: Arc<Live>,
    /// For the default URL.
    public: Outbound,
    /// For any other.
    own: Outbound,
}

impl Tvmaze {
    /// A client that reads `[series] metadata_url` from `live` at each call.
    pub fn new(live: Arc<Live>) -> Result<Self, BuildError> {
        let redactor = live.redactor().clone();
        let client = |allow_private| {
            Outbound::with_timeouts(
                Purpose::Metadata { allow_private },
                redactor.clone(),
                TIMEOUTS,
            )
        };
        Ok(Self {
            inner: Arc::new(Inner {
                public: client(false)?,
                own: client(true)?,
                live,
            }),
        })
    }

    /// The shows whose names TVmaze matches to `q`, best first. No episodes are listed.
    pub async fn search(&self, q: &str) -> Result<Vec<ShowHit>, TvmazeError> {
        let body = self.get("/search/shows", &[("q", q)]).await?;
        Ok(read_search(&body)?)
    }

    /// The show TVmaze knows as `id` (`/shows/{id}`), with its episodes and specials
    /// (`/shows/{id}/episodes?specials=1`): TVmaze embeds no special in a show. Then its other titles
    /// (`/shows/{id}/akas`), which it can do without: `titles` is `None` when they are not had.
    pub async fn show(&self, id: u32) -> Result<Show, TvmazeError> {
        let show = read_show(
            &self
                .get(&format!("/shows/{id}"), &[("embed", "cast")])
                .await?,
        )?;
        self.with_episodes(show).await
    }

    /// The show TheTVDB knows as `tvdb`, as [`show`](Self::show) reads it. TVmaze's own lookup finds
    /// it (`/lookup/shows?thetvdb=`), which sends the client on to the show.
    pub async fn show_by_tvdb(&self, tvdb: u32) -> Result<Show, TvmazeError> {
        let query = [("thetvdb", &*tvdb.to_string())];
        let mut show = read_show(&self.get("/lookup/shows", &query).await?)?;
        show.tvdb = Some(tvdb);
        self.with_episodes(show).await
    }

    async fn with_episodes(&self, mut show: Show) -> Result<Show, TvmazeError> {
        let id = show.id;
        let episodes = self
            .get(&format!("/shows/{id}/episodes"), &[("specials", "1")])
            .await?;
        show.episodes = read_episodes(&episodes)?;
        show.titles = match self.titles(id).await {
            Ok(titles) => Some(titles),
            Err(error) => {
                tracing::warn!(show = %show.name, %error, "the other titles of a show could not be read");
                None
            }
        };
        Ok(show)
    }

    async fn titles(&self, id: u32) -> Result<Vec<OtherTitle>, TvmazeError> {
        Ok(read_titles(
            &self.get(&format!("/shows/{id}/akas"), &[]).await?,
        )?)
    }

    async fn get(&self, path: &str, query: &[(&str, &str)]) -> Result<Vec<u8>, TvmazeError> {
        let snapshot = self.inner.live.snapshot();
        let base = &snapshot.settings.series.metadata_url;
        let mut url = Url::parse(&format!("{base}{path}"))
            .map_err(|error| outbound::Error::BadUrl(error.to_string()))?;
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        let client = if base == DEFAULT_METADATA_URL {
            &self.inner.public
        } else {
            &self.inner.own
        };
        let reply = client.get(url, BodyCap::Metadata).await?;
        match reply.status {
            StatusCode::OK => Ok(reply.body),
            StatusCode::NOT_FOUND => Err(TvmazeError::NotFound),
            StatusCode::TOO_MANY_REQUESTS => Err(TvmazeError::RateLimited),
            other => Err(TvmazeError::Status(other.as_u16())),
        }
    }
}

impl super::Series {
    pub(crate) async fn poster(&self, path: &str) -> Option<Vec<u8>> {
        let inner = &self.inner.tvmaze.inner;
        let snapshot = inner.live.snapshot();
        let base = &snapshot.settings.series.metadata_url;
        let (client, origin) = if base == DEFAULT_METADATA_URL {
            (&inner.public, "https://static.tvmaze.com")
        } else {
            (&inner.own, base.as_str())
        };
        let suffix = format!("/uploads/images/medium_portrait/{path}");
        fusenet_tv::tvmaze::poster_path(&format!("https://static.tvmaze.com{suffix}"))?;
        client.poster(&format!("{origin}{suffix}")).await
    }
}
