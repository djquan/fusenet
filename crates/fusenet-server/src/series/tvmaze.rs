//! The client of TVmaze: a search, and a show with its episodes.
//!
//! Every call reads the base URL from the live settings, so a changed `[series] metadata_url`
//! applies to the next call. The default URL is a public host: a name that resolves to a
//! private address is refused. Any other URL is the operator's own (a TVmaze behind a proxy, a
//! fake in a test) and may be private (`Purpose::Metadata`).

use std::sync::Arc;
use std::time::Duration;

use fusenet_config::DEFAULT_METADATA_URL;
use fusenet_tv::tvmaze::{ReadError, Show, ShowHit, read_episodes, read_search, read_show};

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
    /// (`/shows/{id}/episodes?specials=1`): TVmaze embeds no special in a show.
    pub async fn show(&self, id: u32) -> Result<Show, TvmazeError> {
        let mut show = read_show(&self.get(&format!("/shows/{id}"), &[]).await?)?;
        let episodes = self
            .get(&format!("/shows/{id}/episodes"), &[("specials", "1")])
            .await?;
        show.episodes = read_episodes(&episodes)?;
        Ok(show)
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
