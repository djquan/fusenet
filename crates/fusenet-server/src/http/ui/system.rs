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

use super::fmt;
use super::pages::SYSTEM;
use super::settings::{Tab, tabs};
use super::{Chrome, Visit};
use crate::domain::stats::{self, Calendar};
use crate::domain::{PauseReason, Timestamp};
use crate::http::date;
use crate::http::measure;
use crate::http::pages::render;
use crate::http::reply;
use crate::http::sab::DiskSpace;

/// How many warnings the page lists, the newest first.
const WARNINGS: u32 = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    ClearWarnings,
    Reload,
    Orphans(orphans::Action),
}

/// The action a path under `/system/` names, if it names one.
pub fn parse(path: &str) -> Option<Action> {
    match path.strip_prefix("/system/")? {
        "warnings/clear" => Some(Action::ClearWarnings),
        "reload" => Some(Action::Reload),
        other => orphans::parse(other.strip_prefix("orphans/")?).map(Action::Orphans),
    }
}

/// One thing that needs attention, and where to deal with it.
#[derive(Debug, Clone)]
pub struct Notice {
    pub text: String,
    /// A link to the page that changes it, with its words. Empty for none.
    pub link: String,
    pub link_text: &'static str,
    /// Whether the notice is **Reload config**.
    pub reload: bool,
}

impl Notice {
    fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            link: String::new(),
            link_text: "",
            reload: false,
        }
    }

    fn at(text: impl Into<String>, link: String, link_text: &'static str) -> Self {
        Self {
            link,
            link_text,
            ..Self::plain(text)
        }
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

fn disk(label: &'static str, path: &std::path::Path, space: DiskSpace) -> Disk {
    let used = if space.total == 0 {
        0
    } else {
        let used = space.total.saturating_sub(space.free);
        u8::try_from(u128::from(used) * 100 / u128::from(space.total)).unwrap_or(100)
    };
    Disk {
        label,
        path: path.display().to_string(),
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

#[derive(Debug, Clone)]
pub struct WarningRow {
    pub when: String,
    pub kind: String,
    pub text: String,
}

/// `2026-12-05 10:00:00 UTC`.
fn when(secs: i64) -> String {
    let iso = date::iso8601(secs);
    iso.replace('T', " ").replace('Z', " UTC")
}

#[derive(Template)]
#[template(path = "system.html")]
struct Page<'a> {
    chrome: &'a Chrome,
    tabs: Vec<Tab>,
    saved: bool,
    version: &'static str,
    uptime: String,
    pid: u32,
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
            Some(server) if server.enabled => "In use",
            Some(_) => "Turned off",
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
            articles: format!(
                "{} of {}",
                today(&days.articles_success),
                today(&days.articles_tried)
            ),
        });
    }

    let engine = match (live.engine().get().is_some(), live.engine_error()) {
        (true, None) => "Running".to_owned(),
        (true, Some(_)) => "Running on its earlier settings".to_owned(),
        (false, Some(_)) => "Cannot start".to_owned(),
        (false, None) => "Not started: no news server is turned on".to_owned(),
    };
    let queue = if pause.has(PauseReason::Disk) {
        "Paused, the disk is nearly full".to_owned()
    } else if status.paused {
        match status.pause_left {
            Some(left) => format!("Paused, {} left", fmt::duration(left.as_secs())),
            None => "Paused".to_owned(),
        }
    } else {
        "Running".to_owned()
    };

    let mut notices = Vec::new();
    let servers_page = visit.at("/settings/servers");
    if !servers.iter().any(|server| server.enabled) {
        notices.push(Notice::at(
            "No news server is turned on, so downloads wait.",
            servers_page.clone(),
            "Add a news server",
        ));
    }
    if let Some(error) = live.engine_error() {
        notices.push(Notice::at(
            format!("The downloader cannot use the servers in the settings: {error}"),
            servers_page,
            "Open the servers",
        ));
    }
    if live.restart_pending() {
        notices.push(Notice::plain(
            "The settings file says something that needs a restart: the folder for downloads in progress, or servers the downloader refused. Restart fusenet to take it up.",
        ));
    }
    if pause.has(PauseReason::Disk) {
        notices.push(Notice::at(
            "Downloading is paused because the disk is nearly full. It starts again when there is room.",
            visit.at("/settings/downloads"),
            "Open the disk guard",
        ));
    }
    if let Some(peer) = app.forwarded_from() {
        notices.push(Notice::at(
            format!(
                "Requests arrive with X-Forwarded-* headers from {peer}, which is not a trusted proxy, so they are ignored and links use the address the request was sent to. If {peer} is your reverse proxy, add it to trusted proxies, or set public_url."
            ),
            visit.at("/settings/security"),
            "Open trusted proxies",
        ));
    }
    if app.writer().changed_on_disk().await {
        notices.push(Notice {
            reload: true,
            ..Notice::plain(
                "config.toml was changed outside fusenet, so changes made here are refused until it is read again.",
            )
        });
    }

    let warnings = warnings
        .unwrap_or_default()
        .into_iter()
        .rev()
        .map(|row| WarningRow {
            when: when(row.at.secs()),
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
            pid: status.pid,
            engine,
            queue,
            listen: startup.listen.to_string(),
            data_dir: startup.data_dir.display().to_string(),
            config_path: startup.config_path.display().to_string(),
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
        }),
    )
}

pub async fn run(visit: &Visit, chrome: &Chrome, action: Action) -> Response<Body> {
    match action {
        Action::Orphans(action) => orphans::run(visit, chrome, action).await,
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
    fn a_time_is_written_in_utc_to_the_second() {
        assert_eq!(when(0), "1970-01-01 00:00:00 UTC");
        assert_eq!(when(1_700_000_000), "2023-11-14 22:13:20 UTC");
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
