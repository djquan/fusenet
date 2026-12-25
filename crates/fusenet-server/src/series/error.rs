use std::path::PathBuf;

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
    /// A show was asked for by its seasons, and it has none of them. These are the ones TVmaze lists.
    #[error("TVmaze lists none of the seasons asked for: {}", listed(.0))]
    NoSuchSeason(Vec<u16>),
    /// Two shows have the TheTVDB id a show was asked for by, so neither is meant for sure.
    #[error("Two shows here have this TheTVDB id: {0} and {1}. Remove one of them.")]
    TwoShows(String, String),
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

fn listed(seasons: &[u16]) -> String {
    match seasons {
        [] => "it has no episode of the show.".to_owned(),
        [one] => format!("it has season {one}."),
        [first, .., last] => {
            let whole = usize::from(last - first) + 1 == seasons.len();
            if whole {
                format!("it has seasons {first} to {last}.")
            } else {
                let all: Vec<String> = seasons.iter().map(u16::to_string).collect();
                format!("it has seasons {}.", all.join(", "))
            }
        }
    }
}

impl Failing for SeriesError {
    fn is_closed(&self) -> bool {
        matches!(self, Self::Store(StoreError::Closed))
    }
}
