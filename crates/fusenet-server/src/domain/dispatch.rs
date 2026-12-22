//! What the dispatcher decides, as pure functions: which job runs next, or whether the job that
//! downloads is suspended ([`next`]), whether the engine's job is paused in place ([`paused_in_place`]),
//! what a refusal at submit ([`on_refused`]) or the end of a job ([`on_ended`]) does to its row,
//! and what a strike costs ([`settle`]). `dispatch.rs` reads the world, asks these, and does what
//! they say.
//!
//! They are the "From M4" column of HP1's table, HP1's `SubmitError` table and HP20's outcome
//! table in `docs/web-server/plan.md`. Each branch of a `match` here is one row of those tables,
//! and `tests/dispatch_rule.rs` has a case for every row.
//!
//! ```text
//!   rows + pause + engine + the job's progress ──next──▶ Submit(id) | Suspend(why) | Wait(why)
//!   SubmitError ──on_refused──▶ Leave | Repick | Stop(cause) | Fail
//!   JobError    ──on_ended────▶ Leave | Stop(cause) | AskServers(cause) | Fail
//!   Stopped + progress ──settle──▶ Keep(progress) | Fail      (the third strike fails)
//! ```

use std::cmp::Reverse;
use std::path::{Path, PathBuf};
use std::time::Duration;

use fusenet::nzb::Nzb;
use fusenet::{JobError, JobId, SubmitError};

use super::{
    FailKind, Hold, JobRow, NzoId, Outcome, PauseState, Phase, Priority, Progress, QueueState,
    Storage, Timestamp,
};

/// How many ends in a row with no new bytes a job gets before it is failed (HP20).
pub const STRIKES: u8 = 3;

/// How many jobs may wait for the engine's post gate before no more is submitted (M13). The
/// engine post-processes one job at a time; a job that has downloaded waits for the gate with its
/// two writer threads, its open partial files and its journal. One waiting keeps the post gate
/// busy from one post to the next, which is all a second would do too: when posts take longer
/// than downloads, the post gate sets the pace whatever waits behind it.
pub const WAITING_TO_POST: usize = 1;

/// The fail message of a disk that is full. Sonarr maps exactly this text to a warning instead of
/// a failed download, so it does not blocklist a good release for a full disk (HP3).
pub const DISK_FULL_TEXT: &str = "Unpacking failed, write error or disk is full?";

/// What the dispatcher knows of the engine's job for the active row, from the engine's own
/// progress.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Running {
    /// Whether the job is still in its first download pass: queued, downloading or paused for the
    /// first time. A suspend there loses nothing the job made.
    pub first_pass: bool,
    /// Whether the job holds the engine's download slot: it downloads, or is paused while it
    /// holds it. In its first pass a job without it waits for the slot or has yielded it.
    pub holds_slot: bool,
    /// Whether the job has downloaded and waits for the engine's post gate.
    pub waiting_to_post: bool,
    /// How long ago this process submitted the job.
    pub age: Duration,
    /// How long the bytes it has left take at its speed now, or `None` when it has no speed.
    pub time_left: Option<Duration>,
}

/// When a job of a higher priority may take the slot from one that downloads (HP1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Preemption {
    /// The job has run at least this long.
    pub after: Duration,
    /// The job has more than this left to fetch.
    pub unless_left: Duration,
    /// How often to look again while the job fails the rule only by its time left.
    pub recheck: Duration,
}

impl Default for Preemption {
    /// HP1: started over 30 s ago, with over 60 s left; looked at again every 5 s.
    fn default() -> Self {
        Self {
            after: Duration::from_secs(30),
            unless_left: Duration::from_secs(60),
            recheck: Duration::from_secs(5),
        }
    }
}

/// What `next` reads.
#[derive(Debug, Clone, Copy)]
pub struct World<'a> {
    /// The jobs that are not finished, in dispatch order.
    pub rows: &'a [JobRow],
    /// The global pause.
    pub pause: &'a PauseState,
    /// Whether the engine slot holds an engine.
    pub engine: bool,
    /// The NZBs the engine runs or is closing, which are not submitted again meanwhile.
    pub owned: &'a [JobId],
    /// The engine's job for each active row this process follows.
    pub running: &'a [(NzoId, Running)],
    /// When a higher priority takes the slot.
    pub preemption: Preemption,
    /// The settings gave the engine other servers since the job that downloads was submitted.
    pub servers_changed: bool,
}

/// What the dispatcher does about the head of the queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Next {
    /// Submit this job.
    Submit(NzoId),
    /// Suspend the active job, which frees the engine for the head.
    Suspend(Suspend),
    /// Submit nothing.
    Wait(Wait),
}

/// Why the active job is suspended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Suspend {
    /// Its user paused it.
    Paused,
    /// A job of a strictly higher priority is waiting, and the timing rule allows it.
    Preempted,
    /// A `Force` job is waiting under the global pause.
    Forced,
    /// The settings gave the engine other servers: the job is submitted again, with them, and
    /// resumes what it fetched.
    ServersChanged,
}

/// Why nothing is submitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wait {
    /// A job downloads, and nothing asks it to stop.
    Active,
    /// [`WAITING_TO_POST`] jobs have downloaded and wait for the engine's post gate.
    PostGate,
    /// A job of a higher priority waits for the active one, which has not run long enough or has
    /// too little left to stop. Look again in this long.
    Preempting(Duration),
    /// A job is held because no server delivers, so no other job would either.
    ServersHeld,
    /// There is no engine until the settings hold an enabled server.
    NoEngine,
    /// The whole queue is paused.
    Paused,
    /// No job is waiting, unpaused and free.
    NothingToRun,
}

/// HP1's table, from M4, for the rows that are not an event, with phase 2's overlap (M13).
///
/// With no job downloading, an engine in the slot and no row held for `servers`, the head is the
/// waiting job of the highest priority and then the lowest position that is not paused and whose
/// NZB the engine does not own. A job with the NZB of the one that downloads is a head too: it
/// cannot run beside it, but it can outrank it, and it then goes on from what that one fetched.
/// Under the global pause only a `Force` job is a head. An active
/// job past its download (post-processing, waiting to, or in its server step) leaves the engine
/// to the next job, unless [`WAITING_TO_POST`] jobs already wait for the post gate.
///
/// With a job downloading the rule says when to suspend it ([`suspending`]), and otherwise that
/// it keeps the slot: a reorder inside a priority changes nothing until its download is done.
pub fn next(world: World<'_>) -> Next {
    let active = downloading(&world);
    let downloads = active.and_then(|(row, _)| row.nzb()).map(|nzb| nzb.content);
    let mut head: Option<&JobRow> = None;
    let mut held_for_servers = false;
    let paused = world.pause.is_paused();
    for row in world.rows {
        match &row.phase {
            Phase::Queued {
                state: QueueState::Held(Hold::Servers { .. }),
                ..
            } => held_for_servers = true,
            Phase::Queued {
                nzb,
                state: QueueState::Waiting,
            } if !row.paused
                && (downloads == Some(nzb.content) || !world.owned.contains(&nzb.content))
                && (!paused || row.priority == Priority::Force) =>
            {
                let better = head.is_none_or(|best| order(row) < order(best));
                if better {
                    head = Some(row);
                }
            }
            _ => {}
        }
    }
    if let Some((active, running)) = active {
        return suspending(&world, active, running, head, held_for_servers);
    }
    if held_for_servers {
        Next::Wait(Wait::ServersHeld)
    } else if !world.engine {
        Next::Wait(Wait::NoEngine)
    } else if let Some(row) = head {
        let waiting = world
            .running
            .iter()
            .filter(|(_, running)| running.waiting_to_post)
            .count();
        if waiting >= WAITING_TO_POST {
            Next::Wait(Wait::PostGate)
        } else {
            Next::Submit(row.nzo_id.clone())
        }
    } else if paused {
        Next::Wait(Wait::Paused)
    } else {
        Next::Wait(Wait::NothingToRun)
    }
}

/// The active row whose job downloads, with the engine's job when this process follows it. A row
/// in its server step, or whose job is past its first download, does not download. A row this
/// process does not follow yet counts as downloading, so nothing is submitted beside it. Of two
/// rows in their first pass, which a restart leaves, the one whose job holds the engine's slot
/// downloads; with neither holding it, the first in queue order.
pub fn downloading<'a>(world: &World<'a>) -> Option<(&'a JobRow, Option<Running>)> {
    let first_pass: Vec<(&JobRow, Option<Running>)> = world
        .rows
        .iter()
        .filter_map(|row| {
            let Phase::Queued {
                state: QueueState::Active { post },
                ..
            } = &row.phase
            else {
                return None;
            };
            let running = world
                .running
                .iter()
                .find(|(id, _)| *id == row.nzo_id)
                .map(|(_, running)| *running);
            let past = post.is_some() || running.is_some_and(|run| !run.first_pass);
            (!past).then_some((row, running))
        })
        .collect();
    first_pass
        .iter()
        .find(|(_, running)| running.is_some_and(|run| run.holds_slot))
        .or(first_pass.first())
        .copied()
}

/// The rows of HP1's table that stop the job that downloads. Only a job in its first download
/// pass is suspended: past it a suspend throws away the slice hashes and the stage's work.
///
/// - Its user paused it: suspended at once, with no timing rule.
/// - The settings have other servers: suspended at once, so that the next submit takes them (D13
///   of the second UX sprint). A submitted job keeps the servers it was given.
/// - A `Force` job waits under the global pause: suspended at once, because the job is paused in
///   place and has nothing to lose by it.
/// - A job of a strictly higher priority waits: suspended once the job has run for
///   [`Preemption::after`] and has more than [`Preemption::unless_left`] to fetch. Until then
///   the answer says when to look again.
///
/// Nothing is suspended while a row is held for the servers, because no other job would be
/// delivered either.
fn suspending(
    world: &World<'_>,
    active: &JobRow,
    running: Option<Running>,
    head: Option<&JobRow>,
    held_for_servers: bool,
) -> Next {
    let Some(running) = running else {
        return Next::Wait(Wait::Active);
    };
    if active.paused {
        return Next::Suspend(Suspend::Paused);
    }
    if world.servers_changed {
        return Next::Suspend(Suspend::ServersChanged);
    }
    let outranked = head.is_some_and(|head| head.priority > active.priority);
    if !outranked || held_for_servers {
        return Next::Wait(Wait::Active);
    }
    if world.pause.is_paused() {
        return Next::Suspend(Suspend::Forced);
    }
    let Preemption {
        after,
        unless_left,
        recheck,
    } = world.preemption;
    if running.age < after {
        Next::Wait(Wait::Preempting(after - running.age))
    } else if running.time_left.is_some_and(|left| left <= unless_left) {
        Next::Wait(Wait::Preempting(recheck))
    } else {
        Next::Suspend(Suspend::Preempted)
    }
}

/// Highest priority first, then lowest position. The first of equals wins, which keeps the order
/// the store gave.
fn order(row: &JobRow) -> (Reverse<Priority>, i64) {
    (Reverse(row.priority), row.position)
}

/// Whether the active job is paused in the engine, keeping its slot: the whole queue is paused and
/// the job is not `Force`. A user's pause of one job is not here: a job in its first pass is
/// suspended, and one past it runs on with its pause committed (HP1).
pub fn paused_in_place(row: &JobRow, pause: &PauseState) -> bool {
    pause.is_paused() && row.priority != Priority::Force
}

/// Whether a timed user pause has run out.
pub fn pause_over(pause: &PauseState, now: Timestamp) -> bool {
    pause.until().is_some_and(|until| until <= now)
}

/// More than any hold waits, in seconds: an hour.
const LONGEST_HOLD_SECS: i64 = 3_600;

/// Whether a hold is due for the dispatcher to look at again: a `servers` hold at its next probe,
/// a `busy` hold at its next try. A time further off than any hold waits was written by a clock that
/// was ahead, and is due. A `disk` hold has no time: it is due when the disk has room.
pub fn due(hold: &Hold, now: Timestamp) -> bool {
    let is_due =
        |at: Timestamp| !(1..=LONGEST_HOLD_SECS).contains(&at.secs().saturating_sub(now.secs()));
    match hold {
        Hold::Servers { next_probe, .. } => is_due(*next_probe),
        Hold::Busy { next_try, .. } => is_due(*next_try),
        Hold::Disk { .. } => false,
    }
}

/// What the dispatcher says in history when it ends a job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failing {
    /// The kind of failure.
    pub kind: FailKind,
    /// The text history shows.
    pub message: String,
}

impl Failing {
    fn new(kind: FailKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    fn of_job(error: &JobError) -> Self {
        Self::new(
            FailKind::from_job(error.kind()).unwrap_or(FailKind::Internal),
            error.to_string(),
        )
    }

    /// The failure of a job that the disk cannot hold.
    pub fn disk_full() -> Self {
        Self::new(FailKind::DiskFull, DISK_FULL_TEXT)
    }
}

/// The cause outside a job that stops it, with what its hold needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cause {
    /// No server delivers an article.
    Servers,
    /// The job does not fit on the disk of `path`.
    Disk {
        /// The bytes the job needs free.
        needed: u64,
        /// A directory on the short disk.
        path: PathBuf,
    },
    /// The work directory is in use elsewhere, or an I/O error stopped the job.
    Busy,
}

impl Cause {
    /// The hold this cause makes at `now`. A `servers` hold is probed `probe_in` seconds on, and a
    /// `busy` one is tried again `retry_in` seconds on.
    pub fn hold(&self, now: Timestamp, probe_in: i64, retry_in: i64) -> Hold {
        match self {
            Self::Servers => Hold::Servers {
                since: now,
                next_probe: Timestamp::from_secs(now.secs().saturating_add(probe_in)),
            },
            Self::Disk { needed, path } => Hold::Disk {
                needed: *needed,
                path: path.clone(),
                since: now,
            },
            Self::Busy => Hold::Busy {
                since: now,
                next_try: Timestamp::from_secs(now.secs().saturating_add(retry_in)),
            },
        }
    }
}

/// A stop with a cause, and what the stop costs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stopped {
    /// What stopped the job.
    pub cause: Cause,
    /// Whether this end counts as a strike. `AlreadyRunning` and `WorkDirInUse` do not: they clear
    /// when the other owner ends.
    pub strike: bool,
    /// Whether the dispatcher writes a warning row for it.
    pub warn: bool,
    /// What the third strike writes.
    pub failing: Failing,
}

/// What a refusal at submit does (HP1's `SubmitError` table).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    /// Leave the row as it is: the engine is shutting down and the restart resumes it.
    Leave,
    /// The folder is taken and the engine has done nothing for the NZB: take the next free
    /// number and submit again.
    Repick,
    /// Hold the job, or fail it on its third strike.
    Stop(Stopped),
    /// End the job.
    Fail(Failing),
}

/// What a refusal at submit does. `work_dir_exists` is whether `<work_dir>/<content hex>` exists:
/// it says whether the engine has begun the job, which freezes its folder.
pub fn on_refused(error: &SubmitError, work_dir_exists: bool) -> Refused {
    match error {
        SubmitError::DiskFull { path, needed, .. } => Refused::Stop(Stopped {
            cause: Cause::Disk {
                needed: *needed,
                path: path.clone(),
            },
            strike: true,
            warn: true,
            failing: Failing::disk_full(),
        }),
        SubmitError::AlreadyRunning { .. } | SubmitError::WorkDirInUse { .. } => {
            Refused::Stop(Stopped {
                cause: Cause::Busy,
                strike: false,
                warn: false,
                failing: Failing::new(FailKind::Internal, error.to_string()),
            })
        }
        SubmitError::Io { .. } => Refused::Stop(Stopped {
            cause: Cause::Busy,
            strike: true,
            warn: true,
            failing: Failing::new(FailKind::Io, error.to_string()),
        }),
        SubmitError::EngineShutDown => Refused::Leave,
        SubmitError::OutputExists { path } => {
            if work_dir_exists {
                Refused::Fail(Failing::new(
                    FailKind::OutputExists,
                    format!("output folder occupied: {}", path.display()),
                ))
            } else {
                Refused::Repick
            }
        }
        other => Refused::Fail(Failing::new(
            FailKind::from_submit(other.kind()).unwrap_or(FailKind::Internal),
            other.to_string(),
        )),
    }
}

/// What the end of a job does (HP20's outcome table, for an error).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ended {
    /// Leave the row `active`: the process is stopping and the restart resumes the job.
    Leave,
    /// Hold the job, or fail it on its third strike.
    Stop(Stopped),
    /// The job's own articles failed in transport. Ask a server for one of them: if none answers,
    /// hold as `Stopped` says; if one does, the servers work and the losses belong to this job, so
    /// submit it again with a strike.
    AskServers(Stopped),
    /// The dispatcher suspended the job and committed its row first: write nothing.
    Suspended,
    /// End the job.
    Fail(Failing),
}

/// Where a run of a job writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Places {
    /// The job's own directory in the work directory, which may be below the output's. All else it
    /// writes is its output.
    pub work: PathBuf,
    /// Whether the output is a copy, and not hard links to the files in `work`.
    pub copies: bool,
}

/// The bytes that `row`, of which `bytes_done` are fetched, still needs on the disk of `file`: what is
/// left to fetch, or in an output that is a copy, where nothing of it is until it is published, all
/// of it. An output of links takes only blocks for their names, which [`LEAST_ROOM`] holds.
pub fn unwritten(row: &JobRow, bytes_done: u64, places: &Places, file: &Path) -> u64 {
    if places.copies && !file.starts_with(&places.work) {
        return row.bytes_total;
    }
    row.bytes_total.saturating_sub(bytes_done)
}

/// What an error from `wait()` does. `needed` says how many bytes the job still needs on the disk of
/// a file ([`unwritten`]), for a full disk of which the engine knows only the file.
pub fn on_ended(error: &JobError, needed: impl Fn(&Path) -> u64) -> Ended {
    match error {
        JobError::AllServersFailed { .. } => Ended::Stop(servers_down(Failing::of_job(error))),
        JobError::ServersFailed { verdict, .. } => {
            Ended::AskServers(servers_down(Failing::of_job(verdict)))
        }
        JobError::DiskFull {
            path,
            needed: known,
        } => Ended::Stop(disk_short(path, known.unwrap_or_else(|| needed(path)))),
        JobError::Io { path, source } => match source.raw_os_error() {
            Some(ENOSPC) => Ended::Stop(disk_short(path, needed(path))),
            Some(EIO) => Ended::Stop(Stopped {
                cause: Cause::Busy,
                strike: true,
                warn: true,
                failing: Failing::of_job(error),
            }),
            _ => Ended::Fail(Failing::of_job(error)),
        },
        JobError::Interrupted { .. } => Ended::Leave,
        JobError::Suspended { .. } => Ended::Suspended,
        other => Ended::Fail(Failing::of_job(other)),
    }
}

const ENOSPC: i32 = 28;
const EIO: i32 = 5;

/// Every news server refused the login, so the job is held for the servers before it is given to
/// the engine: no login is tried, which some providers lock an account for, and no strike is
/// counted, since nothing ran.
pub fn refused_logins() -> Stopped {
    Stopped {
        cause: Cause::Servers,
        strike: false,
        warn: true,
        failing: Failing::new(
            FailKind::ServerFailure,
            "every news server refused the login",
        ),
    }
}

fn servers_down(failing: Failing) -> Stopped {
    Stopped {
        cause: Cause::Servers,
        strike: true,
        warn: true,
        failing,
    }
}

/// The least a job waits for on a disk that was full. A job let go for the first free block would meet
/// a full disk again, which three times in a row fails it.
pub const LEAST_ROOM: u64 = 1 << 20;

/// What an archive says it unpacks to may be more than any disk has, and more than a row holds.
const MOST_ROOM: u64 = i64::MAX as u64;

fn disk_short(file: &Path, needed: u64) -> Stopped {
    Stopped {
        cause: Cause::Disk {
            needed: needed.clamp(LEAST_ROOM, MOST_ROOM),
            path: file.parent().unwrap_or(file).to_owned(),
        },
        strike: true,
        warn: true,
        failing: Failing::disk_full(),
    }
}

/// What a stop does to the job's row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Settled {
    /// Keep the job, with these bytes and strikes.
    Keep(Progress),
    /// The third strike: end the job. The progress is what it had.
    Fail(Progress),
}

/// Counts a stop. A stop that is a strike with no new bytes since the last one adds a strike; one
/// with new bytes starts the count again at this stop; one that is no strike leaves the count. The
/// third strike fails the job. The bytes kept never go back.
pub fn settle(stopped: &Stopped, before: Progress, bytes_now: u64) -> Settled {
    let strikes = if !stopped.strike {
        before.strikes
    } else if bytes_now > before.bytes_done {
        1
    } else {
        before.strikes.saturating_add(1)
    };
    let progress = Progress {
        bytes_done: before.bytes_done.max(bytes_now),
        strikes,
    };
    if strikes >= STRIKES {
        Settled::Fail(progress)
    } else {
        Settled::Keep(progress)
    }
}

/// The article to ask the servers for when they are held: the first segment of the NZB's largest
/// file, which a job needs whatever its post-processing does. `None` for an NZB with no segment.
pub fn probe_article(nzb: &Nzb) -> Option<String> {
    let size = |file: &fusenet::nzb::NzbFile| file.segments.iter().map(|s| s.bytes).sum::<u64>();
    let largest = nzb
        .files
        .iter()
        .rev()
        .max_by_key(|file| size(file))
        .filter(|file| !file.segments.is_empty())?;
    largest
        .segments
        .iter()
        .min_by_key(|segment| segment.number.get())
        .map(|segment| segment.message_id.as_str().to_owned())
}

/// Whether a delete takes the job's files too: SABnzbd's `del_files`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Files {
    /// Leave the files where they are.
    Keep,
    /// Delete them.
    Delete,
    /// Delete what the engine left in its work directory, and leave every published folder: a
    /// completed job's, a failed one's, or the one the engine filled while the job was being
    /// deleted. It is what history keeping fewer jobs asks for. The folder is the user's, and the
    /// engine's work directory is not.
    Leftovers,
}

/// How a removed job stood with the engine and the disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gone {
    /// It was queued, held or never ran in this process. The engine's work directory for it, if
    /// there is one, is still there.
    Queued,
    /// The engine cancelled it, which deleted its work directory.
    Cancelled,
    /// The engine finished it while it was being removed: its files are in the target folder, and
    /// the engine keeps a record of them until it is acknowledged.
    Completed,
    /// It was in history.
    History,
}

/// Whether another row has the removed job's target folder, or its NZB: what makes a folder or a
/// work directory not the removed job's alone.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Shared {
    /// Another row, in any stage and archived or not, has the same output directory and folder,
    /// or an output directory inside that folder.
    pub target: bool,
    /// Another job that is not finished has the same NZB.
    pub content: bool,
}

/// What removing a job leaves to do on the disk, once its row is gone. Removing the files is the
/// last step, so a crash in the middle leaves a folder nothing points at, never a row that points
/// at nothing (HP2).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Cleanup {
    /// Drop the engine's record of the finished job.
    pub acknowledge: Option<JobId>,
    /// Delete the engine's work directory for this NZB.
    pub discard: Option<JobId>,
    /// Delete this folder.
    pub folder: Option<PathBuf>,
}

/// Whether `path` is somewhere under `root`, and not `root` itself, with no `..` to climb out: the
/// only places the server deletes a folder from.
pub fn inside(root: &Path, path: &Path) -> bool {
    path.is_absolute()
        && path != root
        && path.starts_with(root)
        && !path
            .components()
            .any(|part| matches!(part, std::path::Component::ParentDir))
}

/// What to remove from the disk for a job that was removed from its list (HP4's `del_files` row
/// and HP1's rows for deleting a live job). A published folder, a completed job's or the one a
/// failed job's server step filled, goes only with [`Files::Delete`], when it is inside one of
/// `roots` (`complete_dir` and the folder of each category), is not one of them nor holds one,
/// and no other row names it or publishes inside it. A
/// failed job's work directory is the engine's to discard, never a folder removed by path, and
/// is kept while another job that is not finished has its NZB. A job the engine finished while
/// it was removed is acknowledged whatever `files` says, so the engine's record does not outlive
/// the row.
pub fn cleanup(row: &JobRow, gone: Gone, shared: Shared, files: Files, roots: &[&Path]) -> Cleanup {
    let Some(nzb) = row.nzb() else {
        return Cleanup::default();
    };
    let mut out = Cleanup {
        acknowledge: (gone == Gone::Completed).then_some(nzb.content),
        ..Cleanup::default()
    };
    if files == Files::Keep {
        return out;
    }
    let folder = match (gone, &row.phase) {
        (Gone::Queued, _) => {
            out.discard = (!shared.content).then_some(nzb.content);
            None
        }
        (Gone::Cancelled, _) => None,
        (Gone::Completed, _) => {
            (files == Files::Delete).then(|| nzb.target.output_dir.join(&nzb.target.folder))
        }
        (Gone::History, Phase::Finished(Outcome::Completed { storage, .. })) => {
            (files == Files::Delete).then(|| storage.clone())
        }
        (Gone::History, Phase::Finished(Outcome::Failed { storage, .. })) => {
            out.discard = (!shared.content).then_some(nzb.content);
            match storage {
                Some(Storage::Published(folder)) if files == Files::Delete => Some(folder.clone()),
                Some(Storage::Published(_) | Storage::Work(_)) | None => None,
            }
        }
        (Gone::History, _) => None,
    };
    out.folder = folder.filter(|folder| {
        roots.iter().any(|root| inside(root, folder))
            && !roots.iter().any(|root| root.starts_with(folder))
            && !shared.target
    });
    out
}
