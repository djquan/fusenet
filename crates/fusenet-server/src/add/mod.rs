//! Adding a job: an `addfile` upload or an `addurl` link becomes a row in the queue.
//!
//! ```text
//!   addfile  upload ──► Intake (gunzip under the cap, parse) ──► name, category, folder
//!                          │                                        │
//!                          └──► Store::stage ──► Store::add_job ◄───┘  (writer numbers the folder)
//!
//!   addurl   link ──► Store::add_grab ──► Grabber task: Outbound::get ──► Intake ──► Store::fetched
//!                         │                    │ refused address, bad NZB, 4xx: Store::fail at once
//!                         │                    └ a failed try: Store::fetch_again, then wait
//!                         └──► the id goes back before the fetch begins
//! ```
//!
//! [`Adder`] is what the SABnzbd API's add modes call, and [`Grabber`] is the fetcher an `addurl`
//! job runs on. Both tell the dispatcher through a [`Wake`] when a job can run, which the server
//! sets once the dispatcher exists. [`name`], [`choice`] and [`intake`] are pure, or only read a
//! file, and each rule of the plan in them is held by a test of that function.

mod adder;
pub mod choice;
mod grab;
pub mod intake;
pub mod local;
pub mod name;

use std::sync::{Arc, OnceLock};

use tokio::sync::Semaphore;

pub use crate::domain::Credential;
pub use adder::{AddError, Adder, LocalError};
pub use choice::{Chosen, Wanted};
pub use grab::{Grabber, RetryPolicy};
pub use intake::{Facts, Intake, IntakeError, NZB_CAP};

/// How many NZBs are parsed at once (HP16): each holds up to the cap in memory.
const PARSES: usize = 2;

/// What the add path calls when a job can now run. The server sets it once, when the dispatcher
/// exists; until then a call does nothing. Clones share the one callback.
#[derive(Clone, Default)]
pub struct Wake(Arc<OnceLock<Arc<dyn Fn() + Send + Sync>>>);

impl Wake {
    /// A `Wake` that does nothing until [`set`](Self::set).
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets what a wake calls. The first call counts: a second is ignored and says so.
    pub fn set(&self, callback: Arc<dyn Fn() + Send + Sync>) -> bool {
        self.0.set(callback).is_ok()
    }

    /// Tells the dispatcher the queue changed.
    pub fn wake(&self) {
        if let Some(callback) = self.0.get() {
            callback();
        }
    }
}

impl std::fmt::Debug for Wake {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Wake")
            .field("set", &self.0.get().is_some())
            .finish()
    }
}

/// The parses in flight, which are limited to two so that two NZBs at the cap are all the memory
/// the add path ever holds of them. Whoever reads a stored NZB takes a place here too.
#[derive(Clone, Debug)]
pub struct Parses(Arc<Semaphore>);

impl Default for Parses {
    fn default() -> Self {
        Self(Arc::new(Semaphore::new(PARSES)))
    }
}

impl Parses {
    /// Runs `work` on a blocking thread once one of the two places is free.
    pub async fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Option<T> {
        let place = Arc::clone(&self.0).acquire_owned().await.ok()?;
        let done = tokio::task::spawn_blocking(work).await.ok();
        drop(place);
        done
    }
}
