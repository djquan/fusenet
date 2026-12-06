//! Settings, Apps: connect Sonarr, Radarr or Lidarr in one step, and see and mend what fusenet
//! holds in each (M10 of `docs/web-server/plan.md`).
//!
//! ```text
//!   GET  /settings/apps                ──► one card for each [[app]] with its last report, and one to connect
//!   POST /settings/apps/new/connect    ──► form ──► probe the app ──► [[app]] and its category written ──► sync
//!   POST /settings/apps/{n}/save       ──► the same for an app that is connected (kind and name stay)
//!   POST /settings/apps/{n}/sync       ──► a sync now          POST …/test ──► the app's own tests
//!   POST /settings/apps/{n}/disconnect ──► every entry fusenet made removed, then the [[app]]
//!   POST /settings/apps/{n}/forget     ──► the [[app]] removed, the app not asked
//! ```
//!
//! An app is told apart by its place in the file and the name it had when the page was made
//! (`was`), as a news server is. Its key is a secret: the field holds the mask or nothing, a key
//! that comes from an environment variable or a file is not the form's, and a key that was typed
//! is never sent back. What each run did is the report [`AppSync`](crate::apps::AppSync) keeps.

use askama::Template;
use axum::body::Body;
use axum::http::{Response, StatusCode};
use fusenet_config::toml_edit::{DocumentMut, Table, Value};
use fusenet_config::{App, AppKind, HttpUrl, MASK, SecretSource, SyncMode, WriteError};

use super::form::{Errors, Field, NO_ERRORS, Rejected, Saved, settle};
use super::{Frame, Who, saved_at};
use crate::apps::{Outcome, Report, Task};
use crate::config_edit::{put, tables};
use crate::domain::CategoryName;
use crate::domain::appsync::facts;
use crate::http::ctx::field;
use crate::http::date::iso8601;
use crate::http::pages::render;
use crate::http::reply;
use crate::http::ui::{Chrome, Visit};
use crate::settings::ensure_category;

const KEYS: [(&str, &str); 7] = [
    ("name", "name"),
    ("kind", "kind"),
    ("url", "url"),
    ("api_key", "api_key"),
    ("fusenet_url", "fusenet_url"),
    ("category", "category"),
    ("sync", "sync"),
];

const KINDS: [(&str, &str); 3] = [
    ("sonarr", "Sonarr"),
    ("radarr", "Radarr"),
    ("lidarr", "Lidarr"),
];

/// The longest name an app may have in the file.
const MAX_NAME: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Connect,
    Save(usize),
    Sync(usize),
    Test(usize),
    Disconnect(usize),
    Forget(usize),
}

/// The action a path under `/settings/apps/` names.
pub fn parse(rest: &[&str]) -> Option<Action> {
    let index = |text: &str| {
        (!text.is_empty() && text.len() <= 4 && text.bytes().all(|b| b.is_ascii_digit()))
            .then(|| text.parse::<usize>().ok())
            .flatten()
    };
    match rest {
        ["new", "connect"] => Some(Action::Connect),
        [n, "save"] => Some(Action::Save(index(n)?)),
        [n, "sync"] => Some(Action::Sync(index(n)?)),
        [n, "test"] => Some(Action::Test(index(n)?)),
        [n, "disconnect"] => Some(Action::Disconnect(index(n)?)),
        [n, "forget"] => Some(Action::Forget(index(n)?)),
        _ => None,
    }
}

/// What the form holds, as text.
#[derive(Debug, Clone)]
pub struct Values {
    kind: String,
    name: String,
    url: String,
    /// `None`: the form had no key field, which is an app whose key is not the form's to change.
    api_key: Option<String>,
    fusenet_url: String,
    category: String,
    sync: bool,
}

impl Values {
    fn blank(visit: &Visit) -> Self {
        Self {
            kind: "sonarr".into(),
            name: String::new(),
            url: String::new(),
            api_key: Some(String::new()),
            fusenet_url: visit.address.clone(),
            category: String::new(),
            sync: true,
        }
    }

    fn of(app: &App) -> Self {
        Self {
            kind: app.kind.name().into(),
            name: app.name.clone(),
            url: app.url.as_str().into(),
            api_key: match &app.api_key {
                Some(SecretSource::Inline(_)) => Some(MASK.to_owned()),
                Some(_) => None,
                None => Some(String::new()),
            },
            fusenet_url: app.fusenet_url.as_str().into(),
            category: app.category.clone(),
            sync: app.sync == SyncMode::Full,
        }
    }

    fn from_form(fields: &[(String, String)]) -> Self {
        let has = |name: &str| fields.iter().any(|(key, _)| key == name);
        Self {
            kind: field(fields, "kind").trim().to_owned(),
            name: field(fields, "name").trim().to_owned(),
            url: field(fields, "url").trim().to_owned(),
            api_key: has("api_key").then(|| field(fields, "api_key").trim().to_owned()),
            fusenet_url: field(fields, "fusenet_url").trim().to_owned(),
            category: field(fields, "category").trim().to_owned(),
            sync: has("sync"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum KeyChange {
    Keep,
    Set(String),
}

/// An app the form describes, checked as far as the form can check it.
#[derive(Debug, Clone)]
struct Change {
    name: String,
    kind: AppKind,
    url: HttpUrl,
    key: KeyChange,
    fusenet_url: HttpUrl,
    category: String,
    sync: SyncMode,
}

fn kind_named(text: &str) -> Option<AppKind> {
    AppKind::ALL
        .iter()
        .copied()
        .find(|kind| kind.name() == text)
}

/// `values` as a change, or what is wrong with them. `existing` is the app being edited, whose
/// kind and name do not change.
fn check(values: &Values, existing: Option<&App>, taken: &[String]) -> Result<Change, Errors> {
    let mut errors = Errors::default();
    let kind = match existing {
        Some(app) => Some(app.kind),
        None => kind_named(&values.kind),
    };
    if kind.is_none() {
        errors.field("kind", "Choose Sonarr, Radarr or Lidarr.");
    }
    let name = match existing {
        Some(app) => app.name.clone(),
        None if values.name.is_empty() => values.kind.clone(),
        None => values.name.clone(),
    };
    if existing.is_none() {
        if name.chars().any(char::is_control) || name.len() > MAX_NAME {
            errors.field(
                "name",
                format!("The name is at most {MAX_NAME} characters, with no control character."),
            );
        } else if taken.contains(&name) {
            errors.field(
                "name",
                format!("An app called {name} is connected already."),
            );
        }
    }
    let url = parsed(&values.url).unwrap_or_else(|message| {
        errors.field("url", message);
        None
    });
    if url.is_none() && errors.of("url").is_none() {
        errors.field(
            "url",
            "Give the address of the app, like http://sonarr:8989.",
        );
    }
    let fusenet_url = parsed(&values.fusenet_url).unwrap_or_else(|message| {
        errors.field("fusenet_url", message);
        None
    });
    if fusenet_url.is_none() && errors.of("fusenet_url").is_none() {
        errors.field(
            "fusenet_url",
            "Give the address the app reaches fusenet at, like http://fusenet:7272.",
        );
    }
    let key = match values.api_key.as_deref() {
        None => KeyChange::Keep,
        Some(MASK) if existing.is_some() => KeyChange::Keep,
        Some("") if existing.is_some() => KeyChange::Keep,
        Some("") => {
            errors.field(
                "api_key",
                "Paste the API key from Settings, General in the app.",
            );
            KeyChange::Keep
        }
        Some(text) if text.chars().any(char::is_control) => {
            errors.field("api_key", "The key cannot hold a control character.");
            KeyChange::Keep
        }
        Some(text) => KeyChange::Set(text.to_owned()),
    };
    let category = match (values.category.as_str(), kind) {
        ("", Some(kind)) => facts(kind).default_category.to_owned(),
        ("", None) => String::new(),
        (text, _) => match CategoryName::new(text) {
            Ok(name) if !name.is_none() => name.as_str().to_owned(),
            Ok(_) => {
                errors.field("category", "Give a category of its own, not `*`.");
                String::new()
            }
            Err(error) => {
                errors.field("category", error.to_string());
                String::new()
            }
        },
    };
    if !errors.is_empty() {
        return Err(errors);
    }
    let (Some(kind), Some(url), Some(fusenet_url)) = (kind, url, fusenet_url) else {
        return Err(errors);
    };
    Ok(Change {
        name,
        kind,
        url,
        key,
        fusenet_url,
        category,
        sync: if values.sync {
            SyncMode::Full
        } else {
            SyncMode::Off
        },
    })
}

/// An address from what was typed: `Ok(None)` for nothing, and the file's own words when it is
/// not one.
fn parsed(text: &str) -> Result<Option<HttpUrl>, String> {
    if text.is_empty() {
        return Ok(None);
    }
    text.parse::<HttpUrl>()
        .map(Some)
        .map_err(|error| error.to_string())
}

/// Writes `change` into the `[[app]]` table at `index`, or into a new one at the end, and makes
/// the category the app's downloads go in when the file has none by that name. Keys the form does
/// not know stay, and so do comments.
fn apply(document: &mut DocumentMut, index: Option<usize>, change: &Change) {
    {
        let Some(apps) = tables(document, "app", true) else {
            return;
        };
        let at = match index {
            Some(at) => at,
            None => {
                apps.push(Table::new());
                apps.len().saturating_sub(1)
            }
        };
        let Some(table) = apps.get_mut(at) else {
            return;
        };
        put(table, "name", Value::from(change.name.clone()));
        put(table, "kind", Value::from(change.kind.name()));
        put(table, "url", Value::from(change.url.as_str()));
        if let KeyChange::Set(key) = &change.key {
            table.remove("api_key_env");
            table.remove("api_key_file");
            put(table, "api_key", Value::from(key.clone()));
        }
        put(
            table,
            "fusenet_url",
            Value::from(change.fusenet_url.as_str()),
        );
        put(table, "category", Value::from(change.category.clone()));
        if change.sync == SyncMode::Off || table.contains_key("sync") {
            put(table, "sync", Value::from(change.sync.name()));
        }
    }
    ensure_category(
        document,
        &change.category,
        facts(change.kind).default_newznab,
    );
}

fn remove(document: &mut DocumentMut, index: usize) {
    if let Some(apps) = tables(document, "app", false)
        && index < apps.len()
    {
        apps.remove(index);
    }
}

/// What the file says of the app `was` names at `index`, or why the page is out of date.
fn current<'a>(apps: &'a [App], index: usize, was: &str) -> Result<&'a App, Rejected> {
    apps.get(index)
        .filter(|app| app.name == was)
        .ok_or(Rejected::Stale)
}

/// The refusal of a key typed for an app whose key is not in the file.
fn refuse_source(source: Option<&SecretSource>, change: &KeyChange) -> Result<(), Rejected> {
    if *change == KeyChange::Keep {
        return Ok(());
    }
    let error = match source {
        Some(SecretSource::Env(variable)) => WriteError::FromEnv {
            key: "api_key",
            variable: variable.clone(),
        },
        Some(SecretSource::File(path)) => WriteError::FromFile {
            key: "api_key",
            path: path.clone(),
        },
        _ => return Ok(()),
    };
    Err(Rejected::Message(error.to_string()))
}

/// One line of what a run did.
#[derive(Debug)]
pub struct Step {
    pub subject: String,
    pub text: String,
    pub bad: bool,
}

/// Where an app stands, as the chip and the sentence under it say.
#[derive(Debug)]
pub struct Standing {
    pub chip: &'static str,
    pub label: String,
    pub text: String,
    pub iso: String,
    pub secs: i64,
    pub when: &'static str,
    pub steps: Vec<Step>,
}

fn standing(app: Option<&App>, report: Option<&Report>) -> Standing {
    let blank = |chip, label: &str, text: &str| Standing {
        chip,
        label: label.to_owned(),
        text: text.to_owned(),
        iso: String::new(),
        secs: 0,
        when: "",
        steps: Vec::new(),
    };
    let Some(app) = app else {
        return blank("off", "", "");
    };
    let Some(report) = report else {
        return if app.sync == SyncMode::Off {
            blank("off", "Sync is off", "fusenet leaves this app alone.")
        } else {
            blank(
                "wait",
                "Not synced yet",
                "fusenet has not synced this app since it started. It does within a minute, or press Sync now.",
            )
        };
    };
    let (chip, label, text) = match (&report.outcome, report.task) {
        (Outcome::Failed(why), _) => ("bad", "Cannot sync", why.clone()),
        (Outcome::Off, _) => (
            "off",
            "Sync is off",
            "fusenet leaves this app alone.".to_owned(),
        ),
        (Outcome::Done, task) if report.is_ok() => (
            "on",
            match task {
                Task::Sync => "In step",
                Task::Test => "Tests pass",
                Task::Disconnect => "Disconnected",
            },
            String::new(),
        ),
        (Outcome::Done, Task::Disconnect) => (
            "bad",
            "Not disconnected",
            "Some entries are still in the app. Try again, or remove the app from fusenet only."
                .to_owned(),
        ),
        (Outcome::Done, _) => ("bad", "Needs attention", String::new()),
    };
    Standing {
        chip,
        label: label.to_owned(),
        text,
        iso: iso8601(report.at.secs()),
        secs: report.at.secs(),
        when: report.task.label(),
        steps: report
            .lines
            .iter()
            .map(|line| Step {
                subject: line.subject.clone(),
                text: line.effect.describe(),
                bad: line.effect.is_failure(),
            })
            .collect(),
    }
}

/// One app as the page prints it.
#[derive(Debug)]
pub struct Card {
    pub anchor: String,
    pub title: String,
    pub kind: String,
    pub is_new: bool,
    pub fields: Vec<Field>,
    pub errors: Vec<String>,
    pub changed: bool,
    pub was: String,
    pub save: String,
    pub sync: String,
    pub test: String,
    pub disconnect: String,
    pub forget: String,
    pub standing: Standing,
    pub can_forget: bool,
}

fn key_note(app: &App) -> Option<String> {
    match &app.api_key {
        Some(SecretSource::Env(variable)) => Some(format!(
            "The key comes from the environment variable {variable}. Change it there."
        )),
        Some(SecretSource::File(path)) => Some(format!(
            "The key comes from the file {}. Change it there.",
            path.display()
        )),
        _ => None,
    }
}

fn card(
    visit: &Visit,
    index: Option<usize>,
    app: Option<&App>,
    values: &Values,
    errors: &Errors,
    report: Option<&Report>,
) -> Card {
    let (prefix, anchor, path) = match index {
        Some(i) => (format!("a{i}"), format!("app-{i}"), i.to_string()),
        None => ("anew".to_owned(), "app-new".to_owned(), "new".to_owned()),
    };
    let at = |action: &str| format!("{}/settings/apps/{path}/{action}", visit.base);
    let kind = kind_named(&values.kind).unwrap_or(AppKind::Sonarr);
    let facts = facts(kind);
    let app_name = facts.app_name;
    let mut key = Field::secret(
        &prefix,
        "api_key",
        "API key",
        values
            .api_key
            .as_deref()
            .filter(|text| *text == MASK)
            .unwrap_or(""),
    )
    .hint(&match app {
        Some(_) => format!("Settings, General in {app_name}. Kept as it is unless you change it."),
        None => "Settings, General in the app.".to_owned(),
    });
    if values.api_key.is_none() {
        key = key.disabled(&app.and_then(key_note).unwrap_or_default());
    }
    let mut fields = Vec::new();
    if app.is_none() {
        fields.push(Field::select(&prefix, "kind", "App", &values.kind, &KINDS));
        fields.push(
            Field::text(&prefix, "name", "Name", &values.name)
                .placeholder(&values.kind)
                .hint("How it is listed here. The kind of app when left empty."),
        );
    }
    fields.push(
        Field::text(&prefix, "url", "Address of the app", &values.url)
            .placeholder("http://sonarr:8989")
            .hint("Where fusenet reaches it, with its URL base if it has one."),
    );
    fields.push(key);
    fields.push(
        Field::text(&prefix, "fusenet_url", "Address of fusenet", &values.fusenet_url)
            .placeholder("http://fusenet:7272")
            .hint("Where the app reaches fusenet. It is not always the address you typed in this browser: localhost does not reach fusenet from another container."),
    );
    fields.push(
        Field::text(&prefix, "category", "Category", &values.category)
            .placeholder(facts.default_category)
            .hint(&format!(
                "What {app_name}'s downloads are filed under, made here if it is missing. Empty is {}.",
                facts.default_category
            )),
    );
    fields.push(Field::check(
        &prefix,
        "sync",
        "Keep the app in step (every 6 hours, and when a key or an indexer changes)",
        values.sync,
    ));
    let fields = fields.into_iter().map(|f| f.with_error(errors)).collect();
    let standing = standing(app, report);
    Card {
        anchor,
        title: match app {
            Some(app) => app.name.clone(),
            None => "Connect an app".to_owned(),
        },
        kind: app.map(|_| facts.app_name.to_owned()).unwrap_or_default(),
        is_new: app.is_none(),
        fields,
        errors: errors.general.clone(),
        changed: errors.changed,
        was: app.map(|app| app.name.clone()).unwrap_or_default(),
        save: at(if app.is_some() { "save" } else { "connect" }),
        sync: at("sync"),
        test: at("test"),
        disconnect: at("disconnect"),
        forget: at("forget"),
        can_forget: report.is_some_and(|report| report.task == Task::Disconnect && !report.is_ok()),
        standing,
    }
}

/// A submit that did not go through: the page again with it in place.
pub struct Edited {
    target: Option<usize>,
    values: Values,
    errors: Errors,
}

#[derive(Template)]
#[template(path = "settings_apps.html")]
struct Page<'a> {
    chrome: &'a Chrome,
    frame: &'a Frame,
    cards: Vec<Card>,
    new: Card,
}

async fn view(
    visit: &Visit,
    chrome: &Chrome,
    status: StatusCode,
    edited: Option<Edited>,
) -> Response<Body> {
    let frame = Frame::of(visit, "apps").await;
    let cards = visit
        .snap
        .settings
        .apps
        .iter()
        .enumerate()
        .map(|(index, app)| {
            let on_this = edited.as_ref().filter(|e| e.target == Some(index));
            let own = Values::of(app);
            let (values, errors) = on_this.map_or((&own, &NO_ERRORS), |e| (&e.values, &e.errors));
            let mut values = values.clone();
            if own.api_key.is_none() {
                values.api_key = None;
            }
            card(
                visit,
                Some(index),
                Some(app),
                &values,
                errors,
                visit.app.apps().report(&app.name).as_ref(),
            )
        })
        .collect();
    let new = match edited.as_ref().filter(|e| e.target.is_none()) {
        Some(e) => card(visit, None, None, &e.values, &e.errors, None),
        None => card(visit, None, None, &Values::blank(visit), &NO_ERRORS, None),
    };
    reply::html(
        status,
        render(&Page {
            chrome,
            frame: &frame,
            cards,
            new,
        }),
    )
}

pub async fn page(visit: &Visit, chrome: &Chrome) -> Response<Body> {
    view(visit, chrome, StatusCode::OK, None).await
}

pub async fn run(
    visit: &Visit,
    chrome: &Chrome,
    _who: &Who,
    action: Action,
    fields: &[(String, String)],
) -> Response<Body> {
    match action {
        Action::Connect => save(visit, chrome, None, fields).await,
        Action::Save(index) => save(visit, chrome, Some(index), fields).await,
        Action::Sync(index) => again(visit, chrome, index, Task::Sync, fields).await,
        Action::Test(index) => again(visit, chrome, index, Task::Test, fields).await,
        Action::Disconnect(index) => disconnect(visit, chrome, index, fields).await,
        Action::Forget(index) => forget(visit, chrome, index, fields).await,
    }
}

/// The page again, 409, because the file changed since the page was made.
async fn stale(visit: &Visit, chrome: &Chrome) -> Response<Body> {
    if visit.htmx {
        return super::plain(
            StatusCode::CONFLICT,
            "The apps changed since this page was made. Reload the page and try again.".into(),
        );
    }
    view(visit, chrome, StatusCode::CONFLICT, None).await
}

/// Asks the app who it is with the key the form will leave it, and puts what it said on the field
/// it is about. Nothing is written before an app has answered as the app it was said to be.
async fn probe(visit: &Visit, change: &Change, existing: Option<&App>) -> Result<(), Errors> {
    let key = match (&change.key, existing) {
        (KeyChange::Set(key), _) => key.clone(),
        (KeyChange::Keep, Some(app)) => match visit.snap.app_keys.get(&app.name) {
            Some(key) => key.expose().to_owned(),
            None => return Ok(()),
        },
        (KeyChange::Keep, None) => return Ok(()),
    };
    match visit.app.apps().probe(change.kind, &change.url, &key).await {
        Ok(_) => Ok(()),
        Err(error) => {
            let mut errors = Errors::default();
            let field = match error {
                crate::apps::arr::ArrError::BadKey { .. } => "api_key",
                _ => "url",
            };
            errors.field(field, error.to_string());
            Err(errors)
        }
    }
}

async fn save(
    visit: &Visit,
    chrome: &Chrome,
    index: Option<usize>,
    fields: &[(String, String)],
) -> Response<Body> {
    let values = Values::from_form(fields);
    let was = field(fields, "was").to_owned();
    let apps = &visit.snap.settings.apps;
    let existing = index
        .and_then(|i| apps.get(i))
        .filter(|app| app.name == was);
    if index.is_some() && existing.is_none() {
        return stale(visit, chrome).await;
    }
    let taken: Vec<String> = apps.iter().map(|app| app.name.clone()).collect();
    let change = match check(&values, existing, &taken) {
        Ok(change) => change,
        Err(errors) => return rejected(visit, chrome, index, values, errors).await,
    };
    if let Some(app) = existing
        && let Err(Rejected::Message(message)) = refuse_source(app.api_key.as_ref(), &change.key)
    {
        return rejected(visit, chrome, index, values, Errors::one(message)).await;
    }
    let moved =
        existing.is_none_or(|app| app.url != change.url || matches!(change.key, KeyChange::Set(_)));
    if moved && let Err(errors) = probe(visit, &change, existing).await {
        return rejected(visit, chrome, index, values, errors).await;
    }
    let name = change.name.clone();
    let scope = format!(
        "[[app]] number {}",
        index.unwrap_or(visit.snap.settings.apps.len()) + 1
    );
    let edit = change.clone();
    let answer = visit
        .app
        .writer()
        .run(move |file| {
            if let Some(i) = index {
                let app = match current(&file.settings().apps, i, &was) {
                    Ok(app) => app,
                    Err(rejected) => return Ok(Err(rejected)),
                };
                if let Err(rejected) = refuse_source(app.api_key.as_ref(), &edit.key) {
                    return Ok(Err(rejected));
                }
            }
            file.edit(|document| apply(document, index, &edit))
                .map(|()| Ok(()))
        })
        .await;
    let anchor = format!("app-{}", index.unwrap_or(visit.snap.settings.apps.len()));
    match settle(answer, &scope, &KEYS) {
        Saved::Done => {
            if change.sync == SyncMode::Full {
                visit.app.apps().run(&name, Task::Sync).await;
            }
            saved_at(visit, "/settings/apps", &anchor)
        }
        Saved::Stale => stale(visit, chrome).await,
        Saved::Failed(errors) => rejected(visit, chrome, index, values, errors).await,
    }
}

/// The page again with what was typed and what was wrong with it.
async fn rejected(
    visit: &Visit,
    chrome: &Chrome,
    target: Option<usize>,
    values: Values,
    errors: Errors,
) -> Response<Body> {
    view(
        visit,
        chrome,
        StatusCode::UNPROCESSABLE_ENTITY,
        Some(Edited {
            target,
            values,
            errors,
        }),
    )
    .await
}

/// A sync or the app's own tests, run now, and the page where their report is.
async fn again(
    visit: &Visit,
    chrome: &Chrome,
    index: usize,
    task: Task,
    fields: &[(String, String)],
) -> Response<Body> {
    let was = field(fields, "was");
    let Ok(app) = current(&visit.snap.settings.apps, index, was) else {
        return stale(visit, chrome).await;
    };
    visit.app.apps().run(&app.name, task).await;
    super::go(visit, &format!("/settings/apps#app-{index}"))
}

/// Removes every entry fusenet made in the app, then the app from the settings. An app that
/// cannot be asked, or an entry that cannot be removed, stops it with the reason, and the page
/// offers to take the app out of fusenet alone.
async fn disconnect(
    visit: &Visit,
    chrome: &Chrome,
    index: usize,
    fields: &[(String, String)],
) -> Response<Body> {
    let was = field(fields, "was");
    let Ok(app) = current(&visit.snap.settings.apps, index, was) else {
        return stale(visit, chrome).await;
    };
    let name = app.name.clone();
    let Some(report) = visit.app.apps().run(&name, Task::Disconnect).await else {
        return stale(visit, chrome).await;
    };
    if !report.is_ok() {
        return super::go(visit, &format!("/settings/apps#app-{index}"));
    }
    forget(visit, chrome, index, fields).await
}

/// Takes the app out of the settings, and what fusenet remembers of it.
async fn forget(
    visit: &Visit,
    chrome: &Chrome,
    index: usize,
    fields: &[(String, String)],
) -> Response<Body> {
    let was = field(fields, "was").to_owned();
    let name = was.clone();
    let answer = visit
        .app
        .writer()
        .run(move |file| {
            if let Err(rejected) = current(&file.settings().apps, index, &was) {
                return Ok(Err(rejected));
            }
            file.edit(|document| remove(document, index))
                .map(|()| Ok(()))
        })
        .await;
    match settle(answer, "", &KEYS) {
        Saved::Done => {
            visit.app.apps().forget(&name);
            let left: Vec<String> = visit
                .app
                .snapshot()
                .settings
                .apps
                .iter()
                .map(|app| app.name.clone())
                .collect();
            if let Err(error) = visit.app.store().keep_app_remotes_of(left).await {
                tracing::warn!(%error, "could not drop what fusenet remembered of a removed app");
            }
            saved_at(visit, "/settings/apps", "apps")
        }
        Saved::Stale => stale(visit, chrome).await,
        Saved::Failed(errors) => super::plain(
            StatusCode::UNPROCESSABLE_ENTITY,
            errors.all_messages().join(" "),
        ),
    }
}

#[cfg(test)]
mod tests {
    use fusenet_config::Settings;

    use super::*;

    fn values() -> Values {
        Values {
            kind: "sonarr".into(),
            name: String::new(),
            url: "http://sonarr:8989".into(),
            api_key: Some("abc".into()),
            fusenet_url: "http://fusenet:7272".into(),
            category: String::new(),
            sync: true,
        }
    }

    fn document(text: &str) -> DocumentMut {
        text.parse().unwrap()
    }

    fn apps_of(document: &DocumentMut) -> Vec<App> {
        Settings::parse(&document.to_string()).unwrap().apps
    }

    #[test]
    fn each_path_of_a_button_names_its_action_and_the_rest_name_none() {
        assert_eq!(parse(&["new", "connect"]), Some(Action::Connect));
        assert_eq!(parse(&["3", "save"]), Some(Action::Save(3)));
        assert_eq!(parse(&["0", "sync"]), Some(Action::Sync(0)));
        assert_eq!(parse(&["12", "test"]), Some(Action::Test(12)));
        assert_eq!(parse(&["1", "disconnect"]), Some(Action::Disconnect(1)));
        assert_eq!(parse(&["1", "forget"]), Some(Action::Forget(1)));
        for rest in [
            &["new", "save"][..],
            &["new", "sync"],
            &["x", "save"],
            &["", "save"],
            &["99999", "save"],
            &["1"],
            &["1", "save", "more"],
            &[],
        ] {
            assert_eq!(parse(rest), None, "{rest:?}");
        }
    }

    #[test]
    fn a_new_app_takes_its_kind_s_name_and_category_when_the_form_gives_none() {
        let change = check(&values(), None, &[]).unwrap();
        assert_eq!(change.name, "sonarr");
        assert_eq!(change.category, "tv");
        assert_eq!(change.kind, AppKind::Sonarr);
        let mut radarr = values();
        radarr.kind = "radarr".into();
        assert_eq!(check(&radarr, None, &[]).unwrap().category, "movies");
        radarr.kind = "lidarr".into();
        assert_eq!(check(&radarr, None, &[]).unwrap().category, "music");
    }

    #[test]
    fn each_wrong_value_is_a_message_on_its_own_field() {
        let mut wrong = values();
        wrong.kind = "readarr".into();
        wrong.url = "sonarr:8989".into();
        wrong.api_key = Some(String::new());
        wrong.fusenet_url = String::new();
        wrong.category = "*".into();
        wrong.name = "x".repeat(65);
        let errors = check(&wrong, None, &[]).unwrap_err();
        for field in ["kind", "name", "url", "api_key", "fusenet_url", "category"] {
            assert!(errors.of(field).is_some(), "{field}: {errors:?}");
        }
        assert!(errors.of("url").unwrap().contains("http or https URL"));
        let taken = check(&values(), None, &["sonarr".to_owned()]).unwrap_err();
        assert!(taken.of("name").unwrap().contains("connected already"));
    }

    #[test]
    fn a_connected_app_keeps_its_key_unless_one_is_typed_and_its_kind_and_name_do_not_change() {
        let app = apps_of(&document(
            "[[app]]\nname = \"tv\"\nkind = \"radarr\"\nurl = \"http://r:7878\"\napi_key = \"k\"\nfusenet_url = \"http://f:1\"\ncategory = \"movies\"\n",
        ))
        .remove(0);
        let mut edit = Values::of(&app);
        edit.kind = "lidarr".into();
        edit.name = "other".into();
        assert_eq!(edit.api_key.as_deref(), Some(MASK));
        let change = check(&edit, Some(&app), &[]).unwrap();
        assert_eq!(change.key, KeyChange::Keep);
        assert_eq!((change.kind, change.name.as_str()), (AppKind::Radarr, "tv"));
        edit.api_key = Some("new".into());
        assert_eq!(
            check(&edit, Some(&app), &[]).unwrap().key,
            KeyChange::Set("new".into())
        );
        edit.api_key = Some(String::new());
        assert_eq!(check(&edit, Some(&app), &[]).unwrap().key, KeyChange::Keep);
    }

    #[test]
    fn connecting_writes_the_app_and_its_category_and_leaves_the_file_s_comments_and_other_apps() {
        let mut doc = document(
            "# mine\n[[app]]\nname = \"old\"\nkind = \"lidarr\"\nurl = \"http://l:8686\"\napi_key = \"x\"\nfusenet_url = \"http://f:1\"\ncategory = \"music\"\n",
        );
        let change = check(&values(), None, &["old".to_owned()]).unwrap();
        apply(&mut doc, None, &change);
        let text = doc.to_string();
        assert!(text.starts_with("# mine\n"), "{text}");
        let apps = apps_of(&doc);
        assert_eq!(apps.len(), 2);
        assert_eq!(apps[0].name, "old");
        assert_eq!(apps[1].name, "sonarr");
        assert_eq!(apps[1].category, "tv");
        assert_eq!(apps[1].sync, SyncMode::Full);
        assert!(
            !text.contains("sync ="),
            "a default is not written where the file has none: {text}"
        );
        let settings = Settings::parse(&text).unwrap();
        assert!(
            settings
                .categories
                .iter()
                .any(|c| c.name == "tv" && c.newznab == [5000]),
            "the category its downloads go in is made: {text}"
        );
    }

    #[test]
    fn an_edit_changes_the_fields_it_names_and_turns_sync_off_by_writing_it() {
        let mut doc = document(
            "[[category]]\nname = \"tv\"\ndir = \"tv\"\n[[app]]\nname = \"sonarr\"\nkind = \"sonarr\"\nurl = \"http://s:8989\"\napi_key = \"k\"\nfusenet_url = \"http://f:1\"\ncategory = \"tv\"\n",
        );
        let app = apps_of(&doc).remove(0);
        let mut edit = Values::of(&app);
        edit.url = "http://elsewhere:8989".into();
        edit.sync = false;
        edit.api_key = Some("rotated".into());
        let change = check(&edit, Some(&app), &[]).unwrap();
        apply(&mut doc, Some(0), &change);
        let app = apps_of(&doc).remove(0);
        assert_eq!(app.url.as_str(), "http://elsewhere:8989");
        assert_eq!(app.sync, SyncMode::Off);
        assert!(
            matches!(&app.api_key, Some(SecretSource::Inline(key)) if key.expose() == "rotated")
        );
        assert_eq!(
            Settings::parse(&doc.to_string()).unwrap().categories.len(),
            1,
            "a category the file has is not made again"
        );
    }

    #[test]
    fn a_key_typed_for_an_app_whose_key_is_in_the_environment_is_refused_with_the_variable() {
        let source = SecretSource::Env("SONARR_KEY".into());
        assert!(refuse_source(Some(&source), &KeyChange::Keep).is_ok());
        let Err(Rejected::Message(message)) =
            refuse_source(Some(&source), &KeyChange::Set("x".into()))
        else {
            panic!("refused");
        };
        assert!(message.contains("SONARR_KEY"), "{message}");
    }

    #[test]
    fn removing_an_app_leaves_the_others() {
        let mut doc = document(
            "[[app]]\nname = \"a\"\nkind = \"sonarr\"\nurl = \"http://s:1\"\napi_key = \"k\"\nfusenet_url = \"http://f:1\"\ncategory = \"tv\"\n[[app]]\nname = \"b\"\nkind = \"radarr\"\nurl = \"http://r:1\"\napi_key = \"k\"\nfusenet_url = \"http://f:1\"\ncategory = \"movies\"\n",
        );
        remove(&mut doc, 0);
        remove(&mut doc, 5);
        let apps = apps_of(&doc);
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].name, "b");
    }
}
