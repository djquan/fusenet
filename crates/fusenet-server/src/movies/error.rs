use std::path::PathBuf;

use super::tmdb::TmdbError;
use crate::collect::step::Failing;
use crate::config_writer::ConfigWriterError;
use crate::domain::MovieId;
use crate::store::StoreError;

/// Why a call of [`Movies`](super::Movies) did not do what it was asked.
#[derive(Debug, thiserror::Error)]
pub enum MovieError {
    /// The movie is watched already, under this id.
    #[error("the movie is watched already")]
    Already(MovieId),
    /// No such movie is watched.
    #[error("no such movie")]
    NotFound,
    /// TMDB gave no answer.
    #[error(transparent)]
    Tmdb(#[from] TmdbError),
    /// A search was asked for and no indexer is on to answer it.
    #[error("No indexer is on.")]
    NoIndexer,
    /// Another file was asked for while a release of the movie is being fetched.
    #[error("The movie is being fetched.")]
    Fetching,
    /// The selected videos changed while a folder was being imported.
    #[error("Library changed. Preview again")]
    LibraryChanged,
    /// The library is not there: its disk is not mounted.
    #[error("The library {} is not there.", .0.display())]
    LibraryAway(PathBuf),
    /// The settings file could not be changed.
    #[error(transparent)]
    Config(#[from] ConfigWriterError),
    /// The store failed.
    #[error(transparent)]
    Store(#[from] StoreError),
}

impl Failing for MovieError {
    fn is_closed(&self) -> bool {
        matches!(self, Self::Store(StoreError::Closed))
    }
}
