//! Deleting jobs: what stops the engine's job, then the row, then the disk, in that order (E-F22
//! of the plan), so a crash leaves a folder that nothing points at and never a row that points at
//! nothing.
//!
//! ```text
//!   active, following ─▶ removing = true ─▶ cancel() ─▶ await the follower
//!                          Cancelled ─▶ row ─▶ nothing (the engine deleted its work dir)
//!                          finished anyway ─▶ row ─▶ acknowledge, and the folder with del_files
//!                          already Completed ─▶ a row in history ─▶ as a history delete
//!   waiting, held ─▶ row ─▶ the work dir with del_files
//!   history row ─▶ row ─▶ the published folder with del_files, a failed one's work dir
//! ```

use std::path::{Path, PathBuf};

use fusenet::JobId;
use fusenet_config::HistoryRetention;

use super::{Actor, Run};
use crate::domain::dispatch::{Cleanup, Files, Gone, Shared, cleanup};
use crate::domain::{JobRow, LiveStage, NzoId, Outcome, Phase, PostStep, QueueState, Timestamp};
use crate::follow::Followed;
use crate::store::{Removal, Removed, StoreError};

/// What came of stopping the job that was running a row.
enum Down {
    /// The engine cancelled it and removed its work directory.
    Cancelled,
    /// Nothing ran it in this process, or the engine's job failed on its own: whatever work
    /// directory it has is still there.
    Idle,
    /// The engine finished it before it could stop, and the step did not run.
    Finished,
    /// The server step ran to its end, or failed: the row is in history.
    Done,
}

fn is_active(row: &JobRow) -> bool {
    matches!(
        row.phase,
        Phase::Queued {
            state: QueueState::Active { .. },
            ..
        }
    )
}

pub(super) fn in_server_step(row: &JobRow) -> bool {
    matches!(
        row.phase,
        Phase::Queued {
            state: QueueState::Active {
                post: Some(PostStep::Moving(_) | PostStep::Running { .. })
            },
            ..
        }
    )
}

impl Actor {
    /// Queue delete.
    pub(super) async fn delete_queued(
        &mut self,
        ids: Vec<NzoId>,
        files: Files,
    ) -> Result<Vec<Removed>, StoreError> {
        let mut gone = Vec::new();
        for id in ids {
            let Some(row) = self.store.job(&id).await? else {
                continue;
            };
            if row.is_finished() || in_server_step(&row) {
                continue;
            }
            gone.extend(self.remove_unfinished(&row, files).await?);
        }
        Ok(gone)
    }

    /// History delete.
    pub(super) async fn delete_history(
        &mut self,
        ids: Vec<NzoId>,
        how: Removal,
        files: Files,
    ) -> Result<Vec<Removed>, StoreError> {
        let mut gone = Vec::new();
        for id in ids {
            let Some(row) = self.store.job(&id).await? else {
                continue;
            };
            if row.is_finished() {
                gone.extend(self.remove_finished(&row, how, files).await?);
            } else if in_server_step(&row) || self.after_download(&row) {
                gone.extend(self.remove_unfinished(&row, files).await?);
            }
        }
        Ok(gone)
    }

    /// `mark_as_completed`: a failed row that history lists is archived with its leftovers
    /// discarded, and a folder its server step published to kept. A completed row would promise files in its folder that a failed one does not
    /// have, so it is the archive, as a history delete makes it, that takes the failure off the
    /// list.
    pub(super) async fn mark_completed(
        &mut self,
        ids: Vec<NzoId>,
    ) -> Result<Vec<Removed>, StoreError> {
        let mut gone = Vec::new();
        for id in ids {
            let Some(row) = self.store.job(&id).await? else {
                continue;
            };
            if matches!(row.phase, Phase::Finished(Outcome::Failed { .. })) && !row.archived {
                gone.extend(
                    self.remove_finished(&row, Removal::Archive, Files::Leftovers)
                        .await?,
                );
            }
        }
        Ok(gone)
    }

    /// Whether the engine is verifying, repairing or unpacking the row, which history lists.
    pub(super) fn after_download(&self, row: &JobRow) -> bool {
        is_active(row)
            && self.board.view().job(&row.nzo_id).is_some_and(|job| {
                matches!(
                    job.stage,
                    LiveStage::Waiting
                        | LiveStage::Verifying
                        | LiveStage::Repairing
                        | LiveStage::Extracting
                )
            })
    }

    async fn remove_unfinished(
        &mut self,
        row: &JobRow,
        files: Files,
    ) -> Result<Vec<Removed>, StoreError> {
        let down = if is_active(row) {
            self.take_down(&row.nzo_id).await?
        } else {
            Down::Idle
        };
        if matches!(down, Down::Done) {
            return match self.store.job(&row.nzo_id).await? {
                Some(done) => self.remove_finished(&done, Removal::Delete, files).await,
                None => Ok(Vec::new()),
            };
        }
        let gone = match down {
            Down::Cancelled => Gone::Cancelled,
            Down::Finished => Gone::Completed,
            Down::Idle | Down::Done => {
                if in_server_step(row) {
                    Gone::Completed
                } else {
                    Gone::Queued
                }
            }
        };
        let removed = self
            .store
            .delete_queued(std::slice::from_ref(&row.nzo_id))
            .await?;
        crash_point!("mid_delete");
        for one in &removed {
            self.clean(one, gone, files).await;
        }
        Ok(removed)
    }

    async fn remove_finished(
        &mut self,
        row: &JobRow,
        how: Removal,
        files: Files,
    ) -> Result<Vec<Removed>, StoreError> {
        let removed = self
            .store
            .delete_history(std::slice::from_ref(&row.nzo_id), how)
            .await?;
        crash_point!("mid_delete");
        for one in &removed {
            self.clean(one, Gone::History, files).await;
        }
        Ok(removed)
    }

    /// Stops whatever runs the active row in this process and waits for it to end.
    async fn take_down(&mut self, nzo: &NzoId) -> Result<Down, StoreError> {
        if self.questions.forget(nzo) {
            self.ask_next();
            return Ok(Down::Idle);
        }
        let Some(run) = self.take_run(nzo, false) else {
            return Ok(Down::Idle);
        };
        self.board.end(nzo);
        match run {
            Run::Following(mut run) => {
                run.removing
                    .store(true, std::sync::atomic::Ordering::SeqCst);
                run.control.cancel().await;
                match (&mut run.task).await {
                    Ok(Followed::Ended {
                        error: fusenet::JobError::Cancelled,
                        ..
                    }) => Ok(Down::Cancelled),
                    Ok(Followed::Finished) => Ok(Down::Finished),
                    Ok(Followed::Completed | Followed::RowGone) => Ok(Down::Done),
                    Ok(Followed::PostFailed(error)) => {
                        tracing::warn!(%error, job = %nzo, "a job being deleted failed in its server step");
                        Ok(Down::Idle)
                    }
                    Ok(Followed::Ended { .. }) | Err(_) => Ok(Down::Idle),
                }
            }
            Run::Finishing(run) => match run.task.await {
                Ok(Ok(()) | Err(crate::post::PostError::RowGone)) => Ok(Down::Done),
                _ => Ok(Down::Idle),
            },
        }
    }

    /// Prunes history to `history_retention` when it is due: when a job has just ended (`force`),
    /// when the setting is not the one history was last pruned to, and once in
    /// [`Timing::retention_every`](super::Timing::retention_every). What each job let go of left
    /// on the disk is cleaned as a history delete cleans it, except that a completed job's folder
    /// is kept: it is the user's, whatever history says.
    pub(super) async fn retain_history(&mut self, force: bool) -> Result<(), StoreError> {
        let retention = (self.rules)().history_retention;
        let due = force
            || self.retained.is_none_or(|(seen, at)| {
                seen != retention || at.elapsed() >= self.timing.retention_every
            });
        if !due {
            return Ok(());
        }
        self.retained = Some((retention, tokio::time::Instant::now()));
        if retention == HistoryRetention::All {
            return Ok(());
        }
        let gone = self
            .store
            .retain_history(retention, Timestamp::now())
            .await?;
        if !gone.is_empty() {
            tracing::info!(jobs = gone.len(), "history keeps fewer jobs than it had");
        }
        for one in &gone {
            self.clean(one, Gone::History, Files::Leftovers).await;
        }
        Ok(())
    }

    /// Does what removing the job leaves to do on the disk. A failure is logged and goes no
    /// further: the row is gone, and a folder nothing points at is the safe way to be wrong.
    pub(super) async fn clean(&self, removed: &Removed, gone: Gone, files: Files) {
        tracing::info!(
            job = %removed.row.nzo_id,
            name = %removed.row.name,
            from = %match gone {
                Gone::History => "history",
                _ => "the queue",
            },
            files = %match files {
                Files::Keep => "kept",
                Files::Delete => "deleted",
                Files::Leftovers => "leftovers deleted",
            },
            "job deleted"
        );
        let rules = (self.rules)();
        let roots: Vec<&Path> = std::iter::once(rules.complete_dir.as_path())
            .chain(rules.category_dirs.iter().map(PathBuf::as_path))
            .collect();
        let shared = Shared {
            target: removed.target_shared,
            content: removed.content_shared,
        };
        let Cleanup {
            acknowledge,
            discard,
            folder,
        } = cleanup(&removed.row, gone, shared, files, &roots);
        let engine = self.slot.get();
        if let (Some(content), Some(engine)) = (acknowledge, &engine)
            && let Err(error) = engine.acknowledge(content).await
        {
            tracing::warn!(%error, "the engine's record of a deleted job could not be dropped");
        }
        if let (Some(content), Some(engine)) = (discard, &engine) {
            discard_dir(engine, content).await;
        }
        if let Some(folder) = folder {
            let shown = folder.clone();
            let removed =
                tokio::task::spawn_blocking(move || std::fs::remove_dir_all(folder)).await;
            match removed {
                Ok(Ok(())) => {}
                Ok(Err(error)) if error.kind() == std::io::ErrorKind::NotFound => {}
                Ok(Err(error)) => {
                    tracing::warn!(%error, folder = %shown.display(), "a deleted job's folder could not be removed");
                }
                Err(error) => tracing::warn!(%error, "removing a folder failed"),
            }
        }
    }
}

async fn discard_dir(engine: &fusenet::Engine, content: JobId) {
    if let Err(error) = engine.discard(content).await {
        tracing::warn!(%error, "a deleted job's work directory could not be removed");
    }
}
