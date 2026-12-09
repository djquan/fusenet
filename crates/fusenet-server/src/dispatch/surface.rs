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

use fusenet::{Engine, JobError, JobId, ServerId};

use super::handle::{Command, Reply};
use super::owed::Then;
use super::remove::in_server_step;
use super::{Actor, DispatchError, Dispatcher, Done, Files, RefusedLogins, Run, held_for};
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
    LoginWorks {
        name: String,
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
    /// does not wait for the next probe, which comes later each time. A server that refused the
    /// login is asked again too. Says whether a job was held for the servers: when none was,
    /// there is nothing to ask and nothing changes.
    pub async fn unblock_servers(&self) -> Result<bool, DispatchError> {
        self.ask(|reply| Command::Surface(Surface::UnblockServers { reply }))
            .await
    }

    /// A Test of the news server called `name`, as it is stored, logged in: the probes of a queue
    /// held for the servers ask it again although it refused the login, and the queue is asked at
    /// once. Says whether a job was held for the servers.
    pub async fn login_works(&self, name: String) -> Result<bool, DispatchError> {
        self.ask(|reply| Command::Surface(Surface::LoginWorks { name, reply }))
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
                let said = ids
                    .iter()
                    .map(|id| (id.clone(), PostCancel::NotPostProcessing))
                    .collect();
                let owed = self.cancels.open(reply, said);
                let done = self.cancel_posts(ids, owed).await;
                self.tick().await;
                self.cancels.close(owed, done);
            }
            Surface::UnblockServers { reply } => {
                self.refused = RefusedLogins::default();
                let done = self.unblock_servers().await;
                self.tick().await;
                let _ = reply.send(done.map_err(DispatchError::from));
            }
            Surface::LoginWorks { name, reply } => {
                let at = (self.rules)()
                    .servers
                    .iter()
                    .position(|label| label.name == name);
                if let Some(server) = at.and_then(|at| u32::try_from(at).ok()) {
                    self.refused.forgive(ServerId::new(server));
                }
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
    async fn cancel_posts(&mut self, ids: Vec<NzoId>, owed: u64) -> Result<(), StoreError> {
        for (at, id) in ids.iter().enumerate() {
            if let Some(found) = self.cancel_post(id, owed, at).await? {
                self.cancel_said(owed, at, found);
            }
        }
        Ok(())
    }

    fn cancel_said(&mut self, owed: u64, at: usize, found: PostCancel) {
        if let Some(said) = self
            .cancels
            .answer_mut(owed)
            .and_then(|answer| answer.get_mut(at))
        {
            said.1 = found;
        }
    }

    /// The run that the `at`th id of the cancel `owed` waited for has ended, and `found` is what
    /// the cancel did.
    pub(super) fn cancel_answered(&mut self, owed: u64, at: usize, found: PostCancel) {
        self.cancel_said(owed, at, found);
        self.cancels.ended(owed);
    }

    /// The engine's own post-processing is what the live board calls verifying, repairing or
    /// extracting, the stages history lists a job in. The job is stopped as the dispatcher stops
    /// one that is suspended, which keeps its work directory, and the row is ended when its run
    /// ends, in [`cancelled_at_end`](Self::cancelled_at_end): the engine's `cancel` would delete
    /// the directory, and a retry could not resume it. Says what it found, or `None` when the
    /// answer, the `at`th of `owed`, waits for the run.
    async fn cancel_post(
        &mut self,
        nzo: &NzoId,
        owed: u64,
        at: usize,
    ) -> Result<Option<PostCancel>, StoreError> {
        let Some(row) = self.store.job(nzo).await? else {
            return Ok(Some(PostCancel::NotPostProcessing));
        };
        if in_server_step(&row) {
            return Ok(Some(PostCancel::InServerStep));
        }
        if !self.after_download(&row) {
            return Ok(Some(PostCancel::NotPostProcessing));
        }
        let Some(Run::Following(run)) = self
            .runs
            .iter_mut()
            .find(|run| run.nzo() == nzo && matches!(run, Run::Following(_)))
        else {
            return Ok(Some(PostCancel::NotPostProcessing));
        };
        if !run.thens.is_empty() {
            return Ok(Some(PostCancel::NotPostProcessing));
        }
        run.control.suspend().await;
        run.thens.push(Then::CancelPost { owed, at });
        self.cancels.wait(owed);
        Ok(None)
    }

    /// The end of a run that `cancel_pp` stopped and nothing else waits on. A job that ended
    /// another way meanwhile is handled as the dispatcher handles any job that ended.
    pub(super) async fn cancelled_at_end(&mut self, nzo: &NzoId, done: Done, owed: u64, at: usize) {
        let said = match done {
            Done::Followed(joined) => self.post_cancelled(nzo, joined).await,
            Done::Finished(_) => Ok(PostCancel::NotPostProcessing),
        };
        match said {
            Ok(found) => self.cancel_answered(owed, at, found),
            Err(error) => {
                self.store_failed(&error);
                self.cancels.fail(owed, error);
            }
        }
    }

    async fn post_cancelled(
        &mut self,
        nzo: &NzoId,
        joined: Result<Followed, tokio::task::JoinError>,
    ) -> Result<PostCancel, StoreError> {
        let Ok(Followed::Ended {
            error: JobError::Suspended { .. },
            bytes_done,
        }) = joined
        else {
            self.followed(nzo.clone(), joined).await?;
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

/// What `cancel_pp` did to a run that ended as `done` when a delete takes the run's end:
/// it stopped the job if the engine suspended it.
pub(super) fn said_of(done: &Done) -> PostCancel {
    if matches!(
        done,
        Done::Followed(Ok(Followed::Ended {
            error: JobError::Suspended { .. },
            ..
        }))
    ) {
        PostCancel::Cancelled
    } else {
        PostCancel::NotPostProcessing
    }
}
