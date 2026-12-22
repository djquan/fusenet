use super::tvmaze::TvmazeError;
use crate::collect::step::Failing;
use crate::config_writer::ConfigWriterError;
use crate::domain::SeriesId;
use crate::store::StoreError;

/// Why a call of [`Series`](super::Series) did not do what it was asked.
#[derive(Debug, thiserror::Error)]
pub enum SeriesError {
    /// The show is watched already, under this id.
    #[error("the show is watched already")]
    Already(SeriesId),
    /// No such show, season or episode.
    #[error("no such show, season or episode")]
    NotFound,
    /// A title that no release could have: it has no letter or digit, or is too long.
    #[error("not a title")]
    NotATitle,
    /// TVmaze gave no answer.
    #[error(transparent)]
    Tvmaze(#[from] TvmazeError),
    /// No category of the settings has the name the series category was to be set to.
    #[error("no such category")]
    NoCategory,
    /// A search was asked for and no indexer is on to answer it.
    #[error("No indexer is on.")]
    NoIndexer,
    /// Another file was asked for in the place of one, and a release of the episode is being fetched.
    #[error("The episode is being fetched.")]
    Fetching,
    /// The settings file could not be changed.
    #[error(transparent)]
    Config(#[from] ConfigWriterError),
    /// The store failed.
    #[error(transparent)]
    Store(#[from] StoreError),
}

impl Failing for SeriesError {
    fn is_closed(&self) -> bool {
        matches!(self, Self::Store(StoreError::Closed))
    }
}
