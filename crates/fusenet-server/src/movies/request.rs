//! What an app asks of the movies on somebody's behalf, by TMDB's id. An ask can be made twice, and
//! by two at once, and the movie is there once.

use fusenet_tv::tmdb::Movie;

use super::{AddMovie, MovieError, Movies};
use crate::domain::MovieId;

/// A movie of TMDB.
#[derive(Debug, Clone)]
pub enum Found {
    /// It is watched.
    Watched(MovieId),
    /// It is not, and TMDB says this of it.
    Unwatched(Box<Movie>),
}

impl Movies {
    /// The movie TMDB knows as `tmdb`. A watched one is found without a call.
    pub async fn by_tmdb(&self, tmdb: u32) -> Result<Found, MovieError> {
        if let Some(id) = self.watched_as(tmdb).await? {
            return Ok(Found::Watched(id));
        }
        let movie = self.inner.tmdb.movie(tmdb).await?;
        Ok(Found::Unwatched(Box::new(movie)))
    }

    /// The watched movie TMDB knows as `tmdb`.
    pub async fn watched_as(&self, tmdb: u32) -> Result<Option<MovieId>, MovieError> {
        let watched = self.inner.store.movies_by_tmdb().await?;
        Ok(watched.get(&tmdb).copied())
    }

    /// Watches the movie, and says whether it is new. One that is watched already is monitored when
    /// `how` says so, and is wanted in what it was. Refused when the library is away.
    pub async fn request(&self, tmdb: u32, how: AddMovie) -> Result<(MovieId, bool), MovieError> {
        self.request_in(tmdb, how, None).await
    }

    pub(crate) async fn request_in(
        &self,
        tmdb: u32,
        how: AddMovie,
        root: Option<crate::store::Root>,
    ) -> Result<(MovieId, bool), MovieError> {
        let added = match self.by_tmdb(tmdb).await? {
            Found::Watched(id) => Err(MovieError::Already(id)),
            Found::Unwatched(movie) => {
                self.make_category().await?;
                let library = self.library().at(root.as_ref().map(|r| r.path.as_str()));
                if !library.is_there(&self.inner.store).await? {
                    return Err(MovieError::LibraryAway(library.root().to_owned()));
                }
                self.watch(*movie, &how, None, root).await
            }
        };
        match added {
            Ok(id) => Ok((id, true)),
            Err(MovieError::Already(id)) => {
                if how.monitored {
                    self.set_monitored(id, true).await?;
                }
                Ok((id, false))
            }
            Err(error) => Err(error),
        }
    }
}
