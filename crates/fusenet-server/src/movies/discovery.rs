//! The public TMDB feeds. Only a collection, a list or a person has a stable membership.

use super::{AddMovie, MovieError, Movies, TmdbError, add::RETRY_AFTER_SECS};
use crate::collect::step::has_passed;
use crate::domain::Timestamp;
use fusenet_tv::tmdb::{Group, Selection, read_find_movie, read_group, read_search};
use fusenet_tv::watchlist::MovieId;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Popular,
    TopRated,
    Upcoming,
    Recommendations(u32),
    Group(Group),
}

impl Movies {
    pub async fn discover(&self, source: Source, page: u32) -> Result<Selection, TmdbError> {
        let tmdb = &self.inner.tmdb;
        let (name, path) = match source {
            Source::Popular => ("Popular", "/3/movie/popular".to_owned()),
            Source::TopRated => ("Top rated", "/3/movie/top_rated".to_owned()),
            Source::Upcoming => ("Coming soon", "/3/movie/upcoming".to_owned()),
            Source::Recommendations(id) => {
                ("Recommendations", format!("/3/movie/{id}/recommendations"))
            }
            Source::Group(group) => {
                let number = page.to_string();
                let (path, query) = match group {
                    Group::Collection(id) => (format!("/3/collection/{id}"), vec![]),
                    Group::List(id) => (format!("/3/list/{id}"), vec![("page", number.as_str())]),
                    Group::Person(id) | Group::Director(id) => (
                        format!("/3/person/{id}"),
                        vec![("append_to_response", "movie_credits")],
                    ),
                };
                let bytes = tmdb.browse(&path, &query).await?;
                return Ok(read_group(&bytes, group, page)?);
            }
        };
        let bytes = tmdb.browse(&path, &[("page", &page.to_string())]).await?;
        let movies = read_search(&bytes)?;
        Ok(Selection {
            name: name.to_owned(),
            more: movies.len() == 20,
            movies,
        })
    }

    /// Follow a collection, list, director or actor. With `all` off the first pass just remembers the membership.
    pub async fn follow(&self, group: Group, all: bool, how: AddMovie) -> Result<(), MovieError> {
        let selection = self.discover(Source::Group(group), 1).await?;
        self.inner
            .store
            .follow_movies(
                group,
                selection,
                all,
                how.wish,
                how.availability,
                self.clock().now(),
            )
            .await?;
        self.inner.wake.notify_one();
        Ok(())
    }

    pub async fn unfollow(&self, group: Group) -> Result<(), MovieError> {
        Ok(self.inner.store.unfollow_movies(group).await?)
    }

    pub(crate) async fn import_watchlist(
        &self,
        entries: Vec<MovieId>,
        how: AddMovie,
    ) -> Result<(), MovieError> {
        if !self.has_key() {
            return Err(TmdbError::NoKey.into());
        }
        self.inner
            .store
            .queue_watchlist(entries, how.wish, how.availability, self.clock().now())
            .await?;
        self.inner.wake.notify_one();
        Ok(())
    }

    async fn resolve(&self, entry: &MovieId) -> Result<fusenet_tv::tmdb::Movie, TmdbError> {
        let tmdb = &self.inner.tmdb;
        match entry {
            MovieId::Tmdb(id) => tmdb.movie(*id).await,
            MovieId::Imdb(imdb) => {
                fusenet_tv::tmdb::imdb_number(imdb).ok_or(TmdbError::NotFound)?;
                let body = tmdb
                    .browse(
                        &format!("/3/find/{imdb}"),
                        &[("external_source", "imdb_id")],
                    )
                    .await?;
                let id = read_find_movie(&body)?.ok_or(TmdbError::NotFound)?;
                let movie = tmdb.movie(id).await?;
                if movie.imdb.as_ref() != Some(imdb) {
                    return Err(TmdbError::NotFound);
                }
                Ok(movie)
            }
        }
    }

    /// One page and at most one add per step. A newly watched movie wakes the next step.
    pub(super) async fn sync_follows(&self, now: Timestamp) -> Result<(), MovieError> {
        if !self.has_key()
            || self
                .tried()
                .pause
                .is_some_and(|at| !has_passed(at, RETRY_AFTER_SECS, now))
        {
            return Ok(());
        }
        let store = &self.inner.store;
        if let Some(follow) = store.follow_due(now).await? {
            match self
                .discover(Source::Group(follow.group), follow.page)
                .await
            {
                Ok(selection) => store.record_follow(follow, Some(selection), now).await?,
                Err(error) => {
                    if error.is_of_every_call() {
                        self.tried().pause = Some(now);
                    }
                    store.record_follow(follow, None, now).await?;
                    return Err(error.into());
                }
            }
        }
        let Some(pending) = store.member_due(now).await? else {
            return Ok(());
        };
        let how = AddMovie {
            wish: pending.wish.clone(),
            monitored: true,
            availability: pending.availability,
        };
        let result = async {
            let movie = self.resolve(&pending.movie).await?;
            self.make_category().await?;
            self.watch(movie, &how, Some(pending.origin), None).await
        }
        .await;
        match result {
            Ok(_) | Err(MovieError::NotFound) => Ok(()),
            Err(MovieError::Already(_) | MovieError::Tmdb(TmdbError::NotFound)) => {
                store.defer_member(pending, None).await?;
                self.inner.wake.notify_one();
                Ok(())
            }
            Err(error) => {
                if matches!(&error, MovieError::Tmdb(e) if e.is_of_every_call()) {
                    self.tried().pause = Some(now);
                }
                let retry = Timestamp::from_secs(now.secs() + RETRY_AFTER_SECS);
                store.defer_member(pending, Some(retry)).await?;
                Err(error)
            }
        }
    }
}
