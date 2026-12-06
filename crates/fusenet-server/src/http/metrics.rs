//! `/metrics`: the numbers of the server as Prometheus text exposition format 0.0.4, written by
//! hand. A scrape reads the store once and the dispatcher's live snapshot, and [`render`] turns
//! plain numbers into text, so every rule of the text is a function of its arguments.
//!
//! ```text
//!   Store::scrape ───────┐ one transaction: the jobs not finished, the pause, history by
//!                        │ outcome, server_day, the grabs of each indexer
//!   Dispatcher::board ───┼──► Numbers ──► render ──► text/plain; version=0.0.4
//!   settings, uptime ────┤
//!   indexer caches ──────┘
//! ```
//!
//! A name in a label (a server's, an indexer's) is text from a file that a UI will edit, so a
//! label value is escaped as the format says (`\\`, `\"` and `\n`), and it is the only place a
//! name reaches the text. Series are made by name and summed, so two servers that share a name are
//! one series, and cardinality is bounded by the names in the settings and `server_day` and
//! [`DAYS`], never by a job.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::time::Duration;

use axum::body::Body;
use axum::http::{HeaderValue, Response, StatusCode, header};

use super::api::{self, Call};
use super::sab::LiveProgress;
use super::sab::queue::sizes;
use super::sab::slot::{Listed, Status, classify};
use super::{measure, reply};
use crate::domain::stats::DayCount;
use crate::domain::{JobRow, Phase, Priority, QueueState, Timestamp};
use crate::indexers::CachedBytes;
use crate::store::StoreError;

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

/// The stage of `row`, or none for a job that is finished. It is the status the queue shows the
/// job with, which the engine's side of the job decides, and a hold told apart from a wait.
pub fn stage_of(row: &JobRow, live: &LiveProgress, paused_all: bool) -> Option<Stage> {
    let status = match classify(row, live, paused_all) {
        Listed::History(Status::Completed | Status::Failed) => return None,
        Listed::History(_) => return Some(Stage::PostProcessing),
        Listed::Queue(status) => status,
    };
    Some(match status {
        Status::Grabbing => Stage::Grabbing,
        Status::Queued if is_held(row) => Stage::Held,
        Status::Queued => Stage::Queued,
        Status::Paused => Stage::Paused,
        Status::Downloading | Status::Fetching => Stage::Downloading,
        Status::Verifying
        | Status::Repairing
        | Status::Extracting
        | Status::Moving
        | Status::Running => Stage::PostProcessing,
        Status::Completed | Status::Failed => return None,
    })
}

fn is_held(row: &JobRow) -> bool {
    matches!(
        row.phase,
        Phase::Queued {
            state: QueueState::Held(_),
            ..
        }
    )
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
    /// The queue made of `rows`, the jobs that are not finished. Its bytes are what `mode=queue`
    /// says is left: the jobs on its list that are not paused, and Force jobs, with what the
    /// engine has fetched of those it runs.
    pub fn of(rows: &[JobRow], live: &LiveProgress, paused_all: bool) -> Self {
        let mut queue = Self {
            jobs: BTreeMap::new(),
            paused: paused_all,
            speed: live.speed,
            bytes_remaining: 0,
        };
        for row in rows {
            let Some(stage) = stage_of(row, live, paused_all) else {
                continue;
            };
            *queue.jobs.entry(stage).or_default() += 1;
            let listed = stage != Stage::PostProcessing;
            if listed && (!row.paused || row.priority == Priority::Force) {
                queue.bytes_remaining = queue.bytes_remaining.saturating_add(sizes(row, live).1);
            }
        }
        queue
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
    /// The jobs in history that completed, archived ones included.
    pub completed: u64,
    /// The jobs in history that failed, archived ones included.
    pub failed: u64,
    /// The names of the servers in the settings, which a scrape lists at zero until they send.
    pub servers: Vec<String>,
    /// Every row of `server_day`.
    pub days: Vec<DayCount>,
    /// The indexers in the settings, with what each served.
    pub indexers: Vec<IndexerGrabs>,
    /// What the indexer client's caches hold.
    pub cached: CachedBytes,
}

/// What a server has sent, summed over the days.
#[derive(Default)]
struct Sent {
    bytes: u64,
    tried: u64,
    ok: u64,
}

/// The text being written: each metric is declared once, then its series follow.
struct Text(String);

impl Text {
    /// `help` is plain text: a backslash or a newline in it would have to be escaped.
    fn family(&mut self, name: &str, kind: &str, help: &str) {
        let _ = writeln!(self.0, "# HELP {name} {help}\n# TYPE {name} {kind}");
    }

    fn sample(&mut self, name: &str, labels: &[(&str, &str)], value: impl std::fmt::Display) {
        self.0.push_str(name);
        for (index, (key, text)) in labels.iter().enumerate() {
            self.0.push(if index == 0 { '{' } else { ',' });
            let _ = write!(self.0, "{key}=\"");
            for c in text.chars() {
                match c {
                    '\\' => self.0.push_str("\\\\"),
                    '"' => self.0.push_str("\\\""),
                    '\n' => self.0.push_str("\\n"),
                    c => self.0.push(c),
                }
            }
            self.0.push('"');
        }
        if !labels.is_empty() {
            self.0.push('}');
        }
        let _ = writeln!(self.0, " {value}");
    }
}

/// The exposition of `numbers`.
pub fn render(numbers: &Numbers) -> String {
    let mut text = Text(String::new());
    text.family(
        "fusenet_build_info",
        "gauge",
        "Always 1, labelled with the version this build is.",
    );
    text.sample("fusenet_build_info", &[("version", numbers.version)], 1);
    text.family(
        "fusenet_uptime_seconds",
        "gauge",
        "Seconds since the server started.",
    );
    text.sample(
        "fusenet_uptime_seconds",
        &[],
        format!("{:.3}", numbers.uptime.as_secs_f64()),
    );

    let queue = &numbers.queue;
    text.family(
        "fusenet_queue_jobs",
        "gauge",
        "Jobs in the queue by stage; a job in its server step or being verified, repaired or unpacked is post-processing.",
    );
    for stage in Stage::ALL {
        let count = queue.jobs.get(&stage).copied().unwrap_or(0);
        text.sample("fusenet_queue_jobs", &[("state", stage.label())], count);
    }
    text.family(
        "fusenet_queue_paused",
        "gauge",
        "1 while the user has paused the queue, a timed pause that has not run out included, else 0.",
    );
    text.sample("fusenet_queue_paused", &[], u8::from(queue.paused));
    text.family(
        "fusenet_download_speed_bytes_per_second",
        "gauge",
        "Bytes a second the engine fetches over every connection, now.",
    );
    text.sample("fusenet_download_speed_bytes_per_second", &[], queue.speed);
    text.family(
        "fusenet_queue_bytes_remaining",
        "gauge",
        "Bytes left to fetch in the jobs the queue counts: those not paused, and Force jobs.",
    );
    text.sample("fusenet_queue_bytes_remaining", &[], queue.bytes_remaining);
    text.family(
        "fusenet_history_jobs",
        "gauge",
        "Jobs now in history by how they ended, archived ones included.",
    );
    text.sample(
        "fusenet_history_jobs",
        &[("outcome", "completed")],
        numbers.completed,
    );
    text.sample(
        "fusenet_history_jobs",
        &[("outcome", "failed")],
        numbers.failed,
    );

    let mut servers: BTreeMap<&str, Sent> = BTreeMap::new();
    for name in &numbers.servers {
        servers.entry(name).or_default();
    }
    for row in &numbers.days {
        let sent = servers.entry(&row.server).or_default();
        sent.bytes = sent.bytes.saturating_add(row.bytes);
        sent.tried = sent.tried.saturating_add(row.tried);
        sent.ok = sent.ok.saturating_add(row.ok);
    }
    text.family(
        "fusenet_server_bytes_total",
        "counter",
        "Bytes each news server has sent, over every day counted.",
    );
    for (name, sent) in &servers {
        text.sample(
            "fusenet_server_bytes_total",
            &[("server", name)],
            sent.bytes,
        );
    }
    text.family(
        "fusenet_server_articles_total",
        "counter",
        "Articles each news server was asked for, and those it sent intact.",
    );
    for (name, sent) in &servers {
        for (result, count) in [("requested", sent.tried), ("received", sent.ok)] {
            text.sample(
                "fusenet_server_articles_total",
                &[("server", name), ("result", result)],
                count,
            );
        }
    }
    text.family(
        "fusenet_server_day_bytes",
        "gauge",
        "Bytes a news server sent on a UTC day, for the 7 newest days that have a row.",
    );
    for ((server, day), bytes) in newest_days(&numbers.days) {
        text.sample(
            "fusenet_server_day_bytes",
            &[("server", server), ("day", day)],
            bytes,
        );
    }

    let mut grabs: BTreeMap<&str, u64> = BTreeMap::new();
    for indexer in &numbers.indexers {
        let sum = grabs.entry(&indexer.name).or_default();
        *sum = sum.saturating_add(indexer.grabs);
    }
    text.family(
        "fusenet_indexer_grabs_total",
        "counter",
        "NZBs each indexer has served to an app.",
    );
    for (name, count) in grabs {
        text.sample("fusenet_indexer_grabs_total", &[("indexer", name)], count);
    }

    text.family(
        "fusenet_indexer_cache_bytes",
        "gauge",
        "Bytes the indexer client holds in each of its caches, each indexer's responses and the merged searches. Neither passes 8 MiB.",
    );
    for (cache, bytes) in [
        ("responses", numbers.cached.responses),
        ("searches", numbers.cached.searches),
    ] {
        text.sample("fusenet_indexer_cache_bytes", &[("cache", cache)], bytes);
    }
    text.0
}

/// The bytes of each server on each of the [`DAYS`] newest days that have a row, by server then day.
fn newest_days(rows: &[DayCount]) -> BTreeMap<(&str, &str), u64> {
    let mut days: Vec<&str> = rows.iter().map(|row| row.day.as_str()).collect();
    days.sort_unstable();
    days.dedup();
    let newest = &days[days.len().saturating_sub(DAYS)..];
    let mut bytes: BTreeMap<(&str, &str), u64> = BTreeMap::new();
    for row in rows.iter().filter(|row| newest.contains(&row.day.as_str())) {
        let sum = bytes.entry((&row.server, &row.day)).or_default();
        *sum = sum.saturating_add(row.bytes);
    }
    bytes
}

/// The answer to `GET /metrics` for a caller that has shown the full key: one read of the store,
/// and a 500 that says nothing of it when the store cannot be read.
pub(super) async fn scrape(call: &Call<'_>) -> Response<Body> {
    match collect(call).await {
        Ok(numbers) => exposition(render(&numbers)),
        Err(error) => {
            tracing::warn!(%error, "a scrape of /metrics could not read the store");
            unreadable()
        }
    }
}

async fn collect(call: &Call<'_>) -> Result<Numbers, StoreError> {
    let scraped = call.app.store().scrape().await?;
    let live = api::live(call);
    let (paused, _) = measure::user_pause(&scraped.pause, Timestamp::now());
    let settings = &call.snap.settings;
    let indexers = settings
        .indexers
        .iter()
        .map(|indexer| IndexerGrabs {
            name: indexer.name.clone(),
            grabs: scraped
                .grabs
                .iter()
                .find(|(id, _)| *id == indexer.id.get())
                .map_or(0, |(_, grabs)| *grabs),
        })
        .collect();
    Ok(Numbers {
        version: env!("CARGO_PKG_VERSION"),
        uptime: call.app.startup().started.elapsed(),
        queue: Queue::of(&scraped.queue, &live, paused),
        completed: scraped.completed,
        failed: scraped.failed,
        servers: settings
            .servers
            .iter()
            .map(|server| server.name.clone())
            .collect(),
        days: scraped.days,
        indexers,
        cached: call.app.indexers().cached_bytes(),
    })
}

fn exposition(text: String) -> Response<Body> {
    let mut response = Response::new(Body::from(text));
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(CONTENT_TYPE));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn unreadable() -> Response<Body> {
    reply::empty(StatusCode::INTERNAL_SERVER_ERROR)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scrape_that_cannot_read_the_store_is_a_500_with_nothing_in_it() {
        let response = unreadable();
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert!(response.headers().get(header::CONTENT_TYPE).is_none());
    }

    #[test]
    fn the_exposition_has_its_content_type_and_is_never_cached() {
        let response = exposition("x 1\n".to_owned());
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::CONTENT_TYPE], CONTENT_TYPE);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    }
}
