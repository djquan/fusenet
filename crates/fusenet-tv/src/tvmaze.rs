//! Reading TVmaze's JSON.

use crate::AirDate;

/// The largest answer read, in bytes.
pub const MAX_BYTES: usize = 8 << 20;

/// The most episodes read from one show.
pub const MAX_EPISODES: usize = 10_000;

/// The most hits read from one search.
pub const MAX_HITS: usize = 1_000;

/// An answer that could not be read.
#[derive(Debug, thiserror::Error)]
pub enum ReadError {
    /// The answer is longer than [`MAX_BYTES`].
    #[error("the answer is {len} bytes, more than the {limit} that are read")]
    TooLarge {
        /// Its length.
        len: usize,
        /// The limit.
        limit: usize,
    },
    /// The answer lists more than the limit of one thing.
    #[error("the answer lists more than {limit} {what}")]
    TooMany {
        /// What it lists.
        what: &'static str,
        /// The limit.
        limit: usize,
    },
    /// The answer is not the JSON TVmaze sends.
    #[error("the answer is not TVmaze's JSON: {0}")]
    Json(#[from] serde_json::Error),
}

/// One show hit of a search.
#[derive(Debug, Clone, PartialEq)]
pub struct ShowHit {
    /// TVmaze's score, higher is closer.
    pub score: f64,
    /// The show. A search embeds no episodes.
    pub show: Show,
}

/// A show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Show {
    /// TVmaze's id.
    pub id: u32,
    /// The title.
    pub name: String,
    /// The show's page on TVmaze.
    pub url: Option<String>,
    /// The day of the first episode.
    pub premiered: Option<AirDate>,
    /// `Running`, `Ended`, `To Be Determined` or `In Development`.
    pub status: Option<String>,
    /// The network, or the web channel when it has no network.
    pub network: Option<String>,
    /// TheTVDB id.
    pub tvdb: Option<u32>,
    /// IMDb id, with its `tt`.
    pub imdb: Option<String>,
    /// The episodes that have a number. Specials have none and are left out.
    pub episodes: Vec<Episode>,
}

/// An episode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Episode {
    /// TVmaze's id.
    pub id: u32,
    /// The season.
    pub season: u16,
    /// The number in the season.
    pub number: u16,
    /// The title.
    pub name: String,
    /// When it airs or aired, in unix seconds. Without a time, the start of its day in UTC.
    pub aired: Option<i64>,
}

/// Reads the answer of `GET /search/shows?q=`.
pub fn read_search(_bytes: &[u8]) -> Result<Vec<ShowHit>, ReadError> {
    Ok(Vec::new())
}

/// Reads the answer of `GET /shows/{id}?embed=episodes`.
pub fn read_show(_bytes: &[u8]) -> Result<Show, ReadError> {
    Err(ReadError::TooMany {
        what: "episodes",
        limit: 0,
    })
}
