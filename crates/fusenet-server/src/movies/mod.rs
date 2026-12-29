//! Watched movies: `fusenet serve` follows movies the way it follows shows
//! (`docs/features/plan.md`). TMDB says what a movie is and when it comes out at home, and from
//! then on it is looked for on the indexers, downloaded and filed in the library of its category.
//!
//! [`Movies`] is the service the Movies pages and the watcher are built on, as
//! [`Series`](crate::series::Series) is of the shows. What the two share is in
//! [`collect`](crate::collect).
//!
//! ```text
//!   Movies pages ──► lookup, add, remove, set_monitored, set_wish, ─┐
//!                    ask_search, replace, keep, list, detail        │
//!   Settings ──────► check_key, set_settings ───────────────────────┤
//!   watcher ───────► refresh_due, the store's grabs ────────────────┤
//!        ▲                                                          ▼
//!        └── wake() ◄── ask_search, add, a new key       Movies ──► Store, ConfigWriter
//!                                                           └─────► Tmdb ──► Outbound
//! ```
//!
//! A movie's state is never stored: [`MovieView`] works it out from the row, the live grab and the
//! clock (`domain::movie_state`). [`Watch`] is the task: `watch.rs` is its step, `hunt.rs` the
//! searches, the feed and the grabs, `import.rs` the files.

mod add;
mod discovery;
mod error;
mod hunt;
pub(crate) mod import;
mod pick;
mod request;
mod tmdb;
mod watch;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use fusenet_tv::upgrade::{Held, Wish};
use tokio::sync::Notify;

pub use add::{AddMovie, REFRESH_EVERY_SECS, REFRESH_PER_CALL, RefreshReport};
pub use discovery::Source;
pub use error::MovieError;
pub use request::Found;
pub use tmdb::{Tmdb, TmdbError};
pub use watch::{Stepped, Watch};

use crate::collect::Library;
use crate::collect::files::{Seen, look};
use crate::collect::offers::has_indexer;
use crate::config_writer::ConfigWriter;
use crate::domain::{Asker, JobRow, MovieId, MovieState, NzoId, SearchId, Timestamp, movie_state};
use crate::indexers::Clock;
use crate::outbound::BuildError;
use crate::settings::{Live, MoviesChange, set_movies};
use crate::store::{
    LastSearch, LibraryKind, MovieReplace, MovieRow, MovieStanding, SettledGrab, Store, StoreError,
};

/// How many days ahead the movies that come out soon are listed.
pub const UPCOMING_DAYS: i64 = 90;

/// The watched movies of this server. Cloning shares it.
#[derive(Clone)]
pub struct Movies {
    inner: Arc<Inner>,
}

struct Inner {
    store: Store,
    live: Arc<Live>,
    writer: ConfigWriter,
    tmdb: Tmdb,
    clock: Clock,
    /// Notified when the watcher has something to do now.
    wake: Arc<Notify>,
    tried: Mutex<add::Tried>,
}

/// A movie and what it is now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MovieView {
    /// The movie.
    pub movie: MovieRow,
    /// What it is.
    pub state: MovieState,
    /// The grab that was settled last.
    pub last: Option<SettledGrab>,
    /// What became of the last search for it.
    pub search: Option<LastSearch>,
    /// The search that waits to run.
    pub waiting: Option<SearchId>,
    /// The file it has, as the choice of a release reads it.
    pub held: Option<Held>,
    /// The job that fetches another file, for a movie that has one.
    pub better: Option<NzoId>,
}

/// The movie that grabbed a job, for the pages that list the job.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MovieOfJob {
    /// The movie.
    pub movie: MovieId,
    /// Its title.
    pub title: String,
}

impl MovieOfJob {
    /// The address of the movie's page, below the site's own base.
    pub fn path(&self) -> String {
        format!("/movies/{}", self.movie)
    }
}

impl MovieView {
    pub(crate) fn wanted(&self) -> fusenet_tv::movie::Wanted {
        hunt::wanted(&self.movie)
    }

    /// Whether a person asked for another file in the place of the one it has.
    pub fn replacing(&self) -> bool {
        self.held.is_some_and(|held| held.replace)
    }

    /// The file it has, while a release that `asker` looks for may take its place: none fetches one,
    /// and a person asked for another, or the movie has upgrades and the file's window is open. The
    /// watcher looks for a better one only while the movie is monitored.
    pub(crate) fn may_give_way(&self, asker: Asker, now: Timestamp) -> Option<Held> {
        self.held.filter(|held| {
            self.better.is_none()
                && (held.replace || self.movie.monitored || asker == Asker::Person)
                && self.movie.wish.may_give_way(held, now.secs())
        })
    }

    /// Whether the indexers are asked for a better file than the one it has when `asker` searches.
    pub(crate) fn seeks_better(&self, asker: Asker, now: Timestamp) -> bool {
        let held = self.may_give_way(asker, now);
        held.is_some_and(|held| self.movie.wish.seeks(&held, now.secs()))
    }

    fn of(standing: MovieStanding, now: Timestamp) -> Self {
        let movie = standing.movie;
        let have = movie.file.as_ref().map(|file| file.quality);
        Self {
            held: movie.held(),
            better: standing.live.clone().filter(|_| have.is_some()),
            state: movie_state(
                movie.dates,
                movie.monitored,
                have,
                standing.live.as_ref(),
                now,
            ),
            movie,
            last: standing.last,
            search: standing.search,
            waiting: standing.waiting,
        }
    }
}

impl Movies {
    /// The service on the store, the live settings and the config writer. `clock` is the time it
    /// reads: the system's, or a test's.
    pub fn new(
        store: Store,
        live: Arc<Live>,
        writer: ConfigWriter,
        clock: Clock,
    ) -> Result<Self, BuildError> {
        Ok(Self {
            inner: Arc::new(Inner {
                tmdb: Tmdb::new(Arc::clone(&live))?,
                store,
                live,
                writer,
                clock,
                wake: Arc::new(Notify::new()),
                tried: Mutex::default(),
            }),
        })
    }

    /// The library as the settings are now: the folder of the movies category.
    pub fn library(&self) -> Library {
        let snapshot = self.inner.live.snapshot();
        Library::of(
            &snapshot,
            LibraryKind::Movies,
            &snapshot.settings.movies.category,
        )
    }

    /// Whether TMDB can be asked: the settings have a key of it.
    pub fn has_key(&self) -> bool {
        self.inner.live.snapshot().movies_key.is_some()
    }

    /// The time the service reads.
    pub fn clock(&self) -> &Clock {
        &self.inner.clock
    }

    /// What the watcher waits on, as [`Series::wake`](crate::series::Series::wake).
    pub fn wake(&self) -> Arc<Notify> {
        Arc::clone(&self.inner.wake)
    }

    /// Whether TMDB takes `key`, or with none the key of the settings.
    pub async fn check_key(&self, key: Option<&str>) -> Result<(), TmdbError> {
        let snapshot = self.inner.live.snapshot();
        let set = snapshot.movies_key.as_ref().map(|key| key.expose());
        let key = key.or(set).ok_or(TmdbError::NoKey)?;
        self.inner.tmdb.check(key).await
    }

    /// Writes `change` to `[movies]`. A new region has every movie read from TMDB again, as each
    /// date is of the region, and a new key is asked with at once.
    pub async fn set_settings(&self, change: MoviesChange) -> Result<(), MovieError> {
        let region = |movies: &Self| movies.inner.live.snapshot().settings.movies.region.clone();
        let before = region(self);
        self.inner
            .writer
            .edit(move |document| set_movies(document, &change))
            .await?;
        if region(self) != before {
            self.inner.store.forget_movie_reads().await?;
        }
        self.try_again();
        Ok(())
    }

    /// Stops watching the movie. Its grabs, blocks and searches go with it. The file in the library
    /// stays where it is.
    pub async fn remove(&self, id: MovieId) -> Result<(), MovieError> {
        found(self.inner.store.remove_movie(id).await?)
    }

    /// Monitors the movie or stops. It searches for nothing: [`ask_search`](Self::ask_search) does,
    /// and so does the schedule for one that is wanted.
    pub async fn set_monitored(&self, id: MovieId, on: bool) -> Result<(), MovieError> {
        found(self.inner.store.set_movie_monitored(id, on).await?)
    }

    pub async fn set_availability(
        &self,
        id: MovieId,
        when: crate::domain::Availability,
    ) -> Result<(), MovieError> {
        self.set_policy(id, Some(when), None).await
    }

    pub(crate) async fn set_policy(
        &self,
        id: MovieId,
        when: Option<crate::domain::Availability>,
        monitored: Option<bool>,
    ) -> Result<(), MovieError> {
        found(
            self.inner
                .store
                .set_movie_policy(id, when, monitored)
                .await?,
        )?;
        self.inner.wake.notify_one();
        Ok(())
    }

    /// Wants the movie in `wish` from now on, and says whether a better release replaces its file in the
    /// first days: that file stays until one is here, and nothing is searched for because of it.
    pub async fn set_wish(&self, id: MovieId, wish: Wish) -> Result<(), MovieError> {
        found(self.inner.store.set_movie_wish(id, wish).await?)
    }

    /// Asks the watcher to search for the movie now, and wakes it, whatever its dates say, whether
    /// or not it is monitored, held or its releases are blocked. The ask is a row of the queue, so
    /// it survives a restart, and it always ends. Says which search it is. With no indexer on it is refused with
    /// [`MovieError::NoIndexer`] and queues nothing.
    pub async fn ask_search(&self, id: MovieId) -> Result<SearchId, MovieError> {
        if !has_indexer(&self.inner.live.snapshot()) {
            return Err(MovieError::NoIndexer);
        }
        let now = self.inner.clock.now();
        let store = &self.inner.store;
        let search = store.queue_movie_search(id, now, Asker::Person).await?;
        let search = search.ok_or(MovieError::NotFound)?;
        self.inner.wake.notify_one();
        Ok(search)
    }

    /// Asks for another file in the place of the one the movie has, as
    /// [`Series::replace`](crate::series::Series::replace) does for an episode, and says which search
    /// looks for it. Refused with [`MovieError::Fetching`] while a release of the movie is being
    /// fetched, and with [`MovieError::NoIndexer`] when none is on.
    pub async fn replace(&self, id: MovieId) -> Result<SearchId, MovieError> {
        if !has_indexer(&self.inner.live.snapshot()) {
            return Err(MovieError::NoIndexer);
        }
        let store = &self.inner.store;
        let file = store.movie(id).await?.and_then(|movie| movie.file);
        let path = file.ok_or(MovieError::NotFound)?.path;
        let at = self
            .library()
            .for_title(store, id.get())
            .await?
            .root()
            .join(path);
        let size = match tokio::task::spawn_blocking(move || look(&at)).await {
            Ok(Ok(Seen::File(size))) => Some(size),
            _ => None,
        };
        let now = self.inner.clock.now();
        match store.ask_movie_replace(id, size, now).await? {
            MovieReplace::Asked(search) => {
                self.inner.wake.notify_one();
                Ok(search)
            }
            MovieReplace::Fetching => Err(MovieError::Fetching),
            MovieReplace::NoFile => Err(MovieError::NotFound),
        }
    }

    /// Restores the previous file if this movie still has its upgrade.
    pub async fn undo_upgrade(&self, id: MovieId, replaced: i64) -> Result<bool, MovieError> {
        Ok(crate::collect::replaced::undo(
            &self.inner.store,
            self.library(),
            crate::store::Owner::Movie(id),
            replaced,
            self.clock().clone(),
        )
        .await?)
    }

    /// Keeps the file the movie has, whatever [`replace`](Self::replace) asked for.
    pub async fn keep(&self, id: MovieId) -> Result<(), MovieError> {
        found(self.inner.store.keep_movie_file(id).await?)
    }

    /// The movie that each of `jobs` was grabbed for, by the watcher or by a person, from one read of
    /// the store, or none when none of them can be one. A read that fails is logged, and
    /// finds nothing: the jobs are listed without their movies.
    pub async fn movies_of(&self, jobs: &[JobRow]) -> HashMap<NzoId, MovieOfJob> {
        let grabbed: Vec<NzoId> = jobs
            .iter()
            .filter(|job| job.source.is_movie_grab() || job.source.is_picked())
            .map(|job| job.nzo_id.clone())
            .collect();
        if grabbed.is_empty() {
            return HashMap::new();
        }
        let found = self.inner.store.movies_of_jobs(grabbed).await;
        let found = found.unwrap_or_else(|error: StoreError| {
            tracing::warn!(%error, "the movies of the jobs could not be read");
            HashMap::new()
        });
        found
            .into_iter()
            .map(|(job, (movie, title))| (job, MovieOfJob { movie, title }))
            .collect()
    }

    /// Every watched movie by title, with what it is now.
    pub async fn list(&self) -> Result<Vec<MovieView>, MovieError> {
        self.views(None).await
    }

    /// The movie with what it is now. `None` when no such movie is watched.
    pub async fn detail(&self, id: MovieId) -> Result<Option<MovieView>, MovieError> {
        Ok(self.these(vec![id]).await?.pop())
    }

    /// Those of the movies `ids` that are watched, by title, with what each is now.
    pub async fn these(&self, ids: Vec<MovieId>) -> Result<Vec<MovieView>, MovieError> {
        self.views(Some(ids)).await
    }

    async fn views(&self, these: Option<Vec<MovieId>>) -> Result<Vec<MovieView>, MovieError> {
        let now = self.inner.clock.now();
        let standings = self.inner.store.movie_standings(these).await?;
        Ok(standings
            .into_iter()
            .map(|standing| MovieView::of(standing, now))
            .collect())
    }
}

fn found(is: bool) -> Result<(), MovieError> {
    if is {
        Ok(())
    } else {
        Err(MovieError::NotFound)
    }
}
