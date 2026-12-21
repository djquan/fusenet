use super::tvmaze::TvmazeError;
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
    /// TVmaze gave no answer.
    #[error(transparent)]
    Tvmaze(#[from] TvmazeError),
    /// No category of the settings has the name the series category was to be set to.
    #[error("no such category")]
    NoCategory,
    /// A search was asked for and no indexer is on to answer it.
    #[error("No indexer is on.")]
    NoIndexer,
    /// The settings file could not be changed.
    #[error(transparent)]
    Config(#[from] ConfigWriterError),
    /// The store failed.
    #[error(transparent)]
    Store(#[from] StoreError),
}
