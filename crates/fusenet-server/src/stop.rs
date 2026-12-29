//! How a request asks the process to stop, and how the process says it ended.
//!
//! ```text
//!   SIGTERM, SIGINT ─────────────────────────────────────────┐
//!                                                            ▼
//!   shutdown, restart, restore ───────── ask() ──► StopRequest ──► serve::run
//!                                                                    │ the stop of the plan's
//!                                                                    │ "Process model"
//!                                                                    ▼
//!                                                          Stopped ──► fusenet-cli
//! ```

use std::sync::{Arc, OnceLock};

use tokio::sync::Notify;

/// What the caller should do when the server stops.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stopped {
    /// A signal, or `shutdown`: the process ends with success.
    Shutdown,
    /// `restart` or `restart_repair`: the process ends with the code that tells a supervisor to
    /// start it again. With no supervisor this is the end.
    Restart,
    /// A confirmed backup. The caller drops the runtime before installing it and starting afresh.
    Restore(crate::backup::restore::Approval),
}

/// One stop, which anything that holds a clone may ask for and `serve::run` waits for. The first
/// ask decides how the server ends and starts the stop; a later one changes nothing.
#[derive(Debug, Clone, Default)]
pub struct StopRequest {
    inner: Arc<Inner>,
}

#[derive(Debug, Default)]
struct Inner {
    how: OnceLock<Stopped>,
    asked: Notify,
}

impl StopRequest {
    pub fn new() -> Self {
        Self::default()
    }

    /// Asks for the stop, and says whether this ask started it: `false` when one was asked for
    /// already, whichever way, and then that one's way stands.
    pub fn ask(&self, how: Stopped) -> bool {
        let first = self.inner.how.set(how).is_ok();
        if first {
            self.inner.asked.notify_waiters();
        }
        first
    }

    /// Waits until the stop is asked for, and says how. A wait that begins after the ask returns
    /// at once.
    pub async fn asked(&self) -> Stopped {
        loop {
            // Made before the look, so an ask between the two wakes it.
            let notified = self.inner.asked.notified();
            if let Some(how) = self.inner.how.get() {
                return *how;
            }
            notified.await;
        }
    }
}
