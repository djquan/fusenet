//! The System page: what the server is, what it is doing and what needs attention.
//!
//! ```text
//!   GET  /system/status        ──► Model::read ──► system.html
//!   POST /system/warnings/clear ──► Store::clear_warnings ──► back to the page
//!   POST /system/reload         ──► the config writer reads both files again
//! ```
//!
//! The page answers when the system is unwell: a disk or a database that cannot be read shows as
//! empty, as it does in `fullstatus`. Nothing here prints a secret.

mod indexers;
pub mod library;
pub mod log;
pub mod orphans;
pub mod recover;
pub mod storage;

use std::collections::BTreeMap;

use askama::Template;
use axum::body::Body;
use axum::http::{HeaderValue, Response, StatusCode};

use super::attention::Notices;
use super::fmt;
use super::pages::SYSTEM;
use super::settings::{Stamp, Tab, tabs};
use super::{Chrome, Visit};
use crate::domain::stats::{self, Calendar};
use crate::domain::{PauseReason, Timestamp};
use crate::http::measure;
use crate::http::pages::render;
use crate::http::reply;
use crate::http::sab::DiskSpace;
use crate::stop::Stopped;

/// How many warnings the page lists, the newest first.
const WARNINGS: u32 = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    ClearWarnings,
    ReleaseHistory,
    ScheduleCheck,
    Recheck,
    Reload,
    Orphans(orphans::Action),
    Restart,
}

/// The action a path under `/system/` names, if it names one.
pub fn parse(path: &str) -> Option<Action> {
    match path.strip_prefix("/system/")? {
        "warnings/clear" => Some(Action::ClearWarnings),
        "release-history" => Some(Action::ReleaseHistory),
        "library/schedule" => Some(Action::ScheduleCheck),
        "library/recheck" => Some(Action::Recheck),
        "reload" => Some(Action::Reload),
        "restart" => Some(Action::Restart),
        other => orphans::parse(other.strip_prefix("orphans/")?).map(Action::Orphans),
    }
}

#[derive(Debug, Clone)]
pub struct Disk {
    pub label: &'static str,
    pub path: String,
    pub free: String,
    pub total: String,
    /// How much is used, in whole percent, for the bar.
    pub used: u8,
}

fn used_percent(space: DiskSpace) -> u8 {
    if space.total == 0 {
        0
    } else {
        let used = space.total.saturating_sub(space.free);
        u8::try_from(u128::from(used) * 100 / u128::from(space.total)).unwrap_or(100)
    }
}

fn disk(label: &'static str, path: &std::path::Path, space: DiskSpace) -> Disk {
    Disk {
        label,
        path: fmt::path_breaks(&path.display().to_string()).to_string(),
        free: fmt::bytes(space.free),
        total: fmt::bytes(space.total),
        used: used_percent(space),
    }
}

#[derive(Debug, Clone)]
pub struct ServerRow {
    pub name: String,
    pub state: &'static str,
    pub today: String,
    pub week: String,
    pub month: String,
    pub total: String,
    pub articles: String,
}

/// "224 of 256 asked (87%)": the articles a server had of those it was asked for. The percent is
/// rounded down, so 100% is every one of them.
fn articles(found: u64, asked: u64) -> String {
    match asked {
        0 => "0 of 0 asked".to_owned(),
        asked => format!(
            "{found} of {asked} asked ({}%)",
            u128::from(found) * 100 / u128::from(asked)
        ),
    }
}

#[derive(Default)]
struct Delivery {
    found: u64,
    asked: u64,
    supplied: u64,
    rescued: u64,
    backup_jobs: u64,
}

impl Delivery {
    fn completion(&self) -> String {
        if self.asked == 0 {
            "—".to_owned()
        } else {
            articles(self.found, self.asked)
        }
    }

    fn missing(&self) -> u64 {
        self.asked.saturating_sub(self.found)
    }
}

/// Include today and the preceding 29 UTC days. Even an unsuccessful job
/// contributes the answers it got from each provider.
fn deliveries(days: &[stats::DayCount], now: Timestamp) -> BTreeMap<&str, Delivery> {
    let start = Calendar::of(Timestamp::from_secs(now.secs().saturating_sub(29 * 86_400))).today;
    let end = Calendar::of(now).today;
    let mut deliveries = BTreeMap::new();
    for row in days.iter().filter(|row| row.day >= start && row.day <= end) {
        let counts = deliveries
            .entry(row.server.as_str())
            .or_insert_with(Delivery::default);
        counts.found = counts.found.saturating_add(row.ok);
        counts.asked = counts.asked.saturating_add(row.tried);
        counts.supplied = counts.supplied.saturating_add(row.contribution.supplied);
        counts.rescued = counts.rescued.saturating_add(row.contribution.rescued);
        counts.backup_jobs = counts
            .backup_jobs
            .saturating_add(row.contribution.backup_jobs);
    }
    deliveries
}

#[derive(Debug, Clone)]
pub struct WarningRow {
    pub at: Stamp,
    pub kind: String,
    pub text: String,
}

fn retry_counts(visit: &Visit) -> Option<(usize, usize)> {
    let retried = visit.params.get("retried")?.parse::<usize>().ok()?;
    let skipped = visit.params.get("skipped")?.parse::<usize>().ok()?;
    (1..=super::attention::FAILURE_PAGE)
        .contains(&retried.checked_add(skipped)?)
        .then_some((retried, skipped))
}

#[derive(Template)]
#[template(path = "system.html")]
struct Page<'a> {
    chrome: &'a Chrome,
    tabs: Vec<Tab>,
    saved: bool,
    retry: Option<(usize, usize)>,
    version: &'static str,
    uptime: String,
    started: i64,
    engine: String,
    queue: String,
    listen: String,
    data_dir: String,
    config_path: String,
    disks: Vec<Disk>,
    servers: Vec<ServerRow>,
    deliveries: BTreeMap<&'a str, Delivery>,
    indexers: Option<indexers::Report<'a>>,
    totals: String,
    notices: Notices,
    warnings: Vec<WarningRow>,
    clear: String,
    reload: String,
    restart: String,
}

#[derive(Template)]
#[template(path = "system_restarting.html")]
pub(super) struct Restarting<'a> {
    pub chrome: &'a Chrome,
    pub next: String,
    pub restore: bool,
}

pub async fn page(visit: &Visit, chrome: &Chrome, notices: Notices) -> Response<Body> {
    let app = &visit.app;
    let snap = &visit.snap;
    let status = measure::status(app, &snap.dirs).await;
    let now = Timestamp::now();
    let (warnings, pause, days, indexers) = tokio::join!(
        app.store().recent_warnings(WARNINGS),
        app.store().pause_state(),
        app.store().server_days(),
        indexers::read(visit, now),
    );
    let pause = pause.unwrap_or_default();
    let live = app.live();
    let calendar = Calendar::of(now);

    let servers = &snap.settings.servers;
    let configured: Vec<String> = servers.iter().map(|server| server.name.clone()).collect();
    let days = days.unwrap_or_default();
    let stats = stats::server_stats(&days, &configured, &calendar);
    let mut deliveries = deliveries(&days, now);
    // Keep quiet backups visible beside active servers. A refused login or
    // an idle provider has no completion rate, even when a job failed.
    if !deliveries.is_empty() {
        for name in &configured {
            deliveries.entry(name).or_default();
        }
    }
    let mut rows: Vec<ServerRow> = Vec::new();
    let mut seen = Vec::new();
    for name in configured.iter().chain(stats.servers.keys()) {
        if seen.contains(name) {
            continue;
        }
        seen.push(name.clone());
        let state = match servers.iter().find(|server| &server.name == name) {
            Some(server) if server.enabled => "On",
            Some(_) => "Off",
            None => "Removed",
        };
        let days = stats.servers.get(name).cloned().unwrap_or_default();
        let today = |map: &std::collections::BTreeMap<String, u64>| {
            map.get(&calendar.today).copied().unwrap_or(0)
        };
        rows.push(ServerRow {
            name: name.clone(),
            state,
            today: fmt::bytes(days.sums.day),
            week: fmt::bytes(days.sums.week),
            month: fmt::bytes(days.sums.month),
            total: fmt::bytes(days.sums.total),
            articles: articles(today(&days.articles_success), today(&days.articles_tried)),
        });
    }

    let engine = match (live.engine().get().is_some(), live.engine_error()) {
        (true, None) => "Running".to_owned(),
        (true, Some(_)) => "Running on its earlier settings".to_owned(),
        (false, Some(_)) => "Cannot start".to_owned(),
        (false, None) => "Not started: no news server is turned on".to_owned(),
    };
    let queue = if pause.has(PauseReason::Disk) {
        super::hub::disk_room(snap).await.sentence()
    } else if status.paused {
        match status.pause_left {
            Some(left) => format!("Paused, {} left", fmt::duration(left.as_secs())),
            None => "Paused".to_owned(),
        }
    } else {
        "Running".to_owned()
    };

    let warnings = warnings
        .unwrap_or_default()
        .into_iter()
        .rev()
        .map(|row| WarningRow {
            at: Stamp::of(row.at),
            kind: row.kind,
            text: row.text,
        })
        .collect();

    let startup = app.startup();
    reply::html(
        StatusCode::OK,
        render(&Page {
            chrome,
            tabs: tabs(&visit.base, "system", &SYSTEM, "status"),
            saved: visit.params.has("saved"),
            retry: retry_counts(visit),
            version: env!("CARGO_PKG_VERSION"),
            uptime: fmt::duration(status.uptime.as_secs()),
            started: app.startup().started_at.secs(),
            engine,
            queue,
            listen: startup.listen.to_string(),
            data_dir: fmt::path_breaks(&startup.data_dir.display().to_string()).to_string(),
            config_path: fmt::path_breaks(&startup.config_path.display().to_string()).to_string(),
            disks: vec![
                disk(
                    "Downloads in progress",
                    &snap.dirs.work,
                    status.download_disk,
                ),
                disk(
                    "Finished downloads",
                    &snap.dirs.complete,
                    status.complete_disk,
                ),
            ],
            totals: fmt::bytes(stats.sums.total),
            servers: rows,
            deliveries,
            indexers,
            notices,
            warnings,
            clear: format!("{}/system/warnings/clear", visit.base),
            reload: format!("{}/system/reload", visit.base),
            restart: format!("{}/system/restart", visit.base),
        }),
    )
}

pub async fn run(
    visit: &Visit,
    chrome: &Chrome,
    action: Action,
    fields: &[(String, String)],
) -> Response<Body> {
    match action {
        Action::ReleaseHistory => indexers::save(visit, fields).await,
        Action::Orphans(action) => orphans::run(visit, chrome, action).await,
        Action::ScheduleCheck => library::schedule(visit, Some(fields)).await,
        Action::Recheck => library::schedule(visit, None).await,
        Action::Restart => {
            tracing::info!("a restart was asked for from the System page");
            visit.app.startup().stop.ask(Stopped::Restart);
            reply::html(
                StatusCode::OK,
                render(&Restarting {
                    chrome,
                    next: visit.at("/system/status"),
                    restore: false,
                }),
            )
        }
        Action::ClearWarnings => match visit.app.store().clear_warnings().await {
            Ok(count) => {
                tracing::info!(count, "the warnings were cleared from the System page");
                back(visit)
            }
            Err(error) => {
                tracing::warn!(%error, "the warnings could not be cleared");
                reply::text(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "the warnings could not be cleared",
                )
            }
        },
        Action::Reload => match visit.app.writer().reload().await {
            Ok(()) => back(visit),
            Err(error) => {
                tracing::warn!(%error, "the settings could not be reloaded; the old ones stay");
                if error.is_not_reloaded() {
                    return super::settings::plain(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        error.to_string(),
                    );
                }
                reply::text(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "The settings file could not be read, so the old settings stay. Its error is in the log.",
                )
            }
        },
    }
}

fn back(visit: &Visit) -> Response<Body> {
    let to = visit.at("/system/status");
    if visit.htmx {
        let mut response = reply::empty(StatusCode::OK);
        if let Ok(location) = HeaderValue::from_str(&to) {
            response.headers_mut().insert("hx-redirect", location);
        }
        return response;
    }
    reply::redirect(&to)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_button_of_the_page_names_one_action() {
        assert_eq!(parse("/system/warnings/clear"), Some(Action::ClearWarnings));
        assert_eq!(parse("/system/reload"), Some(Action::Reload));
        assert_eq!(parse("/system/restart"), Some(Action::Restart));
        for path in [
            "/system/",
            "/system/status",
            "/system/warnings",
            "/system/warnings/clear/x",
            "/system/reload/x",
            "/settings/reload",
        ] {
            assert_eq!(parse(path), None, "{path}");
        }
    }

    #[test]
    fn articles_found_are_counted_against_those_asked_for() {
        assert_eq!(articles(224, 256), "224 of 256 asked (87%)");
        assert_eq!(
            articles(1297, 1302),
            "1297 of 1302 asked (99%)",
            "100% is every one"
        );
        assert_eq!(articles(0, 0), "0 of 0 asked");
        assert_eq!(articles(3, 3), "3 of 3 asked (100%)");
    }

    #[test]
    fn delivery_counts_the_last_thirty_utc_days_even_when_the_clock_moves_back() {
        let day = |at: i64, ok| stats::DayCount {
            server: "news".to_owned(),
            day: Calendar::of(Timestamp::from_secs(at * 86_400)).today,
            bytes: 0,
            tried: 10,
            ok,
            contribution: stats::Contribution {
                supplied: ok,
                rescued: ok / 2,
                backup_jobs: 1,
            },
        };
        let days = [day(-30, 1), day(-29, 2), day(0, 6), day(1, 3)];
        let rows = deliveries(&days, Timestamp::from_secs(86_399));
        let row = &rows["news"];
        assert_eq!(row.completion(), "8 of 20 asked (40%)");
        assert_eq!(row.missing(), 12);
        assert_eq!((row.supplied, row.rescued, row.backup_jobs), (8, 4, 2));
    }

    #[test]
    fn a_disk_says_how_full_it_is_and_an_unreadable_one_is_empty() {
        let used = disk(
            "x",
            std::path::Path::new("/d"),
            DiskSpace {
                free: 250,
                total: 1000,
            },
        );
        assert_eq!(used.used, 75);
        assert_eq!(
            disk("x", std::path::Path::new("/d"), DiskSpace::default()).used,
            0
        );
        let full = disk(
            "x",
            std::path::Path::new("/d"),
            DiskSpace {
                free: 0,
                total: u64::MAX,
            },
        );
        assert_eq!(full.used, 100);
    }
}
