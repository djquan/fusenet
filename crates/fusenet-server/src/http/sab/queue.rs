//! `mode=queue`: the jobs that are waiting or downloading, as SABnzbd lists them.
//!
//! The answer is a function of the job rows, what the engine says of them, and the numbers the
//! caller measured. The filters are `nzbqueue.queue_info`'s: `search`, `cat` or `category`,
//! `priority`, `status` and `nzo_ids`, each a comma list where more than one is meant. Only
//! `search` and `nzo_ids` change `noofslots`, as in SABnzbd (plan T2).

use serde::Serialize;

use super::format::{kb_per_sec, mb2, percent, time_left, units, units_b};
use super::live::LiveProgress;
use super::params::SabParams;
use super::reply::SabAnswer;
use super::slot::{
    Listed, NO_SERVER_LABEL, Status, classify, hold_label, priority_name, script_shown,
};
use super::status::{disk_fields, pause_int, speed_limit};
use super::{Facts, VERSION};
use crate::domain::{JobRow, LiveStage, Phase, Priority, QueueState, Source, Timestamp};

/// What a request to `mode=queue` asked to see.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QueueQuery {
    /// Slots to skip.
    pub start: u32,
    /// Slots to show, 0 for all.
    pub limit: u32,
    /// Part of a name, in any case.
    pub search: Option<String>,
    /// Category names, exactly.
    pub categories: Vec<String>,
    /// Priority numbers.
    pub priorities: Vec<String>,
    /// Status names.
    pub statuses: Vec<String>,
    /// Job ids.
    pub nzo_ids: Vec<String>,
}

impl QueueQuery {
    pub fn parse(params: &SabParams<'_>) -> Self {
        let count = |key| {
            params
                .integer(key)
                .map_or(0, |n| u32::try_from(n.max(0)).unwrap_or(u32::MAX))
        };
        Self {
            start: count("start"),
            limit: count("limit"),
            search: params.text("search").map(str::to_lowercase),
            categories: owned(params.list(&["cat", "category"])),
            priorities: owned(params.list(&["priority"])),
            statuses: owned(params.list(&["status"])),
            nzo_ids: owned(params.list(&["nzo_ids"])),
        }
    }

    fn matches(&self, row: &JobRow, status: Status) -> bool {
        let name = row.name.to_lowercase();
        self.search
            .as_ref()
            .is_none_or(|search| name.contains(search))
            && (self.categories.is_empty()
                || self
                    .categories
                    .iter()
                    .any(|cat| cat == row.category.as_str()))
            && (self.priorities.is_empty()
                || self
                    .priorities
                    .iter()
                    .any(|number| *number == row.priority.number().to_string()))
            && (self.statuses.is_empty()
                || self.statuses.iter().any(|name| name == status.as_str()))
            && (self.nzo_ids.is_empty() || self.nzo_ids.iter().any(|id| id == row.nzo_id.as_str()))
    }
}

fn owned(entries: Vec<&str>) -> Vec<String> {
    entries.into_iter().map(str::to_owned).collect()
}

/// What the answer is built from, besides the settings.
#[derive(Debug, Clone, Copy)]
pub struct QueueView<'a> {
    /// Every job that is not finished, in the order the dispatcher runs them.
    pub rows: &'a [JobRow],
    /// What the engine says of the jobs it has.
    pub live: &'a LiveProgress,
    /// The time of the request.
    pub now: Timestamp,
}

#[derive(Serialize)]
struct Slot {
    index: u32,
    nzo_id: String,
    unpackopts: String,
    priority: &'static str,
    script: String,
    filename: String,
    labels: Vec<String>,
    password: String,
    cat: String,
    mbleft: String,
    mb: String,
    size: String,
    sizeleft: String,
    percentage: String,
    mbmissing: &'static str,
    direct_unpack: Option<&'static str>,
    status: &'static str,
    timeleft: String,
    avg_age: &'static str,
    time_added: i64,
}

#[derive(Serialize)]
struct Header {
    version: &'static str,
    paused: bool,
    pause_int: String,
    paused_all: bool,
    diskspace1: String,
    diskspace2: String,
    diskspace1_norm: String,
    diskspace2_norm: String,
    diskspacetotal1: String,
    diskspacetotal2: String,
    speedlimit: String,
    speedlimit_abs: String,
    have_warnings: String,
    finishaction: Option<&'static str>,
    quota: &'static str,
    have_quota: bool,
    left_quota: &'static str,
    cache_art: &'static str,
    cache_size: &'static str,
    kbpersec: String,
    speed: String,
    mbleft: String,
    mb: String,
    sizeleft: String,
    size: String,
    noofslots_total: usize,
    noofslots: usize,
    start: u32,
    limit: u32,
    finish: u64,
    status: &'static str,
    timeleft: String,
    slots: Vec<Slot>,
}

#[derive(Serialize)]
struct Reply {
    queue: Header,
}

/// A job's size and what is left of it. A job that is not running keeps the bytes it had when it
/// stopped, so its progress never jumps back (HP3).
pub(crate) fn sizes(row: &JobRow, live: &LiveProgress) -> (u64, u64) {
    let done = live
        .jobs
        .get(&row.nzo_id)
        .map_or(row.bytes_done, |job| job.bytes_done.max(row.bytes_done));
    (row.bytes_total, row.bytes_total.saturating_sub(done))
}

/// What the slot of a job on the queue says of it.
fn slot(row: &JobRow, status: Status, index: u32, view: &QueueView<'_>, speed: u64) -> Slot {
    let (total, left) = sizes(row, view.live);
    let mut labels: Vec<String> = row
        .label
        .map(|label| label.as_str().to_owned())
        .into_iter()
        .collect();
    let filename = match (&row.phase, &row.source) {
        (
            Phase::Grabbing {
                next_try, attempts, ..
            },
            Source::Url { url },
        ) => {
            let wait = next_try.secs().saturating_sub(view.now.secs());
            if *attempts > 0 && wait > 0 {
                labels.push(format!("WAIT {wait} sec"));
            }
            format!("Trying to fetch NZB from {url}")
        }
        _ => row.name.clone(),
    };
    if let Phase::Queued { state, .. } = &row.phase {
        match state {
            QueueState::Held(hold) => labels.push(hold_label(hold).to_owned()),
            QueueState::Waiting if !view.live.engine && status == Status::Queued => {
                labels.push(NO_SERVER_LABEL.to_owned());
            }
            _ => {}
        }
    }
    let running = matches!(status, Status::Downloading | Status::Fetching);
    let timeleft = time_left(if running {
        left.checked_div(speed).unwrap_or(0)
    } else {
        0
    });
    Slot {
        index,
        nzo_id: row.nzo_id.to_string(),
        unpackopts: row.pp.number().to_string(),
        priority: priority_name(row.priority),
        script: script_shown(row),
        filename,
        labels,
        password: row.passwords.first().cloned().unwrap_or_default(),
        cat: row.category.to_string(),
        mbleft: mb2(left),
        mb: mb2(total),
        size: units_b(total),
        sizeleft: units_b(left),
        percentage: percent(total.saturating_sub(left), total),
        mbmissing: "0.00",
        direct_unpack: None,
        status: status.as_str(),
        timeleft,
        avg_age: "-",
        time_added: row.added.secs(),
    }
}

/// The answer to `mode=queue`.
pub fn answer(facts: &Facts<'_>, query: &QueueQuery, view: &QueueView<'_>) -> SabAnswer {
    let paused_all = facts.status.paused;
    let speed = view.live.speed;
    let listed: Vec<(&JobRow, Status)> = view
        .rows
        .iter()
        .filter_map(|row| match classify(row, view.live, paused_all) {
            Listed::Queue(status) => Some((row, status)),
            Listed::History(_) => None,
        })
        .collect();

    // The jobs that count toward the totals: not paused, or Force.
    let counted = || {
        listed
            .iter()
            .filter(|(row, _)| !row.paused || row.priority == Priority::Force)
    };
    let (mut total, mut left) = (0u64, 0u64);
    for (row, _) in counted() {
        let (size, remaining) = sizes(row, view.live);
        total = total.saturating_add(size);
        left = left.saturating_add(remaining);
    }
    let noofslots_total = counted().count();

    let mut slots = Vec::new();
    let mut matched = 0u32;
    for (row, status) in &listed {
        if !query.matches(row, *status) {
            continue;
        }
        let in_page = query.limit == 0
            || (matched >= query.start
                && u64::from(matched) < u64::from(query.start) + u64::from(query.limit));
        if in_page {
            slots.push(slot(row, *status, matched, view, speed));
        }
        matched += 1;
    }
    let noofslots = if query.search.is_some() || !query.nzo_ids.is_empty() {
        matched as usize
    } else {
        listed.len()
    };

    let downloading = view
        .live
        .jobs
        .values()
        .any(|job| matches!(job.stage, LiveStage::Downloading | LiveStage::Fetching));
    let status = if paused_all {
        "Paused"
    } else if downloading {
        "Downloading"
    } else {
        "Idle"
    };
    let (speedlimit, speedlimit_abs) = speed_limit(facts.settings);
    let disks = disk_fields(facts.status);
    SabAnswer::json(&Reply {
        queue: Header {
            version: VERSION,
            paused: paused_all,
            pause_int: pause_int(facts.status.pause_left),
            paused_all: false,
            diskspace1: disks.free_work,
            diskspace2: disks.free_complete,
            diskspace1_norm: disks.free_work_norm,
            diskspace2_norm: disks.free_complete_norm,
            diskspacetotal1: disks.total_work,
            diskspacetotal2: disks.total_complete,
            speedlimit,
            speedlimit_abs,
            have_warnings: facts.status.warnings.len().to_string(),
            finishaction: None,
            quota: "0 B",
            have_quota: false,
            left_quota: "0 B",
            cache_art: "0",
            cache_size: "0 B",
            kbpersec: kb_per_sec(speed),
            speed: units(speed),
            mbleft: mb2(left),
            mb: mb2(total),
            sizeleft: units_b(left),
            size: units_b(total),
            noofslots_total,
            noofslots,
            start: query.start,
            limit: query.limit,
            finish: u64::from(query.start) + u64::from(query.limit),
            status,
            timeleft: time_left(left.checked_div(speed).unwrap_or(0)),
            slots,
        },
    })
}
