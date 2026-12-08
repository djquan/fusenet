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

pub mod log;
pub mod orphans;

use askama::Template;
use axum::body::Body;
use axum::http::{HeaderValue, Response, StatusCode};

use super::attention::{self, Notice};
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
use crate::settings::Snapshot;
use crate::stop::Stopped;

/// How many warnings the page lists, the newest first.
const WARNINGS: u32 = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    ClearWarnings,
    Reload,
    Orphans(orphans::Action),
    Restart,
}

/// The action a path under `/system/` names, if it names one.
pub fn parse(path: &str) -> Option<Action> {
    match path.strip_prefix("/system/")? {
        "warnings/clear" => Some(Action::ClearWarnings),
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

/// Why the disk guard holds downloading, as the Queue says it: the folder with the least room,
/// that room, and Keep disk free. `disks` are the finished and the work folder, in that order.
fn disk_hold(snap: &Snapshot, disks: &[(&std::path::PathBuf, DiskSpace)]) -> String {
    let least = disks.iter().min_by_key(|(_, space)| space.free);
    let (folder, free) = least.map_or((String::new(), 0), |(dir, space)| {
        (dir.display().to_string(), space.free)
    });
    let limit = snap
        .settings
        .downloads
        .download_free
        .map_or(0, |limit| limit.bytes());
    format!(
        "Paused: {} free on {folder}, below Keep disk free ({}).",
        fmt::bytes(free),
        fmt::bytes(limit)
    )
}

fn disk(label: &'static str, path: &std::path::Path, space: DiskSpace) -> Disk {
    let used = if space.total == 0 {
        0
    } else {
        let used = space.total.saturating_sub(space.free);
        u8::try_from(u128::from(used) * 100 / u128::from(space.total)).unwrap_or(100)
    };
    Disk {
        label,
        path: fmt::path_breaks(&path.display().to_string()).to_string(),
        free: fmt::bytes(space.free),
        total: fmt::bytes(space.total),
        used,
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

/// "224 of 256 asked (88%)": the articles a server had of those it was asked for.
fn articles(found: u64, asked: u64) -> String {
    match asked {
        0 => "0 of 0 asked".to_owned(),
        asked => format!(
            "{found} of {asked} asked ({}%)",
            (found * 100 + asked / 2) / asked
        ),
    }
}

#[derive(Debug, Clone)]
pub struct WarningRow {
    pub at: Stamp,
    pub kind: String,
    pub text: String,
}

#[derive(Template)]
#[template(path = "system.html")]
struct Page<'a> {
    chrome: &'a Chrome,
    tabs: Vec<Tab>,
    saved: bool,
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
    totals: String,
    notices: Vec<Notice>,
    warnings: Vec<WarningRow>,
    clear: String,
    reload: String,
    restart: String,
}

#[derive(Template)]
#[template(path = "system_restarting.html")]
struct Restarting<'a> {
    chrome: &'a Chrome,
    next: String,
}

pub async fn page(visit: &Visit, chrome: &Chrome) -> Response<Body> {
    let app = &visit.app;
    let snap = &visit.snap;
    let status = measure::status(app, &snap.dirs).await;
    let (warnings, pause, days) = tokio::join!(
        app.store().recent_warnings(WARNINGS),
        app.store().pause_state(),
        app.store().server_days(),
    );
    let pause = pause.unwrap_or_default();
    let live = app.live();
    let now = Timestamp::now();
    let calendar = Calendar::of(now);

    let servers = &snap.settings.servers;
    let configured: Vec<String> = servers.iter().map(|server| server.name.clone()).collect();
    let stats = stats::server_stats(&days.unwrap_or_default(), &configured, &calendar);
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
        disk_hold(
            snap,
            &[
                (&snap.dirs.complete, status.complete_disk),
                (&snap.dirs.work, status.download_disk),
            ],
        )
    } else if status.paused {
        match status.pause_left {
            Some(left) => format!("Paused, {} left", fmt::duration(left.as_secs())),
            None => "Paused".to_owned(),
        }
    } else {
        "Running".to_owned()
    };

    let notices = attention::notices(visit).await;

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
            notices,
            warnings,
            clear: format!("{}/system/warnings/clear", visit.base),
            reload: format!("{}/system/reload", visit.base),
            restart: format!("{}/system/restart", visit.base),
        }),
    )
}

pub async fn run(visit: &Visit, chrome: &Chrome, action: Action) -> Response<Body> {
    match action {
        Action::Orphans(action) => orphans::run(visit, chrome, action).await,
        Action::Restart => {
            tracing::info!("a restart was asked for from the System page");
            visit.app.startup().stop.ask(Stopped::Restart);
            reply::html(
                StatusCode::OK,
                render(&Restarting {
                    chrome,
                    next: visit.at("/system/status"),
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
        assert_eq!(articles(224, 256), "224 of 256 asked (88%)");
        assert_eq!(articles(0, 0), "0 of 0 asked");
        assert_eq!(articles(3, 3), "3 of 3 asked (100%)");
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
