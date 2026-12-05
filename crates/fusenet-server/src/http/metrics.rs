//! `/metrics`: the numbers of the server as Prometheus text exposition format 0.0.4, written by
//! hand. A scrape reads the store once and the dispatcher's live snapshot, and [`render`] turns
//! plain numbers into text.

use std::collections::BTreeMap;
use std::time::Duration;

use super::sab::LiveProgress;
use crate::domain::JobRow;
use crate::domain::stats::DayCount;

/// The `Content-Type` of the exposition format 0.0.4.
pub const CONTENT_TYPE: &str = "text/plain; version=0.0.4; charset=utf-8";

/// How many UTC days `fusenet_server_day_bytes` has: the newest that have a row.
pub const DAYS: usize = 7;

/// Where a job in the queue is, as far as a scrape tells.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Stage {
    /// Its link is being fetched.
    Grabbing,
    /// It waits for its turn.
    Queued,
    /// It waits because something is missing: a server, disk space, the work folder.
    Held,
    /// The engine is fetching its articles.
    Downloading,
    /// It is verified, repaired, unpacked, moved, or its script runs.
    PostProcessing,
    /// It is paused.
    Paused,
}

impl Stage {
    /// Every stage, in the order a scrape lists them.
    pub const ALL: [Self; 6] = [
        Self::Grabbing,
        Self::Queued,
        Self::Held,
        Self::Downloading,
        Self::PostProcessing,
        Self::Paused,
    ];

    /// The value of the `state` label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Grabbing => "grabbing",
            Self::Queued => "queued",
            Self::Held => "held",
            Self::Downloading => "downloading",
            Self::PostProcessing => "post-processing",
            Self::Paused => "paused",
        }
    }
}

/// The stage of `row`, or none for a job that is finished.
pub fn stage_of(_row: &JobRow, _live: &LiveProgress, _paused_all: bool) -> Option<Stage> {
    None
}

/// What the queue is doing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Queue {
    /// How many jobs are in each stage. A stage that is not here has none.
    pub jobs: BTreeMap<Stage, u64>,
    /// Whether the user has paused the queue.
    pub paused: bool,
    /// Bytes a second, over every connection.
    pub speed: u64,
    /// Bytes left in the jobs the queue's totals count.
    pub bytes_remaining: u64,
}

impl Queue {
    /// The queue made of `rows`, the jobs that are not finished.
    pub fn of(_rows: &[JobRow], _live: &LiveProgress, _paused_all: bool) -> Self {
        Self::default()
    }
}

/// What one indexer served.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexerGrabs {
    /// The indexer's name.
    pub name: String,
    /// The grabs it served an app.
    pub grabs: u64,
}

/// Everything a scrape says.
#[derive(Clone, Debug)]
pub struct Numbers {
    /// The version of this build.
    pub version: &'static str,
    /// How long the process has run.
    pub uptime: Duration,
    /// The queue.
    pub queue: Queue,
    /// The jobs in history that completed.
    pub completed: u64,
    /// The jobs in history that failed.
    pub failed: u64,
    /// The names of the servers in the settings, which a scrape lists at zero until they send.
    pub servers: Vec<String>,
    /// Every row of `server_day`.
    pub days: Vec<DayCount>,
    /// The indexers in the settings, with what each served.
    pub indexers: Vec<IndexerGrabs>,
}

/// The exposition of `numbers`.
pub fn render(_numbers: &Numbers) -> String {
    String::new()
}
