//! The partial files of failed jobs go a week after the job failed, and the row stays.
//!
//! ```text
//!   once in Timing::retention_every, with an engine:
//!     Engine::leftovers ─▶ Store::old_partials ─▶ due
//!   one of `due` at a time:
//!     Engine::last_written ─▶ a journal of this week keeps them till a later look
//!     Store::lose_partials ─▶ Engine::discard in a task of its own ─▶ gone
//!       │ something keeps them                                      └▶ refused ─▶ Store::keep_partials
//!       └▶ the next                                                      the next look tries again
//! ```
//!
//! A look costs one read of the work directory and, for each job directory in it, one read of the
//! store by its NZB, however long history is. The rows are changed before the files go, in the
//! write that finds nothing keeps them, so a retry or an add that commits before it keeps them, and
//! one that commits after it is a job that starts at nothing. This task alone submits jobs, and
//! submits none for an NZB whose files are going, so that job finds all of them or none. A discard
//! runs beside the rest of the dispatcher's work, because a month of failures is minutes of
//! deletes on a slow disk.

use std::collections::HashSet;
use std::io;
use std::time::UNIX_EPOCH;

use fusenet::{DiscardError, Engine, JobId};
use tokio::task::{JoinError, JoinHandle};
use tokio::time::Instant;

use super::{Actor, hold};
use crate::domain::dispatch::PARTIALS_KEPT_SECS;
use crate::domain::{NzoId, Timestamp};
use crate::store::StoreError;

/// What the engine said of a discard.
pub(super) type Discard = Result<Result<(), DiscardError>, JoinError>;

#[derive(Default)]
pub(super) struct Partials {
    looked: Option<Instant>,
    /// What the last look found, less what was dealt with since.
    due: Vec<JobId>,
    going: Option<Going>,
    /// The files the engine would not discard, which are said once.
    refused: HashSet<JobId>,
    /// The work directory could not be read at the last look, which is said once.
    away: bool,
}

/// The files being discarded, and the rows that named them.
struct Going {
    content: JobId,
    rows: Vec<NzoId>,
    task: JoinHandle<Result<(), DiscardError>>,
}

impl Partials {
    /// The NZB whose files are being discarded, which is not to be submitted meanwhile.
    pub(super) fn going(&self) -> Option<JobId> {
        self.going.as_ref().map(|going| going.content)
    }

    /// The end of the discard in flight. Never, when there is none.
    pub(super) async fn gone(&mut self) -> Discard {
        match &mut self.going {
            Some(going) => (&mut going.task).await,
            None => std::future::pending().await,
        }
    }
}

/// Whether no run has written to the files of `content` after `before`. Another program that shares
/// the work directory may have, for an NZB that failed here long ago. Files whose journal does not
/// say are kept.
async fn untouched_since(engine: &Engine, content: JobId, before: Timestamp) -> bool {
    match engine.last_written(content).await {
        Ok(written) => {
            let written = written.duration_since(UNIX_EPOCH).unwrap_or_default();
            i64::try_from(written.as_secs()).is_ok_and(|written| written <= before.secs())
        }
        Err(error) => {
            tracing::debug!(%error, job = %content, "the age of a failed job's partial files cannot be read; they are kept");
            false
        }
    }
}

impl Actor {
    /// Looks for old partial files when a look is due, and begins to discard the next ones.
    pub(super) async fn let_partials_go(&mut self, engine: &Engine) -> Result<(), StoreError> {
        if self.partials.going.is_some() {
            return Ok(());
        }
        let before =
            Timestamp::from_secs(Timestamp::now().secs().saturating_sub(PARTIALS_KEPT_SECS));
        let every = self.timing.retention_every;
        if self.partials.due.is_empty()
            && self.partials.looked.is_none_or(|at| at.elapsed() >= every)
        {
            self.partials.looked = Some(Instant::now());
            let there = self.job_dirs(engine).await;
            self.partials
                .refused
                .retain(|content| there.contains(content));
            if !there.is_empty() {
                self.partials.due = self.store.old_partials(there, before).await?;
            }
        }
        while let Some(content) = self.partials.due.pop() {
            if !untouched_since(engine, content, before).await {
                continue;
            }
            let dir = engine.work_dir().join(content.to_string());
            let Some(rows) = self.store.lose_partials(content, dir, before).await? else {
                continue;
            };
            let engine = engine.clone();
            self.partials.going = Some(Going {
                content,
                rows,
                task: tokio::spawn(async move { engine.discard(content).await }),
            });
            break;
        }
        Ok(())
    }

    /// The engine's job directories that it runs no job in. A work directory that is not there
    /// has none.
    async fn job_dirs(&mut self, engine: &Engine) -> Vec<JobId> {
        let read = tokio::fs::read_dir(engine.work_dir()).await;
        let error = read
            .err()
            .filter(|error| error.kind() != io::ErrorKind::NotFound);
        let was_away = std::mem::replace(&mut self.partials.away, error.is_some());
        match error {
            None => engine.leftovers().await,
            Some(error) => {
                let dir = engine.work_dir().display();
                if was_away {
                    tracing::debug!(%error, %dir, "the work directory cannot be read");
                } else {
                    tracing::warn!(%error, %dir, "the work directory cannot be read");
                }
                Vec::new()
            }
        }
    }

    /// The discard in flight ended. Files the engine would not discard are their rows' again.
    pub(super) async fn partials_gone(&mut self, done: Discard) -> Result<(), StoreError> {
        let Some(Going { content, rows, .. }) = self.partials.going.take() else {
            return Ok(());
        };
        let error = match done {
            Ok(Ok(())) => {
                self.partials.refused.remove(&content);
                tracing::info!(job = %content, "the partial files of a job that failed over a week ago were deleted");
                return Ok(());
            }
            Ok(Err(error)) => error.to_string(),
            Err(error) => error.to_string(),
        };
        if self.partials.refused.insert(content) {
            tracing::warn!(%error, job = %content, "partial files of a failed job could not be deleted; they are tried again");
        } else {
            tracing::debug!(%error, job = %content, "partial files of a failed job could not be deleted again");
        }
        let Some(engine) = self.slot.get() else {
            return Ok(());
        };
        if rows.is_empty() || !hold::work_dir_exists(engine.work_dir(), content).await {
            return Ok(());
        }
        let dir = engine.work_dir().join(content.to_string());
        self.store.keep_partials(rows, dir).await
    }
}
