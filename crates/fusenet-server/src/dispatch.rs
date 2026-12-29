//! The dispatcher: the one task that decides which job the engine runs, and the only caller of
//! `Engine::submit`. Handlers send it commands and wake it; it answers after the change is in the
//! store.
//!
//! ```text
//!   handlers ──Command──▶ ┌──────────────────────────────────────────────┐
//!   wake() ─────────────▶ │ Dispatcher task (one, owns what the engine runs) │──▶ Store
//!   engine slot ────────▶ │  evaluate: pure rule over the rows (domain)      │──▶ Engine
//!   timers ─────────────▶ │  Runs: followers, server steps to finish         │──▶ Board
//!                         │  Probe: one question to the servers at a time    │
//!                         └──────────────▲───────────────────────┬───────┘
//!                                        │ Followed              │ spawn
//!                                  follower task (follow.rs) ◀───┘
//! ```
//!
//! Every pass reads the rows and the pause from the store, so it is safe to run as often as an
//! event asks, and a restart is the same pass: an active row that nothing in this process runs is
//! submitted again (the engine resumes from its journal) or, when it is in its server step,
//! finished from the input it stored. The same pass suspends the job that downloads when the rule
//! says so (its user paused it, a higher priority or a `Force` job under the pause waits): the
//! row is committed as waiting first, then the engine's job is stopped and the slot is free for
//! the next head.
//!
//! Several rows can be active at once (M13): one downloads, and the others are past their
//! download, post-processing in the engine or in their server step. The dispatcher follows each
//! and submits the next head as soon as no row downloads. A restart that finds several active
//! rows gives each an engine job, the one with the least left to fetch first: the engine hands
//! out its download slot in the order jobs are submitted, so a job with only its recovery volumes
//! left does not wait for another job's whole download.
//!
//! What a job's end or refusal means is [`domain::dispatch`](crate::domain::dispatch); holds,
//! probes and the release of holds are in `hold.rs`, deletes in `remove.rs`, the answers that wait
//! for a run to end in `owed.rs`, and the start of a run, the power-loss rule and the NZBs that
//! went missing in `reconcile.rs`. The partial files of old failures go in `partials.rs`.

mod bulk;
mod edit;
mod handle;
mod hold;
mod owed;
mod partials;
mod reconcile;
mod remove;
mod surface;
#[cfg(test)]
mod tests;
mod timing;

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use fusenet::{Engine, JobControl, JobHandle, JobId, ServerConfig, ServerFailure};
use fusenet_config::HistoryRetention;
use tokio::sync::{Notify, mpsc, watch};
use tokio::task::{JoinError, JoinHandle};
use tokio::time::Instant;

pub use crate::domain::dispatch::Files;
pub use bulk::{HistoryBulk, Which, delete_history as delete_history_bulk};
pub use edit::JobChange;
use handle::Command;
pub use handle::{DispatchError, Dispatcher, DownloadRules, Inputs, Rules, ScriptRules};
pub use reconcile::{RunStart, begin_run, current_boot_id};
pub use surface::{Discarded, PostCancel};
pub use timing::Timing;

use crate::domain::dispatch::{
    Cause, Ended, Failing, Next, Refused, Running, Settled, Stopped, Suspend, Wait, World,
    downloading, next, on_ended, on_refused, pause_over, paused_in_place, refused_logins, settle,
};
use crate::domain::{
    FailKind, Failure, Hold, HoldKind, JobRow, NzoId, PauseState, Phase, PhaseKind, PostInput,
    PostStep, Progress, QueueState, Report, ScriptName, ScriptOutput, StageEntry, Storage, Target,
    Timestamp,
};
use crate::follow::{Attempt, Follow, Followed, follow};
use crate::live::Board;
use crate::post::{PostError, Step, engine_options};
use crate::server_status::{NewsServer, ServerStatus};
use crate::settings::EngineSlot;
use crate::store::{Removed, Store, StoreError};
use owed::{Owing, Then};
use partials::Partials;

/// How long the dispatcher waits to try again after the store failed it.
const STORE_RETRY: Duration = Duration::from_secs(2);
/// The shortest nap between two timed looks, so a clock that is already due cannot spin.
const LEAST_NAP: Duration = Duration::from_millis(100);
/// How many times a pass is run again when a job moved under it, before it naps.
const AGAIN: u32 = 5;
/// How many times an occupied folder is picked again for one submit.
const MAX_REPICKS: u32 = 100;
/// The least time between two passes that wakes make. A pass reads the whole queue, so a burst of
/// adds that each woke a pass read it once per add; a wake within this of the last pass that a
/// wake or a timer made is answered by one pass when it is over. Commands, the engine and the timers still make
/// a pass at once.
const LOOKS_APART: Duration = Duration::from_millis(250);

/// A follower, or a server step that a restart finishes, for an active row.
enum Run {
    Following(Following),
    Finishing(Finishing),
}

struct Following {
    nzo: NzoId,
    content: JobId,
    control: JobControl,
    /// What the engine says of the job, which the rule reads for its first pass and its speed.
    progress: watch::Receiver<fusenet::Progress>,
    /// When this process submitted the job to the engine.
    started: Instant,
    /// Whether the engine's job was last told to pause.
    paused: bool,
    /// Tells the follower to leave a job that finished as the engine made it.
    removing: Arc<AtomicBool>,
    task: JoinHandle<Followed>,
    /// What commands wait for this run to end to finish, in the order they came.
    thens: Vec<Then>,
}

struct Finishing {
    nzo: NzoId,
    content: JobId,
    task: JoinHandle<Result<(), PostError>>,
    /// What commands wait for this run to end to finish, in the order they came.
    thens: Vec<Then>,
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

    fn thens_mut(&mut self) -> &mut Vec<Then> {
        match self {
            Self::Following(run) => &mut run.thens,
            Self::Finishing(run) => &mut run.thens,
        }
    }
}

/// What `cancel_pp` said of each id it was asked for.
type Said = Vec<(NzoId, PostCancel)>;

enum Done {
    Followed(Result<Followed, JoinError>),
    Finished(Result<Result<(), PostError>, JoinError>),
}

/// Where a job that failed in its server step has its files: the folder the step publishes to.
fn published(row: &JobRow) -> Option<Storage> {
    row.nzb()
        .map(|nzb| Storage::Published(nzb.target.output_dir.join(&nzb.target.folder)))
}

/// The first of `runs` to end, with its place in the list. Never, when there are none.
async fn run_done(runs: &mut [Run]) -> (usize, Done) {
    std::future::poll_fn(|cx| {
        for (at, run) in runs.iter_mut().enumerate() {
            let done = match run {
                Run::Following(run) => std::pin::Pin::new(&mut run.task)
                    .poll(cx)
                    .map(Done::Followed),
                Run::Finishing(run) => std::pin::Pin::new(&mut run.task)
                    .poll(cx)
                    .map(Done::Finished),
            };
            if let std::task::Poll::Ready(done) = done {
                return std::task::Poll::Ready((at, done));
            }
        }
        std::task::Poll::Pending
    })
    .await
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
    Judge(Judging),
}

/// A job whose `ServersFailed` end waits for the servers' answer.
struct Judging {
    nzo: NzoId,
    /// The job's NZB, whose first article of its largest file is asked for.
    content: JobId,
    stopped: Stopped,
    attempt: Attempt,
}

/// The questions to the servers: one in flight at a time, and the jobs whose `ServersFailed` ends
/// wait for it, in the order they ended. A judgement never replaces the question in flight, whose
/// answer would be lost, and with it, for a judgement, the only thing deciding about its job.
#[derive(Default)]
struct Questions {
    asking: Option<Probe>,
    waiting: VecDeque<Judging>,
}

impl Questions {
    /// Whether no question is in flight.
    fn idle(&self) -> bool {
        self.asking.is_none()
    }

    /// Takes a job to judge: returned when it can be asked now, kept to wait its turn otherwise.
    fn judge(&mut self, judging: Judging) -> Option<Judging> {
        if self.idle() && self.waiting.is_empty() {
            return Some(judging);
        }
        self.waiting.push_back(judging);
        None
    }

    /// The next job to judge, once no question is in flight.
    fn next(&mut self) -> Option<Judging> {
        if self.idle() {
            self.waiting.pop_front()
        } else {
            None
        }
    }

    /// Whether `nzo`'s end is being judged, or waits to be.
    fn judging(&self, nzo: &NzoId) -> bool {
        matches!(&self.asking, Some(Probe { why: Why::Judge(judging), .. }) if &judging.nzo == nzo)
            || self.waiting.iter().any(|judging| &judging.nzo == nzo)
    }

    /// Drops `nzo`'s judgement, in flight or waiting. Says whether there was one.
    fn forget(&mut self, nzo: &NzoId) -> bool {
        let waited = self.waiting.len();
        self.waiting.retain(|judging| &judging.nzo != nzo);
        let asked = self
            .asking
            .take_if(|probe| matches!(&probe.why, Why::Judge(judging) if &judging.nzo == nzo));
        if let Some(probe) = &asked {
            probe.task.abort();
        }
        asked.is_some() || self.waiting.len() < waited
    }

    /// Drops every question.
    fn clear(&mut self) {
        if let Some(probe) = self.asking.take() {
            probe.task.abort();
        }
        self.waiting.clear();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Probed {
    /// A server delivered the article, or said it does not have it.
    Answered,
    /// No server did either, or none was left to ask because every one refused the login.
    Silent,
    /// There was nothing to ask: the NZB has no article, or one no server can be asked for.
    Unknown,
}

impl Probed {
    /// What the outcome of each server asked says. None is nothing asked: the article id is one
    /// no server can be asked for.
    fn of<'a>(outcomes: impl IntoIterator<Item = &'a Result<bool, ServerFailure>>) -> Self {
        let mut asked = false;
        for outcome in outcomes {
            if outcome.is_ok() {
                return Self::Answered;
            }
            asked = true;
        }
        if asked { Self::Silent } else { Self::Unknown }
    }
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
    Ran(usize, Done),
    Probed(Result<Probed, JoinError>),
    /// The engine discarded the partial files of an old failure, or would not.
    PartialsGone(partials::Discard),
    Wake,
    Engine,
    Servers,
    /// A server's refused login ended: a Test logged in, or a save changed its login.
    Returned,
    Timer,
}

struct Actor {
    store: Store,
    slot: EngineSlot,
    engine_changes: watch::Receiver<Option<Engine>>,
    /// Changes when the settings give the engine other servers.
    servers_changes: watch::Receiver<u64>,
    /// Changes when a server's refused login ends.
    returned: watch::Receiver<u64>,
    rules: Rules,
    timing: Timing,
    board: Board,
    /// What each news server's health is, which the followers write from the engine's events and
    /// the probes from what they meet, and which says the servers a probe may log in to.
    status: ServerStatus,
    wake: Arc<Notify>,
    commands: mpsc::Receiver<Command>,
    /// What runs each active row in this process.
    runs: Vec<Run>,
    questions: Questions,
    /// Probes of the held servers that found no answer since they were last released.
    failed_probes: usize,
    /// The settings have other servers since the held ones were last asked, or a refused login
    /// ended, so they are asked at once.
    probe_now: bool,
    /// `unblock_server` asked: the next probe of the held queue asks the servers that refused
    /// the login too.
    ask_refused: bool,
    /// The settings have other servers since the job that downloads was submitted, so it is
    /// submitted again with them.
    servers_changed: bool,
    deadline: Option<Instant>,
    /// When a wake last made a pass, or a timer after it.
    woken: Option<Instant>,
    /// Whether some handle can still send a command.
    commands_open: bool,
    stopping: bool,
    /// The engine refused work because it shut down: nothing more is submitted.
    engine_shut: bool,
    power_loss_owed: bool,
    /// When the disk watchdog last read the free space.
    disks_looked_at: Option<Instant>,
    /// The queue as `Store::job_changes` counted it when it was read: a pass that finds the count
    /// unchanged has the rows already, which is every pass but the first after a commit.
    queue_read: Option<(u64, Arc<Vec<JobRow>>)>,
    /// The `history_retention` history was last pruned to, and when.
    retained: Option<(HistoryRetention, Instant)>,
    partials: Partials,
    /// The answers of deletes that wait for runs to end: what each id took.
    removals: Owing<Vec<Vec<Removed>>, Vec<Removed>>,
    /// The answers of `cancel_pp` that wait for runs to end.
    cancels: Owing<Said, Said>,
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
                (at, done) = run_done(&mut self.runs) => Event::Ran(at, done),
                answer = probed(&mut self.questions.asking) => Event::Probed(answer),
                done = self.partials.gone() => Event::PartialsGone(done),
                () = self.wake.notified() => Event::Wake,
                _ = self.engine_changes.changed() => Event::Engine,
                _ = self.servers_changes.changed() => Event::Servers,
                _ = self.returned.changed() => Event::Returned,
                () = nap(self.deadline) => Event::Timer,
            };
            if matches!(event, Event::Wake) {
                let now = Instant::now();
                if let Some(due) = self.woken.map(|woken| woken + LOOKS_APART)
                    && now < due
                {
                    self.deadline = Some(self.deadline.map_or(due, |deadline| deadline.min(due)));
                    continue;
                }
                self.woken = Some(now);
            } else if matches!(event, Event::Timer) {
                // It may be the look a wake waits for, so the next one waits from here.
                self.woken = self.woken.map(|_| Instant::now());
            }
            let handled = match event {
                Event::Command(command) => self.command(command).await,
                Event::Closed => {
                    self.commands_open = false;
                    self.stopping = true;
                    Ok(())
                }
                Event::Ran(at, done) => self.ran(at, done).await,
                Event::Probed(answer) => self.probed(answer).await,
                Event::PartialsGone(done) => self.partials_gone(done).await,
                Event::Servers => {
                    self.servers_replaced();
                    Ok(())
                }
                Event::Returned => {
                    self.probe_now = true;
                    self.failed_probes = 0;
                    Ok(())
                }
                Event::Wake | Event::Engine | Event::Timer => Ok(()),
            };
            if let Err(error) = handled {
                self.store_failed(&error);
            }
            if self.stopping && self.runs.is_empty() {
                break;
            }
            self.tick().await;
        }
        self.questions.clear();
        self.broadcaster.abort();
        let _ = self.stopped.send(true);
    }

    /// The settings have other servers: a probe in flight asked the old ones, so it is dropped, the
    /// held queue is probed again at once, and the job that downloads is submitted again.
    fn servers_replaced(&mut self) {
        self.servers_changed = true;
        if let Some(probe) = self
            .questions
            .asking
            .take_if(|probe| matches!(probe.why, Why::Held(_)))
        {
            probe.task.abort();
        }
        self.probe_now = true;
        self.failed_probes = 0;
        self.ask_next();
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

    /// The jobs that are not finished. The count is taken before the rows are read, so a commit
    /// that lands in between is read again by the next pass.
    async fn queue(&mut self) -> Result<Arc<Vec<JobRow>>, StoreError> {
        let changes = self.store.job_changes();
        if let Some((at, rows)) = &self.queue_read
            && *at == changes
        {
            return Ok(Arc::clone(rows));
        }
        let rows = Arc::new(
            self.store
                .jobs_in(&[PhaseKind::Waiting, PhaseKind::Held, PhaseKind::Active])
                .await?,
        );
        self.queue_read = Some((changes, Arc::clone(&rows)));
        Ok(rows)
    }

    /// Reads the queue and does what the rule says, until it says to wait. Returns how long to
    /// wait for the next thing that is due.
    async fn evaluate(&mut self) -> Result<Option<Duration>, StoreError> {
        let engine = self.engine();
        self.retain_history(false).await?;
        if self.power_loss_owed
            && let Some(engine) = &engine
        {
            reconcile::power_loss(&self.store, engine).await?;
            self.power_loss_owed = false;
        }
        if let Some(engine) = &engine {
            self.let_partials_go(engine).await?;
        }
        loop {
            let now = Timestamp::now();
            if self.watch_disks(engine.as_ref()).await? {
                continue;
            }
            let mut pause = self.store.pause_state().await?;
            if pause_over(&pause, now) {
                self.store.resume_user().await?;
                continue;
            }
            let policy = self.slot.policy();
            let exhausted = policy.exhausted(&self.status);
            if policy.paused || exhausted {
                pause.pause_user(None);
            }
            let rows = self.queue().await?;
            self.board.holds(hold::held(&rows));
            if self.keep_all(&rows, &pause, engine.as_ref()).await? {
                continue;
            }
            let owned: Vec<JobId> = self
                .runs
                .iter()
                .map(Run::content)
                .chain(self.partials.going())
                .collect();
            let running: Vec<(NzoId, Running)> = rows
                .iter()
                .filter_map(|row| Some((row.nzo_id.clone(), self.running(row)?)))
                .collect();
            let world = World {
                rows: &rows,
                pause: &pause,
                engine: engine.is_some() && !exhausted,
                owned: &owned,
                running: &running,
                preemption: self.timing.preemption,
                servers_changed: self.servers_changed,
            };
            let downloads = downloading(&world).map(|(row, _)| row.nzo_id.clone());
            if downloads.is_none() {
                self.servers_changed = false;
            }
            if self
                .release_due(&rows, now, engine.as_ref(), downloads.is_some())
                .await?
            {
                continue;
            }
            match next(world) {
                Next::Submit(id) => {
                    let (Some(row), Some(engine)) =
                        (rows.iter().find(|row| row.nzo_id == id), &engine)
                    else {
                        return Ok(None);
                    };
                    if self.status.usable().is_empty() {
                        self.stop_row(row, refused_logins(), None).await?;
                    } else {
                        self.submit(row, engine).await?;
                    }
                }
                Next::Suspend(why) => {
                    self.servers_changed = false;
                    let Some(nzo) = downloads else {
                        return Ok(None);
                    };
                    if !self.suspend(&nzo, why).await? {
                        return Ok(self.nap_for(&rows, &pause, now, None, true));
                    }
                }
                Next::Wait(why) => {
                    tracing::trace!(?why, "nothing to submit");
                    let again = match why {
                        Wait::Preempting(look_again) => Some(look_again),
                        _ => None,
                    };
                    return Ok(self.nap_for(&rows, &pause, now, again, downloads.is_some()));
                }
            }
        }
    }

    /// Every active row, the one with the least left to fetch first. Says whether it started a
    /// run, which the rule must read again with.
    async fn keep_all(
        &mut self,
        rows: &[JobRow],
        pause: &PauseState,
        engine: Option<&Engine>,
    ) -> Result<bool, StoreError> {
        let mut active: Vec<&JobRow> = rows
            .iter()
            .filter(|row| row.kind() == PhaseKind::Active)
            .collect();
        active.sort_by_key(|row| row.bytes_total.saturating_sub(row.bytes_done));
        for row in active {
            if self.keep(row, pause, engine).await? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// An active row: keep its engine job paused as the queue's pause says, or give it a job if
    /// none runs it in this process. Says whether it started a run, which the rule must read
    /// again with.
    async fn keep(
        &mut self,
        row: &JobRow,
        pause: &PauseState,
        engine: Option<&Engine>,
    ) -> Result<bool, StoreError> {
        if self.owns(&row.nzo_id) {
            if let Some(Run::Following(run)) =
                self.runs.iter_mut().find(|run| run.nzo() == &row.nzo_id)
            {
                let want = paused_in_place(row, pause) || self.slot.policy().quota;
                if want != run.paused {
                    if want {
                        run.control.pause().await;
                    } else {
                        run.control.resume().await;
                    }
                    run.paused = want;
                }
            }
            return Ok(false);
        }
        if let Phase::Queued {
            state:
                QueueState::Active {
                    post: Some(PostStep::Running { .. }),
                },
            ..
        } = &row.phase
        {
            self.script_cut_short(row).await?;
            return Ok(true);
        }
        let Some(engine) = engine else {
            return Ok(false);
        };
        match &row.phase {
            Phase::Queued {
                state:
                    QueueState::Active {
                        post: Some(PostStep::Moving(input)),
                    },
                ..
            } => {
                self.finish_moving(row, input.clone(), engine);
                Ok(false)
            }
            _ => {
                self.launch(row.clone(), engine).await?;
                Ok(self.owns(&row.nzo_id))
            }
        }
    }

    /// What the engine's job for the active row `row` is doing, when this process follows it.
    fn running(&self, row: &JobRow) -> Option<Running> {
        let Some(Run::Following(run)) = self.runs.iter().find(|run| run.nzo() == &row.nzo_id)
        else {
            return None;
        };
        let progress = run.progress.borrow();
        let left = progress.bytes_total.saturating_sub(progress.bytes_done);
        Some(Running {
            first_pass: progress.first_pass,
            holds_slot: matches!(
                progress.state,
                fusenet::JobState::Downloading | fusenet::JobState::Paused
            ),
            waiting_to_post: progress.waiting_to_post,
            age: run.started.elapsed(),
            time_left: (progress.bytes_per_sec > 0)
                .then(|| Duration::from_secs(left / progress.bytes_per_sec)),
        })
    }

    /// Stops the engine's job for the active row `nzo`, the one that downloads, as the rule says,
    /// and frees the slot. The row is committed first (waiting, with the bytes the job fetched),
    /// so a crash after the commit leaves a queued job with its work kept, and the end of the job
    /// writes nothing. Says whether it stopped one: a job that had moved on meanwhile (its server
    /// step, a hold) is not stopped.
    async fn suspend(&mut self, nzo: &NzoId, why: Suspend) -> Result<bool, StoreError> {
        let Some(Run::Following(mut run)) = self.take_run(nzo, true) else {
            return Ok(false);
        };
        if !run.thens.is_empty() {
            self.runs.push(Run::Following(run));
            return Ok(false);
        }
        let bytes_done = run.progress.borrow().bytes_done;
        if let Err(error) = self.store.suspend(&run.nzo, bytes_done).await {
            self.runs.push(Run::Following(run));
            return match error {
                StoreError::JobMoved { .. } | StoreError::NoSuchJob(_) => Ok(false),
                other => Err(other),
            };
        }
        tracing::debug!(job = %run.nzo, ?why, bytes_done, "suspending the job");
        crash_point!("after_suspend_commit");
        run.control.suspend().await;
        let joined = (&mut run.task).await;
        self.board.end(&run.nzo);
        self.followed(run.nzo, joined).await?;
        Ok(true)
    }

    /// Takes what runs the active row `nzo` out of the runs; with `following`, only a follower.
    fn take_run(&mut self, nzo: &NzoId, following: bool) -> Option<Run> {
        let at = self
            .runs
            .iter()
            .position(|run| run.nzo() == nzo && (!following || matches!(run, Run::Following(_))))?;
        Some(self.runs.swap_remove(at))
    }

    /// Whether something in this process runs, or is deciding about, the active row `nzo`.
    fn owns(&self, nzo: &NzoId) -> bool {
        self.runs.iter().any(|run| run.nzo() == nzo) || self.questions.judging(nzo)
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
    /// the engine resumes what an earlier submit began, with the servers that did not refuse the
    /// login, read once: when every one refused, the row is held with no login tried, and a
    /// refusal that lands after the read cannot reach the job. A refusal of the submit is
    /// answered by the table of HP1.
    async fn launch(&mut self, row: JobRow, engine: &Engine) -> Result<(), StoreError> {
        let Some(nzb) = row.nzb().cloned() else {
            return Ok(());
        };
        let mut servers = self.status.usable();
        let policy = self.slot.policy();
        if policy.quota {
            return Ok(());
        }
        if !servers.is_empty() {
            servers.retain(|s| !policy.blocked.contains(&s.name));
            if servers.is_empty() {
                return Ok(());
            }
        }
        if servers.is_empty() {
            return self.stop_row(&row, refused_logins(), None).await;
        }
        let configs: Vec<ServerConfig> = servers.iter().map(|s| s.config.clone()).collect();
        let mut target = nzb.target;
        for _ in 0..MAX_REPICKS {
            // Read again for another try: an NZB can be 100 MiB, and a copy to keep is held
            // beside the one the engine parses.
            let bytes = match hold::read_nzb(&self.store, &nzb.content).await {
                Ok(bytes) => bytes,
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::InvalidData
                    ) =>
                {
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
                    return self.stop_row(&row, stopped, None).await;
                }
            };
            let mut options = engine_options(&row, &target);
            options.output_policy = (self.rules)().output_policy;
            // The library importer needs the original video names to match episode numbers.
            if row.source.is_library_grab() {
                options.output_policy.sort_format = None;
            }
            let category = row.category.as_str();
            if category != "*" {
                options.output_policy.category = Some(category.to_owned());
            }
            match engine.submit_to(configs.clone(), bytes, options).await {
                Ok(handle) => {
                    return self
                        .follow(row, target, nzb.content, handle, engine, servers)
                        .await;
                }
                Err(error) => {
                    let begun = hold::work_dir_exists(engine.work_dir(), nzb.content).await;
                    match on_refused(&error, begun) {
                        Refused::Repick => {
                            target = self.store.retarget(&row.nzo_id, target).await?;
                        }
                        Refused::Leave => {
                            self.engine_shut = true;
                            return Ok(());
                        }
                        Refused::Stop(stopped) => {
                            return self.stop_row(&row, stopped, None).await;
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

    async fn follow(
        &mut self,
        row: JobRow,
        target: Target,
        content: JobId,
        handle: JobHandle,
        engine: &Engine,
        servers: Vec<NewsServer>,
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
        let progress = handle.progress();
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
            rules: Arc::clone(&self.rules),
            stats_flush: self.timing.stats_flush,
            wake: Arc::clone(&self.wake),
            status: self.status.clone(),
            servers,
        }));
        self.runs.push(Run::Following(Following {
            nzo,
            content,
            control,
            progress,
            started: Instant::now(),
            paused: false,
            removing,
            task,
            thens: Vec::new(),
        }));
        Ok(())
    }

    /// A job the engine finished in an earlier run: its server step again, from what it stored.
    fn finish_moving(&mut self, row: &JobRow, input: PostInput, engine: &Engine) {
        let Some(nzb) = row.nzb().cloned() else {
            return;
        };
        let (store, engine, board, nzo, rules) = (
            self.store.clone(),
            engine.clone(),
            self.board.clone(),
            row.nzo_id.clone(),
            Arc::clone(&self.rules),
        );
        self.board.begin(&nzo, row.bytes_total);
        self.board.stage(&nzo, crate::domain::LiveStage::Moving);
        let task = {
            let nzo = nzo.clone();
            let name = row.name.clone();
            tokio::spawn(async move {
                let downloads = rules();
                Step {
                    store: &store,
                    engine: &engine,
                    board: &board,
                    nzo: &nzo,
                    name: &name,
                    content: nzb.content,
                    target: &nzb.target,
                    permissions: downloads.permissions,
                    scripts: downloads.scripts,
                }
                .resume(input)
                .await
            })
        };
        self.runs.push(Run::Finishing(Finishing {
            nzo,
            content: nzb.content,
            task,
            thens: Vec::new(),
        }));
    }

    /// What a follower or a server step came to. The board keeps the job's last stage until the
    /// store has what came of it, so the job stays in the list that stage put it in.
    async fn ran(&mut self, at: usize, done: Done) -> Result<(), StoreError> {
        if at >= self.runs.len() {
            return Ok(());
        }
        let mut run = self.runs.swap_remove(at);
        let nzo = run.nzo().clone();
        let thens = std::mem::take(run.thens_mut());
        let result = if thens.is_empty() {
            match (run, done) {
                (Run::Following(run), Done::Followed(joined)) => {
                    self.followed(run.nzo, joined).await
                }
                (Run::Finishing(run), Done::Finished(joined)) => {
                    self.finished_moving(&run.nzo, joined).await
                }
                _ => Ok(()),
            }
        } else if let [Then::CancelPost { owed, at }] = thens[..] {
            self.cancelled_at_end(&nzo, done, owed, at).await;
            Ok(())
        } else {
            // A delete on the run takes its end, worked out once for every command that waits
            // on it: a `cancel_pp` before the delete hears whether the run stopped in
            // post-processing, and leaves the row to the delete.
            let said = surface::said_of(&done);
            let down = remove::down(&nzo, done);
            for then in thens {
                match then {
                    Then::Remove { files, owed, at } => {
                        self.removed_at_end(&nzo, down, files, (owed, at)).await;
                    }
                    Then::CancelPost { owed, at } => self.cancel_answered(owed, at, said),
                }
            }
            Ok(())
        };
        self.board.end(&nzo);
        let retained = self.retain_history(true).await;
        result.and(retained)
    }

    async fn followed(
        &mut self,
        nzo: NzoId,
        joined: Result<Followed, JoinError>,
    ) -> Result<(), StoreError> {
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
                self.fail_in(&row, failing, published(&row), None, None)
                    .await
            }
            Followed::Ended { error, attempt } => {
                let bytes_done = attempt.bytes_done;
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
                    Ended::Stop(mut stopped) => {
                        // The first try again is for a disk that something filled for a moment.
                        if let Cause::Disk { needed, path } = &mut stopped.cause
                            && row.strikes > 0
                            && let Some(engine) = self.engine()
                        {
                            let download_free = (self.rules)().download_free;
                            if hold::has_room(path, *needed, download_free, &engine).await {
                                *needed = hold::more_than_is_free(path).await.max(*needed);
                            }
                        }
                        self.stop_row(&row, stopped, Some(attempt)).await
                    }
                    Ended::AskServers(stopped) => {
                        self.judge(&row, stopped, attempt);
                        Ok(())
                    }
                    Ended::Suspended => Ok(()),
                    Ended::Fail(failing) => self.fail_attempt(&row, failing, attempt).await,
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
        self.fail_in(&row, failing, published(&row), None, None)
            .await
    }

    async fn fail_attempt(
        &self,
        row: &JobRow,
        failing: Failing,
        attempt: Attempt,
    ) -> Result<(), StoreError> {
        let progress = Progress {
            bytes_done: row.bytes_done.max(attempt.bytes_done),
            strikes: row.strikes,
        };
        self.fail_work(row, failing, Some(attempt), Some(progress))
            .await
    }

    /// A stop with a cause outside the job: a hold, or the failure of the third strike or of a job
    /// that its disk can never hold.
    async fn stop_row(
        &mut self,
        row: &JobRow,
        stopped: Stopped,
        attempt: Option<Attempt>,
    ) -> Result<(), StoreError> {
        let bytes_now = attempt.map_or(row.bytes_done, |run| run.bytes_done);
        let before = Progress {
            bytes_done: row.bytes_done,
            strikes: row.strikes,
        };
        let mut settled = settle(&stopped, before, bytes_now);
        if let (Settled::Keep(progress), Cause::Disk { needed, path }) = (&settled, &stopped.cause)
            && let Some(engine) = self.slot.get()
            && hold::never_fits(
                path,
                *needed,
                engine.work_dir(),
                &(self.rules)().finished_dirs(),
            )
            .await
        {
            settled = Settled::Fail(*progress);
        }
        match settled {
            Settled::Fail(progress) => {
                self.fail_work(row, stopped.failing, attempt, Some(progress))
                    .await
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

    /// A job whose script an earlier run started and did not see end: the process stopped or
    /// crashed while it ran. Whatever the script did is outside what the server can redo or undo,
    /// so it is not run a second time, and history says why the job failed.
    async fn script_cut_short(&self, row: &JobRow) -> Result<(), StoreError> {
        let Some(storage) = published(row) else {
            return Ok(());
        };
        let script = row.script.as_ref().map_or("", ScriptName::as_str);
        let line = format!("The script {script} was stopped by a restart; it is not run again");
        tracing::warn!(job = %row.nzo_id, "{line}");
        let result = self
            .store
            .fail(
                &row.nzo_id,
                Failure {
                    kind: FailKind::Script,
                    storage: Some(storage),
                    finished: Timestamp::now(),
                    report: Some(Report {
                        stage_log: vec![StageEntry {
                            name: "Script".into(),
                            actions: vec![line.clone()],
                        }],
                        script: Some(ScriptOutput {
                            line: line.clone(),
                            log: String::new(),
                        }),
                        ..Report::default()
                    }),
                    message: line,
                },
            )
            .await;
        match result {
            Err(StoreError::JobMoved { .. } | StoreError::NoSuchJob(_)) => Ok(()),
            other => other,
        }
    }

    async fn fail(&self, row: &JobRow, failing: Failing) -> Result<(), StoreError> {
        self.fail_work(row, failing, None, None).await
    }

    async fn fail_work(
        &self,
        row: &JobRow,
        failing: Failing,
        attempt: Option<Attempt>,
        progress: Option<Progress>,
    ) -> Result<(), StoreError> {
        let storage = match (self.slot.get(), row.nzb()) {
            (Some(engine), Some(nzb)) => {
                let dir = engine.work_dir().join(nzb.content.to_string());
                tokio::fs::try_exists(&dir)
                    .await
                    .unwrap_or(false)
                    .then_some(Storage::Work(dir))
            }
            _ => None,
        };
        self.fail_in(row, failing, storage, attempt, progress).await
    }

    async fn fail_in(
        &self,
        row: &JobRow,
        failing: Failing,
        storage: Option<Storage>,
        attempt: Option<Attempt>,
        progress: Option<Progress>,
    ) -> Result<(), StoreError> {
        let report = attempt.map_or_else(
            || Report::failed(&row.source, &failing.message, row.bytes_done),
            |run| run.failed(&row.source, failing.kind, &failing.message),
        );
        let result = self
            .store
            .fail_with_progress(
                &row.nzo_id,
                Failure {
                    kind: failing.kind,
                    storage,
                    finished: Timestamp::now(),
                    report: Some(report),
                    message: failing.message,
                },
                progress,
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
    /// end means, once no other question is in flight. The row stays active meanwhile and is not
    /// run again.
    fn judge(&mut self, row: &JobRow, stopped: Stopped, attempt: Attempt) {
        let Some(nzb) = row.nzb() else {
            return;
        };
        let judging = Judging {
            nzo: row.nzo_id.clone(),
            content: nzb.content,
            stopped,
            attempt,
        };
        if let Some(judging) = self.questions.judge(judging) {
            self.ask(judging);
        }
    }

    /// Asks the servers about the job `judging`. With no engine there is nothing to ask with,
    /// and the row is run again when there is one.
    fn ask(&mut self, judging: Judging) -> bool {
        let Some(engine) = self.slot.get() else {
            return false;
        };
        let task = tokio::spawn(hold::ask_servers(
            engine,
            self.store.nzb_path(&judging.content),
            judging.content,
            self.status.usable(),
            self.status.clone(),
        ));
        self.questions.asking = Some(Probe {
            why: Why::Judge(judging),
            task,
        });
        true
    }

    /// Asks about the next job that waits to be judged, when no question is in flight.
    fn ask_next(&mut self) {
        while let Some(judging) = self.questions.next() {
            if self.ask(judging) {
                return;
            }
        }
    }

    /// What a question to the servers came back with. The next judgement is asked at once.
    async fn probed(&mut self, joined: Result<Probed, JoinError>) -> Result<(), StoreError> {
        let Some(probe) = self.questions.asking.take() else {
            return Ok(());
        };
        self.ask_next();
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
            Why::Judge(Judging {
                nzo,
                stopped,
                attempt,
                ..
            }) => {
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
                    return self.stop_row(&row, stopped, Some(attempt)).await;
                }
                let before = Progress {
                    bytes_done: row.bytes_done,
                    strikes: row.strikes,
                };
                match settle(&stopped, before, attempt.bytes_done) {
                    Settled::Keep(progress) => self.store.record_progress(&nzo, progress).await,
                    Settled::Fail(progress) => {
                        self.fail_work(&row, stopped.failing, Some(attempt), Some(progress))
                            .await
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
            Command::PauseSelected { ids, paused, reply } => {
                let result = self.store.pause_selected(ids, paused).await;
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
            Command::ChangeJob {
                id,
                change,
                work_dir,
                reply,
            } => {
                let result = self.change_job(&id, change, &work_dir).await;
                self.tick().await;
                let _ = reply.send(result.map_err(DispatchError::from));
            }
            Command::DeleteQueued { ids, files, reply } => {
                let owed = self.removals.open(reply, vec![Vec::new(); ids.len()]);
                let done = self.delete_queued(ids, files, owed).await;
                self.tick().await;
                self.removals.close(owed, done);
            }
            Command::DeleteHistory {
                ids,
                how,
                files,
                reply,
            } => {
                let owed = self.removals.open(reply, vec![Vec::new(); ids.len()]);
                let done = self.delete_history(ids, how, files, owed).await;
                self.tick().await;
                self.removals.close(owed, done);
            }
            Command::MarkCompleted { ids, reply } => {
                let result = self.mark_completed(ids).await;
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
            Command::Surface(command) => self.surface(command).await,
            Command::Stop { reply } => {
                self.stopping = true;
                self.questions.clear();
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
