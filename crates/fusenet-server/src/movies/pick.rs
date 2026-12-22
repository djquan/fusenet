//! The release a person grabs on the Search page, when it is of a watched movie: it is filed as that
//! movie, as one the watcher grabs is, whatever the movie is wanted in and whatever file it has.

use fusenet_tv::choose::Offer;
use fusenet_tv::movie;

use super::hunt::wanted;
use super::{MovieError, Movies};
use crate::domain::MovieId;
use crate::store::MoviePick;

impl Movies {
    /// The watched movie each of `offers` is a release of. `None` for one that is of none, that could
    /// be of more than one, or that is never taken for one: a cam, a trailer.
    pub async fn whose(&self, offers: &[Offer]) -> Result<Vec<Option<MovieId>>, MovieError> {
        let movies = self.list().await?;
        let read: Vec<_> = movies.iter().map(|view| wanted(&view.movie)).collect();
        Ok(movie::whose(&read, offers)
            .into_iter()
            .map(|of| Some(movies.get(of?)?.movie.id))
            .collect())
    }

    /// What the release `title` is grabbed for, when a person picks it for the movie. `None` when no
    /// such movie is watched any more, or the release is never one's file.
    pub async fn pick(&self, id: MovieId, title: &str) -> Result<Option<MoviePick>, MovieError> {
        let Some(picture) = movie::picture_of(title) else {
            return Ok(None);
        };
        let movie = self.inner.store.movie(id).await?;
        Ok(movie.map(|_| MoviePick {
            movie: id,
            quality: picture.quality,
            revision: picture.revision,
            grabbed: self.inner.clock.now(),
        }))
    }
}
