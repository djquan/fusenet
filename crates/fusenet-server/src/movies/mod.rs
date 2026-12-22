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
//!                    ask_search, list, detail                       │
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
mod error;
mod hunt;
mod import;
mod tmdb;
mod watch;

use std::sync::{Arc, Mutex};

use fusenet_tv::upgrade::Wish;
use tokio::sync::Notify;

pub use add::{AddMovie, REFRESH_EVERY_SECS, REFRESH_PER_CALL, RefreshReport};
pub use error::MovieError;
pub use tmdb::{Tmdb, TmdbError};
pub use watch::{Stepped, Watch};

use crate::collect::Library;
use crate::collect::offers::has_indexer;
use crate::config_writer::ConfigWriter;
use crate::domain::{Asker, MovieId, MovieState, SearchId, Timestamp, movie_state};
use crate::indexers::Clock;
use crate::outbound::BuildError;
use crate::settings::{Live, MoviesChange, set_movies};
use crate::store::{LastSearch, MovieRow, MovieStanding, SettledGrab, Store};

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
}

impl MovieView {
    fn of(standing: MovieStanding, now: Timestamp) -> Self {
        let movie = standing.movie;
        let have = movie.file.as_ref().map(|file| file.quality);
        Self {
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
        Library::of(&snapshot, &snapshot.settings.movies.category)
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

    /// Wants the movie in `wish` from now on. The file that is here stays.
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

    /// Every watched movie by title, with what it is now.
    pub async fn list(&self) -> Result<Vec<MovieView>, MovieError> {
        self.views(None).await
    }

    /// The movie with what it is now. `None` when no such movie is watched.
    pub async fn detail(&self, id: MovieId) -> Result<Option<MovieView>, MovieError> {
        Ok(self.views(Some(id)).await?.pop())
    }

    async fn views(&self, id: Option<MovieId>) -> Result<Vec<MovieView>, MovieError> {
        let now = self.inner.clock.now();
        let standings = self.inner.store.movie_standings(id).await?;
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
