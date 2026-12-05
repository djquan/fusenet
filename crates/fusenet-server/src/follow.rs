//! The follower: one task for each job the engine runs. It owns the job's `wait()`, reads its
//! events and samples its progress into the live snapshot, writes down what a restart or a user
//! would want to know of the servers, and, when the engine finished, does the server step
//! ([`post`](crate::post)). What an error means for the queue is the dispatcher's to say, so the
//! follower hands it back.
//!
//! ```text
//!   JobHandle ──events()──▶ ┌────────────────────────────┐
//!             ──progress()─▶│ follower: select, wait()   │──▶ Board (stage, bytes, speed)
//!             ──wait()─────▶└─────────────┬──────────────┘──▶ warning rows (a server in trouble)
//!                                         ▼
//!                  Ok ─▶ post::Step ─▶ Completed        Err ─▶ Followed::Ended ─▶ dispatcher
//! ```

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use fusenet::{Engine, JobError, JobEvent, JobHandle, JobState, JobWarning, ServerId};

use crate::dispatch::Rules;
use crate::domain::{JobRow, Target, Timestamp};
use crate::live::Board;
use crate::post::{PostError, Step};
use crate::store::Store;

/// Everything a follower needs.
pub(crate) struct Follow {
    pub store: Store,
    pub engine: Engine,
    pub board: Board,
    /// The row as it was when the job was submitted.
    pub row: JobRow,
    pub target: Target,
    pub content: fusenet::JobId,
    pub handle: JobHandle,
    /// Set by the dispatcher before it cancels the job to delete it: a job that finished anyway is
    /// then left as the engine made it, for the dispatcher to remove.
    pub removing: Arc<AtomicBool>,
    /// The settings the server step reads when it runs.
    pub rules: Rules,
}

/// How the job ended, as far as the follower can tell.
#[derive(Debug)]
pub(crate) enum Followed {
    /// The engine finished, the server step ran, and the row is `Completed`.
    Completed,
    /// The engine finished while the job was being removed, so the step did not run. The
    /// dispatcher removes what the engine made.
    Finished,
    /// The engine ended the job with an error, after fetching `bytes_done` bytes.
    Ended { error: JobError, bytes_done: u64 },
    /// The engine finished but the server step failed.
    PostFailed(PostError),
    /// The row was deleted or moved by someone else while the job ran.
    RowGone,
}

/// What the events say that is worth a line in the stage log or a warning on the System page.
#[derive(Default)]
struct Notes {
    lines: Vec<String>,
    told: HashSet<(ServerId, &'static str)>,
    journal: bool,
}

impl Notes {
    /// The warning an event is worth, if it is the first of its kind for its server in this run.
    fn see(&mut self, event: &JobEvent) -> Option<(&'static str, String)> {
        let (server, what, text) = match event {
            JobEvent::ServerUnavailable { server, reason } => (
                *server,
                "unavailable",
                format!("server {} cannot be used: {reason}", server.get() + 1),
            ),
            JobEvent::Warning(JobWarning::ServerPenalised { server, duration }) => (
                *server,
                "penalised",
                format!(
                    "server {} is left alone for {} seconds after failing every request",
                    server.get() + 1,
                    duration.as_secs()
                ),
            ),
            JobEvent::Warning(JobWarning::JournalFailed { reason }) => {
                if std::mem::replace(&mut self.journal, true) {
                    return None;
                }
                return Some((
                    "journal",
                    format!("the resume journal could not be written: {reason}"),
                ));
            }
            _ => return None,
        };
        if !self.told.insert((server, what)) {
            return None;
        }
        self.lines.push(text.clone());
        Some(("server", text))
    }
}

/// Follows the job to its end.
pub(crate) async fn follow(job: Follow) -> Followed {
    let Follow {
        store,
        engine,
        board,
        row,
        target,
        content,
        handle,
        removing,
        rules,
    } = job;
    let nzo = row.nzo_id.clone();
    let mut events = handle.events();
    let mut progress = handle.progress();
    let (mut listening, mut sampling, mut verified) = (true, true, false);
    let mut notes = Notes::default();
    let wait = handle.wait();
    tokio::pin!(wait);
    let result = loop {
        tokio::select! {
            result = &mut wait => break result,
            event = events.recv(), if listening => match event {
                Some(event) => {
                    if let Some((kind, text)) = notes.see(&event)
                        && let Err(error) = store.add_warning(Timestamp::now(), kind, &text).await
                    {
                        tracing::warn!(%error, "could not write a warning row");
                    }
                }
                None => listening = false,
            },
            changed = progress.changed(), if sampling => match changed {
                Ok(()) => {
                    let latest = progress.borrow_and_update().clone();
                    verified |= latest.state == JobState::Verifying;
                    board.progress(&nzo, &latest, verified);
                }
                Err(_) => sampling = false,
            },
        }
    };
    let bytes_done = progress.borrow().bytes_done;
    let report = match result {
        Ok(report) => report,
        Err(error) => return Followed::Ended { error, bytes_done },
    };
    crash_point!("after_wait_ok");
    if removing.load(Ordering::SeqCst) {
        return Followed::Finished;
    }
    let step = Step {
        store: &store,
        engine: &engine,
        board: &board,
        nzo: &nzo,
        content,
        target: &target,
        permissions: rules().permissions,
    };
    match step.finish(&row.source, &report, &notes.lines).await {
        Ok(()) => Followed::Completed,
        Err(PostError::RowGone) => Followed::RowGone,
        Err(error) => Followed::PostFailed(error),
    }
}
