//! The dispatcher: the one task that decides which job the engine runs, and the only caller of
//! `Engine::submit`. Handlers send it commands and wake it; it answers after the change is in the
//! store.
//!
//! ```text
//!   handlers ──Command──▶ ┌──────────────────────────────────────────────┐
//!   wake() ─────────────▶ │ Dispatcher task (one, owns what the engine runs) │──▶ Store
//!   engine slot ────────▶ │  evaluate: pure rule over the rows (domain)      │──▶ Engine
//!   timers ─────────────▶ │  Run: one follower, or a server step to finish   │──▶ Board
//!                         │  Probe: one question to the servers at a time    │
//!                         └──────────────▲───────────────────────┬───────┘
//!                                        │ Followed              │ spawn
//!                                  follower task (follow.rs) ◀───┘
//! ```
//!
//! Every pass reads the rows and the pause from the store, so it is safe to run as often as an
//! event asks, and a restart is the same pass: an active row that nothing in this process runs is
//! submitted again (the engine resumes from its journal) or, when it is in its server step,
//! finished from the input it stored.
//!
//! What a job's end or refusal means is [`domain::dispatch`](crate::domain::dispatch); holds,
//! probes and the release of holds are in `hold.rs`, deletes in `remove.rs`, and the start of a
//! run, the power-loss rule and the NZBs that went missing in `reconcile.rs`.

mod handle;
mod hold;
mod reconcile;
mod remove;
mod timing;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use fusenet::{Engine, JobControl, JobHandle, JobId};
use tokio::sync::{Notify, mpsc, watch};
use tokio::task::{JoinError, JoinHandle};
use tokio::time::Instant;

pub use crate::domain::dispatch::Files;
use handle::Command;
pub use handle::{CompleteDir, DispatchError, Dispatcher, Inputs};
pub use reconcile::{RunStart, begin_run, current_boot_id};
pub use timing::Timing;

use crate::domain::dispatch::{
    Cause, Ended, Failing, Next, Refused, Settled, Stopped, World, next, numbered_folder, on_ended,
    on_refused, pause_over, paused_in_place, settle,
};
use crate::domain::{
    FailKind, Failure, Hold, HoldKind, JobRow, NzoId, PauseState, Phase, PhaseKind, PostInput,
    PostStep, Progress, QueueState, Target, Timestamp,
};
use crate::follow::{Follow, Followed, follow};
use crate::live::Board;
use crate::post::{PostError, Step, engine_options};
use crate::settings::EngineSlot;
use crate::store::{Store, StoreError};

/// How long the dispatcher waits to try again after the store failed it.
const STORE_RETRY: Duration = Duration::from_secs(2);
/// The shortest nap between two timed looks, so a clock that is already due cannot spin.
const LEAST_NAP: Duration = Duration::from_millis(100);
/// How many times a pass is run again when a job moved under it, before it naps.
const AGAIN: u32 = 5;
/// How many times an occupied folder is picked again for one submit.
const MAX_REPICKS: u32 = 100;

/// A follower, or a server step that a restart finishes, for the active row.
enum Run {
    Following(Following),
    Finishing(Finishing),
}

struct Following {
    nzo: NzoId,
    content: JobId,
    control: JobControl,
    /// Whether the engine's job was last told to pause.
    paused: bool,
    /// Tells the follower to leave a job that finished as the engine made it.
    removing: Arc<AtomicBool>,
    task: JoinHandle<Followed>,
}

struct Finishing {
    nzo: NzoId,
    content: JobId,
    task: JoinHandle<Result<(), PostError>>,
}

impl Run {
    fn nzo(&self) -> &NzoId {
        match self {
            Self::Following(run) => &run.nzo,
            Self::Finishing(run) => &run.nzo,
        }
    }

    fn content(&self) -> JobId {
        match self {
            Self::Following(run) => run.content,
            Self::Finishing(run) => run.content,
        }
    }
}

enum Done {
    Followed(Result<Followed, JoinError>),
    Finished(Result<Result<(), PostError>, JoinError>),
}

async fn run_done(run: &mut Option<Run>) -> Done {
    match run {
        Some(Run::Following(run)) => Done::Followed((&mut run.task).await),
        Some(Run::Finishing(run)) => Done::Finished((&mut run.task).await),
        None => std::future::pending().await,
    }
}

/// One question to the servers, in flight.
struct Probe {
    why: Why,
    task: JoinHandle<Probed>,
}

enum Why {
    /// The queue is held for the servers: this job's article is asked for.
    Held(NzoId),
    /// A job ended `ServersFailed`: ask before deciding between a hold and another try.
    Judge {
        nzo: NzoId,
        stopped: Stopped,
        bytes_now: u64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Probed {
    /// A server delivered the article, or said it does not have it.
    Answered,
    /// No server did either.
    Silent,
    /// There was nothing to ask: the NZB has no article, or no server is configured.
    Unknown,
}

async fn probed(probe: &mut Option<Probe>) -> Result<Probed, JoinError> {
    match probe {
        Some(probe) => (&mut probe.task).await,
        None => std::future::pending().await,
    }
}

enum Event {
    Command(Command),
    Closed,
    Ran(Done),
    Probed(Result<Probed, JoinError>),
    Wake,
    Engine,
    Timer,
}

struct Actor {
    store: Store,
    slot: EngineSlot,
    engine_changes: watch::Receiver<Option<Engine>>,
    complete_dir: CompleteDir,
    timing: Timing,
    board: Board,
    wake: Arc<Notify>,
    commands: mpsc::Receiver<Command>,
    run: Option<Run>,
    probe: Option<Probe>,
    /// Probes of the held servers that found no answer since they were last released.
    failed_probes: usize,
    deadline: Option<Instant>,
    /// Whether some handle can still send a command.
    commands_open: bool,
    stopping: bool,
    /// The engine refused work because it shut down: nothing more is submitted.
    engine_shut: bool,
    power_loss_owed: bool,
    stopped: watch::Sender<bool>,
    broadcaster: JoinHandle<()>,
}

impl Actor {
    async fn run(mut self) {
        loop {
            let event = tokio::select! {
                command = self.commands.recv(), if self.commands_open => {
                    command.map_or(Event::Closed, Event::Command)
                }
                done = run_done(&mut self.run) => Event::Ran(done),
                answer = probed(&mut self.probe) => Event::Probed(answer),
                () = self.wake.notified() => Event::Wake,
                _ = self.engine_changes.changed() => Event::Engine,
                () = nap(self.deadline) => Event::Timer,
            };
            let handled = match event {
                Event::Command(command) => self.command(command).await,
                Event::Closed => {
                    self.commands_open = false;
                    self.stopping = true;
                    Ok(())
                }
                Event::Ran(done) => self.ran(done).await,
                Event::Probed(answer) => self.probed(answer).await,
                Event::Wake | Event::Engine | Event::Timer => Ok(()),
            };
            if let Err(error) = handled {
                self.store_failed(&error);
            }
            if self.stopping && self.run.is_none() {
                break;
            }
            self.tick().await;
        }
        if let Some(probe) = self.probe.take() {
            probe.task.abort();
        }
        self.broadcaster.abort();
        let _ = self.stopped.send(true);
    }

    fn store_failed(&mut self, error: &StoreError) {
        if matches!(error, StoreError::Closed) {
            self.stopping = true;
        } else if matches!(
            error,
            StoreError::JobMoved { .. } | StoreError::NoSuchJob(_)
        ) {
            tracing::debug!(%error, "a job moved while the dispatcher worked on it; the next pass reads it again");
        } else {
            tracing::warn!(%error, "the dispatcher could not read or write the queue; it tries again soon");
            self.deadline = Some(Instant::now() + STORE_RETRY);
        }
    }

    /// One look at the world and what it asks for. A job that moved while the pass worked on it
    /// is read again at once.
    async fn tick(&mut self) {
        if self.stopping {
            self.deadline = None;
            return;
        }
        for _ in 0..AGAIN {
            match self.evaluate().await {
                Ok(nap) => {
                    self.deadline = nap.map(|nap| Instant::now() + nap);
                    return;
                }
                Err(StoreError::JobMoved { .. } | StoreError::NoSuchJob(_)) => {}
                Err(error) => return self.store_failed(&error),
            }
        }
        self.deadline = Some(Instant::now() + LEAST_NAP);
    }

    fn engine(&self) -> Option<Engine> {
        self.slot.get().filter(|_| !self.engine_shut)
    }

    /// Reads the queue and does what the rule says, until it says to wait. Returns how long to
    /// wait for the next thing that is due.
    async fn evaluate(&mut self) -> Result<Option<Duration>, StoreError> {
        let engine = self.engine();
        if self.power_loss_owed
            && let Some(engine) = &engine
        {
            reconcile::power_loss(&self.store, engine).await?;
            self.power_loss_owed = false;
        }
        loop {
            let now = Timestamp::now();
            let pause = self.store.pause_state().await?;
            if pause_over(&pause, now) {
                self.store.resume_user().await?;
                continue;
            }
            let rows = self
                .store
                .jobs_in(&[PhaseKind::Waiting, PhaseKind::Held, PhaseKind::Active])
                .await?;
            self.board.holds(hold::held(&rows));
            if let Some(active) = rows.iter().find(|row| row.kind() == PhaseKind::Active) {
                self.keep(active, &pause, engine.as_ref()).await?;
                return Ok(self.nap_for(&rows, &pause, now));
            }
            if self.release_due(&rows, now, engine.as_ref()).await? {
                continue;
            }
            let owned: Vec<JobId> = self.run.iter().map(Run::content).collect();
            let world = World {
                rows: &rows,
                pause: &pause,
                engine: engine.is_some(),
                owned: &owned,
            };
            let id = match next(world) {
                Next::Submit(id) => id,
                Next::Wait(why) => {
                    tracing::trace!(?why, "nothing to submit");
                    return Ok(self.nap_for(&rows, &pause, now));
                }
            };
            let (Some(row), Some(engine)) = (rows.iter().find(|row| row.nzo_id == id), &engine)
            else {
                return Ok(None);
            };
            self.submit(row, engine).await?;
        }
    }

    /// The active row: keep its engine job paused as the pauses say, or give it a job if none
    /// runs it in this process.
    async fn keep(
        &mut self,
        row: &JobRow,
        pause: &PauseState,
        engine: Option<&Engine>,
    ) -> Result<(), StoreError> {
        if self.owns(&row.nzo_id) {
            if let Some(Run::Following(run)) = &mut self.run
                && run.nzo == row.nzo_id
            {
                let want = paused_in_place(row, pause);
                if want != run.paused {
                    if want {
                        run.control.pause().await;
                    } else {
                        run.control.resume().await;
                    }
                    run.paused = want;
                }
            }
            return Ok(());
        }
        let Some(engine) = engine else {
            return Ok(());
        };
        match &row.phase {
            Phase::Queued {
                state:
                    QueueState::Active {
                        post: Some(PostStep::Moving(input) | PostStep::Running(input)),
                    },
                ..
            } => {
                self.finish_moving(row, input.clone(), engine);
                Ok(())
            }
            _ => self.launch(row.clone(), engine).await,
        }
    }

    /// Whether something in this process runs, or is deciding about, the active row `nzo`.
    fn owns(&self, nzo: &NzoId) -> bool {
        self.run.as_ref().is_some_and(|run| run.nzo() == nzo)
            || matches!(
                &self.probe,
                Some(Probe { why: Why::Judge { nzo: judged, .. }, .. }) if judged == nzo
            )
    }

    /// Waiting to active, then the engine's job.
    async fn submit(&mut self, row: &JobRow, engine: &Engine) -> Result<(), StoreError> {
        match self.store.submit(&row.nzo_id, Timestamp::now()).await {
            Ok(()) => {}
            Err(StoreError::JobMoved { .. } | StoreError::NoSuchJob(_)) => return Ok(()),
            Err(error) => return Err(error),
        }
        crash_point!("after_first_submit_commit");
        match self.store.job(&row.nzo_id).await? {
            Some(row) => self.launch(row, engine).await,
            None => Ok(()),
        }
    }

    /// Gives an active row an engine job: the same bytes, the same folder, the same options, so
    /// the engine resumes what an earlier submit began. A refusal is answered by the table of
    /// HP1.
    async fn launch(&mut self, row: JobRow, engine: &Engine) -> Result<(), StoreError> {
        let Some(nzb) = row.nzb().cloned() else {
            return Ok(());
        };
        let bytes = match hold::read_nzb(&self.store, &nzb.content).await {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return self.fail(&row, reconcile::nzb_lost()).await;
            }
            Err(error) => {
                let stopped = Stopped {
                    cause: Cause::Busy,
                    strike: true,
                    warn: true,
                    failing: Failing {
                        kind: FailKind::Io,
                        message: format!("the NZB file cannot be read: {error}"),
                    },
                };
                return self.stop_row(&row, stopped, row.bytes_done).await;
            }
        };
        let mut target = nzb.target;
        for _ in 0..MAX_REPICKS {
            match engine
                .submit(bytes.clone(), engine_options(&row, &target))
                .await
            {
                Ok(handle) => {
                    return self.follow(row, target, nzb.content, handle, engine).await;
                }
                Err(error) => {
                    let begun = hold::work_dir_exists(engine, nzb.content).await;
                    match on_refused(&error, begun) {
                        Refused::Repick => target = self.repick(&row, &target).await?,
                        Refused::Leave => {
                            self.engine_shut = true;
                            return Ok(());
                        }
                        Refused::Stop(stopped) => {
                            return self.stop_row(&row, stopped, row.bytes_done).await;
                        }
                        Refused::Fail(failing) => return self.fail(&row, failing).await,
                    }
                }
            }
        }
        let failing = Failing {
            kind: FailKind::OutputExists,
            message: format!(
                "output folder occupied: {}",
                target.output_dir.join(&target.folder).display()
            ),
        };
        self.fail(&row, failing).await
    }

    /// Takes the next free folder number for a job the engine has done nothing for, and commits
    /// it before the job is submitted again (V21). The store may move the number on if another job
    /// has it.
    async fn repick(&self, row: &JobRow, taken: &Target) -> Result<Target, StoreError> {
        let mut number = 1;
        let folder = loop {
            let candidate = numbered_folder(&taken.folder, number);
            let path = taken.output_dir.join(&candidate);
            if !tokio::fs::try_exists(&path).await.unwrap_or(true) {
                break candidate;
            }
            number += 1;
        };
        let wanted = Target {
            output_dir: taken.output_dir.clone(),
            folder,
        };
        self.store.retarget(&row.nzo_id, wanted.clone()).await?;
        Ok(self
            .store
            .job(&row.nzo_id)
            .await?
            .and_then(|row| row.nzb().map(|nzb| nzb.target.clone()))
            .unwrap_or(wanted))
    }

    async fn follow(
        &mut self,
        row: JobRow,
        target: Target,
        content: JobId,
        handle: JobHandle,
        engine: &Engine,
    ) -> Result<(), StoreError> {
        if handle.name() != target.folder {
            debug_assert_eq!(
                handle.name(),
                target.folder,
                "the engine renamed the job's folder"
            );
            handle.cancel().await;
            let failing = Failing {
                kind: FailKind::Internal,
                message: format!(
                    "the engine named the job's folder {} and not {}",
                    handle.name(),
                    target.folder
                ),
            };
            return self.fail(&row, failing).await;
        }
        let removing = Arc::new(AtomicBool::new(false));
        let control = handle.controller();
        self.board.begin(&row.nzo_id, row.bytes_total);
        let nzo = row.nzo_id.clone();
        let task = tokio::spawn(follow(Follow {
            store: self.store.clone(),
            engine: engine.clone(),
            board: self.board.clone(),
            row,
            target,
            content,
            handle,
            removing: Arc::clone(&removing),
        }));
        self.run = Some(Run::Following(Following {
            nzo,
            content,
            control,
            paused: false,
            removing,
            task,
        }));
        Ok(())
    }

    /// A job the engine finished in an earlier run: its server step again, from what it stored.
    fn finish_moving(&mut self, row: &JobRow, input: PostInput, engine: &Engine) {
        let Some(nzb) = row.nzb().cloned() else {
            return;
        };
        let (store, engine, board, nzo) = (
            self.store.clone(),
            engine.clone(),
            self.board.clone(),
            row.nzo_id.clone(),
        );
        self.board.begin(&nzo, row.bytes_total);
        self.board.stage(&nzo, crate::domain::LiveStage::Moving);
        let task = {
            let nzo = nzo.clone();
            tokio::spawn(async move {
                Step {
                    store: &store,
                    engine: &engine,
                    board: &board,
                    nzo: &nzo,
                    content: nzb.content,
                    target: &nzb.target,
                }
                .resume(input)
                .await
            })
        };
        self.run = Some(Run::Finishing(Finishing {
            nzo,
            content: nzb.content,
            task,
        }));
    }

    /// What a follower or a server step came to.
    async fn ran(&mut self, done: Done) -> Result<(), StoreError> {
        let Some(run) = self.run.take() else {
            return Ok(());
        };
        self.board.end(run.nzo());
        match (run, done) {
            (Run::Following(run), Done::Followed(joined)) => self.followed(run, joined).await,
            (Run::Finishing(run), Done::Finished(joined)) => {
                self.finished_moving(&run.nzo, joined).await
            }
            _ => Ok(()),
        }
    }

    async fn followed(
        &mut self,
        run: Following,
        joined: Result<Followed, JoinError>,
    ) -> Result<(), StoreError> {
        let nzo = run.nzo;
        let followed = match joined {
            Ok(followed) => followed,
            Err(error) => {
                tracing::error!(%error, job = %nzo, "the follower of a job failed; the job is run again");
                return Ok(());
            }
        };
        match followed {
            Followed::Completed | Followed::RowGone | Followed::Finished => Ok(()),
            Followed::PostFailed(error) => {
                let Some(row) = self.store.job(&nzo).await? else {
                    return Ok(());
                };
                let failing = Failing {
                    kind: FailKind::Io,
                    message: format!("the finished files could not be put in place: {error}"),
                };
                self.fail_in(
                    &row,
                    failing,
                    row.nzb()
                        .map(|nzb| nzb.target.output_dir.join(&nzb.target.folder)),
                )
                .await
            }
            Followed::Ended { error, bytes_done } => {
                let Some(row) = self.store.job(&nzo).await? else {
                    return Ok(());
                };
                if !matches!(
                    row.phase,
                    Phase::Queued {
                        state: QueueState::Active { post: None },
                        ..
                    }
                ) {
                    return Ok(());
                }
                let left = row.bytes_total.saturating_sub(bytes_done);
                match on_ended(&error, left) {
                    Ended::Leave => {
                        self.engine_shut = true;
                        Ok(())
                    }
                    Ended::Stop(stopped) => self.stop_row(&row, stopped, bytes_done).await,
                    Ended::AskServers(stopped) => {
                        self.judge(&row, stopped, bytes_done);
                        Ok(())
                    }
                    Ended::Fail(failing) => {
                        self.record(&row, bytes_done).await?;
                        self.fail(&row, failing).await
                    }
                }
            }
        }
    }

    async fn finished_moving(
        &mut self,
        nzo: &NzoId,
        joined: Result<Result<(), PostError>, JoinError>,
    ) -> Result<(), StoreError> {
        let error = match joined {
            Ok(Ok(()) | Err(PostError::RowGone)) => return Ok(()),
            Ok(Err(error)) => error.to_string(),
            Err(error) => {
                tracing::error!(%error, job = %nzo, "a server step failed; it is run again");
                return Ok(());
            }
        };
        let Some(row) = self.store.job(nzo).await? else {
            return Ok(());
        };
        let failing = Failing {
            kind: FailKind::Io,
            message: format!("the finished files could not be put in place: {error}"),
        };
        let storage = row
            .nzb()
            .map(|nzb| nzb.target.output_dir.join(&nzb.target.folder));
        self.fail_in(&row, failing, storage).await
    }

    /// Keeps what a job fetched, with its strikes as they were.
    async fn record(&self, row: &JobRow, bytes_now: u64) -> Result<(), StoreError> {
        let progress = Progress {
            bytes_done: row.bytes_done.max(bytes_now),
            strikes: row.strikes,
        };
        self.store.record_progress(&row.nzo_id, progress).await
    }

    /// A stop with a cause outside the job: a hold, or the third strike's failure.
    async fn stop_row(
        &mut self,
        row: &JobRow,
        stopped: Stopped,
        bytes_now: u64,
    ) -> Result<(), StoreError> {
        let before = Progress {
            bytes_done: row.bytes_done,
            strikes: row.strikes,
        };
        match settle(&stopped, before, bytes_now) {
            Settled::Fail(progress) => {
                self.store.record_progress(&row.nzo_id, progress).await?;
                self.fail(row, stopped.failing).await
            }
            Settled::Keep(progress) => {
                let hold = stopped.cause.hold(
                    Timestamp::now(),
                    timing::secs_up(self.timing.probe_delay(0)),
                    timing::secs_up(self.timing.busy_retry),
                );
                self.store.hold(&row.nzo_id, hold, progress).await?;
                if stopped.cause == Cause::Servers {
                    self.failed_probes = 0;
                }
                if stopped.warn {
                    let (kind, text) = hold::warning(row, &stopped);
                    self.warn(kind, &text).await;
                }
                Ok(())
            }
        }
    }

    async fn fail(&self, row: &JobRow, failing: Failing) -> Result<(), StoreError> {
        let storage = match (self.slot.get(), row.nzb()) {
            (Some(engine), Some(nzb)) => {
                let dir = engine.work_dir().join(nzb.content.to_string());
                tokio::fs::try_exists(&dir)
                    .await
                    .unwrap_or(false)
                    .then_some(dir)
            }
            _ => None,
        };
        self.fail_in(row, failing, storage).await
    }

    async fn fail_in(
        &self,
        row: &JobRow,
        failing: Failing,
        storage: Option<PathBuf>,
    ) -> Result<(), StoreError> {
        let result = self
            .store
            .fail(
                &row.nzo_id,
                Failure {
                    kind: failing.kind,
                    message: failing.message,
                    storage,
                    finished: Timestamp::now(),
                    report: None,
                },
            )
            .await;
        match result {
            Err(StoreError::JobMoved { .. } | StoreError::NoSuchJob(_)) => Ok(()),
            other => other,
        }
    }

    async fn warn(&self, kind: &str, text: &str) {
        tracing::warn!("{text}");
        if let Err(error) = self.store.add_warning(Timestamp::now(), kind, text).await {
            tracing::warn!(%error, "could not write a warning row");
        }
    }

    /// Asks a server for one of the job's own articles before deciding what its `ServersFailed`
    /// end means. The row stays active meanwhile and nothing else runs.
    fn judge(&mut self, row: &JobRow, stopped: Stopped, bytes_now: u64) {
        let (Some(engine), Some(nzb)) = (self.slot.get(), row.nzb()) else {
            return;
        };
        let task = tokio::spawn(hold::ask_servers(engine, self.store.nzb_path(&nzb.content)));
        self.probe = Some(Probe {
            why: Why::Judge {
                nzo: row.nzo_id.clone(),
                stopped,
                bytes_now,
            },
            task,
        });
    }

    /// What a question to the servers came back with.
    async fn probed(&mut self, joined: Result<Probed, JoinError>) -> Result<(), StoreError> {
        let Some(probe) = self.probe.take() else {
            return Ok(());
        };
        let answer = joined.unwrap_or(Probed::Unknown);
        match probe.why {
            Why::Held(nzo) => match answer {
                Probed::Silent => {
                    self.failed_probes += 1;
                    self.reprobe(&nzo).await
                }
                Probed::Answered | Probed::Unknown => {
                    let released = self.store.release_holds(HoldKind::Servers).await?;
                    self.failed_probes = 0;
                    tracing::info!(
                        jobs = released.len(),
                        "a server answers again; the held jobs are queued"
                    );
                    Ok(())
                }
            },
            Why::Judge {
                nzo,
                stopped,
                bytes_now,
            } => {
                let Some(row) = self.store.job(&nzo).await? else {
                    return Ok(());
                };
                if !matches!(
                    row.phase,
                    Phase::Queued {
                        state: QueueState::Active { post: None },
                        ..
                    }
                ) {
                    return Ok(());
                }
                if answer == Probed::Silent {
                    return self.stop_row(&row, stopped, bytes_now).await;
                }
                let before = Progress {
                    bytes_done: row.bytes_done,
                    strikes: row.strikes,
                };
                match settle(&stopped, before, bytes_now) {
                    Settled::Keep(progress) => self.store.record_progress(&nzo, progress).await,
                    Settled::Fail(progress) => {
                        self.store.record_progress(&nzo, progress).await?;
                        self.fail(&row, stopped.failing).await
                    }
                }
            }
        }
    }

    async fn command(&mut self, command: Command) -> Result<(), StoreError> {
        match command {
            Command::PauseJob { id, paused, reply } => {
                let result = self.store.set_paused(&id, paused).await;
                self.tick().await;
                let _ = reply.send(result.map_err(DispatchError::from));
            }
            Command::PauseAll { until, reply } => {
                let result = self.store.pause_user(until).await;
                self.tick().await;
                let _ = reply.send(result.map_err(DispatchError::from));
            }
            Command::ResumeAll { reply } => {
                let result = self.store.resume_user().await;
                self.tick().await;
                let _ = reply.send(result.map_err(DispatchError::from));
            }
            Command::DeleteQueued { ids, files, reply } => {
                let result = self.delete_queued(ids, files).await;
                self.tick().await;
                let _ = reply.send(result.map_err(DispatchError::from));
            }
            Command::DeleteHistory {
                ids,
                how,
                files,
                reply,
            } => {
                let result = self.delete_history(ids, how, files).await;
                self.tick().await;
                let _ = reply.send(result.map_err(DispatchError::from));
            }
            Command::Orphans { reply } => {
                let result = match self.slot.get() {
                    Some(engine) => reconcile::orphans(&self.store, &engine).await,
                    None => Ok(Vec::new()),
                };
                let _ = reply.send(result.map_err(DispatchError::from));
            }
            Command::Stop { reply } => {
                self.stopping = true;
                if let Some(probe) = self.probe.take() {
                    probe.task.abort();
                }
                let _ = reply.send(());
            }
        }
        Ok(())
    }
}

/// Sleeps until `deadline`, or for ever when there is none.
async fn nap(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

/// Whether the hold is for this cause. Kept next to the rule that releases holds by cause.
fn held_for(row: &JobRow, cause: HoldKind) -> Option<&Hold> {
    match &row.phase {
        Phase::Queued {
            state: QueueState::Held(hold),
            ..
        } if hold.kind() == cause => Some(hold),
        _ => None,
    }
}
