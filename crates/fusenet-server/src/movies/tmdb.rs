//! The client of TMDB: a search, a movie with its release dates, and the test of a key.
//!
//! Every call reads the key and the base URL from the live settings, so a change applies to the
//! next call. The default URL is a public host: a name that resolves to a private address is
//! refused. Any other URL is the operator's own (a fake in a test) and may be private
//! (`Purpose::Metadata`). The key goes in the query, as the outbound client sends no header of its
//! own, and no error names the address.

use std::sync::Arc;
use std::time::Duration;

use fusenet_config::DEFAULT_MOVIE_METADATA_URL;
use fusenet_tv::tmdb::{Movie, MovieHit, ReadError, read_movie, read_search};

use crate::outbound::{self, BodyCap, BuildError, Outbound, Purpose, StatusCode, Timeouts, Url};
use crate::plain::Phrase;
use crate::settings::Live;

const TIMEOUTS: Timeouts = Timeouts {
    connect: Duration::from_secs(10),
    idle: Duration::from_secs(15),
    total: Duration::from_secs(60),
};

/// What TMDB is called where it is spoken of.
const WHAT: &str = "TMDB";

/// Why TMDB gave no answer.
#[derive(Debug, thiserror::Error)]
pub enum TmdbError {
    /// The settings have no key.
    #[error("there is no key of TMDB")]
    NoKey,
    /// TMDB answered 401: it does not take the key.
    #[error("TMDB refused the key")]
    KeyRefused,
    /// The call was not made or did not finish.
    #[error("TMDB could not be reached: {0}")]
    Unreachable(#[from] outbound::Error),
    /// TMDB answered 429: it is asked more than it allows.
    #[error("TMDB says it is asked too often")]
    RateLimited,
    /// TMDB answered 404: it has no such movie.
    #[error("TMDB has no such movie")]
    NotFound,
    /// TMDB answered with a status that is no answer to the question.
    #[error("TMDB answered with HTTP {0}")]
    Status(u16),
    /// The answer is not what TMDB sends.
    #[error("TMDB's answer cannot be read: {0}")]
    Malformed(#[from] ReadError),
    /// The answer is of another movie than the one that was asked for.
    #[error("TMDB answered with the movie {0}")]
    Another(u32),
}

impl TmdbError {
    /// Whether the next call would fail the same way, so that none is made for a while.
    pub fn is_of_every_call(&self) -> bool {
        match self {
            Self::NoKey
            | Self::KeyRefused
            | Self::Unreachable(_)
            | Self::RateLimited
            | Self::Status(_) => true,
            Self::NotFound | Self::Malformed(_) | Self::Another(_) => false,
        }
    }

    /// What the web UI says of it, in the sentences it already has for an indexer or an app that
    /// fails the same way.
    pub fn plain(&self) -> Phrase {
        let answered = |status| Phrase::Answered {
            what: WHAT.to_owned(),
            text: None,
            status,
        };
        match self {
            Self::NoKey | Self::KeyRefused => Phrase::KeyRefused { text: None },
            Self::Unreachable(error) => error.plain(WHAT),
            Self::RateLimited => answered(429),
            Self::NotFound => answered(404),
            Self::Status(status) => answered(*status),
            Self::Malformed(_) | Self::Another(_) => Phrase::Unreadable {
                what: WHAT.to_owned(),
            },
        }
    }
}

/// The client. Cloning shares its connections.
#[derive(Clone)]
pub struct Tmdb {
    inner: Arc<Inner>,
}

struct Inner {
    live: Arc<Live>,
    /// For the default URL.
    public: Outbound,
    /// For any other.
    own: Outbound,
}

impl Tmdb {
    /// A client that reads `[movies]` from `live` at each call.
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

    /// The movies whose titles TMDB matches to `q`, best first, of the year `year` if one is given.
    pub async fn search(&self, q: &str, year: Option<u16>) -> Result<Vec<MovieHit>, TmdbError> {
        let year = year.map(|year| year.to_string());
        let mut query = vec![("query", q)];
        query.extend(year.as_deref().map(|year| ("primary_release_year", year)));
        let body = self.get(&self.key()?, "/3/search/movie", &query).await?;
        Ok(read_search(&body)?)
    }

    /// The movie TMDB knows as `id`, with the days it comes out in the region of the settings.
    pub async fn movie(&self, id: u32) -> Result<Movie, TmdbError> {
        let region = self.inner.live.snapshot().settings.movies.region.clone();
        let path = format!("/3/movie/{id}");
        let query = [("append_to_response", "release_dates,credits")];
        let movie = read_movie(&self.get(&self.key()?, &path, &query).await?, &region)?;
        if movie.id != id {
            return Err(TmdbError::Another(movie.id));
        }
        Ok(movie)
    }

    /// Whether TMDB takes `key`.
    pub async fn check(&self, key: &str) -> Result<(), TmdbError> {
        self.get(key, "/3/authentication", &[]).await.map(drop)
    }

    fn key(&self) -> Result<String, TmdbError> {
        let snapshot = self.inner.live.snapshot();
        let key = snapshot.movies_key.as_ref().ok_or(TmdbError::NoKey)?;
        Ok(key.expose().to_owned())
    }

    pub(super) async fn browse(
        &self,
        path: &str,
        query: &[(&str, &str)],
    ) -> Result<Vec<u8>, TmdbError> {
        self.get(&self.key()?, path, query).await
    }

    async fn get(
        &self,
        key: &str,
        path: &str,
        query: &[(&str, &str)],
    ) -> Result<Vec<u8>, TmdbError> {
        let snapshot = self.inner.live.snapshot();
        let base = &snapshot.settings.movies.metadata_url;
        let mut url = Url::parse(&format!("{base}{path}"))
            .map_err(|error| outbound::Error::BadUrl(error.to_string()))?;
        url.query_pairs_mut()
            .extend_pairs(query)
            .append_pair("api_key", key);
        let client = if base == DEFAULT_MOVIE_METADATA_URL {
            &self.inner.public
        } else {
            &self.inner.own
        };
        let reply = client.get(url, BodyCap::Metadata).await?;
        match reply.status {
            StatusCode::OK => Ok(reply.body),
            StatusCode::UNAUTHORIZED => Err(TmdbError::KeyRefused),
            StatusCode::NOT_FOUND => Err(TmdbError::NotFound),
            StatusCode::TOO_MANY_REQUESTS => Err(TmdbError::RateLimited),
            other => Err(TmdbError::Status(other.as_u16())),
        }
    }
}

impl super::Movies {
    /// Poster requests carry no TMDB key and only use a stored image name.
    pub(crate) async fn poster(&self, path: &str) -> Option<Vec<u8>> {
        let name = fusenet_tv::tmdb::poster_name(path)?;
        let inner = &self.inner.tmdb.inner;
        let snapshot = inner.live.snapshot();
        let base = &snapshot.settings.movies.metadata_url;
        let (client, origin) = if base == DEFAULT_MOVIE_METADATA_URL {
            (&inner.public, "https://image.tmdb.org")
        } else {
            (&inner.own, base.as_str())
        };
        client.poster(&format!("{origin}/t/p/w342/{name}")).await
    }
}
