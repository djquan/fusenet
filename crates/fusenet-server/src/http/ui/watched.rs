//! The show or the movie that grabbed a job, for the pages that list the job.

use std::collections::HashMap;

use crate::domain::{JobRow, NzoId};
use crate::movies::{MovieOfJob, Movies};
use crate::series::{Series, ShowOfJob};

/// What grabbed a job: its category links there.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Watched {
    Show(ShowOfJob),
    Movie(MovieOfJob),
}

impl Watched {
    /// The address of the episode or the movie, below the site's own base.
    pub fn path(&self) -> String {
        match self {
            Self::Show(show) => show.path(),
            Self::Movie(movie) => movie.path(),
        }
    }

    /// The timeline is for the whole show, even when a grab was a pack.
    pub fn activity(&self) -> String {
        match self {
            Self::Show(show) => format!("/series/{}/activity", show.series),
            Self::Movie(movie) => format!("/movies/{}/activity", movie.movie),
        }
    }

    pub fn title(&self) -> &str {
        match self {
            Self::Show(show) => &show.title,
            Self::Movie(movie) => &movie.title,
        }
    }
}

/// What grabbed each of `jobs`, for those that a watched show or movie did: a read of the store for
/// the shows and one for the movies, each only when one of the jobs is of its kind.
pub async fn of_jobs(series: &Series, movies: &Movies, jobs: &[JobRow]) -> HashMap<NzoId, Watched> {
    let shows = series.shows_of(jobs).await.into_iter();
    let movies = movies.movies_of(jobs).await.into_iter();
    shows
        .map(|(job, show)| (job, Watched::Show(show)))
        .chain(movies.map(|(job, movie)| (job, Watched::Movie(movie))))
        .collect()
}
