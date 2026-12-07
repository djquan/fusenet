//! Points where a test can hold a job until it lets go, so it can act on the job in a state
//! that would otherwise last milliseconds.
//!
//! The holds exist with the `fuzzing` feature only, through [`crate::fuzzing`]. Without it,
//! [`at`] does nothing.

/// Where a job can be held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Point {
    /// As post-processing starts to verify.
    Verifying,
    /// As post-processing starts to repair.
    Repairing,
    /// As post-processing starts to unpack.
    Extracting,
    /// Once the first file is in the output directory.
    Publishing,
}

#[cfg(feature = "fuzzing")]
pub use armed::Hold;
#[cfg(feature = "fuzzing")]
pub(crate) use armed::at;

#[cfg(not(feature = "fuzzing"))]
pub(crate) fn at(_work: &std::path::Path, _point: Point, _stop: &dyn Fn() -> bool) {}

#[cfg(feature = "fuzzing")]
mod armed {
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
    use std::time::Duration;

    use super::Point;

    static HOLDS: Mutex<Vec<Arc<Shared>>> = Mutex::new(Vec::new());

    fn holds() -> MutexGuard<'static, Vec<Arc<Shared>>> {
        HOLDS.lock().unwrap_or_else(PoisonError::into_inner)
    }

    struct Shared {
        dir: PathBuf,
        point: Point,
        state: Mutex<State>,
        changed: Condvar,
    }

    #[derive(Default)]
    struct State {
        reached: bool,
        released: bool,
    }

    impl Shared {
        fn lock(&self) -> MutexGuard<'_, State> {
            self.state.lock().unwrap_or_else(PoisonError::into_inner)
        }
    }

    /// Waits while a hold of a job under `work` is at `point`, until the test lets go or `stop`
    /// says the job is stopping. Nothing wakes the wait when `stop` turns true, so it polls.
    pub(crate) fn at(work: &Path, point: Point, stop: &dyn Fn() -> bool) {
        let found: Vec<Arc<Shared>> = holds()
            .iter()
            .filter(|shared| shared.point == point && work.starts_with(&shared.dir))
            .cloned()
            .collect();
        for shared in found {
            let mut state = shared.lock();
            state.reached = true;
            while !state.released && !stop() {
                state = shared
                    .changed
                    .wait_timeout(state, Duration::from_millis(5))
                    .unwrap_or_else(PoisonError::into_inner)
                    .0;
            }
        }
    }

    /// Holds every job whose work directory is under a directory at a [`Point`], from when it is
    /// made until it is dropped. A job told to stop while held goes on at once, so a stop that
    /// waits for the job to get past the point hangs.
    pub struct Hold(Arc<Shared>);

    impl Hold {
        /// Holds the jobs under `dir`, the engine's work directory or a job's, at `point`.
        pub fn new(dir: impl Into<PathBuf>, point: Point) -> Self {
            let shared = Arc::new(Shared {
                dir: dir.into(),
                point,
                state: Mutex::new(State::default()),
                changed: Condvar::new(),
            });
            holds().push(Arc::clone(&shared));
            Self(shared)
        }

        /// Whether a job has come to the point.
        pub fn reached(&self) -> bool {
            self.0.lock().reached
        }
    }

    impl Drop for Hold {
        fn drop(&mut self) {
            holds().retain(|shared| !Arc::ptr_eq(shared, &self.0));
            self.0.lock().released = true;
            self.0.changed.notify_all();
        }
    }
}
