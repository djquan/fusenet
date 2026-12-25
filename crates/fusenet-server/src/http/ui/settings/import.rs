//! Settings, Import: bring the servers, categories, keys, indexers and apps of SABnzbd or Prowlarr
//! over, through the importer of `fusenet import`.
//!
//! ```text
//!   file ─► POST /settings/import/upload ─► the file waits under a token ─► the two lists
//!   the box ─► POST /settings/import/preview (the token, replace) ─► the two lists again
//!   Import ─► POST /settings/import/apply ─► written through the config writer, the upload removed
//!   Cancel ─► POST /settings/import/cancel ─► the upload removed
//! ```
//!
//! The page needs its script, as Add NZB does: htmx sends the file as a multipart form with the
//! visitor's token in a header, which the gate checks before a byte of the file is read. What
//! `fusenet-server`'s `import` module does with the bytes is where they are kept and read. A
//! password or key that the import changes ends every session, so this browser is given a new one
//! and sent back to the page, as Security does.

use askama::Template;
use axum::body::Body;
use axum::http::{HeaderMap, Response, StatusCode};
use fusenet_import::{Group, Kind, Line, Replace, Verdict, listed};

use super::{Frame, Who};
use crate::download_dirs::work_dir_in_use;
use crate::http::auth::session;
use crate::http::body::{Refusal, UPLOAD_CAP, stage_form_file};
use crate::http::ctx::{Entry, field};
use crate::http::pages::render;
use crate::http::reply;
use crate::http::ui::{Chrome, Visit};
use crate::import::{self, Source, Staging};

/// The longest file name the page shows.
const NAME_LEN: usize = 100;

/// The field of the box that replaces what differs in `group`.
fn box_name(group: Group) -> &'static str {
    match group {
        Group::Secrets => "replace_secrets",
        Group::Folders => "replace_folders",
        Group::Categories => "replace_categories",
        Group::Downloads => "replace_downloads",
        Group::Sources => "replace_sources",
    }
}

/// The groups whose boxes the form ticked.
fn replace_of(fields: &[(String, String)]) -> Replace {
    Group::ALL
        .into_iter()
        .fold(Replace::NONE, |replace, group| {
            replace.with(group, field(fields, box_name(group)) == "on")
        })
}

/// One box of the preview: a group the file differs from the config in.
#[derive(Debug, Clone)]
pub struct ReplaceBox {
    pub name: &'static str,
    pub label: &'static str,
    pub ticked: bool,
}

/// A box for each group that something the file brings differs in, in the page's order.
fn boxes(lines: &[Line], replace: Replace) -> Vec<ReplaceBox> {
    Group::ALL
        .into_iter()
        .filter(|group| lines.iter().any(|line| line.group == Some(*group)))
        .map(|group| ReplaceBox {
            name: box_name(group),
            label: group.label(),
            ticked: replace.allows(group),
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Upload,
    Preview,
    Apply,
    Cancel,
}

/// The action a path under `/settings/import/` names, if it names one.
pub fn parse(path: &str) -> Option<Action> {
    match path.strip_prefix("/settings/import/")? {
        "upload" => Some(Action::Upload),
        "preview" => Some(Action::Preview),
        "apply" => Some(Action::Apply),
        "cancel" => Some(Action::Cancel),
        _ => None,
    }
}

/// What a request that uploads a file brings: its headers, which say how long it is, and its body.
/// The gate has not read it.
pub struct Incoming {
    pub headers: HeaderMap,
    pub body: Body,
}

/// One line of a list: what it is, its name, and what was kept or why it was not imported.
#[derive(Debug, Clone)]
pub struct Item {
    pub kind: &'static str,
    pub name: String,
    pub detail: String,
}

impl Item {
    fn of(line: &Line) -> Self {
        Self {
            kind: line.kind.label(),
            name: line.label.clone(),
            detail: line.detail.web.clone(),
        }
    }
}

/// The question Import asks before it replaces what differs, naming what it changes. `None` when
/// it replaces nothing.
fn confirm(lines: &[Line], source: Source) -> Option<String> {
    let from = match source {
        Source::Sabnzbd => "SABnzbd",
        Source::Prowlarr => "Prowlarr",
    };
    let changes: Vec<String> = lines
        .iter()
        .filter(|line| line.verdict == Verdict::Replaced)
        .map(|line| match line.kind {
            Kind::Password => format!("your fusenet password to {from}'s"),
            Kind::Key => format!("the {} apps use", line.label),
            Kind::Setting => line.label.clone(),
            kind => format!("the {} {}", kind.label(), line.label),
        })
        .collect();
    let changes: Vec<&str> = changes.iter().map(String::as_str).collect();
    (!changes.is_empty())
        .then(|| format!("Replace what differs? This changes {}.", listed(&changes)))
}

#[derive(Debug, Clone)]
pub struct Preview {
    pub token: String,
    pub file_name: String,
    pub source: &'static str,
    pub boxes: Vec<ReplaceBox>,
    /// What Import asks before it replaces what differs.
    pub confirm: Option<String>,
    pub imported: Vec<Item>,
    pub skipped: Vec<Item>,
    pub changes: bool,
    /// Whether the import changes the password or a key, which ends every other session.
    pub credentials: bool,
    pub preview: String,
    pub apply: String,
    pub cancel: String,
}

#[derive(Debug, Clone)]
pub struct Done {
    pub imported: Vec<Item>,
    pub skipped: Vec<Item>,
    pub secrets_file: bool,
    /// The pages that now have something from the import.
    pub links: Vec<(&'static str, String)>,
}

fn items(lines: &[Line], imported: bool) -> Vec<Item> {
    lines
        .iter()
        .filter(|line| line.verdict.is_imported() == imported)
        .map(Item::of)
        .collect()
}

fn changes_credentials(lines: &[Line]) -> bool {
    lines
        .iter()
        .any(|line| line.verdict.is_imported() && matches!(line.kind, Kind::Password | Kind::Key))
}

#[derive(Template)]
#[template(path = "settings_import.html")]
struct Page<'a> {
    chrome: &'a Chrome,
    frame: Frame,
    upload: String,
    roots: &'a [crate::store::Root],
    sources: Vec<Catalogue<'a>>,
    done: bool,
}

#[derive(Template)]
#[template(
    source = r#"{% import "settings_import_preview.html" as i %}{% call i::preview(p, csrf) %}{% endcall %}"#,
    ext = "html"
)]
struct PreviewPiece<'a> {
    p: Preview,
    csrf: &'a str,
}

#[derive(Template)]
#[template(
    source = r#"{% import "settings_import_preview.html" as i %}{% call i::done(d) %}{% endcall %}"#,
    ext = "html"
)]
struct DonePiece {
    d: Done,
}

struct Catalogue<'a> {
    name: &'a str,
    roots: Vec<&'a crate::store::Root>,
}

pub async fn page(visit: &Visit, chrome: &Chrome) -> Response<Body> {
    let Ok(roots) = visit.app.store().library_roots().await else {
        return reply::empty(StatusCode::SERVICE_UNAVAILABLE);
    };
    reply::html(
        StatusCode::OK,
        render(&Page {
            chrome,
            frame: Frame::of(visit, "import").await,
            roots: &roots,
            sources: visit
                .snap
                .settings
                .apps
                .iter()
                .filter_map(|app| {
                    let kind = super::migrate::library(app.kind)?;
                    Some(Catalogue {
                        name: &app.name,
                        roots: roots.iter().filter(|root| root.kind == kind).collect(),
                    })
                })
                .collect(),
            upload: visit.at("/settings/import/upload"),
            done: visit.params.has("done"),
        }),
    )
}

fn staging(visit: &Visit) -> Staging {
    Staging::new(&visit.app.startup().data_dir)
}

/// The name a person gave a file, cut and with nothing in it that a line could not hold.
fn shown(name: &str) -> String {
    name.chars()
        .filter(|c| !c.is_control())
        .take(NAME_LEN)
        .collect()
}

fn gone() -> Response<Body> {
    reply::message(
        StatusCode::UNPROCESSABLE_ENTITY,
        "That file was already used or has expired. Choose it again.",
    )
}

pub async fn run(
    visit: &Visit,
    chrome: &Chrome,
    who: &Who,
    action: Action,
    fields: &[(String, String)],
    incoming: Incoming,
) -> Response<Body> {
    match action {
        Action::Upload => upload(visit, chrome, incoming).await,
        Action::Preview => {
            let token = field(fields, "upload");
            let name = shown(field(fields, "file_name"));
            preview(visit, chrome, token, &name, replace_of(fields)).await
        }
        Action::Apply => apply(visit, chrome, who, fields).await,
        Action::Cancel => {
            staging(visit).discard(field(fields, "upload"));
            reply::html(StatusCode::OK, String::new())
        }
    }
}

async fn upload(visit: &Visit, chrome: &Chrome, incoming: Incoming) -> Response<Body> {
    let staging = staging(visit);
    let dir = match staging.ready() {
        Ok(dir) => dir.to_owned(),
        Err(error) => {
            tracing::warn!(%error, "the folder for imports could not be made");
            return reply::message(
                StatusCode::INTERNAL_SERVER_ERROR,
                "fusenet cannot keep the file. Check its data folder.",
            );
        }
    };
    let staged = match stage_form_file(&dir, &incoming.headers, incoming.body, UPLOAD_CAP).await {
        Ok(staged) => staged,
        Err(Refusal::TooLarge) => {
            return reply::message(
                StatusCode::PAYLOAD_TOO_LARGE,
                format!("That file is over {} MiB.", UPLOAD_CAP >> 20),
            );
        }
        Err(Refusal::Store(error)) => {
            tracing::warn!(%error, "an import file could not be kept");
            return reply::message(
                StatusCode::INTERNAL_SERVER_ERROR,
                "fusenet cannot keep the file.",
            );
        }
        Err(refusal) => {
            tracing::debug!(%refusal, "an import did not arrive whole");
            return reply::message(StatusCode::BAD_REQUEST, "The file did not arrive whole.");
        }
    };
    let name = shown(staged.filename());
    let path = staged.keep();
    let Some(token) = path
        .file_name()
        .and_then(|name| name.to_str())
        .map(str::to_owned)
    else {
        return reply::message(
            StatusCode::INTERNAL_SERVER_ERROR,
            "fusenet cannot keep the file.",
        );
    };
    let response = preview(visit, chrome, &token, &name, Replace::NONE).await;
    if !response.status().is_success() {
        staging.discard(&token);
    }
    response
}

/// Reads the upload on a blocking thread.
async fn read(
    visit: &Visit,
    path: std::path::PathBuf,
    name: &str,
) -> Result<(Source, Vec<fusenet_import::Found>), String> {
    let (name, data, temp) = (
        name.to_owned(),
        visit.app.startup().data_dir.clone(),
        staging(visit).temp().to_owned(),
    );
    tokio::task::spawn_blocking(move || import::read(&path, &name, &data, &temp))
        .await
        .unwrap_or_else(|error| {
            tracing::warn!(%error, "an import file could not be read");
            Err("fusenet could not read the file.".to_owned())
        })
}

async fn preview(
    visit: &Visit,
    chrome: &Chrome,
    token: &str,
    name: &str,
    replace: Replace,
) -> Response<Body> {
    let Some(path) = staging(visit).path_of(token) else {
        return gone();
    };
    let (source, found) = match read(visit, path, name).await {
        Ok(read) => read,
        Err(sentence) => return reply::message(StatusCode::UNPROCESSABLE_ENTITY, sentence),
    };
    let planned = match import::preview(
        visit.app.writer(),
        found,
        replace,
        work_dir_in_use(visit.app.store()).await,
    )
    .await
    {
        Ok(planned) => planned,
        Err(sentence) => return reply::message(StatusCode::UNPROCESSABLE_ENTITY, sentence),
    };
    let piece = PreviewPiece {
        p: Preview {
            token: token.to_owned(),
            file_name: name.to_owned(),
            source: source.label(),
            boxes: boxes(&planned.lines, replace),
            confirm: confirm(&planned.lines, source),
            imported: items(&planned.lines, true),
            skipped: items(&planned.lines, false),
            changes: planned.changes,
            credentials: changes_credentials(&planned.lines),
            preview: visit.at("/settings/import/preview"),
            apply: visit.at("/settings/import/apply"),
            cancel: visit.at("/settings/import/cancel"),
        },
        csrf: &chrome.csrf,
    };
    reply::html(StatusCode::OK, render(&piece))
}

async fn apply(
    visit: &Visit,
    _chrome: &Chrome,
    who: &Who,
    fields: &[(String, String)],
) -> Response<Body> {
    let replace = replace_of(fields);
    let Some(claimed) = staging(visit).claim(field(fields, "upload")) else {
        return gone();
    };
    let name = shown(field(fields, "file_name"));
    let (_, found) = match read(visit, claimed.path().to_owned(), &name).await {
        Ok(read) => read,
        Err(sentence) => return reply::message(StatusCode::UNPROCESSABLE_ENTITY, sentence),
    };
    let before = visit.app.live().snapshot().credentials_digest();
    let written = match import::import(
        visit.app.writer(),
        found,
        replace,
        work_dir_in_use(visit.app.store()).await,
    )
    .await
    {
        Ok(written) => written,
        Err(sentence) => return reply::message(StatusCode::UNPROCESSABLE_ENTITY, sentence),
    };
    drop(claimed);
    tracing::info!(
        imported = written
            .lines
            .iter()
            .filter(|l| l.verdict.is_imported())
            .count(),
        "an import was written from the Settings page"
    );
    if visit.app.live().snapshot().credentials_digest() != before {
        return renewed(visit, who).await;
    }
    if !visit.htmx {
        return reply::redirect(&visit.at("/settings/import?done=1"));
    }
    let done = Done {
        imported: items(&written.lines, true),
        skipped: items(&written.lines, false),
        secrets_file: written.secrets_file,
        links: links(visit, &written.lines),
    };
    reply::html(StatusCode::OK, render(&DonePiece { d: done }))
}

/// The pages that hold what the import brought.
fn links(visit: &Visit, lines: &[Line]) -> Vec<(&'static str, String)> {
    let has = |kind: Kind| {
        lines
            .iter()
            .any(|line| line.kind == kind && line.verdict.is_imported())
    };
    [
        (Kind::Server, "Servers", "/settings/servers"),
        (Kind::Category, "Categories", "/settings/categories"),
        (Kind::Indexer, "Indexers", "/settings/indexers"),
        (Kind::App, "Apps", "/settings/apps"),
    ]
    .into_iter()
    .filter(|(kind, _, _)| has(*kind))
    .map(|(_, label, path)| (label, visit.at(path)))
    .collect()
}

/// The password or a key changed, so every session ended: this visitor is given a new one and
/// goes back to the page.
async fn renewed(visit: &Visit, who: &Who) -> Response<Body> {
    let response = super::go(visit, "/settings/import?done=1");
    if !matches!(who.entry, Entry::Session(_)) {
        return response;
    }
    match visit
        .app
        .begin_session(visit.app.snapshot().credentials_digest())
        .await
    {
        Ok(token) => reply::with_cookie(
            response,
            &session::set_cookie(&token, &who.cookie_path, who.secure),
        ),
        Err(error) => {
            tracing::warn!(%error, "could not start a session after the credentials changed");
            super::go(visit, "/login")
        }
    }
}

pub(super) async fn root(
    visit: &Visit,
    fields: &[(String, String)],
    remove: bool,
) -> Response<Body> {
    let store = visit.app.store();
    let invalid = || reply::text(StatusCode::BAD_REQUEST, "Invalid library root");
    let result = if remove {
        let Ok(id) = field(fields, "root").parse::<i64>() else {
            return invalid();
        };
        store.remove_root(id).await
    } else {
        let Some(kind) = crate::store::LibraryKind::from_source(field(fields, "source")) else {
            return invalid();
        };
        let path = field(fields, "path").trim();
        if path.len() > 4096 || path.chars().any(char::is_control) {
            return invalid();
        }
        let Some(dir) = crate::category_dir::AbsoluteDir::new(path) else {
            return invalid();
        };
        let root = std::path::PathBuf::from(dir.as_str());
        let path = dir.as_str().to_owned();
        let dirs = &visit.snap.dirs;
        let overlaps =
            |other: &std::path::Path| root.starts_with(other) || other.starts_with(&root);
        let own = crate::category_dir::OwnFolders {
            work: dirs.work.clone(),
            data: visit.app.startup().data_dir.clone(),
            complete: dirs.complete.clone(),
        };
        if overlaps(&dirs.work)
            || dirs.complete.starts_with(&root)
            || overlaps(visit.app.movies().library().root())
            || overlaps(visit.app.series().library().root())
            || !tokio::task::spawn_blocking(move || {
                crate::collect::Library::valid_root(&root) && dir.probe(&own).is_ok()
            })
            .await
            .unwrap_or(false)
        {
            return invalid();
        }
        store.add_root(kind, path).await
    };
    match result {
        Ok(true) => super::go(visit, "/settings/import"),
        Ok(false) => reply::text(StatusCode::CONFLICT, "Library root in use"),
        Err(_) => reply::empty(StatusCode::SERVICE_UNAVAILABLE),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_button_names_one_action() {
        assert_eq!(parse("/settings/import/upload"), Some(Action::Upload));
        assert_eq!(parse("/settings/import/preview"), Some(Action::Preview));
        assert_eq!(parse("/settings/import/apply"), Some(Action::Apply));
        assert_eq!(parse("/settings/import/cancel"), Some(Action::Cancel));
        for path in [
            "/settings/import",
            "/settings/import/",
            "/settings/import/upload/x",
            "/settings/import/Upload",
            "/settings/imports/upload",
        ] {
            assert_eq!(parse(path), None, "{path}");
        }
    }

    #[test]
    fn a_name_is_cut_and_has_no_control_character() {
        assert_eq!(shown("a\nb\u{0}c.ini"), "abc.ini");
        assert_eq!(shown(&"x".repeat(500)).len(), NAME_LEN);
    }
}
