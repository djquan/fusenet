//! The handle handlers use, and the commands it sends to the dispatcher task.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use fusenet::JobId;
use fusenet_config::{FileMode, HistoryRetention};
use tokio::sync::{Notify, mpsc, oneshot, watch};

use super::surface::Surface;
use super::{Actor, Files, JobChange, Timing, reconcile};
use crate::domain::{NzoId, PauseState, Timestamp};
use crate::live::Board;
use crate::server_status::ServerStatus;
use crate::settings::EngineSlot;
use crate::store::{EditedJobs, MetaKey, Removal, Removed, Store, StoreError};

/// How long [`Dispatcher::stop`] waits for the dispatcher's task to take the stop, as the stop of
/// `fusenet serve` waits for the engine and the followers no longer than their own deadlines.
const STOP_DEADLINE: Duration = Duration::from_secs(2);

/// The settings the dispatcher reads each time it needs one, because the file can change while
/// the server runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadRules {
    /// Output rules to use when submitting a job.
    pub output_policy: fusenet::OutputPolicy,
    /// `[downloads] complete_dir`: a folder is deleted only from inside it or from inside one of
    /// `category_dirs`.
    pub complete_dir: PathBuf,
    /// The folder of each `[[category]]`, below `complete_dir` or a full path, which only a
    /// session or the file can say. A job added to a category is published there, so its folder
    /// is the server's to delete as one in `complete_dir` is; the category's folder itself, and
    /// any that holds it, never is.
    pub category_dirs: Vec<PathBuf>,
    /// `[downloads] permissions`, for the folder of a finished job and everything in it.
    pub permissions: Option<FileMode>,
    /// `[downloads] download_free` in bytes: the disk watchdog pauses downloading below it, and
    /// a disk hold is released only when its disk has the room the job needs on top of it.
    pub download_free: Option<u64>,
    /// `[downloads] history_retention`: how long finished jobs stay in history.
    pub history_retention: HistoryRetention,
    /// `[downloads] scripts_dir`, resolved, and `script_timeout`: where a job's script is looked
    /// for when its step begins, and how long it may run.
    pub scripts: ScriptRules,
}

impl DownloadRules {
    /// The folders that hold finished jobs: `complete_dir` and the one of each category.
    pub(super) fn finished_dirs(&self) -> Vec<PathBuf> {
        let categories = self.category_dirs.iter();
        std::iter::once(&self.complete_dir)
            .chain(categories)
            .cloned()
            .collect()
    }
}

/// Where scripts are and how long one may run, as the settings say when a job's step begins.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScriptRules {
    /// `[downloads] scripts_dir`: `None` when the file names none, and then no script runs.
    pub dir: Option<PathBuf>,
    /// `[downloads] script_timeout`.
    pub timeout: Duration,
}

/// A way to read [`DownloadRules`].
pub type Rules = Arc<dyn Fn() -> DownloadRules + Send + Sync>;

/// What the dispatcher is built on.
pub struct Inputs {
    /// The queue.
    pub store: Store,
    /// The engine, once the settings hold an enabled server.
    pub engine: EngineSlot,
    /// The settings of `[downloads]` that it acts on.
    pub rules: Rules,
    /// The clocks of holds and probes.
    pub timing: Timing,
    /// What each news server's health is: which servers a job and a probe may log in to, and
    /// where the followers and the probes write what they find.
    pub status: ServerStatus,
}

/// Why a command did not run.
#[derive(Debug, thiserror::Error)]
pub enum DispatchError {
    /// The store refused. A job that moved or is gone is [`StoreError::JobMoved`] or
    /// [`StoreError::NoSuchJob`].
    #[error(transparent)]
    Store(#[from] StoreError),
    /// The dispatcher has stopped, or the process is stopping.
    #[error("the dispatcher has stopped")]
    Stopped,
}

pub(super) type Reply<T> = oneshot::Sender<Result<T, DispatchError>>;

pub(super) enum Command {
    PauseJob {
        id: NzoId,
        paused: bool,
        reply: Reply<()>,
    },
    PauseSelected {
        ids: Vec<NzoId>,
        paused: bool,
        reply: Reply<EditedJobs>,
    },
    PauseAll {
        until: Option<Timestamp>,
        reply: Reply<PauseState>,
    },
    ResumeAll {
        reply: Reply<PauseState>,
    },
    ChangeJob {
        id: NzoId,
        change: JobChange,
        work_dir: PathBuf,
        reply: Reply<()>,
    },
    DeleteQueued {
        ids: Vec<NzoId>,
        files: Files,
        reply: Reply<Vec<Removed>>,
    },
    DeleteHistory {
        ids: Vec<NzoId>,
        how: Removal,
        files: Files,
        reply: Reply<Vec<Removed>>,
    },
    MarkCompleted {
        ids: Vec<NzoId>,
        reply: Reply<Vec<Removed>>,
    },
    Orphans {
        reply: Reply<Vec<JobId>>,
    },
    Surface(Surface),
    Stop {
        reply: oneshot::Sender<()>,
    },
}

struct Shared {
    commands: mpsc::Sender<Command>,
    wake: Arc<Notify>,
    board: Board,
    status: ServerStatus,
    stopped: watch::Receiver<bool>,
}

/// The handle handlers use. Cloning shares the one dispatcher.
#[derive(Clone)]
pub struct Dispatcher {
    shared: Arc<Shared>,
}

impl Dispatcher {
    /// Starts the dispatcher. Before it returns, the power-loss rule runs if the last start owes
    /// it and an engine exists, and queued jobs whose NZB file is gone are failed. Then one task
    /// runs: it resumes the active job, finishes a job that was in its server step, and dispatches
    /// the queue as the engine allows. Grabbing rows are not its to touch.
    pub async fn start(inputs: Inputs) -> Result<Self, StoreError> {
        let Inputs {
            store,
            engine: slot,
            rules,
            timing,
            status,
        } = inputs;
        let mut power_loss_owed = store.meta(MetaKey::PowerLoss).await?.is_some();
        if let Some(engine) = slot.get() {
            if power_loss_owed {
                reconcile::power_loss(&store, &engine).await?;
                power_loss_owed = false;
            }
            for orphan in reconcile::orphans(&store, &engine).await? {
                tracing::warn!(job = %orphan, "a work directory belongs to no job; it is kept");
            }
        }
        reconcile::lose_nzbs(&store).await?;
        let board = Board::new();
        let wake = Arc::new(Notify::new());
        let (commands, inbox) = mpsc::channel(64);
        let (stopped_tx, stopped) = watch::channel(false);
        let broadcaster = tokio::spawn(board.clone().broadcast_every(timing.broadcast));
        let actor = Actor {
            store,
            engine_changes: slot.subscribe(),
            servers_changes: slot.subscribe_servers(),
            returned: status.returned(),
            slot,
            rules,
            timing,
            board: board.clone(),
            status: status.clone(),
            wake: Arc::clone(&wake),
            commands: inbox,
            runs: Vec::new(),
            questions: super::Questions::default(),
            failed_probes: 0,
            probe_now: false,
            ask_refused: false,
            servers_changed: false,
            deadline: None,
            woken: None,
            commands_open: true,
            stopping: false,
            engine_shut: false,
            power_loss_owed,
            disks_looked_at: None,
            queue_read: None,
            retained: None,
            partials: super::Partials::default(),
            removals: super::Owing::new(|taken: Vec<Vec<Removed>>| {
                taken.into_iter().flatten().collect()
            }),
            cancels: super::Owing::new(|said| said),
            stopped: stopped_tx,
            broadcaster,
        };
        tokio::spawn(actor.run());
        wake.notify_one();
        Ok(Self {
            shared: Arc::new(Shared {
                commands,
                wake,
                board,
                status,
                stopped,
            }),
        })
    }

    /// Tells the dispatcher something changed that may make a job dispatchable: an add, a fetched
    /// NZB, a priority or a position. It looks again, once however many times this was called.
    pub fn wake(&self) {
        self.shared.wake.notify_one();
    }

    /// The live snapshot: what the engine is doing now, and the holds.
    pub fn board(&self) -> &Board {
        &self.shared.board
    }

    /// What each news server's health is: the last probe of it, what the engine said of it while
    /// it ran a job, and whether it refused the login.
    pub fn server_status(&self) -> &ServerStatus {
        &self.shared.status
    }

    pub(super) async fn ask<T>(
        &self,
        command: impl FnOnce(Reply<T>) -> Command,
    ) -> Result<T, DispatchError> {
        let (reply, answer) = oneshot::channel();
        self.shared
            .commands
            .send(command(reply))
            .await
            .map_err(|_| DispatchError::Stopped)?;
        answer.await.map_err(|_| DispatchError::Stopped)?
    }

    /// Pauses one job. The active job in its first download pass is suspended: its row is waiting
    /// and paused before this answers, the engine's slot is free, and the next job runs. Past its
    /// first pass (verifying, repairing, extracting, a recovery fetch, publishing) the job is not
    /// stopped, because that would throw away the stage's work: the pause is only committed, and
    /// the job finishes and reaches history.
    pub async fn pause_job(&self, id: &NzoId) -> Result<(), DispatchError> {
        self.ask(|reply| Command::PauseJob {
            id: id.clone(),
            paused: true,
            reply,
        })
        .await
    }

    /// Resumes one job. A suspended job is waiting again and runs when it is the head; one that
    /// kept the slot just loses the flag.
    pub async fn resume_job(&self, id: &NzoId) -> Result<(), DispatchError> {
        self.ask(|reply| Command::PauseJob {
            id: id.clone(),
            paused: false,
            reply,
        })
        .await
    }

    /// Pause or resume a selection, skipping jobs that have left the queue.
    pub(crate) async fn pause_selected(
        &self,
        ids: Vec<NzoId>,
        paused: bool,
    ) -> Result<EditedJobs, DispatchError> {
        self.ask(|reply| Command::PauseSelected { ids, paused, reply })
            .await
    }

    /// Pauses the whole queue, for good or until `until`, and says the new state.
    pub async fn pause_all(&self, until: Option<Timestamp>) -> Result<PauseState, DispatchError> {
        self.ask(|reply| Command::PauseAll { until, reply }).await
    }

    /// Resumes the whole queue, and says the new state.
    pub async fn resume_all(&self) -> Result<PauseState, DispatchError> {
        self.ask(|reply| Command::ResumeAll { reply }).await
    }

    /// Renames a queued job or puts it in another category, which is a change of its folder as
    /// well while the engine has no work directory in `work_dir` for its content, and of its name
    /// or its category alone after that. The dispatcher decides it, because it is the one task
    /// that starts a job, so a job cannot begin between the look and the change. A job that is not
    /// in the queue is [`StoreError::JobMoved`] or [`StoreError::NoSuchJob`].
    pub async fn change_job(
        &self,
        id: &NzoId,
        change: JobChange,
        work_dir: PathBuf,
    ) -> Result<(), DispatchError> {
        self.ask(|reply| Command::ChangeJob {
            id: id.clone(),
            change,
            work_dir,
            reply,
        })
        .await
    }

    /// Queue delete: removes jobs that are not finished, the active one included (the engine is
    /// asked to cancel it, and the row goes once it has ended). With [`Files::Delete`] the engine's
    /// work directory goes too, and the folder of a job that finished anyway. A job that is
    /// already in history, or in its server step, is left to
    /// [`delete_history`](Self::delete_history).
    pub async fn delete_queued(
        &self,
        ids: Vec<NzoId>,
        files: Files,
    ) -> Result<Vec<Removed>, DispatchError> {
        self.ask(|reply| Command::DeleteQueued { ids, files, reply })
            .await
    }

    /// History delete: deletes or archives finished jobs, and with [`Files::Delete`] removes the
    /// folder a job published to, completed or failed in its server step (when it is inside
    /// `complete_dir` and no other row names it), and the engine discards the work directory of
    /// a failed one (unless another job has the same NZB). A job still in
    /// its server step is waited for first; one the engine is verifying, repairing or unpacking is
    /// cancelled.
    pub async fn delete_history(
        &self,
        ids: Vec<NzoId>,
        how: Removal,
        files: Files,
    ) -> Result<Vec<Removed>, DispatchError> {
        self.ask(|reply| Command::DeleteHistory {
            ids,
            how,
            files,
            reply,
        })
        .await
    }

    /// `mark_as_completed`: each failed job that history lists leaves the list as an archived
    /// row, and its work directory is discarded as a history delete with files discards it (not
    /// while another job has the same NZB). A folder its server step published to stays. A job that is not failed, or has left the list
    /// already, is not touched. Gives back the rows it archived.
    pub async fn mark_completed(&self, ids: Vec<NzoId>) -> Result<Vec<Removed>, DispatchError> {
        self.ask(|reply| Command::MarkCompleted { ids, reply })
            .await
    }

    /// The engine's work directories that no job has: kept, never deleted by the server, for
    /// `/native/v1/orphans`.
    pub async fn orphans(&self) -> Result<Vec<JobId>, DispatchError> {
        self.ask(|reply| Command::Orphans { reply }).await
    }

    /// Stops dispatching: nothing more is submitted, held or released. What the engine runs goes
    /// on until it ends, and a job that ends `Interrupted` stays `active` for the next start. Call
    /// it before `Engine::shutdown`, and [`stopped`](Self::stopped) after. A task that has not
    /// taken the stop within two seconds is left to take it when it can, and this returns.
    pub async fn stop(&self) {
        let stop = async {
            let (reply, answer) = oneshot::channel();
            if self
                .shared
                .commands
                .send(Command::Stop { reply })
                .await
                .is_ok()
            {
                let _ = answer.await;
            }
        };
        if tokio::time::timeout(STOP_DEADLINE, stop).await.is_err() {
            tracing::warn!("the dispatcher did not take the stop in time");
        }
    }

    /// Resolves when the dispatcher has stopped and every follower and server step it started has
    /// ended.
    pub async fn stopped(&self) {
        let mut stopped = self.shared.stopped.clone();
        let _ = stopped.wait_for(|stopped| *stopped).await;
    }
}
