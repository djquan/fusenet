//! The scheduler task: the one owner of a job's segment state.
//!
//! Connection tasks ask it for work, writer threads report to it, and the caller's pause and
//! cancel arrive as messages to it. Everything it decides happens in plain synchronous
//! handlers, one message at a time, so there is no lock to take and no state to race on.

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use fusenet_nntp::ArticleId;
use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, broadcast, mpsc, watch};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::Instant;

use crate::buffers::BufferPool;
use crate::config::ByteRate;
use crate::connection;
use crate::error::JobError;
use crate::events::{JobEvent, JobWarning, MissingReason, Progress, ServerFailure};
use crate::finish::{self, PublishError};
use crate::ids::{FileIndex, JobId, SegmentIndex, ServerId};
use crate::journal::Journal;
use crate::layout::{self, Placed};
use crate::limiter::TokenBucket;
use crate::messages::{
    Assignment, ConnId, Control, Failed, FinalFile, FinalizeReport, Finished, Inbound, Phase,
    WriteReport, WriterCommand,
};
use crate::names::{NameRegistry, generated_file_name};
use crate::options::PostProcess;
use crate::plan::Plan;
use crate::report::{JobReport, MissingSegment, OutputFile, StageTimings};
use crate::resume::Resume;
use crate::segments::{
    BadMove, FactsId, Fate, SegRef, SegmentState, SegmentTable, ServerSet, Setback, WorkQueue,
};
use crate::servers::{ServerRuntime, ServerState, Verdict};
use crate::state::JobState;
use crate::tally::{OVERFLOW, Tally};
use crate::tuning::{Tuning, jittered, mix};
use crate::workdir::WorkDir;
use crate::writer;

/// How often progress is published.
const TICK: Duration = Duration::from_millis(200);

/// How long connections get to say goodbye when a job ends normally.
const GOODBYE: Duration = Duration::from_secs(2);

/// Writer threads per job. Files are sharded across them, so one file's handle has one owner.
const WRITERS: usize = 2;

/// Buffers per connection: one being decoded into, and two queued for or being written (the
/// write queue bound of PLAN 7.4).
const BUFFERS_PER_CONNECTION: usize = 3;

/// What the engine lends a job for its whole life.
pub(crate) struct Resources {
    /// By server id, which is the server's position in the configuration.
    pub(crate) servers: Vec<ServerRuntime>,
    /// One permit: the engine runs one job at a time, so no server sees more connections than
    /// its limit.
    pub(crate) turn: Arc<Semaphore>,
    pub(crate) shutdown: watch::Receiver<bool>,
    pub(crate) tuning: Tuning,
    pub(crate) rate_limit: Option<ByteRate>,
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
    pub(crate) plan: Plan,
    pub(crate) work: WorkDir,
    /// What an earlier run left in the work directory.
    pub(crate) resume: Resume,
}

/// Why the job stopped before it finished.
enum Stop {
    Failed(JobError),
    Cancelled,
    Interrupted,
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
    /// Never given work again: the server allows fewer connections than were configured.
    parked: bool,
    /// Failures in a row, for this connection's backoff.
    failures: u32,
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
    /// What the file adds to `bytes_total` right now.
    counted_bytes: u64,
    /// Where every decoded article of the file was written, to check the file is whole.
    placed: Vec<Placed>,
    /// The smallest buffer class worth giving this file's articles: what an article of it
    /// outgrew its NZB size for.
    size_floor: usize,
    output: Option<FinalFile>,
}

#[derive(Default)]
struct Counters {
    bytes_total: u64,
    bytes_done: u64,
    segments_done: u32,
    segments_missing: u32,
    /// Scheduled listed segments that are neither written nor missing.
    unresolved: u32,
    /// Files whose finalize request has no answer yet.
    finalizing: u32,
    open_connections: u32,
    /// Connections that have an article to fetch.
    fetching: u32,
    /// Segments decoded and not yet written.
    writing: u32,
    /// Files whose articles wrote the same bytes twice, or left bytes nobody accounts for.
    inconsistent_files: u32,
}

/// A moving average of decoded bytes per second.
struct RateMeter {
    at: Instant,
    bytes: u64,
    rate: f64,
}

impl RateMeter {
    fn new() -> Self {
        Self {
            at: Instant::now(),
            bytes: 0,
            rate: 0.0,
        }
    }

    fn update(&mut self, bytes: u64) -> u64 {
        let now = Instant::now();
        let seconds = now.duration_since(self.at).as_secs_f64();
        if seconds >= 0.05 {
            let instant = bytes.saturating_sub(self.bytes) as f64 / seconds;
            self.rate = if self.rate == 0.0 {
                instant
            } else {
                0.8 * self.rate + 0.2 * instant
            };
            self.at = now;
            self.bytes = bytes;
        }
        self.rate as u64
    }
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
    pool: BufferPool,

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
    turn: Option<OwnedSemaphorePermit>,

    counters: Counters,
    meter: RateMeter,
    started: Instant,
    /// When an article last arrived or was answered for, or the job last started or resumed.
    last_progress: Instant,
    /// The caller cancelled while the job was closing, which `complete` then honours.
    cancel_requested: bool,
    journal: Journal,
    /// Files whose records from an earlier run are void.
    journal_lost: Vec<FileIndex>,
    /// Segments an earlier run left in their files.
    resumed: u32,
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
        let mut files: Vec<FileState> = plan.files.iter().map(|_| FileState::default()).collect();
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
        let initial = Progress::new(JobState::Queued, counters.bytes_total, plan.segments_total);
        let _ = wiring.progress.send_replace(initial);
        let tuning = resources.tuning.clone();
        let limiter = resources
            .rate_limit
            .map(|rate| TokenBucket::new(rate, Instant::now()));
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
            pool: BufferPool::new(0),
            outranking: vec![ServerSet::default(); servers.len()],
            servers,
            order,
            usable: ServerSet::default(),
            slots: Vec::new(),
            delayed: BinaryHeap::new(),
            tasks: JoinSet::new(),
            writer_senders: Vec::new(),
            writer_joins: Vec::new(),
            turn: None,
            counters,
            meter: RateMeter::new(),
            started: Instant::now(),
            last_progress: Instant::now(),
            cancel_requested: false,
            journal,
            journal_lost: Vec::new(),
            resumed: 0,
            whole_at_start: Vec::new(),
            limiter,
            rate_wait: None,
            seed: RandomState::new().hash_one(0u8),
        };
        scheduler.refresh(Instant::now());
        scheduler.restore();
        scheduler
    }

    /// Takes over what an earlier run left in its files: those segments are done, as if they
    /// had just been written.
    fn restore(&mut self) {
        let resume = std::mem::take(&mut self.job.resume);
        for restored in resume.files {
            let file = restored.file;
            for kept in restored.kept {
                let segment = SegRef {
                    file,
                    segment: kept.segment,
                };
                let state = &mut self.files[file.index()];
                let vote = state.tally.vote(kept.facts, kept.segment);
                if vote == OVERFLOW || self.table.restore(segment, vote).is_err() {
                    continue;
                }
                state.placed.push(Placed {
                    segment: kept.segment,
                    offset: kept.offset,
                    len: kept.len,
                    claim: vote,
                });
                state.created = true;
                state.remaining = state.remaining.saturating_sub(1);
                self.counters.segments_done += 1;
                self.counters.bytes_done += u64::from(kept.len);
                self.counters.unresolved = self.counters.unresolved.saturating_sub(1);
                self.resumed += 1;
            }
            self.recount_bytes(file);
            if self.files[file.index()].remaining == 0 {
                self.whole_at_start.push(file);
            }
        }
        self.journal_lost = resume.lost;
        self.meter.bytes = self.counters.bytes_done;
    }

    /// Runs the job to its end.
    pub(crate) async fn run(mut self) -> Result<JobReport, JobError> {
        match self.drive().await {
            Ok(()) => self.complete().await,
            Err(stop) => self.stop(stop).await,
        }
    }

    async fn drive(&mut self) -> Result<(), Stop> {
        let start_paused = self.await_turn().await?;
        self.started = Instant::now();
        self.last_progress = self.started;
        self.enter(JobState::Downloading)?;
        if self.job.post_process != PostProcess::DownloadOnly {
            self.warn(JobWarning::PostProcessingUnavailable {
                requested: self.job.post_process,
            });
        }
        self.start_writers();
        self.start_connections();
        self.resume_from_earlier_run()?;
        if start_paused {
            self.enter(JobState::Paused)?;
        }
        self.assign()?;
        let mut tick = tokio::time::interval(TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            if *self.resources.shutdown.borrow() {
                return Err(Stop::Interrupted);
            }
            if self.state == JobState::Downloading && self.is_done() {
                return Ok(());
            }
            let wake = self.next_wake();
            tokio::select! {
                message = self.inbox.recv() => match message {
                    Some(message) => self.handle(message)?,
                    None => return Err(internal("the job's inbox closed")),
                },
                _ = tick.tick() => self.publish(),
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
                () = sleep_until(wake) => self.assign()?,
            }
            self.check_stall()?;
        }
    }

    /// Tells the journal and the caller what the earlier run left, and settles the files that
    /// were whole when it ended.
    fn resume_from_earlier_run(&mut self) -> Result<(), Stop> {
        for file in std::mem::take(&mut self.journal_lost) {
            self.journal.reset(file.get());
        }
        if self.resumed > 0 {
            self.event(JobEvent::Resumed {
                segments: self.resumed,
                bytes: self.counters.bytes_done,
            });
        }
        for file in std::mem::take(&mut self.whole_at_start) {
            self.finalize_file(file, true)?;
        }
        Ok(())
    }

    /// Waits for the engine's turn. A queued job can be cancelled and interrupted, and can be
    /// asked to pause: the answer says whether it was, so the job starts paused.
    async fn await_turn(&mut self) -> Result<bool, Stop> {
        let turn = Arc::clone(&self.resources.turn).acquire_owned();
        tokio::pin!(turn);
        let mut paused = false;
        loop {
            if *self.resources.shutdown.borrow() {
                return Err(Stop::Interrupted);
            }
            tokio::select! {
                permit = &mut turn => {
                    self.turn = Some(permit.map_err(|_| internal("the engine's queue closed"))?);
                    return Ok(paused);
                }
                message = self.inbox.recv() => match message {
                    Some(Inbound::Control(Control::Cancel(ack))) => {
                        let _ = ack.send(());
                        return Err(Stop::Cancelled);
                    }
                    Some(Inbound::Control(Control::Pause(ack))) => {
                        paused = true;
                        let _ = ack.send(());
                    }
                    Some(Inbound::Control(Control::Resume(ack))) => {
                        paused = false;
                        let _ = ack.send(());
                    }
                    Some(_) => {}
                    None => return Err(internal("the job's inbox closed")),
                },
                _ = self.resources.shutdown.changed() => {
                    if *self.resources.shutdown.borrow() {
                        return Err(Stop::Interrupted);
                    }
                }
            }
        }
    }

    fn is_done(&self) -> bool {
        self.counters.unresolved == 0 && self.counters.finalizing == 0
    }

    fn start_writers(&mut self) {
        for _ in 0..WRITERS {
            let (sender, receiver) = std::sync::mpsc::channel();
            self.writer_joins.push(writer::spawn(
                receiver,
                self.inbox_tx.clone(),
                self.job.work.partial.clone(),
                self.job.work.files.clone(),
            ));
            self.writer_senders.push(sender);
        }
    }

    /// Starts the connection tasks of every server. They hold no socket until they are given
    /// an article, so a fill server that is never asked never connects.
    fn start_connections(&mut self) {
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
            for _ in 0..self.servers[position].target() {
                let conn = self.slots.len();
                let (mailbox_tx, mailbox_rx) = mpsc::channel(1);
                let context = connection::Context {
                    id: conn,
                    connector: Arc::clone(&runtime.connector),
                    inbox: self.inbox_tx.clone(),
                    writers: Arc::clone(&writers),
                    idle_hangup,
                };
                self.tasks.spawn(connection::run(context, mailbox_rx));
                self.slots.push(Slot {
                    server: runtime.id,
                    mailbox: Some(mailbox_tx),
                    open: false,
                    parked: false,
                    failures: 0,
                });
                self.servers[position].make_idle(conn, false);
            }
        }
        self.pool = BufferPool::new(self.slots.len() * BUFFERS_PER_CONNECTION);
    }

    fn handle(&mut self, message: Inbound) -> Result<(), Stop> {
        match message {
            Inbound::Connected { conn } => {
                self.set_open(conn, true);
                if let Some(server) = self.server_of(conn) {
                    self.state_mut(server).note_connected();
                }
            }
            Inbound::Disconnected { conn } => {
                self.set_open(conn, false);
                if let Some(server) = self.server_of(conn) {
                    self.state_mut(server).note_hung_up(conn);
                }
            }
            Inbound::Ready { conn, finished } => {
                self.counters.fetching = self.counters.fetching.saturating_sub(1);
                self.charge_actual(&finished);
                self.answered(conn);
                self.finished(conn, finished)?;
                self.make_idle(conn);
                self.assign()?;
            }
            Inbound::Failed { conn, failed } => {
                self.counters.fetching = self.counters.fetching.saturating_sub(1);
                self.settle_rate(failed.segment, failed.wire_bytes);
                self.failed(conn, failed)?;
                self.assign()?;
            }
            Inbound::Written(report) => self.written(report)?,
            Inbound::Finalized(report) => self.finalized(report)?,
            Inbound::Control(control) => self.control(control)?,
            Inbound::JournalFailed(reason) => self.warn(JobWarning::JournalFailed { reason }),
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
            Control::Pause(ack) => {
                if self.state == JobState::Downloading {
                    self.enter(JobState::Paused)?;
                    self.journal.flush();
                }
                let _ = ack.send(());
            }
            Control::Resume(ack) => {
                if self.state == JobState::Paused {
                    self.enter(JobState::Downloading)?;
                    self.last_progress = Instant::now();
                    self.assign()?;
                }
                let _ = ack.send(());
            }
            Control::Cancel(ack) => {
                let _ = ack.send(());
                return Err(Stop::Cancelled);
            }
        }
        Ok(())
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
            self.make_idle(conn);
        }
        self.refresh(now);
    }

    /// A connection has nothing to do. It is free to take an article unless its server has no
    /// use for it any more.
    fn make_idle(&mut self, conn: ConnId) {
        let Some(slot) = self.slots.get(conn) else {
            return;
        };
        let server = &mut self.servers[slot.server.get() as usize];
        if !slot.parked && server.usable() {
            server.make_idle(conn, slot.open);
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

    /// Hands segments to free connections while there is work, a free buffer and the job is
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
                if !self.pool.has_room() {
                    return Ok(());
                }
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
                self.hand_out(conn, server, segment)?;
            }
        }
        Ok(())
    }

    fn hand_out(&mut self, conn: ConnId, server: ServerId, segment: SegRef) -> Result<(), Stop> {
        let listed = self.listed_segment(segment)?;
        if !matches!(self.table.get(segment), Some(SegmentState::Pending(_))) {
            return Err(internal("a queued segment is not pending"));
        }
        let wanted = usize::try_from(listed.1)
            .unwrap_or(usize::MAX)
            .max(self.files[segment.file.index()].size_floor);
        let Some(buffer) = self.pool.take(wanted) else {
            return Err(internal("the buffer pool has no room after saying it has"));
        };
        self.table.start(segment, server)?;
        if let Some(bucket) = &mut self.limiter {
            bucket.take(listed.1);
        }
        let file = &self.job.plan.files[segment.file.index()];
        let assignment = Assignment {
            segment,
            article: listed.0,
            group: file.group.clone(),
            multi_segment: file.is_multi_segment(),
            buffer,
            deadline: self.tuning.article_deadline(listed.1),
        };
        let sent = self
            .slots
            .get(conn)
            .and_then(|slot| slot.mailbox.as_ref())
            .map(|mailbox| mailbox.try_send(assignment));
        match sent {
            Some(Ok(())) => {
                self.counters.fetching += 1;
                Ok(())
            }
            Some(Err(TrySendError::Closed(_) | TrySendError::Full(_))) | None => Err(internal(
                "a free connection did not take the article it was given",
            )),
        }
    }

    /// The article that `finished` reports cost what it cost; the limit was charged the NZB's
    /// size for it.
    fn charge_actual(&mut self, finished: &Finished) {
        let (Finished::Decoded {
            segment,
            wire_bytes,
            ..
        }
        | Finished::Missing {
            segment,
            wire_bytes,
            ..
        }) = finished;
        self.settle_rate(*segment, *wire_bytes);
    }

    fn settle_rate(&mut self, segment: SegRef, wire_bytes: u64) {
        if self.limiter.is_none() {
            return;
        }
        if let Ok((_, listed)) = self.listed_segment(segment)
            && let Some(bucket) = &mut self.limiter
        {
            bucket.settle(listed, wire_bytes);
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

    fn finished(&mut self, conn: ConnId, finished: Finished) -> Result<(), Stop> {
        let server = self.server_of(conn).unwrap_or(ServerId::new(0));
        match finished {
            Finished::Decoded {
                segment,
                facts,
                offset,
                len,
                wire_bytes,
                refetched,
            } => {
                let file = &mut self.files[segment.file.index()];
                let vote = file.tally.vote(facts, segment.segment);
                file.placed.push(Placed {
                    segment: segment.segment,
                    offset,
                    len: u32::try_from(len).unwrap_or(u32::MAX),
                    claim: vote,
                });
                if refetched {
                    file.size_floor = file.size_floor.max(len);
                }
                self.table.decoded(segment, vote)?;
                self.counters.writing += 1;
                let stats = &mut self.state_mut(server).stats;
                stats.articles_fetched += 1;
                stats.bytes_fetched += wire_bytes;
                if refetched {
                    self.warn(JobWarning::ArticleLargerThanListed {
                        file: segment.file,
                        segment: segment.segment,
                    });
                }
                self.recount_bytes(segment.file);
            }
            Finished::Missing {
                segment,
                reason,
                buffer,
                wire_bytes,
            } => {
                self.pool.put(buffer);
                let stats = &mut self.state_mut(server).stats;
                stats.articles_missing += 1;
                stats.bytes_fetched += wire_bytes;
                self.setback(segment, server, Setback::Answered(reason))?;
            }
        }
        Ok(())
    }

    /// A segment did not come from `server`. It goes to the next server that has not been
    /// asked, or it is missing.
    fn setback(&mut self, segment: SegRef, server: ServerId, setback: Setback) -> Result<(), Stop> {
        let fate = self.table.setback(
            segment,
            server,
            setback,
            self.tuning.transient_retries,
            self.usable,
        )?;
        match fate {
            Fate::Requeued { tried } => match setback {
                Setback::Answered(_) => self.queue.push_back(segment, tried),
                Setback::Transient => {
                    if !tried.contains(server) {
                        self.state_mut(server).stats.retries += 1;
                    }
                    self.queue.push_front(segment, tried);
                }
                Setback::Abandoned => self.queue.push_front(segment, tried),
            },
            Fate::Lost(reason) => self.resolve_missing(segment, reason)?,
        }
        Ok(())
    }

    /// A connection could not bring its article. What that says about the segment, the
    /// connection and the server depends on how far it got and on what the failure was.
    fn failed(&mut self, conn: ConnId, failed: Failed) -> Result<(), Stop> {
        let now = Instant::now();
        let Some(server_id) = self.slots.get(conn).map(|slot| slot.server) else {
            return Err(internal("a connection that is not in the table failed"));
        };
        let at = server_id.get() as usize;
        self.pool.put(failed.buffer);
        self.servers[at].stats.bytes_fetched += failed.wire_bytes;
        let failure = failed.failure;
        let mut backs_off = true;
        let setback = match (&failure, failed.phase) {
            (ServerFailure::AuthFailed(_) | ServerFailure::Protocol(_), Phase::Connecting) => {
                self.disable(server_id, failure.clone())?;
                backs_off = false;
                Setback::Abandoned
            }
            (ServerFailure::ConnectionLimit(_), _) => {
                backs_off = self.connection_limit(conn, server_id);
                Setback::Abandoned
            }
            (_, Phase::Connecting) => Setback::Abandoned,
            (_, Phase::Fetching) => Setback::Transient,
        };
        if backs_off && self.servers[at].usable() {
            self.slot_failed(conn, server_id, &failure, now)?;
        }
        self.setback(failed.segment, server_id, setback)
    }

    /// A connection of `server` failed in a way that may pass: it waits, and so does the
    /// server if this was one failure too many.
    fn slot_failed(
        &mut self,
        conn: ConnId,
        server: ServerId,
        failure: &ServerFailure,
        now: Instant,
    ) -> Result<(), Stop> {
        let at = server.get() as usize;
        let verdict = self.servers[at].note_failure(failure, now, &self.tuning);
        if !self.servers[at].reported_failing {
            self.servers[at].reported_failing = true;
            self.warn(JobWarning::ConnectionLost {
                server,
                failure: failure.clone(),
            });
        }
        match verdict {
            Verdict::Retry => {}
            Verdict::Penalise(duration) => {
                self.warn(JobWarning::ServerPenalised { server, duration });
                self.refresh(now);
            }
            Verdict::Disable => self.disable(server, failure.clone())?,
        }
        if let Some(slot) = self.slots.get_mut(conn) {
            slot.failures += 1;
            let key = mix(self.seed ^ mix(u64::from(server.get()) << 32 | conn as u64))
                ^ u64::from(slot.failures);
            let wait = jittered(self.tuning.backoff(slot.failures), key);
            self.delayed.push(Reverse((now + wait, conn)));
        }
        Ok(())
    }

    /// The server refused a connection for having too many. Returns whether the connection is
    /// to try again, which it does when it is the last one the server allows.
    fn connection_limit(&mut self, conn: ConnId, server: ServerId) -> bool {
        let at = server.get() as usize;
        let parked = self.servers[at].note_connection_limit();
        self.warn(JobWarning::ConnectionLimit {
            server,
            connections: self.servers[at].target(),
        });
        if parked && let Some(slot) = self.slots.get_mut(conn) {
            slot.parked = true;
        }
        !parked
    }

    /// The job will not use the server again. What it alone could still serve is lost, and
    /// the job fails if no server is left.
    fn disable(&mut self, server: ServerId, failure: ServerFailure) -> Result<(), Stop> {
        let at = server.get() as usize;
        if !self.servers[at].usable() {
            return Ok(());
        }
        self.servers[at].disable(failure.clone());
        self.event(JobEvent::ServerUnavailable {
            server,
            reason: failure,
        });
        self.refresh(Instant::now());
        if self.usable.is_empty() && self.counters.unresolved > self.counters.writing {
            return Err(self.all_servers_failed());
        }
        for segment in self.queue.drain_exhausted(self.usable) {
            let reason = self.table.exhaust(segment)?;
            self.resolve_missing(segment, reason)?;
        }
        Ok(())
    }

    fn all_servers_failed(&self) -> Stop {
        let failures = self
            .servers
            .iter()
            .map(|server| {
                let failure = server.last_failure.clone().unwrap_or_else(|| {
                    ServerFailure::Unreachable("no connection could be made".into())
                });
                (server.id(), failure)
            })
            .collect();
        Stop::Failed(JobError::AllServersFailed { failures })
    }

    /// Fails the job when no article has come in for too long while there is still work: every
    /// server it could use is backing off, in the penalty box, or failing every request.
    fn check_stall(&mut self) -> Result<(), Stop> {
        if self.state != JobState::Downloading || self.counters.unresolved == 0 {
            return Ok(());
        }
        if self.rate_wait.is_some() {
            self.last_progress = Instant::now();
            return Ok(());
        }
        if Instant::now().duration_since(self.last_progress) < self.tuning.stall_limit {
            return Ok(());
        }
        let stuck: Vec<ServerId> = self
            .servers
            .iter()
            .filter(|server| server.usable())
            .map(ServerState::id)
            .collect();
        for server in stuck {
            let reason = self.servers[server.get() as usize]
                .last_failure
                .clone()
                .unwrap_or_else(|| ServerFailure::Unreachable("nothing arrived".into()));
            self.event(JobEvent::ServerUnavailable { server, reason });
        }
        Err(self.all_servers_failed())
    }

    /// When the scheduler next has something to do without being told: a connection leaves its
    /// backoff, a server leaves the penalty box, or the job has waited too long.
    fn next_wake(&self) -> Option<Instant> {
        let now = Instant::now();
        let backoffs = self.delayed.peek().map(|Reverse((at, _))| *at);
        let penalties = self
            .servers
            .iter()
            .filter_map(ServerState::penalty_until)
            .filter(|&until| until > now);
        let stall = (self.state == JobState::Downloading && self.counters.unresolved > 0)
            .then(|| self.last_progress + self.tuning.stall_limit);
        backoffs
            .into_iter()
            .chain(penalties)
            .chain(stall)
            .chain(self.rate_wait)
            .min()
    }

    /// A segment that will not be in its file.
    fn resolve_missing(&mut self, segment: SegRef, reason: MissingReason) -> Result<(), Stop> {
        self.counters.segments_missing += 1;
        self.counters.unresolved = self.counters.unresolved.saturating_sub(1);
        self.event(JobEvent::SegmentMissing {
            file: segment.file,
            segment: segment.segment,
            reason,
        });
        self.segment_resolved(segment.file)
    }

    /// One more segment of the file is settled; finalize the file when none is left.
    fn segment_resolved(&mut self, file: FileIndex) -> Result<(), Stop> {
        let state = &mut self.files[file.index()];
        state.remaining = state.remaining.saturating_sub(1);
        if state.remaining == 0 && state.created {
            self.finalize_file(file, true)?;
        }
        Ok(())
    }

    fn written(&mut self, report: WriteReport) -> Result<(), Stop> {
        self.pool.put(report.buffer);
        if let Err(failure) = report.result {
            return Err(Stop::Failed(JobError::from_io(
                failure.path,
                failure.source,
            )));
        }
        self.counters.writing = self.counters.writing.saturating_sub(1);
        self.last_progress = Instant::now();
        let facts = self.table.written(report.segment)?;
        self.files[report.segment.file.index()].created = true;
        if facts == OVERFLOW {
            self.table.outlier(report.segment, ServerSet::default())?;
            self.resolve_missing(report.segment, MissingReason::Outlier)?;
        } else {
            self.journal_done(report.segment, report.offset, report.len);
            self.counters.segments_done += 1;
            self.counters.bytes_done += report.len as u64;
            self.counters.unresolved = self.counters.unresolved.saturating_sub(1);
            self.segment_resolved(report.segment.file)?;
        }
        self.assign()
    }

    /// The bytes of a segment are in its file: the journal says so.
    fn journal_done(&mut self, segment: SegRef, offset: u64, len: usize) {
        let Some(SegmentState::Writing { facts, .. } | SegmentState::Done { facts, .. }) =
            self.table.get(segment)
        else {
            return;
        };
        let Some(claim) = self.files[segment.file.index()].tally.claim(facts) else {
            return;
        };
        let len = u32::try_from(len).unwrap_or(u32::MAX);
        self.journal.done(
            segment.file.get(),
            segment.segment.get(),
            &claim.facts,
            offset,
            len,
        );
    }

    /// A file is in `files/`: the journal says where.
    fn journal_finalized(&self, file: FileIndex, output: &FinalFile) {
        if let Some(name) = output.path.file_name() {
            self.journal
                .finalized(file.get(), name.to_string_lossy().into_owned(), output.size);
        }
    }

    fn finalized(&mut self, report: FinalizeReport) -> Result<(), Stop> {
        self.counters.finalizing = self.counters.finalizing.saturating_sub(1);
        match report.result {
            Ok(file) => {
                self.journal_finalized(report.file, &file);
                self.files[report.file.index()].output = Some(file);
                Ok(())
            }
            Err(failure) => Err(Stop::Failed(JobError::from_io(
                failure.path,
                failure.source,
            ))),
        }
    }

    /// Settles a file: the majority names it and sizes it, the minority is asked for again
    /// from another server or rejected, and its writer gives the partial file its final name
    /// and size. With `refetch` false nothing is asked for again: the job is stopping.
    fn finalize_file(&mut self, file: FileIndex, refetch: bool) -> Result<(), Stop> {
        let Some((leader, name, size)) = self.files[file.index()]
            .tally
            .leader()
            .map(|(id, claim)| (id, claim.facts.name.clone(), claim.facts.size))
        else {
            return Err(internal("a file that was written has no votes"));
        };
        let outliers: Vec<usize> = self
            .table
            .file(file)
            .iter()
            .enumerate()
            .filter_map(|(position, state)| match state {
                SegmentState::Done { facts, .. } if *facts != leader => Some(position),
                _ => None,
            })
            .collect();
        let mut asked_again = false;
        for &position in &outliers {
            let segment = SegRef {
                file,
                segment: SegmentIndex::new(position as u32),
            };
            asked_again |= self.reject_outlier(segment, refetch)?;
        }
        if !outliers.is_empty() {
            self.warn(JobWarning::DisputedFileLayout {
                file,
                rejected_segments: outliers.len() as u32,
            });
        }
        if asked_again {
            return Ok(());
        }
        if self.files[file.index()].remaining == 0 {
            self.check_layout(file, leader, size);
        }
        self.files[file.index()].placed = Vec::new();
        let name = match name {
            Some(name) => name,
            None => {
                self.warn(JobWarning::UnsafeFileName { file });
                generated_file_name(file.index())
            }
        };
        let name = self.names.claim(&name);
        let guess = self.job.plan.nzb.files[file.index()].name_guess.clone();
        if let Some(from) = guess.filter(|guess| *guess != name) {
            self.event(JobEvent::FileRenamed {
                file,
                from,
                to: name.clone(),
            });
        }
        self.files[file.index()].finalizing = true;
        self.counters.finalizing += 1;
        self.set_counted_bytes(file, size);
        let shard = file.index() % self.writer_senders.len().max(1);
        let sent = self
            .writer_senders
            .get(shard)
            .map(|writer| writer.send(WriterCommand::Finalize { file, name, size }));
        match sent {
            Some(Ok(())) => Ok(()),
            _ => Err(internal("a writer stopped before its files were finalized")),
        }
    }

    /// The article of a segment disagrees with the rest of its file. Another server gets to
    /// try if there is one that has not delivered it; else it is missing. Returns whether it
    /// was asked for again.
    fn reject_outlier(&mut self, segment: SegRef, refetch: bool) -> Result<bool, Stop> {
        let usable = if refetch {
            self.usable
        } else {
            ServerSet::default()
        };
        let Some(SegmentState::Done { facts, .. }) = self.table.get(segment) else {
            return Err(internal("an outlier is not in its file"));
        };
        let fate = self.table.outlier(segment, usable)?;
        let state = &mut self.files[segment.file.index()];
        let at = state
            .placed
            .iter()
            .position(|placed| placed.segment == segment.segment);
        let len = at.map_or(0, |at| u64::from(state.placed.swap_remove(at).len));
        self.counters.segments_done = self.counters.segments_done.saturating_sub(1);
        match fate {
            Fate::Requeued { tried } => {
                state.tally.retract(facts);
                state.remaining += 1;
                self.counters.bytes_done = self.counters.bytes_done.saturating_sub(len);
                self.counters.unresolved += 1;
                self.queue.push_back(segment, tried);
                Ok(true)
            }
            Fate::Lost(reason) => {
                self.counters.segments_missing += 1;
                self.event(JobEvent::SegmentMissing {
                    file: segment.file,
                    segment: segment.segment,
                    reason,
                });
                Ok(false)
            }
        }
    }

    /// A complete file whose articles overlap, or leave bytes that no missing segment accounts
    /// for, is damaged in a way nothing else counts.
    fn check_layout(&mut self, file: FileIndex, winner: FactsId, size: u64) {
        let layout = layout::check(&mut self.files[file.index()].placed, winner, size);
        let accounted = self.job.plan.files[file.index()].gaps > 0
            || self
                .table
                .file(file)
                .iter()
                .any(|state| matches!(state, SegmentState::Missing { .. }));
        if layout.overlapping || (layout.uncovered && !accounted) {
            self.counters.inconsistent_files += 1;
            self.warn(JobWarning::InconsistentFileLayout {
                file,
                overlapping: layout.overlapping,
                uncovered: layout.uncovered,
            });
        }
    }

    fn enter(&mut self, to: JobState) -> Result<(), Stop> {
        let from = self.state;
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

    fn publish(&mut self) {
        let rate = self.meter.update(self.counters.bytes_done);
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
            stage_fraction: None,
        };
        self.progress.send_replace(snapshot);
    }

    /// What a file adds to the byte total: its size once the articles have said it, else the
    /// NZB's estimate.
    fn recount_bytes(&mut self, file: FileIndex) {
        let size = self.files[file.index()]
            .tally
            .leader()
            .map(|(_, claim)| claim.facts.size);
        if let Some(size) = size {
            self.set_counted_bytes(file, size);
        }
    }

    fn set_counted_bytes(&mut self, file: FileIndex, size: u64) {
        let state = &mut self.files[file.index()];
        self.counters.bytes_total = self
            .counters
            .bytes_total
            .saturating_sub(state.counted_bytes)
            .saturating_add(size);
        state.counted_bytes = size;
    }

    /// The download is done: say goodbye, collect the files, and either publish them or fail
    /// for lack of repair data.
    async fn complete(mut self) -> Result<JobReport, JobError> {
        self.close_connections(true).await;
        self.close_writers().await;
        self.journal.close().await;
        if self.cancel_requested {
            return self.stop(Stop::Cancelled).await;
        }
        let download = self.started.elapsed();
        let missing = self.missing_segments();
        let unlisted = self
            .job
            .plan
            .order
            .iter()
            .map(|file| self.job.plan.files[file.index()].gaps)
            .sum::<u32>()
            + self.counters.inconsistent_files;
        let total_missing = u32::try_from(missing.len())
            .unwrap_or(u32::MAX)
            .saturating_add(unlisted);
        let lost_for_good = total_missing > 0
            && self.job.post_process != PostProcess::DownloadOnly
            && !self.job.plan.has_par2;
        if lost_for_good {
            self.settle(JobState::Failed);
            return Err(JobError::Incomplete {
                missing_segments: total_missing,
                total_segments: self.job.plan.segments_total,
                work_dir: self.job.work.root.clone(),
            });
        }
        let finished: Vec<(FileIndex, FinalFile)> = (0..self.files.len())
            .filter_map(|position| {
                let file = self.files[position].output.take()?;
                Some((FileIndex::new(position as u32), file))
            })
            .collect();
        let sources: Vec<PathBuf> = finished.iter().map(|(_, file)| file.path.clone()).collect();
        let paths = match self.move_into_output(sources).await {
            Ok(paths) => paths,
            Err(stop) => return self.stop(stop).await,
        };
        self.settle(JobState::Completed);
        let plan = &self.job.plan;
        let files = finished
            .iter()
            .zip(paths)
            .map(|((file, final_file), path)| OutputFile {
                file: *file,
                path,
                size: final_file.size,
                kind: plan.nzb.files[file.index()].kind,
            })
            .collect();
        Ok(JobReport {
            id: self.job.id,
            name: self.job.name.clone(),
            output_dir: self.job.target.clone(),
            files,
            skipped: plan.skipped.clone(),
            missing,
            unlisted_segments: unlisted,
            resumed_segments: self.resumed,
            servers: self.servers.iter().map(ServerState::report).collect(),
            timings: StageTimings { download },
            buffers: self.pool.stats(),
        })
    }

    /// Moves the finished files into the output directory. A cancel that arrives meanwhile
    /// stops the move at the next file, or the next chunk of a copy, and takes back what was
    /// moved. A shutdown does not: the download is done, and finishing the move is bounded by
    /// the disk.
    async fn move_into_output(&mut self, sources: Vec<PathBuf>) -> Result<Vec<PathBuf>, Stop> {
        let cancel = Arc::new(AtomicBool::new(false));
        let (work, target) = (self.job.work.clone(), self.job.target.clone());
        let flag = Arc::clone(&cancel);
        let moving = tokio::task::spawn_blocking(move || {
            finish::publish(&work, &target, &sources, &|| flag.load(Ordering::Relaxed))
        });
        tokio::pin!(moving);
        let done = loop {
            tokio::select! {
                done = &mut moving => break done,
                message = self.inbox.recv() => {
                    self.note_while_closing(message);
                    if self.cancel_requested {
                        cancel.store(true, Ordering::Relaxed);
                    }
                }
            }
        };
        match done {
            Ok(Ok(paths)) => Ok(paths),
            Ok(Err(PublishError::Cancelled)) => Err(Stop::Cancelled),
            Ok(Err(PublishError::Failed(failure))) => Err(Stop::Failed(JobError::from_io(
                failure.path,
                failure.source,
            ))),
            Err(error) => Err(internal(&format!("publishing panicked: {error}"))),
        }
    }

    /// Moves to a final state at the end of the job. The job is over either way, so a bug in
    /// the table is logged, not turned into a second error.
    fn settle(&mut self, to: JobState) {
        if self.enter(to).is_err() {
            tracing::error!(from = %self.state, to = %to, "the job's last state change is not in the table");
        }
    }

    fn missing_segments(&self) -> Vec<MissingSegment> {
        let mut missing = Vec::new();
        for &file in &self.job.plan.order {
            for (position, state) in self.table.file(file).iter().enumerate() {
                if let SegmentState::Missing { reason, .. } = state {
                    missing.push(MissingSegment {
                        file,
                        segment: SegmentIndex::new(position as u32),
                        reason: *reason,
                    });
                }
            }
        }
        missing
    }

    async fn stop(mut self, stop: Stop) -> Result<JobReport, JobError> {
        match stop {
            Stop::Cancelled => {
                self.close_connections(false).await;
                self.close_writers().await;
                self.journal.close().await;
                let work = self.job.work.clone();
                let removed = tokio::task::spawn_blocking(move || work.remove()).await;
                if !matches!(removed, Ok(Ok(()))) {
                    tracing::warn!(dir = %self.job.work.root.display(), "could not remove the work directory");
                }
                self.settle(JobState::Cancelled);
                Err(JobError::Cancelled)
            }
            Stop::Interrupted => {
                self.keep_for_resume().await;
                self.settle(JobState::Cancelled);
                Err(JobError::Interrupted {
                    work_dir: self.job.work.root.clone(),
                })
            }
            Stop::Failed(error) => {
                self.keep_for_resume().await;
                self.settle(JobState::Failed);
                Err(error)
            }
        }
    }

    /// Stops everything and leaves the work directory as a later run can continue from: the
    /// partial files as they are, and a journal that says which of their bytes are good.
    async fn keep_for_resume(&mut self) {
        self.close_connections(true).await;
        self.close_writers().await;
        self.journal.close().await;
    }

    /// Closes every connection. With `politely` the tasks get a moment to send `QUIT`.
    async fn close_connections(&mut self, politely: bool) {
        for slot in &mut self.slots {
            slot.mailbox = None;
        }
        if politely {
            let deadline = tokio::time::sleep(GOODBYE);
            tokio::pin!(deadline);
            loop {
                tokio::select! {
                    ended = self.tasks.join_next() => {
                        if ended.is_none() {
                            break;
                        }
                    }
                    () = &mut deadline => break,
                    message = self.inbox.recv() => {
                        self.note_while_closing(message);
                        if self.cancel_requested {
                            break;
                        }
                    }
                }
            }
        }
        self.tasks.abort_all();
        while self.tasks.join_next().await.is_some() {}
    }

    /// Lets the writers finish what is queued, then waits for them. What they report meanwhile
    /// still reaches the journal, so a segment that was written in the last moment is not
    /// fetched again by the next run, and a full inbox cannot hold a writer back.
    async fn close_writers(&mut self) {
        self.writer_senders.clear();
        for join in std::mem::take(&mut self.writer_joins) {
            tokio::pin!(join);
            loop {
                tokio::select! {
                    _ = &mut join => break,
                    message = self.inbox.recv() => self.note_while_closing(message),
                }
            }
        }
        while let Ok(message) = self.inbox.try_recv() {
            self.note_while_closing(Some(message));
        }
    }

    /// Reads a message that arrives while the job is closing down. What the writers report
    /// still reaches the journal, and the caller still gets its answers: a cancel is
    /// remembered for the end of whatever is under way.
    fn note_while_closing(&mut self, message: Option<Inbound>) {
        match message {
            Some(Inbound::Control(Control::Cancel(ack))) => {
                let _ = ack.send(());
                self.cancel_requested = true;
            }
            Some(Inbound::Control(Control::Pause(ack) | Control::Resume(ack))) => {
                let _ = ack.send(());
            }
            Some(Inbound::Written(report)) if report.result.is_ok() => {
                self.journal_done(report.segment, report.offset, report.len);
            }
            Some(Inbound::Finalized(FinalizeReport {
                file,
                result: Ok(output),
            })) => self.journal_finalized(file, &output),
            _ => {}
        }
    }
}

/// Completes at `at`, or never when there is no time to wait for.
async fn sleep_until(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

fn internal(what: &str) -> Stop {
    Stop::Failed(JobError::Internal(what.to_owned()))
}
