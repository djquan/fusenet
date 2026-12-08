//! What the modes of the SABnzbd API that act on the engine's folders and on work in progress ask
//! of the dispatcher, beyond the deletes and edits of `remove.rs` and `edit.rs`. They are one
//! command, [`Surface`], so that the dispatcher's task and its handle name a mode in one place.
//!
//! An orphan is a work directory the engine has and no row has: no job, in any stage, archived or
//! not, holds its NZB. Whether a directory is one is asked here, in the one task that submits
//! jobs, so that no job can begin on a directory between the look and the discard. The engine
//! refuses a directory that a run holds, and the check of the rows is what keeps the server from
//! ever asking for one that a job owns.

use std::collections::HashSet;
use std::path::PathBuf;

use fusenet::{Engine, JobError, JobId};

use super::handle::{Command, Reply};
use super::remove::in_server_step;
use super::{Actor, DispatchError, Dispatcher, Files, Run, held_for};
use crate::domain::dispatch::{Failing, Gone};
use crate::domain::{FailKind, HoldKind, NzoId, Outcome, Phase, PhaseKind};
use crate::follow::Followed;
use crate::store::StoreError;

/// The NZB the engine keeps in the work directory of a job (`workdir.rs`), which is the bytes
/// the directory is named for.
const JOB_NZB: &str = "job.nzb";

/// How many work directories one command discards.
const DISCARD_CHUNK: usize = 25;

/// What a discard of work directories did, for each id it was asked for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Discarded {
    /// Directories that are gone.
    pub gone: Vec<JobId>,
    /// Ids that are no orphan: the engine has no directory for them, or a job has their NZB.
    /// Nothing of them was touched.
    pub kept: Vec<JobId>,
    /// Orphans the engine would not discard, because another process holds the journal or a file
    /// could not be deleted. Logged, and the others went on.
    pub refused: Vec<JobId>,
}

/// What a cancel of post-processing found of one job.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PostCancel {
    /// The engine was verifying, repairing or unpacking the job, and it stopped there: the job
    /// failed as cancelled, with its work directory kept for a retry.
    Cancelled,
    /// The job is not in post-processing: there is no such job, it is in the queue, it is
    /// finished, or it finished while the cancel was made.
    NotPostProcessing,
    /// The server is doing its step with the job's files, which a cancel does not stop.
    InServerStep,
}

pub(super) enum Surface {
    CleanFailed {
        ids: Vec<NzoId>,
        reply: Reply<u64>,
    },
    DiscardOrphans {
        ids: Vec<JobId>,
        reply: Reply<Discarded>,
    },
    OrphanNzb {
        id: JobId,
        reply: Reply<Option<PathBuf>>,
    },
    UnblockServers {
        reply: Reply<bool>,
    },
    CancelPost {
        ids: Vec<NzoId>,
        reply: Reply<Vec<(NzoId, PostCancel)>>,
    },
}

impl Dispatcher {
    /// Discards the work directory of each failed job among `ids`, archived or not, unless
    /// another job that is not finished has the same NZB, and leaves every row as it is. Says how
    /// many failed jobs it looked at.
    pub async fn clean_failed(&self, ids: Vec<NzoId>) -> Result<u64, DispatchError> {
        self.ask(|reply| Command::Surface(Surface::CleanFailed { ids, reply }))
            .await
    }

    /// Discards the work directories among `ids` that are orphans, and no other: not the one of a
    /// job in any stage, not one the engine runs, and not a name the engine has no directory for.
    /// A directory the engine refuses is said in [`Discarded::refused`] and the rest go on. With
    /// no engine nothing is an orphan.
    pub async fn discard_orphans(&self, ids: Vec<JobId>) -> Result<Discarded, DispatchError> {
        self.ask(|reply| Command::Surface(Surface::DiscardOrphans { ids, reply }))
            .await
    }

    /// [`discard_orphans`](Self::discard_orphans) for every orphan there is, a few directories to
    /// a command, so that discarding a great many is never one long hold of the dispatcher's
    /// task. What each chunk did is added up.
    pub async fn discard_all_orphans(&self) -> Result<Discarded, DispatchError> {
        let mut all = Discarded::default();
        for chunk in self.orphans().await?.chunks(DISCARD_CHUNK) {
            let done = self.discard_orphans(chunk.to_vec()).await?;
            all.gone.extend(done.gone);
            all.kept.extend(done.kept);
            all.refused.extend(done.refused);
        }
        Ok(all)
    }

    /// The path of the NZB inside the work directory `id`, if that directory is an orphan and
    /// holds one: what a job made of the orphan reads.
    pub async fn orphan_nzb(&self, id: JobId) -> Result<Option<PathBuf>, DispatchError> {
        self.ask(|reply| Command::Surface(Surface::OrphanNzb { id, reply }))
            .await
    }
}

impl Dispatcher {
    /// Asks the servers at once about the queue that is held because none of them logs in, and
    /// does not wait for the next probe, which comes later each time. Says whether a job was
    /// held for the servers: when none was, there is nothing to ask and nothing changes.
    pub async fn unblock_servers(&self) -> Result<bool, DispatchError> {
        self.ask(|reply| Command::Surface(Surface::UnblockServers { reply }))
            .await
    }
}

impl Dispatcher {
    /// Stops the post-processing of each job among `ids`: the engine verifying, repairing or
    /// unpacking it is stopped at its next checkpoint, and the job ends as failed, cancelled, with
    /// its work directory kept so that a retry resumes it. A job in the server's step, which
    /// moves files and cannot be stopped without losing them, is said so, and a job in no
    /// post-processing is said so too and left as it is. Each id is answered, in order.
    pub async fn cancel_post(
        &self,
        ids: Vec<NzoId>,
    ) -> Result<Vec<(NzoId, PostCancel)>, DispatchError> {
        self.ask(|reply| Command::Surface(Surface::CancelPost { ids, reply }))
            .await
    }
}

impl Actor {
    pub(super) async fn surface(&mut self, command: Surface) {
        match command {
            Surface::CleanFailed { ids, reply } => {
                let done = self.clean_failed(&ids).await;
                let _ = reply.send(done.map_err(DispatchError::from));
            }
            Surface::DiscardOrphans { ids, reply } => {
                let done = self.discard_orphans(ids).await;
                let _ = reply.send(done.map_err(DispatchError::from));
            }
            Surface::OrphanNzb { id, reply } => {
                let done = self.orphan_nzb(id).await;
                let _ = reply.send(done.map_err(DispatchError::from));
            }
            Surface::CancelPost { ids, reply } => {
                let done = self.cancel_posts(ids).await;
                self.tick().await;
                let _ = reply.send(done.map_err(DispatchError::from));
            }
            Surface::UnblockServers { reply } => {
                let done = self.unblock_servers().await;
                self.tick().await;
                let _ = reply.send(done.map_err(DispatchError::from));
            }
        }
    }

    async fn clean_failed(&mut self, ids: &[NzoId]) -> Result<u64, StoreError> {
        let mut looked_at = 0;
        for one in self.store.finished(ids).await? {
            if matches!(one.row.phase, Phase::Finished(Outcome::Failed { .. })) {
                self.clean(&one, Gone::History, Files::Delete).await;
                looked_at += 1;
            }
        }
        Ok(looked_at)
    }

    /// The ids among `ids` that are orphans: the engine has the directory, and no row has its NZB.
    async fn orphaned(&self, engine: &Engine, ids: &[JobId]) -> Result<HashSet<JobId>, StoreError> {
        let present: HashSet<JobId> = engine.leftovers().await.into_iter().collect();
        let asked: Vec<JobId> = ids
            .iter()
            .filter(|id| present.contains(id))
            .copied()
            .collect();
        let held = self.store.held_contents(asked.clone()).await?;
        Ok(asked.into_iter().filter(|id| !held.contains(id)).collect())
    }

    async fn discard_orphans(&mut self, ids: Vec<JobId>) -> Result<Discarded, StoreError> {
        let mut done = Discarded::default();
        let Some(engine) = self.slot.get() else {
            done.kept = ids;
            return Ok(done);
        };
        let orphans = self.orphaned(&engine, &ids).await?;
        for id in ids {
            if !orphans.contains(&id) {
                done.kept.push(id);
                continue;
            }
            match engine.discard(id).await {
                Ok(()) => {
                    tracing::info!(job = %id, "an orphaned work directory was discarded");
                    done.gone.push(id);
                }
                Err(error) => {
                    tracing::warn!(%error, job = %id, "an orphaned work directory was not discarded; it is kept");
                    done.refused.push(id);
                }
            }
        }
        Ok(done)
    }

    async fn orphan_nzb(&self, id: JobId) -> Result<Option<PathBuf>, StoreError> {
        let Some(engine) = self.slot.get() else {
            return Ok(None);
        };
        if !self.orphaned(&engine, &[id]).await?.contains(&id) {
            return Ok(None);
        }
        let path = engine.work_dir().join(id.to_string()).join(JOB_NZB);
        let held = tokio::fs::metadata(&path)
            .await
            .is_ok_and(|meta| meta.is_file());
        Ok(held.then_some(path))
    }
}

impl Actor {
    /// A queue held for the servers is probed at the next pass, and the delays of the probes that
    /// failed start from the first again.
    async fn unblock_servers(&mut self) -> Result<bool, StoreError> {
        let held = self
            .store
            .jobs_in(&[PhaseKind::Held])
            .await?
            .iter()
            .any(|row| held_for(row, HoldKind::Servers).is_some());
        if held {
            self.probe_now = true;
            self.failed_probes = 0;
        }
        Ok(held)
    }
}

impl Actor {
    async fn cancel_posts(
        &mut self,
        ids: Vec<NzoId>,
    ) -> Result<Vec<(NzoId, PostCancel)>, StoreError> {
        let mut said = Vec::with_capacity(ids.len());
        for id in ids {
            let found = self.cancel_post(&id).await?;
            said.push((id, found));
        }
        Ok(said)
    }

    /// The engine's own post-processing is what the live board calls verifying, repairing or
    /// extracting, the stages history lists a job in. The job is stopped as the dispatcher stops
    /// one that is suspended, which keeps its work directory, and the row is ended here: the
    /// engine's `cancel` would delete the directory, and a retry could not resume it. A job that
    /// ends another way meanwhile is handled as the dispatcher handles any job that ended.
    async fn cancel_post(&mut self, nzo: &NzoId) -> Result<PostCancel, StoreError> {
        let Some(row) = self.store.job(nzo).await? else {
            return Ok(PostCancel::NotPostProcessing);
        };
        if in_server_step(&row) {
            return Ok(PostCancel::InServerStep);
        }
        if !self.after_download(&row) {
            return Ok(PostCancel::NotPostProcessing);
        }
        let Some(Run::Following(mut run)) = self.take_run(nzo, true) else {
            return Ok(PostCancel::NotPostProcessing);
        };
        run.control.suspend().await;
        let joined = (&mut run.task).await;
        self.board.end(nzo);
        let Ok(Followed::Ended {
            error: JobError::Suspended { .. },
            bytes_done,
        }) = joined
        else {
            self.followed(run.nzo, joined).await?;
            return Ok(PostCancel::NotPostProcessing);
        };
        let Some(row) = self.store.job(nzo).await? else {
            return Ok(PostCancel::Cancelled);
        };
        self.record(&row, bytes_done).await?;
        let failing = Failing {
            kind: FailKind::Cancelled,
            message: "post-processing was cancelled".into(),
        };
        self.fail(&row, failing).await?;
        Ok(PostCancel::Cancelled)
    }
}
