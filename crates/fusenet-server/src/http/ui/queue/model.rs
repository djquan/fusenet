//! The queue as a page shows it, and what changes between two looks at it.
//!
//! ```text
//!   store rows ─┐
//!   pause ──────┤
//!   live view ──┼─► build ─► QueueState { rows, header, controls } ─┐
//!   disk, limit ┘                                                   ├─► diff ─► Delta
//!                                      the state a client has ──────┘
//! ```
//!
//! A row is two things. Its [`Fixed`] part is what its markup shows and what its buttons do:
//! name, category, priority, status, notes, the pause flag, the size. When it changes the row is
//! sent again as markup. Its [`Live`] part is how far it has come and how fast, which changes
//! every second and is sent as numbers the page script writes with `textContent`. The split is what
//! lets one job download in a queue of 300 and cost the browser one small message a second.
//!
//! Everything here is pure: the hub reads the world and calls [`build`], and the tests write any
//! world they like.

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use crate::domain::dispatch::pause_over;
use crate::domain::{
    Hold, HoldKind, JobRow, LiveStage, NzoId, PauseReason, PauseState, Phase, Pp, Priority,
    QueueState as Stage, Timestamp,
};
use crate::http::sab::live::{JobProgress, LiveProgress};
use crate::http::sab::slot::{self, Listed, NO_SERVER_LABEL, Status};
use crate::live::View;

use super::super::fmt;
use super::super::watched::Watched;

/// What a row shows that changes rarely: a change sends the row's markup again.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Fixed {
    pub name: String,
    pub category: String,
    /// The show or the movie that grabbed the job, which its category links to.
    pub watched: Option<Watched>,
    pub priority: Priority,
    pub status: Status,
    /// Why the job waits, in words: a hold, a duplicate label, no server.
    pub notes: Vec<String>,
    /// Whether the user paused this job.
    pub paused: bool,
    pub size: u64,
    /// How far post-processing goes.
    pub pp: Pp,
    /// Whether this is the first job after the one that runs that can start: the page puts a
    /// divider above it.
    pub next: bool,
    /// The job downloads, no connection is open and no news server answers.
    pub waiting_for_server: bool,
    /// Only jobs with a saved password need a separate request when renamed.
    pub has_password: bool,
    /// The disk watchdog holds the job in place: there is no Pause to offer.
    pub disk_held: bool,
}

/// What a row shows that changes every second.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Live {
    pub done: u64,
    /// Bytes a second, 0 unless the job is downloading.
    pub speed: u64,
    /// Articles the engine could not fetch, after trying the available servers.
    pub missing: u32,
    /// How far the engine's step has come, in tenths of a percent, for a job that verifies,
    /// repairs or unpacks, when the engine knows.
    pub stage: Option<u16>,
}

/// One job of the queue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub id: NzoId,
    pub fixed: Fixed,
    pub live: Live,
}

/// A number that is the same for two pieces with the same markup, but for the numbers that move
/// every second. The page keeps the piece it has when it is sent one with the same number.
fn rev_of(shown: &impl Hash) -> String {
    let mut hasher = DefaultHasher::new();
    shown.hash(&mut hasher);
    format!("{:x}", hasher.finish())
}

impl Row {
    pub fn rev(&self) -> String {
        rev_of(&self.fixed)
    }

    /// A search link costs a title parse only when rendering a running job.
    pub fn similar(&self) -> String {
        let mut query = crate::http::ui::search::similar(&self.fixed.name);
        if let Some(watch) = &self.fixed.watched {
            crate::http::ui::search::compare_similar(&mut query, watch);
        }
        query
    }

    /// Which colour the row's wire burns in.
    pub fn look(&self) -> &'static str {
        match self.fixed.status {
            Status::Downloading | Status::Fetching if self.fixed.waiting_for_server => "hold",
            Status::Downloading | Status::Fetching => "run",
            Status::Paused => "paused",
            Status::Verifying
            | Status::Repairing
            | Status::Extracting
            | Status::Moving
            | Status::Running => "post",
            Status::Grabbing | Status::Queued | Status::Completed | Status::Failed => {
                if self.fixed.notes.iter().any(|note| note.starts_with("HELD")) {
                    "hold"
                } else {
                    "wait"
                }
            }
        }
    }

    /// The name as markup that may break after each dot, underscore and dash (D26).
    pub fn name_breaks(&self) -> fmt::NameBreaks<'_> {
        fmt::name_breaks(&self.fixed.name)
    }

    pub fn permille(&self) -> u16 {
        fmt::permille(self.live.done, self.fixed.size)
    }

    /// Whether the job has fetched anything or is fetching now: a job that waits has no progress
    /// to show.
    fn begun(&self) -> bool {
        self.live.done > 0 || matches!(self.fixed.status, Status::Downloading | Status::Fetching)
    }

    /// Where the bar stands, in tenths of a percent. A job in the server's steps shows how far
    /// the step has come, and nothing (a bar with no end) when the engine does not say.
    pub fn bar(&self) -> Option<u16> {
        if self.is_post() {
            self.live.stage
        } else {
            Some(self.permille())
        }
    }

    /// The figure beside the bar: empty for a job that has not begun and for a step with no end.
    pub fn percent(&self) -> String {
        if self.is_post() {
            return self.live.stage.map(fmt::percent).unwrap_or_default();
        }
        if self.begun() {
            fmt::percent(self.permille())
        } else {
            String::new()
        }
    }

    pub fn done_text(&self) -> String {
        if self.begun() {
            fmt::bytes(self.live.done.min(self.fixed.size))
        } else {
            String::new()
        }
    }

    /// What the chip says. The words of the SABnzbd API stay as they are; the page is a little
    /// clearer about two of them.
    pub fn status_label(&self) -> &'static str {
        if self.fixed.waiting_for_server {
            return "Waiting for a server";
        }
        match self.fixed.status {
            Status::Running => "Running script",
            Status::Fetching => "Fetching repair data",
            status => status.as_str(),
        }
    }

    pub fn size_text(&self) -> String {
        fmt::bytes(self.fixed.size)
    }

    pub fn missing_text(&self) -> String {
        match self.live.missing {
            0 => String::new(),
            n => format!("{n} missing"),
        }
    }

    /// The job's speed, "Starting…" while it downloads and its speed is not measured yet, or
    /// nothing when it is not downloading.
    pub fn speed_text(&self) -> String {
        if self.fixed.waiting_for_server || (self.live.missing > 0 && self.live.speed == 0) {
            return String::new();
        }
        match (self.fixed.status, self.live.speed) {
            (Status::Downloading | Status::Fetching, 0) => "Starting…".to_owned(),
            (_, 0) => String::new(),
            (_, speed) => fmt::rate(speed),
        }
    }

    /// The time left at the speed it has now, or nothing when it is not downloading.
    pub fn eta_text(&self) -> String {
        match self
            .fixed
            .size
            .saturating_sub(self.live.done)
            .checked_div(self.live.speed)
        {
            Some(secs) if self.live.speed > 0 => fmt::duration(secs),
            _ => String::new(),
        }
    }

    /// The category as a person reads it: the default is not `*`.
    pub fn category_label(&self) -> &str {
        fmt::category_label(&self.fixed.category)
    }

    pub fn priority_name(&self) -> &'static str {
        slot::priority_name(self.fixed.priority)
    }

    /// Whether it has the priority most jobs have, which a phone's row leaves out.
    pub fn has_normal_priority(&self) -> bool {
        self.fixed.priority == Priority::Normal
    }

    pub fn note(&self) -> String {
        self.fixed.notes.join("; ")
    }

    /// Whether the job is in the server's own steps after the download, which no button of the
    /// queue changes.
    pub fn is_post(&self) -> bool {
        matches!(
            self.fixed.status,
            Status::Verifying
                | Status::Repairing
                | Status::Extracting
                | Status::Moving
                | Status::Running
        )
    }

    pub fn is_grabbing(&self) -> bool {
        self.fixed.status == Status::Grabbing
    }

    /// Whether the pause button is offered: the job is not paused and can be.
    pub fn can_pause(&self) -> bool {
        !self.fixed.paused
            && !self.fixed.disk_held
            && matches!(
                self.fixed.status,
                Status::Queued | Status::Downloading | Status::Fetching | Status::Paused
            )
    }

    /// Whether its priority and its place can be changed.
    pub fn can_move(&self) -> bool {
        !self.is_post() && !self.is_grabbing()
    }
}

/// The numbers above the list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Header {
    /// What the engine fetches, in bytes a second.
    pub speed: u64,
    /// How long `size_left` takes at `speed`, as long as the engine has a speed.
    pub left_secs: Option<u64>,
    /// What is left to download in the jobs that are not paused.
    pub size_left: u64,
    /// The free space of the download disk, to a tenth of the unit, so a disk that other
    /// programs write to does not make a message of its own every second.
    pub free: String,
    /// The speed limit, in bytes a second.
    pub limit: Option<u64>,
}

impl Header {
    pub fn speed_text(&self) -> String {
        fmt::rate(self.speed)
    }

    pub fn left_text(&self) -> String {
        self.left_secs.map_or_else(|| "-".to_owned(), fmt::duration)
    }

    pub fn size_left_text(&self) -> String {
        fmt::bytes(self.size_left)
    }

    /// What goes beside the speed when a limit holds it: `of 2 MB/s limit`.
    pub fn limit_note(&self) -> String {
        self.limit.map_or_else(String::new, |limit| {
            format!("of {} limit", limit_rate(limit))
        })
    }
}

/// A limit as the speed menu's presets write it: `1 MB/s`, `2.5 MB/s`, `256 KB/s`, with no zero
/// after the point.
fn limit_rate(limit: u64) -> String {
    let text = fmt::rate(limit);
    match text.split_once(' ') {
        Some((number, unit)) if number.contains('.') => {
            format!(
                "{} {unit}",
                number.trim_end_matches('0').trim_end_matches('.')
            )
        }
        _ => text,
    }
}

/// No news server answers (D13): the first that fails, as the settings name it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ServersDown {
    /// Its place in the settings, which the Edit server link opens.
    pub index: usize,
    pub name: String,
    /// What is wrong, in the words of a probe.
    pub problem: String,
    /// Whether the server was reached and refused the login, which the alert says as System does.
    pub login: bool,
}

/// Why the disk watchdog paused downloading: the disk it judged with the least room, and the
/// setting.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct DiskRoom {
    pub free: String,
    pub folder: String,
    /// Keep disk free (`download_free`).
    pub limit: String,
}

impl DiskRoom {
    /// The hold in a sentence, as the Queue and System say it.
    pub fn sentence(&self) -> String {
        format!(
            "Paused: {} free on {}, below Keep disk free ({}).",
            self.free, self.folder, self.limit
        )
    }
}

/// Jobs the queue holds back for one cause.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Held {
    pub why: &'static str,
    pub jobs: usize,
}

/// What the pause button and the notices say, which change when the user or the disk does.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Controls {
    pub automation: String,
    /// Whether a news server is configured.
    pub engine: bool,
    /// Whether the user has paused the queue.
    pub paused: bool,
    /// How long a timed pause has left, in whole minutes, rounded up.
    pub minutes_left: Option<u64>,
    /// The disk the watchdog judged, while it has paused downloading.
    pub disk: Option<DiskRoom>,
    /// Every enabled news server fails.
    pub servers_down: Option<ServersDown>,
    pub holds: Vec<Held>,
    /// The speed limit, in bytes a second.
    pub limit: Option<u64>,
    /// What 100 percent is for a speed limit (`bandwidth_max`), in bytes a second, when the
    /// settings say.
    pub line: Option<u64>,
    /// Whether the queue has any job, which the notice about a missing server needs.
    pub has_jobs: bool,
}

impl Controls {
    pub fn rev(&self) -> String {
        rev_of(self)
    }

    pub fn limit_text(&self) -> String {
        self.limit.map(limit_rate).unwrap_or_default()
    }

    /// What the speed menu's button says: the limit, or that there is none.
    pub fn speed_label(&self) -> String {
        self.limit
            .map_or_else(|| "Unlimited".to_owned(), limit_rate)
    }

    /// A share of the line speed as the menu words it: `50% (5 MB/s)`.
    pub fn share_label(&self, percent: u64) -> String {
        match self.line {
            Some(line) => format!("{percent}% ({})", limit_rate(line * percent / 100)),
            None => format!("{percent}%"),
        }
    }

    pub fn left_text(&self) -> String {
        self.minutes_left.map(fmt::minutes).unwrap_or_default()
    }
}

/// The whole queue at one moment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueueState {
    pub rows: Vec<Row>,
    pub header: Header,
    pub controls: Controls,
    /// How many times history had changed when the rows were read. Not a part of what the queue
    /// shows (it is in no digest), but a change of it is a frame, so that a stream that
    /// follows History is told.
    pub history: u64,
}

impl QueueState {
    /// A queue that has nothing in it yet.
    pub fn empty() -> Self {
        Self {
            rows: Vec::new(),
            header: Header {
                speed: 0,
                left_secs: None,
                size_left: 0,
                free: fmt::bytes(0),
                limit: None,
            },
            controls: Controls {
                automation: String::new(),
                engine: false,
                paused: false,
                minutes_left: None,
                disk: None,
                servers_down: None,
                holds: Vec::new(),
                limit: None,
                line: None,
                has_jobs: false,
            },
            history: 0,
        }
    }

    pub fn row(&self, id: &NzoId) -> Option<&Row> {
        self.rows.iter().find(|row| &row.id == id)
    }

    /// A number that is the same for two queues that show the same markup: the same jobs in the
    /// same order, each shown the same way, and the same controls. The numbers that move every
    /// second are not in it.
    pub fn digest(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        for row in &self.rows {
            row.id.hash(&mut hasher);
            row.fixed.hash(&mut hasher);
        }
        self.controls.hash(&mut hasher);
        hasher.finish()
    }
}

/// What a queue is built from.
#[derive(Clone, Copy, Debug)]
pub struct Inputs<'a> {
    /// Every job that is not finished, in the order the dispatcher runs them.
    pub rows: &'a [JobRow],
    /// The show or the movie that grabbed each of them, for those that a watched one did.
    pub watched: &'a HashMap<NzoId, Watched>,
    pub pause: &'a PauseState,
    pub now: Timestamp,
    /// What the engine is doing.
    pub view: &'a View,
    /// Whether a news server is configured.
    pub engine: bool,
    /// Free bytes on the download disk.
    pub free: u64,
    /// The speed limit, in bytes a second.
    pub limit: Option<u64>,
    /// What 100 percent is for a speed limit, in bytes a second.
    pub line: Option<u64>,
    /// What the last try of each grabbing job came to.
    pub grabs: &'a HashMap<NzoId, String>,
    /// How many times history had changed when the rows were read.
    pub history: u64,
    /// Every enabled news server fails.
    pub servers_down: Option<&'a ServersDown>,
    /// The disk the watchdog judges with the least room, for when it pauses downloading.
    pub disk: Option<&'a DiskRoom>,
}

/// The engine's side as the SABnzbd mapping reads it, so a job has the same status in the page
/// and in the API.
fn progress_of(view: &View, engine: bool) -> LiveProgress {
    LiveProgress {
        engine,
        speed: view.speed,
        jobs: view
            .jobs
            .iter()
            .map(|job| {
                let progress = JobProgress {
                    stage: job.stage,
                    bytes_done: job.bytes_done,
                };
                (job.nzo_id.clone(), progress)
            })
            .collect(),
    }
}

fn why(kind: HoldKind) -> &'static str {
    match kind {
        HoldKind::Servers => "no news server delivers articles",
        HoldKind::Disk => "there is not enough free disk space",
        HoldKind::Busy => "the work folder is in use",
    }
}

/// How many tries a link gets: the first, and one for each wait of the policy.
const TRIES: usize = 6;

/// `in 4 min`, from the seconds left: a minute is as fine as the page says, so that a note does
/// not change every second.
fn wait_text(secs: i64) -> String {
    match secs {
        ..=0 => "now".to_owned(),
        1..=59 => "under a minute".to_owned(),
        secs => format!("{} min", (secs + 59) / 60),
    }
}

fn notes_of(
    row: &JobRow,
    status: Status,
    engine: bool,
    now: Timestamp,
    grabs: &HashMap<NzoId, String>,
) -> Vec<String> {
    let mut notes: Vec<String> = row
        .label
        .map(|label| label.as_str().to_owned())
        .into_iter()
        .collect();
    match &row.phase {
        Phase::Grabbing {
            attempts, next_try, ..
        } => notes.push(if *attempts > 0 {
            let tried = format!(
                "Tried {attempts} of {TRIES}, next in {}",
                wait_text(next_try.secs() - now.secs())
            );
            match grabs.get(&row.nzo_id) {
                Some(trouble) => format!("{trouble}. {tried}"),
                None => tried,
            }
        } else {
            "fetching the NZB".to_owned()
        }),
        Phase::Queued {
            state: Stage::Held(hold),
            ..
        } => notes.push(slot::hold_label(hold).to_owned()),
        Phase::Queued {
            state: Stage::Waiting,
            ..
        } if !engine && status == Status::Queued => notes.push(NO_SERVER_LABEL.to_owned()),
        _ => {}
    }
    notes
}

/// The queue the inputs describe.
pub fn build(inputs: &Inputs<'_>) -> QueueState {
    let live = progress_of(inputs.view, inputs.engine);
    let user_paused = inputs.pause.has(PauseReason::User) && !pause_over(inputs.pause, inputs.now);
    let disk_paused = inputs.pause.has(PauseReason::Disk);
    // Why the engine holds the running job in place, if it does: the user's pause, or the disk's.
    let in_place = if user_paused {
        Some("queue paused")
    } else if disk_paused {
        Some("disk full")
    } else {
        None
    };
    let paused_all = user_paused || disk_paused;
    let mut rows = Vec::with_capacity(inputs.rows.len());
    // For each row, whether it holds the engine (it runs, or is paused in place) and whether it
    // can start next, as the dispatcher's rule has it.
    let mut kinds = Vec::with_capacity(inputs.rows.len());
    let mut size_left = 0u64;
    let mut holds: Vec<(HoldKind, usize)> = Vec::new();
    for job in inputs.rows {
        let status = match slot::classify(job, &live, user_paused) {
            Listed::Queue(status) | Listed::History(status) => status,
        };
        // The job the engine holds in place because the queue or the disk paused it is not
        // paused itself: the page calls it queued, and says why, where the API says Paused. So is
        // the job the engine has not paused yet, the moment after the pause: it fetches nothing
        // more.
        let held_in_place = in_place.filter(|_| {
            !job.paused
                && job.priority != Priority::Force
                && matches!(
                    status,
                    Status::Paused | Status::Downloading | Status::Fetching
                )
        });
        let holds_the_engine = inputs.view.job(&job.nzo_id).is_some_and(|job_live| {
            !matches!(job_live.stage, LiveStage::Submitted | LiveStage::Waiting)
        });
        let active = holds_the_engine
            || matches!(
                status,
                Status::Downloading
                    | Status::Fetching
                    | Status::Verifying
                    | Status::Repairing
                    | Status::Extracting
                    | Status::Moving
                    | Status::Running
            );
        let startable = matches!(
            job.phase,
            Phase::Queued {
                state: Stage::Waiting,
                ..
            }
        ) && !job.paused
            && (!paused_all || job.priority == Priority::Force);
        kinds.push((active, startable));
        let status = if held_in_place.is_some() {
            Status::Queued
        } else {
            status
        };
        let running = inputs.view.job(&job.nzo_id);
        let done = running.map_or(job.bytes_done, |job_live| {
            job_live.bytes_done.max(job.bytes_done)
        });
        let fetching = matches!(status, Status::Downloading | Status::Fetching);
        let waiting_for_server = fetching
            && inputs.servers_down.is_some()
            && running.is_none_or(|job_live| job_live.connections == 0);
        let speed = match running {
            Some(job_live) if fetching && !waiting_for_server => job_live.bytes_per_sec,
            _ => 0,
        };
        if !job.paused || job.priority == Priority::Force {
            size_left = size_left.saturating_add(job.bytes_total.saturating_sub(done));
        }
        if let Phase::Queued {
            state: Stage::Held(hold),
            ..
        } = &job.phase
        {
            let kind = match hold {
                Hold::Servers { .. } => HoldKind::Servers,
                Hold::Disk { .. } => HoldKind::Disk,
                Hold::Busy { .. } => HoldKind::Busy,
            };
            match holds.iter_mut().find(|(known, _)| *known == kind) {
                Some((_, count)) => *count += 1,
                None => holds.push((kind, 1)),
            }
        }
        rows.push(Row {
            id: job.nzo_id.clone(),
            fixed: Fixed {
                name: if let Phase::Grabbing { url, .. } = &job.phase {
                    fmt::grab_title(&crate::add::name::blank_url_keys(url.expose()))
                } else {
                    job.name.clone()
                },
                category: job.category.as_str().to_owned(),
                watched: inputs.watched.get(&job.nzo_id).cloned(),
                priority: job.priority,
                status,
                notes: {
                    let mut notes = notes_of(job, status, inputs.engine, inputs.now, inputs.grabs);
                    notes.extend(held_in_place.map(str::to_owned));
                    notes
                },
                paused: job.paused,
                size: job.bytes_total,
                pp: job.pp,
                next: false,
                waiting_for_server,
                has_password: !job.passwords.is_empty(),
                disk_held: held_in_place == Some("disk full"),
            },
            live: Live {
                done,
                speed,
                missing: running
                    .filter(|_| fetching && !waiting_for_server)
                    .map_or(0, |job| job.segments_missing),
                stage: running
                    .and_then(|job_live| job_live.stage_fraction)
                    .map(|fraction| (fraction.clamp(0.0, 1.0) * 1000.0).round() as u16),
            },
        });
    }
    // The job that runs is on top whatever the dispatcher's order says, and the first after it
    // that can start is the next in line: a higher priority waits for its turn to take over, and
    // the page says so.
    let running = kinds.iter().filter(|(active, _)| *active).count();
    if running > 0 {
        let mut keyed: Vec<((bool, bool), Row)> = kinds.into_iter().zip(rows).collect();
        if running < keyed.len() {
            keyed.sort_by_key(|((active, _), _)| !*active);
        }
        let downloading = |row: &Row| {
            matches!(row.fixed.status, Status::Downloading | Status::Fetching)
                && !row.fixed.waiting_for_server
        };
        let top = keyed[..running]
            .iter()
            .map(|(_, row)| row)
            .filter(|row| downloading(row))
            .map(|row| row.fixed.priority)
            .max();
        if let Some((_, next)) = keyed[running..]
            .iter_mut()
            .find(|((_, startable), _)| *startable)
        {
            next.fixed.next = true;
            if !paused_all && top.is_some_and(|top| next.fixed.priority > top) {
                next.fixed.notes.push("takes over soon".to_owned());
            }
        }
        rows = keyed.into_iter().map(|(_, row)| row).collect();
    }
    // The engine's speed while a job fetches, and nothing at once when none does: a pause, a
    // hold, a job past its download, no server.
    let fetching = rows.iter().any(|row| {
        matches!(row.fixed.status, Status::Downloading | Status::Fetching)
            && !row.fixed.waiting_for_server
    });
    let speed = if fetching { inputs.view.speed } else { 0 };
    let minutes_left = inputs.pause.until().filter(|_| user_paused).map(|until| {
        u64::try_from(until.secs() - inputs.now.secs())
            .unwrap_or(0)
            .div_ceil(60)
    });
    QueueState {
        header: Header {
            speed,
            left_secs: size_left.checked_div(speed),
            size_left,
            free: fmt::bytes(inputs.free),
            limit: inputs.limit,
        },
        controls: Controls {
            automation: String::new(),
            engine: inputs.engine,
            paused: user_paused,
            minutes_left,
            disk: inputs.disk.filter(|_| disk_paused).cloned(),
            servers_down: inputs.servers_down.cloned(),
            holds: holds
                .into_iter()
                // A hold for the servers says what the alert of a server that fails says.
                .filter(|(kind, _)| !(*kind == HoldKind::Servers && inputs.servers_down.is_some()))
                .map(|(kind, jobs)| Held {
                    why: why(kind),
                    jobs,
                })
                .collect(),
            limit: inputs.limit,
            line: inputs.line,
            has_jobs: !rows.is_empty(),
        },
        rows,
        history: inputs.history,
    }
}

/// Where a row that moved goes: after the row `after`, or first when there is none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Placement {
    pub id: NzoId,
    pub after: Option<NzoId>,
}

/// How to get from the state a client has to a newer one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Structure {
    /// The same jobs in the same order, each shown the same way.
    Same,
    /// Some rows left, some are shown differently, some are new, some changed place; the rest
    /// are as they were. The numbers are positions in the new state's rows.
    Edit {
        delete: Vec<NzoId>,
        /// Rows the client has, shown differently now.
        replace: Vec<usize>,
        /// Rows the client does not have, which it puts at the end of its list before it
        /// places any row.
        append: Vec<usize>,
        /// The rows that are not where the new order has them, in the order to place them: each
        /// goes after the row that precedes it now, which is in its place by then.
        place: Vec<Placement>,
    },
}

/// What changed, as far as a client that has the old state needs to be told.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Delta {
    pub structure: Structure,
    /// The pause button and the notices.
    pub controls: bool,
    /// The numbers above the list changed.
    pub header: bool,
    /// The rows of the new state whose numbers changed, and that the structure does not send.
    pub moved: Vec<usize>,
}

impl Delta {
    pub fn is_empty(&self) -> bool {
        self.structure == Structure::Same && !self.controls && !self.header && self.moved.is_empty()
    }
}

/// The positions of a longest strictly increasing run of `values`, found by patience sorting in
/// `O(n log n)`: the rows of a list that can stay where they are while the others move.
fn longest_increasing(values: &[usize]) -> Vec<usize> {
    let mut tails: Vec<usize> = Vec::new();
    let mut from: Vec<Option<usize>> = vec![None; values.len()];
    for (at, value) in values.iter().enumerate() {
        let slot = tails.partition_point(|tail| values[*tail] < *value);
        from[at] = slot.checked_sub(1).map(|before| tails[before]);
        if slot == tails.len() {
            tails.push(at);
        } else {
            tails[slot] = at;
        }
    }
    let mut run = Vec::with_capacity(tails.len());
    let mut at = tails.last().copied();
    while let Some(here) = at {
        run.push(here);
        at = from[here];
    }
    run.reverse();
    run
}

/// The placements that turn the client's list (the rows of `old` that `new` keeps, in the old
/// order, then the rows `new` adds, in the new order) into `new`'s order. The rows of a longest
/// run that is in the same order in both stay; each other row is placed after the row before it
/// in `new`, which is where it must be, once the rows before it are.
fn placements(new: &QueueState, order: &[usize], kept: &[(usize, usize)]) -> Vec<Placement> {
    if order.iter().copied().eq(0..order.len()) {
        return Vec::new();
    }
    let was: Vec<usize> = kept.iter().map(|&(_, was)| was).collect();
    let mut stay = vec![false; order.len()];
    for at in longest_increasing(&was) {
        stay[kept[at].0] = true;
    }

    // Link the browser's rows by their destination index. Moving a row then costs
    // four neighbour updates, even when an entire queue reverses. The extra slot
    // is the boundary before the first row and after the last.
    let boundary = order.len();
    let mut prev = vec![boundary; boundary + 1];
    let mut next = vec![boundary; boundary + 1];
    let mut tail = boundary;
    for &at in order {
        next[tail] = at;
        prev[at] = tail;
        tail = at;
    }
    prev[boundary] = tail;
    let mut placed = Vec::new();
    for (at, row) in new.rows.iter().enumerate() {
        let after = at.checked_sub(1).unwrap_or(boundary);
        if stay[at] || prev[at] == after {
            continue;
        }
        next[prev[at]] = next[at];
        prev[next[at]] = prev[at];
        let following = next[after];
        next[after] = at;
        prev[at] = after;
        next[at] = following;
        prev[following] = at;
        placed.push(Placement {
            id: row.id.clone(),
            after: new.rows.get(after).map(|row| row.id.clone()),
        });
    }
    placed
}

/// Compare rows in place on a normal tick. Only a change of membership or order
/// needs an index and a plan for moving rows in the browser.
pub fn diff(old: &QueueState, new: &QueueState) -> Delta {
    let mut moved = Vec::new();
    let mut replace = Vec::new();
    let mut append = Vec::new();
    let mut delete = Vec::new();
    let mut place = Vec::new();
    let mut compare = |at, was: &Row, row: &Row| {
        if was.fixed != row.fixed {
            replace.push(at);
        } else if was.live != row.live {
            moved.push(at);
        }
    };
    if old
        .rows
        .iter()
        .map(|r| &r.id)
        .eq(new.rows.iter().map(|r| &r.id))
    {
        for (at, (was, row)) in old.rows.iter().zip(&new.rows).enumerate() {
            compare(at, was, row);
        }
    } else {
        let by_id: HashMap<&NzoId, usize> = old
            .rows
            .iter()
            .enumerate()
            .map(|(at, row)| (&row.id, at))
            .collect();
        let mut destinations = vec![None; old.rows.len()];
        let mut kept = Vec::new();
        for (at, row) in new.rows.iter().enumerate() {
            if let Some(&was) = by_id.get(&row.id) {
                compare(at, &old.rows[was], row);
                destinations[was] = Some(at);
                kept.push((at, was));
            } else {
                append.push(at);
            }
        }
        let mut order = Vec::with_capacity(new.rows.len());
        for (row, destination) in old.rows.iter().zip(destinations) {
            match destination {
                Some(at) => order.push(at),
                None => delete.push(row.id.clone()),
            }
        }
        order.extend_from_slice(&append);
        place = placements(new, &order, &kept);
    }
    let structure =
        if delete.is_empty() && replace.is_empty() && append.is_empty() && place.is_empty() {
            Structure::Same
        } else {
            Structure::Edit {
                delete,
                replace,
                append,
                place,
            }
        };
    Delta {
        structure,
        controls: old.controls != new.controls,
        header: old.header != new.header,
        moved,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::shapes;
    use crate::live::JobLive;

    fn id(n: u32) -> NzoId {
        shapes::nzo(n)
    }

    fn waiting(n: u32, size: u64) -> JobRow {
        let mut row = shapes::waiting(n);
        row.name = format!("Job {n}");
        row.bytes_total = size;
        row
    }

    fn active(n: u32, size: u64) -> JobRow {
        let mut row = shapes::active(n);
        row.name = format!("Job {n}");
        row.bytes_total = size;
        row.bytes_done = 0;
        row
    }

    fn state(rows: &[JobRow], view: &View, engine: bool) -> QueueState {
        build(&Inputs {
            rows,
            pause: &PauseState::running(),
            now: Timestamp::from_secs(1_000),
            view,
            engine,
            free: 50 * 1024 * 1024 * 1024,
            limit: None,
            line: None,
            watched: &HashMap::new(),
            grabs: &HashMap::new(),
            history: 0,
            servers_down: None,
            disk: None,
        })
    }

    fn running(n: u32, done: u64, speed: u64) -> View {
        View {
            speed,
            jobs: vec![JobLive {
                nzo_id: id(n),
                stage: crate::domain::LiveStage::Downloading,
                bytes_done: done,
                bytes_total: 10_000,
                bytes_per_sec: speed,
                connections: 4,
                stage_fraction: None,
                segments_missing: 0,
            }],
            holds: Vec::new(),
        }
    }

    #[test]
    fn a_waiting_job_with_no_engine_says_it_waits_for_a_server_and_with_one_says_nothing() {
        let rows = [waiting(1, 1000)];
        let none = state(&rows, &View::default(), false);
        assert_eq!(none.rows[0].fixed.notes, [NO_SERVER_LABEL]);
        assert_eq!(none.rows[0].look(), "hold");
        assert!(!none.controls.engine);
        let some = state(&rows, &View::default(), true);
        assert!(some.rows[0].fixed.notes.is_empty());
        assert_eq!(some.rows[0].look(), "wait");
        assert_eq!(some.rows[0].fixed.status, Status::Queued);
    }

    #[test]
    fn the_job_the_engine_runs_has_its_live_bytes_and_speed_and_the_others_have_none() {
        let rows = [active(1, 10_000), waiting(2, 10_000)];
        let queue = state(&rows, &running(1, 2_500, 500), true);
        let first = &queue.rows[0];
        assert_eq!(first.fixed.status, Status::Downloading);
        assert_eq!(
            first.live,
            Live {
                done: 2_500,
                speed: 500,
                missing: 0,
                stage: None
            }
        );
        assert_eq!((first.permille(), first.percent().as_str()), (250, "25.0%"));
        assert_eq!(first.eta_text(), "0:00:15", "7,500 left at 500 a second");
        assert_eq!(first.speed_text(), "500 B/s");
        assert_eq!(first.look(), "run");
        let second = &queue.rows[1];
        assert_eq!(
            second.live,
            Live {
                done: 0,
                speed: 0,
                missing: 0,
                stage: None
            }
        );
        assert_eq!(
            (second.eta_text().as_str(), second.speed_text().as_str()),
            ("", "")
        );
        assert_eq!(queue.header.speed, 500);
        assert_eq!(queue.header.size_left, 17_500, "what every job has left");
    }

    #[test]
    fn newly_missing_articles_move_only_the_numbers_even_without_a_rate() {
        let rows = [active(1, 10_000)];
        let mut view = running(1, 2_500, 0);
        let before = state(&rows, &view, true);
        view.jobs[0].segments_missing = 17;
        let after = state(&rows, &view, true);
        let delta = diff(&before, &after);
        assert_eq!(delta.structure, Structure::Same);
        assert_eq!(delta.moved, [0]);
        assert_eq!(after.rows[0].speed_text(), "");
        assert_eq!(after.rows[0].rev(), before.rows[0].rev());
    }

    #[test]
    fn a_downloading_job_with_no_speed_yet_says_starting_and_has_no_time_left() {
        let rows = [active(1, 10_000)];
        let queue = state(&rows, &running(1, 0, 0), true);
        let row = &queue.rows[0];
        assert_eq!(row.fixed.status, Status::Downloading);
        assert_eq!(
            (row.speed_text().as_str(), row.eta_text().as_str()),
            ("Starting…", "")
        );
        assert_eq!(
            (
                queue.header.speed_text().as_str(),
                queue.header.left_text().as_str()
            ),
            ("0 B/s", "-")
        );
    }

    fn at_stage(n: u32, stage: crate::domain::LiveStage, fraction: Option<f32>) -> View {
        View {
            speed: 0,
            jobs: vec![JobLive {
                nzo_id: id(n),
                stage,
                bytes_done: 10_000,
                bytes_total: 10_000,
                bytes_per_sec: 0,
                connections: 0,
                stage_fraction: fraction,
                segments_missing: 0,
            }],
            holds: Vec::new(),
        }
    }

    #[test]
    fn the_header_says_how_long_everything_in_the_queue_takes_at_the_speed_it_has_now() {
        let rows = [active(1, 10_000), waiting(2, 6_000), waiting(3, 4_000)];
        let queue = state(&rows, &running(1, 2_000, 500), true);
        assert_eq!(queue.header.size_left, 18_000);
        assert_eq!(
            queue.header.left_secs,
            Some(36),
            "18,000 left at 500 a second: the time beside To download, not the one job's 16"
        );
        assert_eq!(queue.header.left_text(), "0:00:36");
        let idle = state(&rows, &View::default(), true);
        assert_eq!(idle.header.left_secs, None, "nothing downloads: no time");
    }

    #[test]
    fn a_job_the_paused_queue_holds_is_queued_and_says_why_while_one_paused_alone_stays_paused() {
        let mut pause = PauseState::running();
        pause.pause_user(None);
        let mut alone = waiting(2, 1000);
        alone.paused = true;
        let rows = [active(1, 10_000), alone];
        let view = at_stage(1, crate::domain::LiveStage::PausedInPlace, None);
        let queue = build(&Inputs {
            rows: &rows,
            pause: &pause,
            now: Timestamp::from_secs(1_000),
            view: &view,
            engine: true,
            free: 1,
            limit: None,
            line: None,
            watched: &HashMap::new(),
            grabs: &HashMap::new(),
            history: 0,
            servers_down: None,
            disk: None,
        });
        let held = &queue.rows[0];
        assert_eq!(held.fixed.status, Status::Queued);
        assert_eq!(held.note(), "queue paused");
        assert_eq!(
            held.look(),
            "wait",
            "a neutral colour, not the amber of Paused"
        );
        assert!(held.can_pause(), "the button matches the chip");
        let own = &queue.rows[1];
        assert_eq!(own.fixed.status, Status::Paused);
        assert_eq!(own.look(), "paused");
        assert_eq!(own.note(), "");
    }

    #[test]
    fn the_moment_after_pause_the_running_job_is_held_by_the_queue_and_nothing_has_a_speed() {
        let mut pause = PauseState::running();
        pause.pause_user(None);
        let rows = [active(1, 10_000), waiting(2, 1000)];
        let view = running(1, 2_500, 500);
        let queue = build(&Inputs {
            rows: &rows,
            pause: &pause,
            now: Timestamp::from_secs(1_000),
            view: &view,
            engine: true,
            free: 1,
            limit: None,
            line: None,
            watched: &HashMap::new(),
            grabs: &HashMap::new(),
            history: 0,
            servers_down: None,
            disk: None,
        });
        let held = &queue.rows[0];
        assert_eq!(
            (held.fixed.status, held.note().as_str()),
            (Status::Queued, "queue paused"),
            "the engine has not paused it yet, and it fetches nothing more"
        );
        assert_eq!((held.live.speed, held.eta_text().as_str()), (0, ""));
        assert_eq!(
            (queue.header.speed, queue.header.left_text().as_str()),
            (0, "-")
        );
    }

    #[test]
    fn a_job_in_its_server_steps_shows_how_far_the_step_has_come_and_a_bar_with_no_end_when_it_is_not_known()
     {
        use crate::domain::LiveStage::{Extracting, Repairing, Running, Verifying};
        let rows = [active(1, 10_000)];
        for (stage, label) in [
            (Verifying, "Verifying"),
            (Repairing, "Repairing"),
            (Extracting, "Extracting"),
        ] {
            let with = state(&rows, &at_stage(1, stage, Some(0.45)), true);
            let row = &with.rows[0];
            assert_eq!(row.status_label(), label);
            assert_eq!(row.bar(), Some(450), "{label}: the step's own bar");
            assert_eq!(row.percent(), "45.0%");
            let without = state(&rows, &at_stage(1, stage, None), true);
            assert_eq!(without.rows[0].bar(), None, "{label}: no fraction, no end");
            assert_eq!(without.rows[0].percent(), "");
        }
        let script = state(&rows, &at_stage(1, Running, None), true);
        assert_eq!(script.rows[0].status_label(), "Running script");
        let fetching = state(
            &rows,
            &at_stage(1, crate::domain::LiveStage::Fetching, None),
            true,
        );
        assert_eq!(fetching.rows[0].status_label(), "Fetching repair data");
        assert!(
            fetching.rows[0].bar().is_some(),
            "fetching recovery volumes counts bytes"
        );
        let download = state(&rows, &running(1, 2_500, 500), true);
        assert_eq!(download.rows[0].bar(), Some(250));
    }

    #[test]
    fn a_job_that_has_not_started_shows_its_size_and_no_percent() {
        let queue = state(&[waiting(1, 1000)], &View::default(), true);
        let row = &queue.rows[0];
        assert_eq!((row.percent().as_str(), row.done_text().as_str()), ("", ""));
        assert_eq!(row.size_text(), "1000 B");
        let mut begun = waiting(2, 1000);
        begun.bytes_done = 250;
        let queue = state(&[begun], &View::default(), true);
        assert_eq!(queue.rows[0].percent(), "25.0%");
    }

    #[test]
    fn the_job_that_runs_is_first_and_the_next_in_line_is_marked_and_says_when_it_outranks_it() {
        let mut high = waiting(2, 1000);
        high.priority = Priority::High;
        let mut after = waiting(3, 1000);
        after.priority = Priority::High;
        let rows = [high, after, active(1, 10_000)];
        let queue = state(&rows, &running(1, 100, 10), true);
        let order: Vec<NzoId> = queue.rows.iter().map(|row| row.id.clone()).collect();
        assert_eq!(
            order,
            [id(1), id(2), id(3)],
            "the job that downloads stays on top, whatever the dispatcher's order says"
        );
        assert!(!queue.rows[0].fixed.next);
        assert!(
            queue.rows[1].fixed.next,
            "the first job after it is the next in line"
        );
        assert!(!queue.rows[2].fixed.next);
        assert_eq!(queue.rows[1].note(), "takes over soon");
        assert_eq!(queue.rows[2].note(), "", "only one of them can be the next");
        let idle = state(&rows, &View::default(), true);
        assert!(
            idle.rows.iter().all(|row| !row.fixed.next),
            "nothing runs: there is no next, only a queue"
        );
        assert_eq!(idle.rows[0].note(), "");
    }

    #[test]
    fn the_next_in_line_is_the_first_job_after_the_running_one_that_can_start() {
        let mut paused = waiting(2, 1000);
        paused.paused = true;
        let rows = [active(1, 10_000), paused, waiting(3, 1000)];
        let queue = state(&rows, &running(1, 100, 10), true);
        assert!(
            !queue.rows[1].fixed.next,
            "a paused job does not start next"
        );
        assert!(queue.rows[2].fixed.next);

        let mut pause = PauseState::running();
        pause.pause_user(None);
        let view = at_stage(1, crate::domain::LiveStage::PausedInPlace, None);
        let held = build(&Inputs {
            rows: &rows,
            pause: &pause,
            now: Timestamp::from_secs(1_000),
            view: &view,
            engine: true,
            free: 1,
            limit: None,
            line: None,
            watched: &HashMap::new(),
            grabs: &HashMap::new(),
            history: 0,
            servers_down: None,
            disk: None,
        });
        assert!(
            held.rows.iter().all(|row| !row.fixed.next),
            "nothing starts while the queue is paused"
        );
    }

    #[test]
    fn a_limit_is_written_as_the_presets_are() {
        let controls = |limit: u64| Controls {
            limit: Some(limit),
            ..QueueState::empty().controls
        };
        assert_eq!(controls(1_048_576).speed_label(), "1 MB/s");
        assert_eq!(controls(10 * 1_048_576).speed_label(), "10 MB/s");
        assert_eq!(controls(262_144).speed_label(), "256 KB/s");
        assert_eq!(controls(2_621_440).speed_label(), "2.5 MB/s");
        let header = Header {
            limit: Some(1_048_576),
            ..QueueState::empty().header
        };
        assert_eq!(header.limit_note(), "of 1 MB/s limit");
    }

    #[test]
    fn progress_never_goes_back_to_the_bytes_the_row_stored() {
        let mut stored = active(1, 10_000);
        stored.bytes_done = 6_000;
        let queue = state(&[stored], &running(1, 100, 10), true);
        assert_eq!(queue.rows[0].live.done, 6_000);
    }

    #[test]
    fn a_paused_job_is_left_out_of_what_is_left_unless_it_is_force_and_says_paused() {
        let (mut paused, mut forced) = (waiting(1, 1000), waiting(2, 1000));
        paused.paused = true;
        forced.paused = true;
        forced.priority = Priority::Force;
        let queue = state(&[paused, forced, waiting(3, 1000)], &View::default(), true);
        assert_eq!(queue.header.size_left, 2000);
        assert_eq!(queue.rows[0].fixed.status, Status::Paused);
        assert_eq!(queue.rows[0].look(), "paused");
        assert!(!queue.rows[0].can_pause(), "it can be resumed, not paused");
    }

    #[test]
    fn the_user_pause_and_what_is_left_of_a_timed_one_are_the_controls() {
        let mut pause = PauseState::running();
        pause.pause_user(Some(Timestamp::from_secs(1_000 + 14 * 60 + 1)));
        let rows = [waiting(1, 1000)];
        let queue = build(&Inputs {
            rows: &rows,
            pause: &pause,
            now: Timestamp::from_secs(1_000),
            view: &View::default(),
            engine: true,
            free: 1,
            limit: Some(1_048_576),
            line: None,
            watched: &HashMap::new(),
            grabs: &HashMap::new(),
            history: 0,
            servers_down: None,
            disk: None,
        });
        assert!(queue.controls.paused);
        assert_eq!(queue.controls.minutes_left, Some(15), "rounded up");
        assert_eq!(queue.controls.left_text(), "15 minutes");
        assert_eq!(queue.controls.limit_text(), "1 MB/s");
        let ended = build(&Inputs {
            now: Timestamp::from_secs(1_000 + 15 * 60),
            rows: &rows,
            pause: &pause,
            view: &View::default(),
            engine: true,
            free: 1,
            limit: None,
            line: None,
            watched: &HashMap::new(),
            grabs: &HashMap::new(),
            history: 0,
            servers_down: None,
            disk: None,
        });
        assert!(!ended.controls.paused, "a pause that has run out is over");
        pause.set_disk(true);
        let disk = state(&rows, &View::default(), true);
        assert!(disk.controls.disk.is_none(), "this state had no disk pause");
        let with_disk = build(&Inputs {
            rows: &rows,
            pause: &pause,
            now: Timestamp::from_secs(1_000),
            view: &View::default(),
            engine: true,
            free: 1,
            limit: None,
            line: None,
            watched: &HashMap::new(),
            grabs: &HashMap::new(),
            history: 0,
            servers_down: None,
            disk: Some(&room()),
        });
        assert_eq!(with_disk.controls.disk, Some(room()));
    }

    fn room() -> DiskRoom {
        DiskRoom {
            free: "3.0 TB".to_owned(),
            folder: "/downloads/complete".to_owned(),
            limit: "4.9 TB".to_owned(),
        }
    }

    #[test]
    fn a_disk_hold_queues_the_running_job_with_no_pause_and_nothing_outranks_a_job_that_does_not_run()
     {
        let mut pause = PauseState::running();
        pause.set_disk(true);
        let mut high = waiting(2, 1000);
        high.priority = Priority::High;
        let rows = [active(1, 10_000), high];
        for view in [
            running(1, 2_500, 500),
            at_stage(1, crate::domain::LiveStage::PausedInPlace, None),
        ] {
            let queue = build(&Inputs {
                rows: &rows,
                pause: &pause,
                now: Timestamp::from_secs(1_000),
                view: &view,
                engine: true,
                free: 1,
                limit: None,
                line: None,
                watched: &HashMap::new(),
                grabs: &HashMap::new(),
                history: 0,
                servers_down: None,
                disk: Some(&room()),
            });
            let held = &queue.rows[0];
            assert_eq!(
                (held.fixed.status, held.note().as_str()),
                (Status::Queued, "disk full")
            );
            assert!(!held.can_pause(), "the disk holds it");
            assert_eq!(queue.rows[1].note(), "", "nothing runs to outrank");
            assert!(!queue.rows[1].fixed.next, "nothing starts under the hold");
            assert_eq!((queue.header.speed, queue.header.left_secs), (0, None));
            assert_eq!(queue.controls.disk, Some(room()));
        }
    }

    #[test]
    fn with_every_server_failing_a_job_with_no_connection_waits_for_a_server_and_the_alert_says_which()
     {
        let down = ServersDown {
            index: 1,
            name: "news".to_owned(),
            problem: "Nothing answers at news.example.com:563.".to_owned(),
            login: false,
        };
        let rows = [active(1, 10_000)];
        let mut view = running(1, 2_500, 500);
        view.jobs[0].connections = 0;
        let queue = build(&Inputs {
            rows: &rows,
            pause: &PauseState::running(),
            now: Timestamp::from_secs(1_000),
            view: &view,
            engine: true,
            free: 1,
            limit: None,
            line: None,
            watched: &HashMap::new(),
            grabs: &HashMap::new(),
            history: 0,
            servers_down: Some(&down),
            disk: None,
        });
        let row = &queue.rows[0];
        assert_eq!(row.status_label(), "Waiting for a server");
        assert_eq!(
            (row.speed_text().as_str(), row.eta_text().as_str()),
            ("", "")
        );
        assert_eq!(row.look(), "hold");
        assert_eq!(queue.header.speed, 0);
        assert_eq!(queue.controls.servers_down, Some(down.clone()));

        let connected = state(&rows, &running(1, 2_500, 500), true);
        assert_eq!(connected.rows[0].status_label(), "Downloading");
        view.jobs[0].connections = 2;
        let still = build(&Inputs {
            rows: &rows,
            pause: &PauseState::running(),
            now: Timestamp::from_secs(1_000),
            view: &view,
            engine: true,
            free: 1,
            limit: None,
            line: None,
            watched: &HashMap::new(),
            grabs: &HashMap::new(),
            history: 0,
            servers_down: Some(&down),
            disk: None,
        });
        assert_eq!(
            still.rows[0].status_label(),
            "Downloading",
            "a connection is open: it may still fetch"
        );
    }

    #[test]
    fn free_space_is_said_to_a_tenth_so_a_busy_disk_is_not_news_every_second() {
        let rows = [];
        let at = |free| {
            build(&Inputs {
                rows: &rows,
                pause: &PauseState::running(),
                now: Timestamp::from_secs(1),
                view: &View::default(),
                engine: true,
                free,
                limit: None,
                line: None,
                watched: &HashMap::new(),
                grabs: &HashMap::new(),
                history: 0,
                servers_down: None,
                disk: None,
            })
        };
        let gb = 1024u64.pow(3);
        assert_eq!(at(50 * gb).header.free, "50.0 GB");
        assert_eq!(
            at(50 * gb + 4096).header,
            at(50 * gb).header,
            "a few KB is not a change"
        );
        assert_ne!(at(50 * gb + gb / 2).header, at(50 * gb).header);
    }

    fn rows_of(ids: &[u32]) -> QueueState {
        let rows: Vec<JobRow> = ids.iter().map(|n| waiting(*n, 1000)).collect();
        state(&rows, &View::default(), true)
    }

    #[test]
    fn a_rev_is_the_same_for_the_same_markup_and_not_for_any_other() {
        let first = |rows: &[JobRow], view: &View| state(rows, view, true).rows[0].rev();
        let row = waiting(1, 1000);
        let rev = first(std::slice::from_ref(&row), &View::default());
        assert_eq!(rev, first(&[row.clone(), waiting(2, 7)], &View::default()));
        let mut paused = row.clone();
        paused.paused = true;
        assert_ne!(rev, first(&[paused], &View::default()));
        assert_eq!(
            first(&[active(1, 1000)], &running(1, 500, 50)),
            first(&[active(1, 1000)], &running(1, 600, 70)),
            "numbers that move are not markup"
        );
        let controls = |engine| state(&[], &View::default(), engine).controls.rev();
        assert_eq!(controls(true), controls(true));
        assert_ne!(controls(true), controls(false));
    }

    #[test]
    fn the_digest_is_the_same_for_the_same_markup_and_not_for_any_other() {
        let rows = |paused: bool| {
            let mut rows = vec![waiting(1, 1000), waiting(2, 1000)];
            rows[1].paused = paused;
            rows
        };
        let a = state(&rows(false), &View::default(), true);
        assert_eq!(
            a.digest(),
            state(&rows(false), &View::default(), true).digest()
        );
        let moved = state(&rows(false), &running(1, 500, 50), true);
        let still = state(&rows(false), &running(1, 600, 70), true);
        assert_eq!(
            moved.digest(),
            still.digest(),
            "numbers that move are not markup"
        );
        for other in [
            state(&rows(true), &View::default(), true),
            state(&rows(false), &View::default(), false),
            state(&[waiting(1, 1000)], &View::default(), true),
            state(
                &[waiting(2, 1000), waiting(1, 1000)],
                &View::default(),
                true,
            ),
        ] {
            assert_ne!(other.digest(), a.digest());
        }
    }

    #[test]
    fn a_change_of_history_is_a_frame_and_no_part_of_what_the_queue_shows() {
        let old = rows_of(&[1, 2]);
        let mut new = old.clone();
        new.history = 5;
        assert_ne!(old, new, "a change of history makes a frame");
        assert!(
            diff(&old, &new).is_empty(),
            "so that no event is sent for it"
        );
    }

    #[test]
    fn the_same_queue_is_no_change_and_a_new_header_or_control_is_one() {
        let one = rows_of(&[1, 2, 3]);
        assert!(diff(&one, &one).is_empty());
        let mut other = one.clone();
        other.header.free = "1.0 GB".into();
        let delta = diff(&one, &other);
        assert!(delta.header && !delta.controls && delta.structure == Structure::Same);
        other.controls.paused = true;
        assert!(diff(&one, &other).controls);
    }

    #[test]
    fn a_job_that_joins_at_the_end_is_appended_and_one_that_leaves_is_deleted() {
        let old = rows_of(&[1, 2, 3]);
        let appended = diff(&old, &rows_of(&[1, 2, 3, 4]));
        assert_eq!(
            appended.structure,
            Structure::Edit {
                delete: vec![],
                replace: vec![],
                append: vec![3],
                place: vec![]
            }
        );
        let deleted = diff(&old, &rows_of(&[1, 3]));
        assert_eq!(
            deleted.structure,
            Structure::Edit {
                delete: vec![id(2)],
                replace: vec![],
                append: vec![],
                place: vec![]
            }
        );
        let both = diff(&old, &rows_of(&[2, 3, 7, 8]));
        assert_eq!(
            both.structure,
            Structure::Edit {
                delete: vec![id(1)],
                replace: vec![],
                append: vec![2, 3],
                place: vec![]
            }
        );
        let emptied = diff(&old, &rows_of(&[]));
        assert_eq!(
            emptied.structure,
            Structure::Edit {
                delete: vec![id(1), id(2), id(3)],
                replace: vec![],
                append: vec![],
                place: vec![]
            }
        );
        let filled = diff(&rows_of(&[]), &old);
        assert_eq!(
            filled.structure,
            Structure::Edit {
                delete: vec![],
                replace: vec![],
                append: vec![0, 1, 2],
                place: vec![]
            }
        );
    }

    fn place_of(old: &[u32], new: &[u32]) -> Vec<(u32, Option<u32>)> {
        let number = |id: &NzoId| {
            (1..100)
                .find(|n| &shapes::nzo(*n) == id)
                .expect("an id of the tests")
        };
        match diff(&rows_of(old), &rows_of(new)).structure {
            Structure::Edit { place, .. } => place
                .iter()
                .map(|step| (number(&step.id), step.after.as_ref().map(number)))
                .collect(),
            Structure::Same => Vec::new(),
        }
    }

    #[test]
    fn a_row_that_changed_place_is_placed_after_the_row_before_it_and_the_others_stay() {
        let old = [1, 2, 3, 4, 5];
        assert_eq!(place_of(&old, &[1, 2, 3, 4, 5]), []);
        assert_eq!(place_of(&old, &[3, 1, 2, 4, 5]), [(3, None)], "to the top");
        assert_eq!(
            place_of(&old, &[1, 2, 4, 5, 3]),
            [(3, Some(5))],
            "to the bottom"
        );
        assert_eq!(place_of(&old, &[1, 4, 2, 3, 5]), [(4, Some(1))], "up two");
        assert_eq!(
            place_of(&old, &[2, 1, 3, 4, 5]).len(),
            1,
            "a swap moves one of the two"
        );
        assert_eq!(
            place_of(&old, &[5, 4, 3, 2, 1]).len(),
            4,
            "a reversal moves all but one"
        );
    }

    #[test]
    fn a_job_that_joins_anywhere_but_the_end_is_appended_and_placed() {
        let old = [1, 2, 3];
        assert_eq!(place_of(&old, &[9, 1, 2, 3]), [(9, None)]);
        assert_eq!(place_of(&old, &[1, 9, 2, 3]), [(9, Some(1))]);
        assert_eq!(
            place_of(&old, &[1, 2, 3, 9]),
            [],
            "at the end it needs none"
        );
        assert_eq!(
            place_of(&old, &[2, 1]),
            [(2, None)],
            "a job that left and a reorder of those that stayed"
        );
        let delta = diff(&rows_of(&old), &rows_of(&[1, 9, 2, 3]));
        assert_eq!(
            delta.structure,
            Structure::Edit {
                delete: vec![],
                replace: vec![],
                append: vec![1],
                place: vec![Placement {
                    id: id(9),
                    after: Some(id(1))
                }]
            }
        );
    }

    /// What a client does with an edit: the rows that left go, the new rows are put at the end,
    /// and the placements are made one by one.
    fn applied(old: &QueueState, new: &QueueState) -> Vec<NzoId> {
        let Structure::Edit {
            delete,
            append,
            place,
            ..
        } = diff(old, new).structure
        else {
            return old.rows.iter().map(|row| row.id.clone()).collect();
        };
        let mut list: Vec<NzoId> = old
            .rows
            .iter()
            .map(|row| row.id.clone())
            .filter(|id| !delete.contains(id))
            .collect();
        list.extend(append.iter().map(|at| new.rows[*at].id.clone()));
        for step in place {
            list.retain(|id| *id != step.id);
            let to = step.after.map_or(0, |after| {
                list.iter()
                    .position(|id| *id == after)
                    .expect("a row to follow")
                    + 1
            });
            list.insert(to, step.id);
        }
        list
    }

    #[test]
    fn the_edit_of_any_two_orders_turns_the_one_into_the_other() {
        // A deterministic spread of lists: every size, jobs that leave, jobs that join, any order.
        let mut seed = 0x2545_f491_4f6c_dd1d_u64;
        let mut next = move |bound: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % bound
        };
        let shuffled = |next: &mut dyn FnMut(u64) -> u64| {
            let mut ids: Vec<u32> = (1..=14).filter(|_| next(3) != 0).collect();
            for at in (1..ids.len()).rev() {
                ids.swap(at, usize::try_from(next(at as u64 + 1)).unwrap());
            }
            ids
        };
        for _ in 0..3000 {
            let (old, new) = (shuffled(&mut next), shuffled(&mut next));
            let (old_state, new_state) = (rows_of(&old), rows_of(&new));
            let expected: Vec<NzoId> = new.iter().map(|n| id(*n)).collect();
            assert_eq!(
                applied(&old_state, &new_state),
                expected,
                "{old:?} to {new:?}"
            );
            let kept = old.iter().filter(|n| new.contains(n)).count();
            let steps = place_of(&old, &new).len();
            assert!(
                steps <= kept.saturating_sub(1) + new.len() - kept,
                "{old:?} {new:?}"
            );
        }
    }

    #[test]
    fn reversing_a_large_queue_needs_one_move_per_row_but_one() {
        let old = rows_of(&(1..=10_000).collect::<Vec<_>>());
        let mut new = old.clone();
        new.rows.reverse();
        let Structure::Edit {
            place,
            replace,
            append,
            delete,
        } = diff(&old, &new).structure
        else {
            panic!("the order changed");
        };
        assert!(replace.is_empty() && append.is_empty() && delete.is_empty());
        assert_eq!(place.len(), old.rows.len() - 1);
        for (at, step) in place.iter().enumerate() {
            assert_eq!(step.id, new.rows[at].id);
            assert_eq!(
                step.after.as_ref(),
                at.checked_sub(1).map(|i| &new.rows[i].id)
            );
        }
    }

    #[test]
    fn a_long_queue_with_one_row_moved_is_one_placement() {
        let old: Vec<u32> = (1..=300).collect();
        for to in [0, 1, 150, 298, 299] {
            let mut new = old.clone();
            let moved = new.remove(200);
            new.insert(to, moved);
            let delta = diff(&rows_of(&old), &rows_of(&new));
            let Structure::Edit { place, .. } = delta.structure else {
                assert_eq!(to, 200);
                continue;
            };
            assert_eq!(place.len(), 1, "to {to}");
            assert_eq!(place[0].id, id(201));
        }
    }

    #[test]
    fn a_row_shown_differently_is_replaced_and_one_whose_numbers_moved_is_not() {
        let mut rows = vec![waiting(1, 1000), waiting(2, 1000), active(3, 1000)];
        let old = state(&rows, &running(3, 100, 50), true);
        rows[1].paused = true;
        let new = state(&rows, &running(3, 400, 100), true);
        let delta = diff(&old, &new);
        assert_eq!(
            delta.structure,
            Structure::Edit {
                delete: vec![],
                replace: vec![2],
                append: vec![],
                place: vec![]
            }
        );
        assert_eq!(
            delta.moved,
            [0],
            "the running job's numbers, not the replaced row's: it is on top"
        );
        assert!(delta.header, "the speed moved");
    }

    #[test]
    fn numbers_that_did_not_change_are_not_sent_and_a_placed_row_keeps_its_own() {
        let a = state(&[active(1, 10_000)], &running(1, 100, 50), true);
        let same = diff(&a, &a);
        assert!(same.is_empty());
        let b = state(&[active(1, 10_000)], &running(1, 150, 50), true);
        let delta = diff(&a, &b);
        assert_eq!(delta.moved, [0]);
        assert_eq!(delta.structure, Structure::Same);
        let reordered = diff(
            &state(
                &[active(3, 10_000), waiting(1, 1000), waiting(2, 1000)],
                &running(3, 100, 50),
                true,
            ),
            &state(
                &[active(3, 10_000), waiting(2, 1000), waiting(1, 1000)],
                &running(3, 200, 50),
                true,
            ),
        );
        assert!(
            matches!(reordered.structure, Structure::Edit { ref place, .. } if place.len() == 1)
        );
        assert_eq!(
            reordered.moved,
            [0],
            "the row that stayed has numbers that moved; the one that was placed has none"
        );
    }

    #[test]
    fn jobs_held_for_a_cause_are_counted_by_cause() {
        let mut held = waiting(1, 1000);
        held.phase = match held.phase {
            Phase::Queued { nzb, .. } => Phase::Queued {
                nzb,
                state: Stage::Held(Hold::Servers {
                    since: Timestamp::from_secs(1),
                    next_probe: Timestamp::from_secs(2),
                }),
            },
            other => other,
        };
        let mut second = held.clone();
        second.nzo_id = id(2);
        let queue = state(&[held, second, waiting(3, 1000)], &View::default(), true);
        assert_eq!(
            queue.controls.holds,
            [Held {
                why: "no news server delivers articles",
                jobs: 2
            }]
        );
        assert_eq!(queue.rows[0].look(), "hold");
        assert_eq!(
            queue.rows[0].note(),
            "HELD: no news server delivers articles"
        );
    }
}
