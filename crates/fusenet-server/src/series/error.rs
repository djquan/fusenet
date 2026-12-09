use super::tvmaze::TvmazeError;
use crate::category_dir;
use crate::config_writer::ConfigWriterError;
use crate::domain::SeriesId;
use crate::store::StoreError;

/// Why a call of [`Series`](super::Series) did not do what it was asked.
#[derive(Debug, thiserror::Error)]
pub enum SeriesError {
    /// `[series] library` is not set, so no show can be added.
    #[error("no library folder is set")]
    NoLibrary,
    /// The show is watched already, under this id.
    #[error("the show is watched already")]
    Already(SeriesId),
    /// No such show, season or episode.
    #[error("no such show, season or episode")]
    NotFound,
    /// TVmaze gave no answer.
    #[error(transparent)]
    Tvmaze(#[from] TvmazeError),
    /// The library is not a full path of plain folder names.
    #[error("The library is a full path of plain folder names, like /media/tv.")]
    LibraryPath,
    /// The library is not a folder fusenet can put files in. The message is the sentence the
    /// form shows.
    #[error(transparent)]
    Library(#[from] category_dir::Refusal),
    /// The settings file could not be changed.
    #[error(transparent)]
    Config(#[from] ConfigWriterError),
    /// The store failed.
    #[error(transparent)]
    Store(#[from] StoreError),
}
