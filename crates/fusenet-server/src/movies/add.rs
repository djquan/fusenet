//! Looking a movie up, adding it, and keeping its dates current.

use std::collections::{HashMap, HashSet};

use fusenet_tv::tmdb::{Movie, MovieHit};
use fusenet_tv::upgrade::Wish;

use super::{MovieError, Movies, TmdbError, import};
use crate::collect::step::has_passed;
use crate::domain::{MovieId, Timestamp};
use crate::settings::ensure_category;
use crate::store::{MovieAdded, MovieFile, NewMovie};

/// A movie is read from TMDB again when it was last read this long ago, had or not: dates move, and
/// TMDB's terms allow no copy older than six months.
pub const REFRESH_EVERY_SECS: i64 = 24 * 3600;
/// How long TMDB is not asked after a failure: for the movie the failure is of, or for every movie
/// when each call may fail the same way.
pub(super) const RETRY_AFTER_SECS: i64 = 15 * 60;
/// How many movies one [`Movies::refresh_due`] reads, one call each.
pub const REFRESH_PER_CALL: usize = 10;
/// The longest a search is, in bytes, before TMDB is asked.
const MAX_QUERY_BYTES: usize = 200;

/// What a person chooses when adding a movie.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddMovie {
    pub availability: crate::domain::Availability,
    /// What it is wanted in.
    pub wish: Wish,
    /// Whether it is looked for.
    pub monitored: bool,
}

/// What [`Movies::refresh_due`] did.
#[derive(Debug, Default)]
pub struct RefreshReport {
    /// The movies that were read.
    pub refreshed: Vec<MovieId>,
    /// The movies whose refresh failed, with why.
    pub failed: Vec<(MovieId, MovieError)>,
}

/// What a failure of TMDB holds back.
#[derive(Debug, Default)]
pub(super) struct Tried {
    /// When a read failed that every other would fail like: no movie is read for a while after.
    pub(super) pause: Option<Timestamp>,
    /// When the last read of this movie failed. Such a movie is read after those that did not fail, so
    /// one that TMDB always fails for holds up no other.
    movies: HashMap<MovieId, Timestamp>,
}

impl Movies {
    /// The movies TMDB finds for `q`, best first. A search of nothing finds nothing, without a
    /// call. When nothing has the words of `q` and it ends in a year, those before the year are
    /// looked for in that year: `Dune 2021`.
    pub async fn lookup(&self, q: &str) -> Result<Vec<MovieHit>, MovieError> {
        let q = truncated(q.trim(), MAX_QUERY_BYTES).trim_end();
        if q.is_empty() {
            return Ok(Vec::new());
        }
        let tmdb = &self.inner.tmdb;
        let hits = tmdb.search(q, None).await?;
        match title_and_year(q) {
            Some((title, year)) if hits.is_empty() => Ok(tmdb.search(title, Some(year)).await?),
            _ => Ok(hits),
        }
    }

    /// Watches the movie TMDB knows as `tmdb`, as `how` says. It reads the movie, makes the
    /// category of its downloads if the file has none, and stores it in one commit. A video that is
    /// in the movie's folder of the library already is its file: it was watched before, or the
    /// library is older than fusenet. No file is changed. A movie that is out and has none is
    /// searched for.
    ///
    /// The category is made with no Newznab categories, as [`Series::add`](crate::series::Series::add)
    /// makes its own. Refused with [`MovieError::Already`] when the movie is watched.
    pub async fn add(&self, tmdb: u32, how: AddMovie) -> Result<MovieId, MovieError> {
        self.add_in(tmdb, how, None).await
    }

    pub(crate) async fn add_in(
        &self,
        tmdb: u32,
        how: AddMovie,
        root: Option<crate::store::Root>,
    ) -> Result<MovieId, MovieError> {
        let store = &self.inner.store;
        if let Some(id) = store.movies_by_tmdb().await?.get(&tmdb) {
            return Err(MovieError::Already(*id));
        }
        let movie = self.inner.tmdb.movie(tmdb).await?;
        self.make_category().await?;
        self.watch(movie, &how, None, root).await
    }

    /// Makes the category of the movies' downloads if the file has none.
    pub(super) async fn make_category(&self) -> Result<(), MovieError> {
        let snapshot = self.inner.live.snapshot();
        let category = snapshot.settings.movies.category.clone();
        let mut names = snapshot.settings.categories.iter().map(|have| &have.name);
        if !names.any(|name| name.eq_ignore_ascii_case(&category)) {
            self.inner
                .writer
                .edit(move |document| ensure_category(document, &category, &[]))
                .await?;
        }
        Ok(())
    }

    /// Stores the movie, with the file the library has of it.
    pub(super) async fn watch(
        &self,
        movie: Movie,
        how: &AddMovie,
        origin: Option<crate::store::Origin>,
        root: Option<crate::store::Root>,
    ) -> Result<MovieId, MovieError> {
        let store = &self.inner.store;
        let library = self.library().at(root.as_ref().map(|r| r.path.as_str()));
        let folder = library_folder(&movie);
        let mut looked_in = folder.clone();
        loop {
            let file = self.on_disk(&library, looked_in.clone()).await;
            let new = NewMovie {
                origin,
                availability: how.availability,
                movie: movie.clone(),
                folder: folder.clone(),
                on_disk: (looked_in, file),
                wish: how.wish.clone(),
                monitored: how.monitored,
                now: self.inner.clock.now(),
            };
            match store
                .add_movie_in(new, root.as_ref().map(|r| r.id), false)
                .await?
            {
                MovieAdded::Cancelled => return Err(MovieError::NotFound),
                MovieAdded::Created(id) => {
                    self.inner.wake.notify_one();
                    return Ok(id);
                }
                MovieAdded::Existing(id) => return Err(MovieError::Already(id)),
                MovieAdded::Elsewhere(folder) => looked_in = folder,
            }
        }
    }

    /// The video the library has in `folder`, read off the async runtime.
    async fn on_disk(
        &self,
        library: &crate::collect::Library,
        folder: String,
    ) -> Option<MovieFile> {
        let library = library.root().to_owned();
        let found = tokio::task::spawn_blocking(move || import::on_disk(&library, &folder)).await;
        found.unwrap_or_else(|error| {
            tracing::warn!(%error, "the file a new movie has in the library could not be read");
            None
        })
    }

    /// Whether the library has something named `folder` already, which is another film's or a person's.
    async fn is_in_library(&self, id: MovieId, folder: String) -> bool {
        let Ok(found) = self.library().for_title(&self.inner.store, id.get()).await else {
            return true;
        };
        let at = found.root().join(folder);
        let found = tokio::task::spawn_blocking(move || std::fs::symlink_metadata(at).is_ok());
        found.await.unwrap_or(true)
    }

    /// Reads each movie last read 24 hours before `now` or more, or never, from TMDB again: the
    /// least recently read first, at most [`REFRESH_PER_CALL`] in one call. Nothing is asked
    /// without a key. A failure that every call may have ends the call, and nothing is read for
    /// 15 minutes after it; one of a single movie leaves that movie alone as long. Either way the movie
    /// is read after every other that is due from then on. A movie TMDB no longer has stays as it is,
    /// and counts as read. A key that changed is asked with at once.
    pub async fn refresh_due(&self, now: Timestamp) -> RefreshReport {
        let mut report = RefreshReport::default();
        let waits = |failed: Timestamp| !has_passed(failed, RETRY_AFTER_SECS, now);
        if !self.has_key() || self.tried().pause.is_some_and(waits) {
            return report;
        }
        let by = Timestamp::from_secs(now.secs() - REFRESH_EVERY_SECS);
        let mut due = match self.inner.store.movies_read_by(by, now).await {
            Ok(due) => due,
            Err(error) => {
                tracing::warn!(%error, "could not list the movies that are due for a refresh");
                return report;
            }
        };
        let due: Vec<MovieId> = {
            let mut tried = self.tried();
            let is_due: HashSet<MovieId> = due.iter().copied().collect();
            tried.movies.retain(|id, _| is_due.contains(id));
            due.sort_by_key(|id| tried.movies.get(id).copied());
            due.into_iter()
                .filter(|id| !tried.movies.get(id).copied().is_some_and(waits))
                .take(REFRESH_PER_CALL)
                .collect()
        };
        for id in due {
            match self.refresh_at(id, now).await {
                Ok(()) => report.refreshed.push(id),
                Err(error) => {
                    let of_every = matches!(&error, MovieError::Tmdb(e) if e.is_of_every_call());
                    report.failed.push((id, error));
                    let mut tried = self.tried();
                    tried.movies.insert(id, now);
                    if of_every {
                        tried.pause = Some(now);
                        break;
                    }
                }
            }
        }
        report
    }

    /// Asks TMDB again at the next step, whatever failed before: the key or the region changed.
    pub(super) fn try_again(&self) {
        *self.tried() = Tried::default();
        self.inner.wake.notify_one();
    }

    pub(super) fn tried(&self) -> std::sync::MutexGuard<'_, Tried> {
        self.inner
            .tried
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    async fn refresh_at(&self, id: MovieId, now: Timestamp) -> Result<(), MovieError> {
        let store = &self.inner.store;
        let row = store.movie(id).await?.ok_or(MovieError::NotFound)?;
        let movie = match self.inner.tmdb.movie(row.tmdb).await {
            Ok(movie) => movie,
            Err(error) => {
                if matches!(error, TmdbError::NotFound) {
                    store.mark_movie_read(id, now).await?;
                }
                return Err(error.into());
            }
        };
        let mut folder = library_folder(&Movie {
            year: movie.year.or(row.year),
            ..movie.clone()
        });
        if folder != row.folder && self.is_in_library(id, folder.clone()).await {
            folder = row.folder;
        }
        if store.refresh_movie(id, movie, folder, now).await? {
            Ok(())
        } else {
            Err(MovieError::NotFound)
        }
    }
}

/// `q` as a title and the year that ends it, `Dune 2021` or `Dune (2021)`.
fn title_and_year(q: &str) -> Option<(&str, u16)> {
    let (title, last) = q.rsplit_once(char::is_whitespace)?;
    let digits = last
        .strip_prefix('(')
        .map_or(Some(last), |rest| rest.strip_suffix(')'))?;
    let year = digits
        .parse()
        .ok()
        .filter(|year| (1870..=2200).contains(year))?;
    (digits.len() == 4 && !title.trim().is_empty()).then(|| (title.trim(), year))
}

/// `q` cut to at most `max` bytes at a character boundary.
fn truncated(q: &str, max: usize) -> &str {
    let mut end = q.len().min(max);
    while !q.is_char_boundary(end) {
        end -= 1;
    }
    &q[..end]
}

/// The folder of the library a movie is kept in: `Title (Year)`, or `Title` when TMDB gives no
/// date. It is made safe the way the engine makes a job's folder (`folder_name`), and the year is
/// kept when the title is cut to fit. A title that leaves nothing is `Movie <id>`.
fn library_folder(movie: &Movie) -> String {
    let fallback = || format!("Movie {}", movie.id);
    let year = movie
        .year
        .map(|year| format!(" ({year})"))
        .unwrap_or_default();
    let mut title = fusenet::folder_name(&movie.title).unwrap_or_else(fallback);
    while title.len() + year.len() > fusenet::MAX_FOLDER_BYTES {
        title.pop();
    }
    fusenet::folder_name(&format!("{}{year}", title.trim_end())).unwrap_or_else(fallback)
}

impl Movies {
    pub(crate) async fn adopt(
        &self,
        review: crate::collect::scan::Review,
        tmdb: u32,
        folder: String,
        file: Option<MovieFile>,
        how: AddMovie,
    ) -> Result<MovieId, MovieError> {
        let movie = self.inner.tmdb.movie(tmdb).await?;
        self.make_category().await?;
        let root_id = review.root_id;
        if !review.unchanged(self.library().root()).await {
            return Err(MovieError::LibraryChanged);
        }
        let new = NewMovie {
            origin: None,
            availability: how.availability,
            folder: folder.clone(),
            movie,
            on_disk: (folder, file),
            wish: how.wish,
            monitored: how.monitored,
            now: self.inner.clock.now(),
        };
        match self.inner.store.add_movie_in(new, root_id, true).await? {
            MovieAdded::Created(id) => Ok(id),
            MovieAdded::Existing(id) => Err(MovieError::Already(id)),
            MovieAdded::Cancelled | MovieAdded::Elsewhere(_) => Err(MovieError::NotFound),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(title: &str, year: Option<u16>) -> String {
        library_folder(&Movie {
            details: Default::default(),
            id: 7,
            imdb: None,
            title: title.to_owned(),
            original: None,
            year,
            status: None,
            runtime: None,
            cinemas: None,
            digital: None,
            physical: None,
        })
    }

    #[test]
    fn the_folder_is_the_title_and_the_year_made_safe() {
        assert_eq!(folder("Dune", Some(2021)), "Dune (2021)");
        assert_eq!(folder("Dune", None), "Dune");
        assert_eq!(folder("Face/Off\u{7}", Some(1997)), "Face_Off_ (1997)");
        assert_eq!(folder("..", Some(2020)), "Movie 7 (2020)");
        assert_eq!(folder("///", None), "Movie 7");
        assert_eq!(folder("../../etc", Some(2020)).matches('/').count(), 0);
        let long = folder(&"é".repeat(300), Some(2013));
        assert!(long.ends_with(" (2013)") && long.len() <= fusenet::MAX_FOLDER_BYTES);
    }

    #[test]
    fn a_search_that_ends_in_a_year_is_a_title_and_a_year() {
        for (q, is) in [
            ("Dune 2021", Some(("Dune", 2021))),
            ("Dune (2021)", Some(("Dune", 2021))),
            ("Blade Runner 2049", Some(("Blade Runner", 2049))),
            ("2012", None),
            ("Dune (2021", None),
            ("Dune 20211", None),
            ("Dune +2021", None),
            ("Apollo 13", None),
        ] {
            assert_eq!(title_and_year(q), is, "{q}");
        }
    }
}
