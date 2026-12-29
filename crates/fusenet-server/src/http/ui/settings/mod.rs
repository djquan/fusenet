//! The Settings pages: News servers, Categories, Downloads, Series, Notifications, Apps and Security.
//!
//! ```text
//!   GET  /settings/{servers,categories,downloads,series,notifications,apps,security} ──► Frame (tabs, notices) + the page
//!   POST /settings/<page>/...  ──► guarded_post ──► Values ──► checked ──► ConfigWriter ──► file
//!                                                       │                      │
//!                                  the page again, 422, with each message ◄────┘ refused
//!                                  303 to the page, `?saved=1` or `?done=deleted&name=X`           written, live
//! ```
//!
//! Every form posts as a plain form (with htmx, a few buttons take the answer in place), so the
//! pages work without a script. Each edit is made on the config writer's thread against the file
//! as it is then, keeping comments, and validated by `Settings::parse` before it is written; what
//! the file refuses is shown on the field it is about. A stored secret is never printed: a password
//! is the mask, and a secret that lives in the environment or a file is not the form's to change.
//! The answer that refuses a form holds what the same request sent, a typed password or key too, so
//! that a typo in one field does not cost the others; it is `no-store`, and no other answer has it.

mod apps;
mod automation;
pub(super) mod backups;
mod bulk;
mod categories;
mod downloads;
mod form;
pub mod import;
mod library;
mod migrate;
mod movies;
mod notifications;
mod rss;
mod scan;
mod security;
mod series;
mod servers;

pub use form::{Stamp, secret_note};

use axum::body::Body;
use axum::http::{HeaderValue, Response, StatusCode, header};

use super::fmt::{self, PathBreaks};
use super::{Chrome, Visit};
use crate::config_writer::ConfigWriterError;
use crate::http::body::Params;
use crate::http::ctx::{Ctx, Entry, field};
use crate::http::reply;

/// Which page of Settings a path is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Which {
    Servers,
    Indexers,
    Categories,
    Downloads,
    Series,
    Movies,
    Notifications,
    Apps,
    Security,
    Import,
}

impl Which {
    /// Every page, in the order of the tabs.
    pub const ALL: [Self; 10] = [
        Self::Servers,
        Self::Indexers,
        Self::Categories,
        Self::Downloads,
        Self::Series,
        Self::Movies,
        Self::Notifications,
        Self::Apps,
        Self::Security,
        Self::Import,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Servers => "servers",
            Self::Indexers => "indexers",
            Self::Categories => "categories",
            Self::Downloads => "downloads",
            Self::Series => "series",
            Self::Movies => "movies",
            Self::Notifications => "notifications",
            Self::Apps => "apps",
            Self::Security => "security",
            Self::Import => "import",
        }
    }

    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|which| which.name() == name)
    }
}

/// What a button of a Settings page asks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Automation(bool),
    Backup,
    VerifyBackup,
    Restore,
    Bulk(bool),
    Rss,
    Scan(bool),
    Root(bool),
    Migrate(bool),
    Servers(servers::Action),
    Categories(categories::Action),
    Downloads,
    Series,
    Movies(movies::Action),
    Notifications(notifications::Action),
    Apps(apps::Action),
    Security(security::Action),
    /// Read the settings file again, and go back to the page named.
    Reload(&'static str),
}

/// The action a path under `/settings/` names, if it names one.
pub fn parse(path: &str) -> Option<Action> {
    let rest = path.strip_prefix("/settings/")?;
    let parts: Vec<&str> = rest.split('/').collect();
    match parts.as_slice() {
        ["servers", rest @ ..] => servers::parse(rest).map(Action::Servers),
        ["categories", rest @ ..] => categories::parse(rest).map(Action::Categories),
        ["downloads", "backup"] => Some(Action::Backup),
        ["downloads", "backups", "verify"] => Some(Action::VerifyBackup),
        ["downloads", "backups", "restore"] => Some(Action::Restore),
        ["downloads", "automation"] => Some(Action::Automation(false)),
        ["downloads", "schedule"] => Some(Action::Automation(true)),
        ["downloads", "rss"] => Some(Action::Rss),
        ["downloads", "save"] => Some(Action::Downloads),
        ["library", "catalogue"] => Some(Action::Migrate(false)),
        ["library", "migrate"] => Some(Action::Migrate(true)),
        ["library", "roots"] => Some(Action::Root(false)),
        ["library", "roots", "remove"] => Some(Action::Root(true)),
        ["library", "preview"] => Some(Action::Scan(false)),
        ["library", "manage"] => Some(Action::Bulk(false)),
        ["library", "edit"] => Some(Action::Bulk(true)),
        ["library", "apply"] => Some(Action::Scan(true)),
        ["series", "save"] => Some(Action::Series),
        ["movies", rest @ ..] => movies::parse(rest).map(Action::Movies),
        ["notifications", rest @ ..] => notifications::parse(rest).map(Action::Notifications),
        ["apps", rest @ ..] => apps::parse(rest).map(Action::Apps),
        ["security", rest @ ..] => security::parse(rest).map(Action::Security),
        ["reload"] => Some(Action::Reload("servers")),
        ["reload", name] => Which::named(name).map(|which| Action::Reload(which.name())),
        _ => None,
    }
}

/// Who is posting, for the one thing a Settings page does to a visitor: after the password or a
/// key changes, every session has ended, and the visitor who changed it is given a new one.
#[derive(Debug, Clone)]
pub struct Who {
    entry: Entry,
    cookie_path: String,
    secure: bool,
    /// The client's address, which the limit on wrong passwords counts.
    ip: std::net::IpAddr,
}

impl Who {
    pub fn of(ctx: &Ctx, entry: &Entry) -> Self {
        Self {
            entry: entry.clone(),
            cookie_path: ctx.cookie_path().to_owned(),
            secure: ctx.secure(),
            ip: ctx.client.ip,
        }
    }
}

/// One link of the row of sub-pages under a section's title.
#[derive(Debug, Clone)]
pub struct Tab {
    pub label: String,
    pub href: String,
    pub current: bool,
}

/// The links of a section's sub-pages, `current` marked.
pub fn tabs(base: &str, section: &str, table: &[&str], current: &str) -> Vec<Tab> {
    table
        .iter()
        .map(|name| {
            let mut label = if section == "system" && *name == "library" {
                "Library health".to_owned()
            } else {
                (*name).to_owned()
            };
            if let Some(first) = label.get_mut(..1) {
                first.make_ascii_uppercase();
            }
            Tab {
                label,
                href: format!("{base}/{section}/{name}"),
                current: *name == current,
            }
        })
        .collect()
}

/// What every Settings page shows above its own part: the sub-pages, and what the server has to
/// say about its settings.
#[derive(Debug, Clone)]
pub struct Frame {
    pub tabs: Vec<Tab>,
    pub notices: Notices,
    /// Where **Reload config** goes back to.
    pub reload: String,
}

#[derive(Debug, Clone, Default)]
pub struct Notices {
    /// What the button that led here did, in a sentence.
    pub done: String,
    /// Why the file says something the running process has not taken up: one sentence each.
    pub restart: Vec<String>,
    /// Where **Restart now** posts.
    pub restart_action: String,
    /// Why the engine cannot use what the file says, if that is why.
    pub engine_error: String,
    /// `config.toml` was changed by someone else since fusenet read it.
    pub file_changed: bool,
}

impl Notices {
    /// The restart causes, each free to break after a `/` of the folder it names.
    pub fn restart_view(&self) -> Vec<PathBreaks<'_>> {
        self.restart
            .iter()
            .map(|cause| fmt::path_breaks(cause))
            .collect()
    }

    pub async fn of(visit: &Visit) -> Self {
        let live = visit.app.live();
        Self {
            done: Done::read(&visit.params)
                .map(|done| done.sentence())
                .unwrap_or_default(),
            restart: live.restart_causes(),
            restart_action: visit.at("/system/restart"),
            engine_error: live.engine_error().unwrap_or_default(),
            file_changed: visit.app.writer().changed_on_disk().await,
        }
    }
}

impl Frame {
    pub async fn of(visit: &Visit, page: &str) -> Self {
        Self {
            tabs: tabs(&visit.base, "settings", &Which::ALL.map(Which::name), page),
            notices: Notices::of(visit).await,
            reload: format!("{}/settings/reload/{page}", visit.base),
        }
    }
}

pub async fn page(which: Which, visit: &Visit, chrome: &Chrome) -> Response<Body> {
    match which {
        Which::Servers => servers::page(visit, chrome).await,
        Which::Indexers => super::indexers::page(visit, chrome).await,
        Which::Categories => categories::page(visit, chrome).await,
        Which::Downloads => downloads::page(visit, chrome).await,
        Which::Series => series::page(visit, chrome).await,
        Which::Movies => movies::page(visit, chrome).await,
        Which::Notifications => notifications::page(visit, chrome).await,
        Which::Apps => apps::page(visit, chrome).await,
        Which::Security => security::page(visit, chrome).await,
        Which::Import => import::page(visit, chrome).await,
    }
}

pub async fn run(
    visit: &Visit,
    chrome: &Chrome,
    who: &Who,
    action: Action,
    fields: &[(String, String)],
) -> Response<Body> {
    if !matches!(action, Action::Restore | Action::VerifyBackup)
        && field(fields, "reload_first") == "1"
        && let Err(error) = visit.app.writer().reload().await
    {
        tracing::warn!(%error, "the settings could not be reloaded; the old ones stay");
        return not_reloaded(&error, "nothing was saved");
    }
    match action {
        Action::Servers(action) => servers::run(visit, chrome, who, action, fields).await,
        Action::Categories(action) => categories::run(visit, chrome, who, action, fields).await,
        Action::Downloads => downloads::run(visit, chrome, fields).await,
        Action::Series => series::run(visit, chrome, fields).await,
        Action::Backup => automation::backup(visit).await,
        Action::VerifyBackup | Action::Restore => {
            backups::run(visit, chrome, who, fields, action == Action::Restore).await
        }
        Action::Automation(save) => automation::run(visit, chrome, fields, save).await,
        Action::Rss => rss::run(visit, chrome, fields).await,
        Action::Bulk(apply) => bulk::run(visit, chrome, fields, apply).await,
        Action::Migrate(apply) => migrate::run(visit, chrome, fields, apply).await,
        Action::Root(remove) => import::root(visit, fields, remove).await,
        Action::Scan(apply) => scan::run(visit, chrome, fields, apply).await,
        Action::Movies(action) => movies::run(visit, chrome, action, fields).await,
        Action::Notifications(action) => notifications::run(visit, chrome, action, fields).await,
        Action::Apps(action) => apps::run(visit, chrome, who, action, fields).await,
        Action::Security(action) => security::run(visit, chrome, who, action, fields).await,
        Action::Reload(back) => reload(visit, back).await,
    }
}

/// **Reload config**: both files are read again, and the page goes on from what they say now.
async fn reload(visit: &Visit, back: &str) -> Response<Body> {
    match visit.app.writer().reload().await {
        Ok(()) => {
            tracing::info!("the settings were reloaded from the settings page");
            done_at(visit, &format!("/settings/{back}"), None, &Done::Reloaded)
        }
        Err(error) => {
            tracing::warn!(%error, "the settings could not be reloaded; the old ones stay");
            not_reloaded(&error, "the old settings stay")
        }
    }
}

/// Why a reload was refused: D29's sentence on its own, or the file's error after what `so`
/// says of it.
fn not_reloaded(error: &ConfigWriterError, so: &str) -> Response<Body> {
    let said = if error.is_not_reloaded() {
        error.to_string()
    } else {
        format!("The settings file could not be read, so {so}: {error}")
    };
    plain(StatusCode::UNPROCESSABLE_ENTITY, said)
}

/// Where a button goes on after it worked. A request htmx sent is told to go there, because a
/// redirect would be followed and the page swapped into the one that asked.
///
/// The address htmx is sent to has no `#part`: a page that is already at the same address with
/// another part would only scroll, and not show what changed.
pub(super) fn go(visit: &Visit, to: &str) -> Response<Body> {
    let to = visit.at(to);
    if visit.htmx {
        let to = to.split('#').next().unwrap_or(&to);
        let mut response = reply::empty(StatusCode::OK);
        if let Ok(location) = HeaderValue::from_str(to) {
            response.headers_mut().insert("hx-redirect", location);
        }
        return response;
    }
    reply::redirect(&to)
}

/// [`go`] to a page of Settings with the note that a save went through, at the part that changed.
pub(super) fn saved_at(visit: &Visit, page: &str, anchor: &str) -> Response<Body> {
    done_at(visit, page, Some(anchor), &Done::Saved)
}

/// What a button did, which the page it goes on to says in words: "Deleted Old provider."
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Done {
    Saved,
    /// Saved, and the save gave the process something it takes up only at a restart.
    SavedForRestart,
    Deleted(String),
    TurnedOn(String),
    TurnedOff(String),
    Connected(String),
    Disconnected(String),
    Removed(String),
    /// The settings file was read again.
    Reloaded,
}

impl Done {
    /// The part of the address that says it: `saved=1`, or `done=deleted&name=Old+provider`.
    fn query(&self) -> String {
        let (code, name) = match self {
            Self::Saved => return "saved=1".to_owned(),
            Self::SavedForRestart => return "saved=restart".to_owned(),
            Self::Reloaded => return "done=reloaded".to_owned(),
            Self::Deleted(name) => ("deleted", name),
            Self::TurnedOn(name) => ("on", name),
            Self::TurnedOff(name) => ("off", name),
            Self::Connected(name) => ("connected", name),
            Self::Disconnected(name) => ("disconnected", name),
            Self::Removed(name) => ("removed", name),
        };
        serde_urlencoded::to_string([("done", code), ("name", name)]).unwrap_or_default()
    }

    /// The sentence of an address. The words are fixed, and only the name is the address's.
    fn read(params: &Params) -> Option<Self> {
        if params.get("saved") == Some("restart") {
            return Some(Self::SavedForRestart);
        }
        if params.has("saved") {
            return Some(Self::Saved);
        }
        let name = params.get("name").unwrap_or_default().to_owned();
        if params.get("done") == Some("reloaded") {
            return Some(Self::Reloaded);
        }
        Some(match params.get("done")? {
            "deleted" => Self::Deleted(name),
            "on" => Self::TurnedOn(name),
            "off" => Self::TurnedOff(name),
            "connected" => Self::Connected(name),
            "disconnected" => Self::Disconnected(name),
            "removed" => Self::Removed(name),
            _ => return None,
        })
    }

    fn sentence(&self) -> String {
        match self {
            Self::SavedForRestart => "Saved. It takes effect when fusenet restarts.".to_owned(),
            Self::Saved => "Saved.".to_owned(),
            Self::Deleted(name) => format!("Deleted {name}."),
            Self::TurnedOn(name) => format!("Turned on {name}."),
            Self::TurnedOff(name) => format!("Turned off {name}."),
            Self::Connected(name) => format!("Connected {name}."),
            Self::Disconnected(name) => format!("Disconnected {name}."),
            Self::Removed(name) => format!("Removed {name} from fusenet."),
            Self::Reloaded => "Read config.toml again.".to_owned(),
        }
    }
}

/// [`go`] to a page of Settings with a note on what was done, and at the part that changed when
/// there is one. A page that is left to scroll by itself shows its own top, where the note is. A
/// save that added a restart cause says so.
pub(super) fn done_at(
    visit: &Visit,
    page: &str,
    anchor: Option<&str>,
    done: &Done,
) -> Response<Body> {
    let done = match done {
        Done::Saved if visit.app.live().restart_added_since(&visit.snap) => &Done::SavedForRestart,
        done => done,
    };
    let at = anchor.map_or(String::new(), |anchor| format!("#{anchor}"));
    go(visit, &format!("{page}?{}{at}", done.query()))
}

/// Text for the page's script to show, which prints it with `textContent`.
pub(super) fn plain(status: StatusCode, text: String) -> Response<Body> {
    let mut response = Response::new(Body::from(text));
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_path_of_a_settings_button_names_its_action_and_the_rest_name_none() {
        assert_eq!(
            parse("/settings/servers/new/save"),
            Some(Action::Servers(servers::Action::Save(servers::Target::New)))
        );
        assert_eq!(parse("/settings/downloads/save"), Some(Action::Downloads));
        assert_eq!(parse("/settings/series/save"), Some(Action::Series));
        assert_eq!(
            parse("/settings/apps/new/connect"),
            Some(Action::Apps(apps::Action::Connect))
        );
        assert_eq!(parse("/settings/reload/apps"), Some(Action::Reload("apps")));
        assert_eq!(parse("/settings/reload"), Some(Action::Reload("servers")));
        assert_eq!(
            parse("/settings/reload/security"),
            Some(Action::Reload("security"))
        );
        for path in [
            "/settings",
            "/settings/",
            "/settings/servers",
            "/settings/servers/",
            "/settings/downloads",
            "/settings/downloads/save/x",
            "/settings/reload/nothing",
            "/settings/nothing/save",
            "/queue/pause",
        ] {
            assert_eq!(parse(path), None, "{path}");
        }
    }

    #[test]
    fn a_page_is_found_by_the_name_the_tab_row_gives() {
        for which in Which::ALL {
            assert_eq!(Which::named(which.name()), Some(which));
        }
        assert_eq!(Which::named("advanced"), None);
    }

    #[test]
    fn the_tabs_name_every_sub_page_and_mark_the_current_one() {
        let names = Which::ALL.map(Which::name);
        let row = tabs("/base", "settings", &names, "security");
        assert_eq!(row.len(), names.len());
        let labels: Vec<&str> = row.iter().map(|tab| tab.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "Servers",
                "Indexers",
                "Categories",
                "Downloads",
                "Series",
                "Movies",
                "Notifications",
                "Apps",
                "Security",
                "Import"
            ]
        );
        assert_eq!(row[0].href, "/base/settings/servers");
        let current: Vec<&str> = row
            .iter()
            .filter(|tab| tab.current)
            .map(|tab| tab.label.as_str())
            .collect();
        assert_eq!(current, ["Security"]);
    }
}
