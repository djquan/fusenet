//! The scheduler task: the one owner of a job's segment state.
//!
//! Connection tasks ask it for work, writer threads report to it, and the caller's pause and
//! cancel arrive as messages to it. Everything it decides happens in plain synchronous
//! handlers, one message at a time, so there is no lock to take and no state to race on.
//!
//! The engine's gates are what it shares with the other jobs: it downloads while it holds the
//! download gate's slot ([`crate::gate`]), closes its connections and leaves the gate when the
//! download is done, and post-processes while it holds the post gate. A recovery fetch borrows
//! the slot from the job that downloads, which yields it: it hands out no more articles, lets
//! the ones in flight finish, closes its connections and waits in the queue for the slot to come
//! back.

use std::cmp::Reverse;
use std::collections::hash_map::RandomState;
use std::collections::{BinaryHeap, HashMap};
use std::hash::BuildHasher;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::Duration;

use fusenet_nntp::ArticleId;
use fusenet_nzb::FileKind;
use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, broadcast, mpsc, watch};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::Instant;

use self::direct::Direct;
use self::rate::RateMeter;
use crate::buffers::{CHUNK, CHUNKS_PER_CONNECTION};
use crate::config::ByteRate;
use crate::connection;
use crate::error::JobError;
use crate::events::{
    FileStage, FileStatus, JobEvent, JobWarning, MissingReason, Progress, RunTime, ServerArticles,
    ServerFailure,
};
use crate::finish::{self, PublishError};
use crate::gate::{Class, DownloadGate, Seat, Turn};
use crate::hashing::Ranges;
use crate::ids::{FileIndex, JobId, SegmentIndex, ServerId};
use crate::journal::Journal;
use crate::layout::{self, Placed};
use crate::limiter::TokenBucket;
use crate::messages::{
    Assignment, ConnId, Control, Failed, FinalFile, FinalizeReport, Finished, Inbound, Landed,
    Phase, WriteReport, WriterCommand,
};
use crate::names::{NameRegistry, article_file_name, generated_file_name};
use crate::options::PostProcess;
use crate::plan::Plan;
use crate::postprocess::ResultFile;
use crate::report::BufferStats;
use crate::report::{JobReport, MissingSegment, OutputFile, RepairReport, StageTimings};
use crate::resume::Resume;
use crate::segments::{
    BadMove, FactsId, Fate, Retries, SegRef, SegmentState, SegmentTable, ServerSet, Setback,
    WorkQueue,
};
use crate::servers::{ServerRuntime, ServerState, Verdict};
use crate::space::Reservation;
use crate::state::JobState;
use crate::tally::{OVERFLOW, Tally};
use crate::tuning::{Tuning, jittered, mix};
use crate::workdir::WorkDir;
use crate::writer;

mod direct;
mod ending;
mod hope;
mod index;
mod outcomes;
mod post;
mod rate;
mod resuming;
mod trouble;

/// How often progress is published, unless the job is at rest.
const TICK: Duration = Duration::from_millis(200);

/// Writer threads per job. Files are sharded across them, so one file's handle has one owner.
const WRITERS: usize = 2;

/// What the engine lends a job for its whole life.
pub(crate) struct Resources {
    /// By server id, which is the server's position in the configuration.
    pub(crate) servers: Vec<ServerRuntime>,
    /// One job downloads at a time, so no server sees more connections than its limit.
    pub(crate) gate: Arc<DownloadGate>,
    /// One permit: one job post-processes at a time.
    pub(crate) post: Arc<Semaphore>,
    pub(crate) shutdown: watch::Receiver<bool>,
    /// No one waits for the shutdown any more.
    pub(crate) given_up: Arc<AtomicBool>,
    pub(crate) tuning: Tuning,
    /// The speed limit, which the caller may change while the job runs.
    pub(crate) rate_limit: watch::Receiver<Option<ByteRate>>,
    /// The threads that verify, repair and unpack: never the async runtime's.
    pub(crate) pool: Arc<rayon::ThreadPool>,
    /// The largest RAR dictionary unpacking allocates.
    pub(crate) dictionary_cap: u64,
}

/// The job's channels, made by `submit` so the handle exists before the scheduler runs.
pub(crate) struct Wiring {
    pub(crate) inbox: mpsc::Receiver<Inbound>,
    pub(crate) inbox_tx: mpsc::Sender<Inbound>,
    pub(crate) progress: watch::Sender<Progress>,
    pub(crate) events: broadcast::Sender<JobEvent>,
}

/// What `submit` has decided about a job.
pub(crate) struct Job {
    pub(crate) id: JobId,
    pub(crate) name: String,
    /// `<output_dir>/<name>`.
    pub(crate) target: PathBuf,
    pub(crate) post_process: PostProcess,
    /// The archive passwords to try, in order.
    pub(crate) passwords: Vec<String>,
    /// Keep PAR2 data and unpacked archive volumes in the output.
    pub(crate) keep_intermediates: bool,
    pub(crate) output_policy: crate::OutputPolicy,
    /// Unpack a RAR set while it downloads, if the NZB's names allow it.
    pub(crate) direct_unpack: bool,
    pub(crate) plan: Plan,
    pub(crate) work: WorkDir,
    /// What an earlier run left in the work directory.
    pub(crate) resume: Resume,
    /// The room the job was measured against, which it keeps until it ends.
    pub(crate) reservation: Reservation,
}

/// Why the job stopped before it finished.
enum Stop {
    Failed(JobError),
    Cancelled,
    Interrupted,
    Suspended,
}

impl From<BadMove> for Stop {
    fn from(bad: BadMove) -> Self {
        Self::Failed(JobError::Internal(bad.to_string()))
    }
}

/// A connection task as the scheduler sees it.
struct Slot {
    server: ServerId,
    mailbox: Option<mpsc::Sender<Assignment>>,
    /// Whether the task holds a socket.
    open: bool,
    /// Given no work: the server said it has too many connections. It is tried again later
    /// ([`ServerState::regain`]).
    parked: bool,
    /// Failures in a row since it last brought an answer. They set its backoff, and judge a
    /// server that has never let a connection in.
    failures: u32,
    /// Requests it may have in flight.
    depth: usize,
    /// Assignments sent to it that have not come back as ready, failed or returned.
    in_flight: usize,
    /// It is in its server's list of free connections.
    offered: bool,
    /// It is waiting out a backoff.
    cooling: bool,
    /// Failures it has reported, stamped on its assignments.
    generation: u32,
}

/// What the scheduler knows about one file.
#[derive(Default)]
struct FileState {
    /// Scheduled segments that are neither written nor missing yet.
    remaining: u32,
    /// A writer has put bytes in the file, so a partial file exists.
    created: bool,
    finalizing: bool,
    tally: Tally,
    /// Its articles overlapped, or left bytes nobody accounts for: it is damaged in a way no
    /// segment says.
    inconsistent: bool,
    /// What the file adds to `bytes_total` right now.
    counted_bytes: u64,
    /// What the file adds to `bytes_done`.
    bytes_done: u64,
    /// The name its writer gave it when it was finalized.
    name: Option<String>,
    /// Where every decoded article of the file was written, to check the file is whole.
    placed: Vec<Placed>,
    output: Option<FinalFile>,
}

#[derive(Default)]
struct Counters {
    bytes_total: u64,
    bytes_done: u64,
    segments_done: u32,
    segments_missing: u32,
    /// Segments that are missing because connections to the servers failed, not because a
    /// server said it lacks them.
    lost_to_servers: u32,
    /// Scheduled listed segments that are neither written nor missing.
    unresolved: u32,
    /// Files whose finalize request has no answer yet.
    finalizing: u32,
    open_connections: u32,
    /// Segments decoded and not yet written.
    writing: u32,
    /// Files whose articles wrote the same bytes twice, or left bytes nobody accounts for.
    inconsistent_files: u32,
}

pub(crate) struct Scheduler {
    job: Job,
    resources: Resources,
    tuning: Tuning,
    inbox: mpsc::Receiver<Inbound>,
    inbox_tx: mpsc::Sender<Inbound>,
    progress: watch::Sender<Progress>,
    events: broadcast::Sender<JobEvent>,

    state: JobState,
    table: SegmentTable,
    queue: WorkQueue,
    files: Vec<FileState>,
    names: NameRegistry,
    /// Chunks the connections made.
    chunks_made: Arc<AtomicU32>,

    /// By server id.
    servers: Vec<ServerState>,
    /// Server ids, the ones that outrank the others first.
    order: Vec<ServerId>,
    /// The servers that can still be asked, now or later.
    usable: ServerSet,
    /// By server id: the servers that outrank it and can be given work now. Fresh segments are
    /// the business of the highest ranking servers only; a server behind them takes what they
    /// have been asked and could not deliver.
    outranking: Vec<ServerSet>,
    slots: Vec<Slot>,
    /// Connections that failed, and the time they may try again.
    delayed: BinaryHeap<Reverse<(Instant, ConnId)>>,
    tasks: JoinSet<()>,
    writer_senders: Vec<std::sync::mpsc::Sender<WriterCommand>>,
    writer_joins: Vec<JoinHandle<()>>,
    /// Each writer's word on whether it is carrying a command out.
    writers_busy: Vec<Arc<AtomicBool>>,
    /// The job's place at the download gate, while it asks for or holds the slot.
    seat: Option<Seat>,
    /// The post gate's permit, from the end of the download to the end of the job.
    post: Option<OwnedSemaphorePermit>,
    /// The caller paused the job while it waited for the slot, so it downloads paused when the
    /// slot comes.
    start_paused: bool,
    /// Time spent waiting at a gate since the job first had the slot, which is not download
    /// time.
    waited: Duration,
    /// Time in the processor, including an unfinished last pass on failure.
    processing: Duration,
    /// Frozen before shutdown and published with the terminal state.
    stopped_after: Option<RunTime>,
    /// `bytes_done` when the run began: what an earlier run left.
    bytes_at_start: u64,

    counters: Counters,
    meter: RateMeter,
    started: Instant,
    /// When a byte of an article last arrived, an article was last answered for or written, a
    /// writer was last seen at work, or the job last started or resumed.
    last_progress: Instant,
    /// Body bytes the connections have received, shared with them.
    heard: Arc<AtomicU64>,
    /// `heard` when the stall limit last looked at it.
    heard_seen: u64,
    /// The caller cancelled while the job was closing, which `complete` then honours.
    cancel_requested: bool,
    /// The caller suspended while the job post-processed, which stops it at the next
    /// checkpoint. One that comes once post-processing is over is too late: the job publishes.
    suspend_requested: bool,
    /// The job has not finished its first download yet: what it fetches is what it was given,
    /// not recovery volumes post-processing asked for.
    first_pass: bool,
    /// The download is over and the job waits for the post gate.
    waiting_to_post: bool,
    journal: Journal,
    /// Files whose records from an earlier run are void.
    journal_lost: Vec<FileIndex>,
    /// Segments an earlier run left in their files.
    resumed: u32,
    /// How far the stage the job is in has come, while it is in one.
    stage_fraction: Option<f32>,
    /// Whether repair can still work, judged from what the download has lost so far.
    fast: hope::FailFast,
    /// The post's PAR2 index, which the download looks for as files finish.
    index: index::Index,
    /// The set that is unpacked while it downloads.
    direct: Direct,
    /// Files that were whole when an earlier run ended, which have yet to be settled.
    whole_at_start: Vec<FileIndex>,
    limiter: Option<TokenBucket>,
    /// While the speed limit holds the next article back, when it lets it go.
    rate_wait: Option<Instant>,
    /// Decides the jitter of backoffs. Differs between processes, so engines that fail
    /// together do not retry together.
    seed: u64,
}

impl Scheduler {
    pub(crate) fn new(job: Job, resources: Resources, wiring: Wiring, journal: Journal) -> Self {
        let plan = &job.plan;
        let mut table = SegmentTable::new(&plan.segment_counts);
        let mut files: Vec<FileState> = plan
            .nzb
            .files
            .iter()
            .map(|file| FileState {
                tally: Tally::new(
                    file.name_guess
                        .as_deref()
                        .and_then(|name| article_file_name(name.as_bytes())),
                ),
                ..FileState::default()
            })
            .collect();
        let mut counters = Counters {
            unresolved: plan
                .files
                .iter()
                .filter(|file| file.scheduled)
                .map(|file| file.segments)
                .sum(),
            segments_missing: plan
                .files
                .iter()
                .filter(|file| file.scheduled)
                .map(|file| file.gaps)
                .sum(),
            ..Counters::default()
        };
        counters.bytes_total = plan.bytes_estimate;
        for (position, file) in plan.files.iter().enumerate() {
            let index = FileIndex::new(position as u32);
            files[position].counted_bytes = if file.scheduled {
                file.estimated_bytes
            } else {
                0
            };
            if file.scheduled {
                files[position].remaining = file.segments;
            } else {
                for segment in 0..file.segments {
                    let _ = table.skip(SegRef {
                        file: index,
                        segment: SegmentIndex::new(segment),
                    });
                }
            }
        }
        let to_fetch: u32 = plan
            .order
            .iter()
            .map(|file| plan.files[file.index()].segments)
            .sum();
        let servers: Vec<ServerState> = resources
            .servers
            .iter()
            .map(|runtime| {
                let count = u32::from(runtime.max_connections).min(to_fetch).max(1);
                ServerState::new(runtime.clone(), u16::try_from(count).unwrap_or(u16::MAX))
            })
            .collect();
        let mut order: Vec<ServerId> = servers.iter().map(ServerState::id).collect();
        order.sort_by_key(|&id| servers[id.get() as usize].runtime.priority);
        let queue = WorkQueue::new(plan.order.clone(), plan.segment_counts.clone());
        let tuning = resources.tuning.clone();
        let fast = hope::FailFast::new(&job.plan.nzb, job.post_process);
        let direct = Direct::of(&job);
        let index = index::Index::of(&job);
        let mut scheduler = Self {
            job,
            resources,
            tuning,
            inbox: wiring.inbox,
            inbox_tx: wiring.inbox_tx,
            progress: wiring.progress,
            events: wiring.events,
            state: JobState::Queued,
            table,
            queue,
            files,
            names: NameRegistry::default(),
            chunks_made: Arc::new(AtomicU32::new(0)),
            outranking: vec![ServerSet::default(); servers.len()],
            servers,
            order,
            usable: ServerSet::default(),
            slots: Vec::new(),
            delayed: BinaryHeap::new(),
            tasks: JoinSet::new(),
            writer_senders: Vec::new(),
            writer_joins: Vec::new(),
            writers_busy: Vec::new(),
            seat: None,
            post: None,
            start_paused: false,
            waited: Duration::ZERO,
            processing: Duration::ZERO,
            stopped_after: None,
            bytes_at_start: 0,
            counters,
            meter: RateMeter::new(),
            started: Instant::now(),
            last_progress: Instant::now(),
            heard: Arc::new(AtomicU64::new(0)),
            heard_seen: 0,
            cancel_requested: false,
            suspend_requested: false,
            first_pass: true,
            waiting_to_post: false,
            journal,
            journal_lost: Vec::new(),
            resumed: 0,
            stage_fraction: None,
            fast,
            index,
            direct,
            whole_at_start: Vec::new(),
            limiter: None,
            rate_wait: None,
            seed: RandomState::new().hash_one(0u8),
        };
        scheduler.refresh(Instant::now());
        scheduler.restore();
        scheduler.bytes_at_start = scheduler.counters.bytes_done;
        // Asked for here, as the job is submitted, so jobs get the slot in the order they were
        // submitted, whenever their tasks first run.
        if scheduler.counters.unresolved > 0 {
            scheduler.seat = Some(scheduler.resources.gate.request(Class::Fresh));
        }
        scheduler.publish();
        scheduler
    }

    /// Runs the job to its end.
    pub(crate) async fn run(mut self) -> Result<JobReport, JobError> {
        match self.drive().await {
            Ok(()) => self.complete().await,
            Err(stop) => self.stop(stop).await,
        }
    }

    /// Waits for the slot, then starts the connections and downloads until every segment is
    /// settled.
    async fn drive(&mut self) -> Result<(), Stop> {
        self.begin().await?;
        self.pump().await
    }

    /// A job with nothing left to fetch, which an earlier run downloaded, does not ask for the
    /// slot and opens no connection, unless settling what that run left asks for an article
    /// again: it asks for the slot then.
    async fn begin(&mut self) -> Result<(), Stop> {
        let fetching = self.seat.is_some();
        if fetching {
            self.await_turn().await?;
        }
        self.started = Instant::now();
        self.last_progress = self.started;
        self.enter(JobState::Downloading)?;
        self.start_writers();
        if fetching {
            self.start_connections();
        }
        self.resume_from_earlier_run()?;
        if !fetching && self.counters.unresolved > 0 {
            self.seat = Some(self.resources.gate.request(Class::Fresh));
            self.enter(JobState::Queued)?;
            self.await_turn().await?;
            self.enter(JobState::Downloading)?;
            self.start_connections();
        }
        if std::mem::take(&mut self.start_paused) {
            self.enter(JobState::Paused)?;
        }
        self.direct_follow();
        self.assign()
    }

    /// Serves the connections, the writers and the caller until the download is done.
    async fn pump(&mut self) -> Result<(), Stop> {
        let mut tick = tokio::time::interval(TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut rested = false;
        loop {
            if *self.resources.shutdown.borrow() {
                return Err(Stop::Interrupted);
            }
            if self.state == JobState::Downloading && self.is_done() {
                return Ok(());
            }
            let at_rest = self.at_rest();
            if at_rest && !rested {
                self.publish();
            }
            rested = at_rest;
            let wake = self.next_wake();
            tokio::select! {
                message = self.inbox.recv() => match message {
                    Some(message) => self.handle(message)?,
                    None => return Err(internal("the job's inbox closed")),
                },
                _ = tick.tick(), if !at_rest => {
                    self.publish();
                    self.check_stall()?;
                }
                Some(ended) = self.tasks.join_next(), if !self.tasks.is_empty() => {
                    if let Err(error) = ended
                        && error.is_panic()
                    {
                        return Err(internal("a connection task panicked"));
                    }
                }
                _ = self.resources.shutdown.changed() => {
                    if *self.resources.shutdown.borrow() {
                        return Err(Stop::Interrupted);
                    }
                }
                Ok(()) = self.resources.rate_limit.changed() => {
                    self.retune_limit();
                    self.assign()?;
                }
                () = turn_changed(&mut self.seat) => {
                    if self.seat.as_mut().is_some_and(|seat| seat.turn() == Turn::Yield) {
                        self.give_way().await?;
                    }
                }
                () = sleep_until(wake) => self.assign()?,
            }
        }
    }

    /// The job is paused and every article it had asked for is in its file, so nothing about it
    /// changes until someone says so.
    fn at_rest(&self) -> bool {
        self.state == JobState::Paused
            && self.counters.writing == 0
            && self.counters.finalizing == 0
            && self.slots.iter().all(|slot| slot.in_flight == 0)
    }

    /// Waits until the job's seat says go. A waiting job can be cancelled, suspended and
    /// interrupted, and paused: it then downloads paused. Told to yield, it has no connection
    /// open, so it yields at once and waits on: it was granted while a recovery fetch waited, or
    /// the slot came back and was asked for again before the job heard.
    async fn await_turn(&mut self) -> Result<(), Stop> {
        let waiting = Instant::now();
        let turn = self.wait_for_turn().await;
        // A stop can interrupt the wait. Even then, time in line is not download time.
        if self.writer_senders.is_empty() {
            self.started = Instant::now();
        } else {
            self.waited += waiting.elapsed();
        }
        turn
    }

    async fn wait_for_turn(&mut self) -> Result<(), Stop> {
        loop {
            if *self.resources.shutdown.borrow() {
                return Err(Stop::Interrupted);
            }
            let Some(seat) = self.seat.as_mut() else {
                return Err(internal("a job waits for the slot without a seat"));
            };
            match seat.turn() {
                Turn::Go => return Ok(()),
                Turn::Yield => seat.yielded(),
                Turn::Wait => {}
            }
            tokio::select! {
                () = turn_changed(&mut self.seat) => {}
                message = self.inbox.recv() => match message {
                    Some(message) => self.handle(message)?,
                    None => return Err(internal("the job's inbox closed")),
                },
                _ = self.resources.shutdown.changed() => {}
            }
        }
    }

    /// Gives the slot to a recovery fetch: hands out no more articles, lets the ones in flight
    /// finish, closes the connections and waits in the queue until the slot comes back. A pause
    /// the job was in, or that comes meanwhile, holds when it does; a resume only lifts it.
    async fn give_way(&mut self) -> Result<(), Stop> {
        self.start_paused = self.state == JobState::Paused;
        self.direct_pause(true);
        self.enter(JobState::Queued)?;
        self.journal.flush();
        self.disconnect().await?;
        self.publish();
        self.await_turn().await?;
        self.reconnect()
    }

    /// The job has the slot again, or for a recovery fetch: it downloads, paused if the caller
    /// paused it while it waited.
    fn reconnect(&mut self) -> Result<(), Stop> {
        self.enter(JobState::Downloading)?;
        self.start_connections();
        if std::mem::take(&mut self.start_paused) {
            self.enter(JobState::Paused)?;
        } else {
            self.direct_pause(false);
        }
        self.last_progress = Instant::now();
        self.assign()
    }

    /// Closes every connection and keeps the job: each connection answers what it holds first,
    /// and those answers are taken as while downloading, so nothing in flight is fetched again.
    async fn disconnect(&mut self) -> Result<(), Stop> {
        for slot in &mut self.slots {
            slot.mailbox = None;
        }
        while !self.tasks.is_empty() {
            tokio::select! {
                Some(ended) = self.tasks.join_next() => {
                    if let Err(error) = ended
                        && error.is_panic()
                    {
                        return Err(internal("a connection task panicked"));
                    }
                }
                message = self.inbox.recv() => match message {
                    Some(message) => self.handle(message)?,
                    None => return Err(internal("the job's inbox closed")),
                },
                _ = self.resources.shutdown.changed() => {
                    if *self.resources.shutdown.borrow() {
                        return Err(Stop::Interrupted);
                    }
                }
            }
        }
        // What the connections said before they ended is all in the inbox now.
        while let Ok(message) = self.inbox.try_recv() {
            self.handle(message)?;
        }
        Ok(())
    }

    fn is_done(&self) -> bool {
        self.counters.unresolved == 0 && self.counters.finalizing == 0
    }

    /// The writer of `file`'s handle.
    fn writer_of(&self, file: FileIndex) -> Option<&std::sync::mpsc::Sender<WriterCommand>> {
        let shard = file.index() % self.writer_senders.len().max(1);
        self.writer_senders.get(shard)
    }

    fn start_writers(&mut self) {
        // Until the first connection starts, every placement is one the journal restored.
        let mut kept: Vec<HashMap<FileIndex, Ranges>> =
            (0..WRITERS).map(|_| HashMap::new()).collect();
        for (index, state) in self.files.iter().enumerate() {
            for placed in state.placed.iter().filter(|placed| placed.len > 0) {
                let end = placed.offset.saturating_add(u64::from(placed.len));
                kept[index % WRITERS]
                    .entry(FileIndex::new(index as u32))
                    .or_default()
                    .add(placed.offset, end);
            }
        }
        for kept in kept {
            let (sender, receiver) = std::sync::mpsc::channel();
            let writer = writer::spawn(
                receiver,
                self.inbox_tx.clone(),
                self.job.work.partial.clone(),
                self.job.work.files.clone(),
                Arc::clone(&self.resources.pool),
                self.journal.moves(),
                kept,
            );
            self.writer_joins.push(writer.task);
            self.writers_busy.push(writer.busy);
            self.writer_senders.push(sender);
        }
    }

    /// Starts the connection tasks of every server. They hold no socket until they are given
    /// an article, so a fill server that is never asked never connects. A job starts them each
    /// time it has the slot: for its download, again after it yielded, and for a recovery fetch.
    fn start_connections(&mut self) {
        // No rate changes are read while the job waits for the slot. Apply
        // them before the first assignments fill the pipelines.
        self.retune_limit();
        // The tasks of an earlier start, if any, have ended, and what they said has been read.
        self.slots.clear();
        self.delayed.clear();
        self.counters.open_connections = 0;
        for server in &mut self.servers {
            server.reset_connections();
        }
        let writers: Arc<[_]> = self.writer_senders.clone().into();
        let first_rank = self
            .servers
            .iter()
            .map(|server| server.runtime.priority)
            .min()
            .unwrap_or(0);
        for position in 0..self.servers.len() {
            let runtime = self.servers[position].runtime.clone();
            let idle_hangup = if runtime.priority == first_rank {
                self.tuning.idle_hangup
            } else {
                self.tuning.backup_idle_hangup
            };
            for number in 0..self.servers[position].configured() {
                let conn = self.slots.len();
                let depth = runtime.pipeline_depth.max(1);
                let (mailbox_tx, mailbox_rx) = mpsc::channel(depth);
                let context = connection::Context {
                    id: conn,
                    connector: Arc::clone(&runtime.connector),
                    inbox: self.inbox_tx.clone(),
                    writers: Arc::clone(&writers),
                    idle_hangup,
                    depth,
                    heard: Arc::clone(&self.heard),
                    chunks_made: Arc::clone(&self.chunks_made),
                };
                self.tasks.spawn(connection::run(context, mailbox_rx));
                self.slots.push(Slot {
                    server: runtime.id,
                    mailbox: Some(mailbox_tx),
                    open: false,
                    parked: number >= self.servers[position].target(),
                    failures: 0,
                    depth,
                    in_flight: 0,
                    offered: false,
                    cooling: false,
                    generation: 0,
                });
                self.offer(conn);
            }
        }
    }

    /// What the connections' chunks cost: each connection makes its own, the first time it
    /// needs them, and keeps them for the job.
    fn chunk_stats(&self) -> BufferStats {
        let allocated = self.chunks_made.load(Ordering::Relaxed);
        BufferStats {
            allocated,
            allocated_bytes: u64::from(allocated) * CHUNK as u64,
            limit: u32::try_from(self.slots.len() * CHUNKS_PER_CONNECTION).unwrap_or(u32::MAX),
        }
    }

    fn handle(&mut self, message: Inbound) -> Result<(), Stop> {
        match message {
            Inbound::Connected { conn } => {
                self.set_open(conn, true);
                if let Some(server) = self.server_of(conn) {
                    self.state_mut(server).note_connected();
                }
                self.publish();
            }
            Inbound::Disconnected { conn } => {
                self.set_open(conn, false);
                if let Some(server) = self.server_of(conn) {
                    self.state_mut(server).note_hung_up(conn);
                }
                self.publish();
            }
            Inbound::Ready { conn, finished } => {
                self.came_back(conn);
                self.charge_actual(&finished);
                self.answered(conn);
                self.finished(conn, finished)?;
                self.offer(conn);
                self.assign()?;
            }
            Inbound::Failed { conn, failed } => {
                self.came_back(conn);
                if let Some(slot) = self.slots.get_mut(conn) {
                    slot.generation = slot.generation.wrapping_add(1);
                    slot.offered = false;
                    let server = slot.server;
                    self.state_mut(server).forget(conn);
                }
                self.settle_rate(failed.segment, failed.wire_bytes);
                self.failed(conn, failed)?;
                self.assign()?;
            }
            Inbound::Returned { conn, segment } => {
                self.came_back(conn);
                self.settle_rate(segment, 0);
                let server = self.server_of(conn).unwrap_or(ServerId::new(0));
                self.setback(segment, server, Setback::Abandoned)?;
                self.offer(conn);
                self.assign()?;
            }
            Inbound::Written(report) => self.written(report)?,
            Inbound::Finalized(report) => self.finalized(report)?,
            Inbound::Control(control) => self.control(control)?,
            Inbound::JournalFailed(reason) => self.warn(JobWarning::JournalFailed { reason }),
            Inbound::RecoveryIndex(set) => self.index_read(*set)?,
        }
        Ok(())
    }

    fn server_of(&self, conn: ConnId) -> Option<ServerId> {
        self.slots.get(conn).map(|slot| slot.server)
    }

    fn state_mut(&mut self, server: ServerId) -> &mut ServerState {
        &mut self.servers[server.get() as usize]
    }

    fn set_open(&mut self, conn: ConnId, open: bool) {
        if let Some(slot) = self.slots.get_mut(conn)
            && slot.open != open
        {
            slot.open = open;
            if open {
                self.counters.open_connections += 1;
            } else {
                self.counters.open_connections = self.counters.open_connections.saturating_sub(1);
            }
        }
    }

    fn control(&mut self, control: Control) -> Result<(), Stop> {
        match control {
            // A job that waits for the slot remembers a pause for when the slot comes. A job past
            // its download takes none: the recovery volumes it fetches are post-processing,
            // which no pause holds, and a paused borrower would keep the slot from its holder.
            Control::Pause(ack) => {
                match self.state {
                    _ if !self.first_pass => {}
                    JobState::Downloading => {
                        self.enter(JobState::Paused)?;
                        self.direct_pause(true);
                        self.journal.flush();
                    }
                    JobState::Paused => {}
                    _ => self.start_paused = true,
                }
                let _ = ack.send(());
            }
            Control::Resume(ack) => {
                if self.state == JobState::Paused {
                    // The last report may be hours old, and the speed is measured from it.
                    self.publish();
                    self.direct_pause(false);
                    self.enter(JobState::Downloading)?;
                    self.last_progress = Instant::now();
                    self.assign()?;
                } else {
                    self.start_paused = false;
                }
                let _ = ack.send(());
            }
            Control::Cancel(ack) => {
                let _ = ack.send(());
                return Err(Stop::Cancelled);
            }
            Control::Suspend => return Err(Stop::Suspended),
            Control::Files(ask) => {
                let _ = ask.send(self.file_statuses());
            }
        }
        Ok(())
    }

    /// Every file of the job as the scheduler knows it.
    pub(crate) fn file_statuses(&self) -> Vec<FileStatus> {
        let plan = &self.job.plan;
        plan.files
            .iter()
            .zip(&self.files)
            .enumerate()
            .map(|(position, (entry, state))| {
                let file = FileIndex::new(position as u32);
                let listed = &plan.nzb.files[position];
                let segments = self.table.file(file);
                let count = |wanted: fn(&SegmentState) -> bool| {
                    u32::try_from(segments.iter().filter(|state| wanted(state)).count())
                        .unwrap_or(u32::MAX)
                };
                let done = count(|state| matches!(state, SegmentState::Done { .. }));
                let lost = count(|state| matches!(state, SegmentState::Missing { .. }));
                let untouched = count(|state| matches!(state, SegmentState::Pending(_)));
                let stage = if !entry.scheduled {
                    FileStage::Skipped
                } else if state.output.is_some() {
                    FileStage::Done
                } else if state.remaining == 0 && !state.finalizing {
                    FileStage::Missing
                } else if untouched == entry.segments {
                    FileStage::Queued
                } else {
                    FileStage::Downloading
                };
                let name = state
                    .name
                    .clone()
                    .or_else(|| {
                        state
                            .tally
                            .leader()
                            .and_then(|(_, claim)| claim.facts.name.clone())
                    })
                    .or_else(|| listed.name_guess.clone())
                    .unwrap_or_else(|| generated_file_name(position));
                FileStatus {
                    file,
                    name,
                    kind: listed.kind,
                    bytes: if entry.scheduled {
                        state.counted_bytes
                    } else {
                        entry.estimated_bytes
                    },
                    bytes_done: state.bytes_done,
                    segments: entry.segments.saturating_add(entry.gaps),
                    segments_done: done,
                    segments_missing: if entry.scheduled {
                        lost.saturating_add(entry.gaps)
                    } else {
                        0
                    },
                    stage,
                }
            })
            .collect()
    }

    /// Takes the speed limit the caller set last.
    fn retune_limit(&mut self) {
        let now = Instant::now();
        let limit = *self.resources.rate_limit.borrow_and_update();
        self.limiter = match (self.limiter.take(), limit) {
            (_, None) => None,
            (Some(mut bucket), Some(rate)) => {
                bucket.retune(rate, now);
                Some(bucket)
            }
            (None, Some(rate)) => Some(TokenBucket::new(rate, now)),
        };
    }

    /// Works out which servers can be given work and which outrank which.
    fn refresh(&mut self, now: Instant) {
        self.usable = self
            .servers
            .iter()
            .filter(|server| server.usable())
            .fold(ServerSet::default(), |set, server| set.with(server.id()));
        for server in &self.servers {
            self.outranking[server.id().get() as usize] = self
                .servers
                .iter()
                .filter(|other| {
                    other.available(now) && other.runtime.priority < server.runtime.priority
                })
                .fold(ServerSet::default(), |set, other| set.with(other.id()));
        }
    }

    /// Hands connections that waited out a backoff back to their servers, and notices servers
    /// that left the penalty box.
    fn housekeeping(&mut self, now: Instant) {
        while let Some(&Reverse((at, conn))) = self.delayed.peek() {
            if at > now {
                break;
            }
            self.delayed.pop();
            if let Some(slot) = self.slots.get_mut(conn) {
                slot.cooling = false;
            }
            self.offer(conn);
        }
        for server in &mut self.servers {
            server.end_penalty(now);
        }
        self.regain_connections(now);
        self.refresh(now);
    }

    /// Puts a connection in its server's list of free connections if it has room for another
    /// request, is not waiting out a backoff, and its server still has use for it. A connection
    /// is in the list at most once, however much room it has.
    fn offer(&mut self, conn: ConnId) {
        let Some(slot) = self.slots.get_mut(conn) else {
            return;
        };
        let server = &mut self.servers[slot.server.get() as usize];
        if slot.offered
            || slot.parked
            || slot.cooling
            || slot.in_flight >= slot.depth
            || !server.usable()
        {
            return;
        }
        server.make_idle(conn, slot.open);
        slot.offered = true;
    }

    /// An assignment of `conn` is settled, one way or another.
    fn came_back(&mut self, conn: ConnId) {
        if let Some(slot) = self.slots.get_mut(conn) {
            slot.in_flight = slot.in_flight.saturating_sub(1);
        }
    }

    /// An article, or the news that there is none, came back on `conn`.
    fn answered(&mut self, conn: ConnId) {
        self.last_progress = Instant::now();
        if let Some(slot) = self.slots.get_mut(conn) {
            slot.failures = 0;
            let server = &mut self.servers[slot.server.get() as usize];
            let was_penalised = server.penalty_until().is_some();
            server.note_answer();
            if was_penalised {
                self.refresh(Instant::now());
            }
        }
    }

    /// Hands segments to free connections while there is work and the job is
    /// running. A paused job hands out nothing; the fetches under way finish.
    fn assign(&mut self) -> Result<(), Stop> {
        let now = Instant::now();
        self.housekeeping(now);
        self.rate_wait = None;
        if self.state != JobState::Downloading {
            return Ok(());
        }
        for position in 0..self.order.len() {
            let server = self.order[position];
            let at = server.get() as usize;
            while self.servers[at].available(now) && self.servers[at].has_idle() {
                if let Some(wait) = self.limiter.as_mut().and_then(|bucket| bucket.wait(now)) {
                    self.rate_wait = Some(now + wait);
                    return Ok(());
                }
                let table = &self.table;
                let Some(segment) = self.queue.next_for(server, self.outranking[at], |segment| {
                    matches!(table.get(segment), Some(SegmentState::Pending(_)))
                }) else {
                    break;
                };
                let Some(conn) = self.servers[at].take_idle() else {
                    return Err(internal("a server with a free connection has none"));
                };
                if let Some(slot) = self.slots.get_mut(conn) {
                    slot.offered = false;
                }
                self.hand_out(conn, server, segment)?;
                self.offer(conn);
            }
        }
        Ok(())
    }

    fn hand_out(&mut self, conn: ConnId, server: ServerId, segment: SegRef) -> Result<(), Stop> {
        let listed = self.listed_segment(segment)?;
        if !matches!(self.table.get(segment), Some(SegmentState::Pending(_))) {
            return Err(internal("a queued segment is not pending"));
        }
        self.table.start(segment, server)?;
        if let Some(bucket) = &mut self.limiter {
            bucket.start(segment, listed.1);
        }
        let file = &self.job.plan.files[segment.file.index()];
        let generation = self.slots.get(conn).map_or(0, |slot| slot.generation);
        let assignment = Assignment {
            generation,
            segment,
            article: listed.0,
            group: file.group.clone(),
            articles: file.articles(),
            deadline: self.tuning.article_deadline(listed.1),
        };
        let sent = self
            .slots
            .get(conn)
            .and_then(|slot| slot.mailbox.as_ref())
            .map(|mailbox| mailbox.try_send(assignment));
        match sent {
            Some(Ok(())) => {
                if let Some(slot) = self.slots.get_mut(conn) {
                    slot.in_flight += 1;
                }
                Ok(())
            }
            Some(Err(TrySendError::Closed(_) | TrySendError::Full(_))) | None => Err(internal(
                "a free connection did not take the article it was given",
            )),
        }
    }

    /// A segment's message-id and the NZB's size for it.
    fn listed_segment(&self, segment: SegRef) -> Result<(ArticleId, u64), Stop> {
        self.job
            .plan
            .nzb
            .files
            .get(segment.file.index())
            .and_then(|file| file.segments.get(segment.segment.index()))
            .and_then(|listed| Some((ArticleId::parse(listed.message_id.as_str())?, listed.bytes)))
            .ok_or_else(|| internal("a queued segment is not in the NZB"))
    }

    fn enter(&mut self, to: JobState) -> Result<(), Stop> {
        let from = self.state;
        self.stage_fraction = None;
        self.state = from
            .transition(to)
            .map_err(|error| Stop::Failed(JobError::Internal(error.to_string())))?;
        self.event(JobEvent::StateChanged { from, to });
        self.publish();
        Ok(())
    }

    fn event(&self, event: JobEvent) {
        let _ = self.events.send(event);
    }

    fn warn(&self, warning: JobWarning) {
        self.event(JobEvent::Warning(warning));
    }

    /// Sends the job's progress. Its speed is measured only while its connections fetch.
    fn publish(&mut self) {
        let fetching = self.state == JobState::Downloading && !self.tasks.is_empty();
        let rate = self
            .meter
            .sample(Instant::now(), self.counters.bytes_done, fetching);
        self.job
            .reservation
            .wrote(self.counters.bytes_done.saturating_sub(self.bytes_at_start));
        self.direct_remaining();
        let counters = &self.counters;
        let snapshot = Progress {
            state: self.state,
            bytes_total: counters.bytes_total,
            bytes_done: counters.bytes_done,
            bytes_per_sec: rate,
            segments_total: self.job.plan.segments_total,
            segments_done: counters.segments_done,
            segments_missing: counters.segments_missing,
            connections_active: u16::try_from(counters.open_connections).unwrap_or(u16::MAX),
            stage_fraction: self.stage_fraction,
            first_pass: self.first_pass,
            // The first pass gives up its seat before entering the post gate.
            // Only a recovery fetch can take another seat after that.
            fetching_recovery: !self.first_pass
                && self.seat.is_some()
                && self.state == JobState::Downloading,
            waiting_to_post: self.waiting_to_post,
            stopped_after: self.stopped_after.filter(|_| self.state.is_terminal()),
            server_bytes: self
                .servers
                .iter()
                .map(|server| server.stats.bytes_fetched)
                .collect(),
            server_articles: self
                .servers
                .iter()
                .map(|server| ServerArticles {
                    fetched: server.stats.articles_fetched,
                    missing: server.stats.articles_missing,
                })
                .collect(),
        };
        self.progress.send_replace(snapshot);
    }
}

/// Completes when the seat's turn changes, or never when there is no seat.
async fn turn_changed(seat: &mut Option<Seat>) {
    match seat {
        Some(seat) => seat.changed().await,
        None => std::future::pending().await,
    }
}

/// Completes at `at`, or never when there is no time to wait for.
async fn sleep_until(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

fn unrepairable(needed: u32, available: u32) -> Stop {
    Stop::Failed(JobError::Unrepairable { needed, available })
}

fn internal(what: &str) -> Stop {
    Stop::Failed(JobError::Internal(what.to_owned()))
}
