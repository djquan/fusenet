//! Watched movies: `fusenet serve` follows movies the way it follows shows
//! (`docs/features/plan.md`). TMDB says what a movie is and when it comes out at home, and from
//! then on it is looked for on the indexers, downloaded and filed in the library of its category.
//!
//! [`Movies`] is the service the Movies pages and the watcher are built on, as
//! [`Series`](crate::series::Series) is of the shows. What the two share is in
//! [`collect`](crate::collect).

use std::sync::Arc;

use tokio::sync::Notify;

use crate::collect::Library;
use crate::indexers::Clock;
use crate::settings::Live;

/// The watched movies of this server. Cloning shares it.
#[derive(Clone)]
pub struct Movies {
    inner: Arc<Inner>,
}

struct Inner {
    live: Arc<Live>,
    clock: Clock,
    /// Notified when the watcher has something to do now.
    wake: Arc<Notify>,
}

impl Movies {
    /// The service on the live settings. `clock` is the time it reads.
    pub fn new(live: Arc<Live>, clock: Clock) -> Self {
        Self {
            inner: Arc::new(Inner {
                live,
                clock,
                wake: Arc::new(Notify::new()),
            }),
        }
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
}
