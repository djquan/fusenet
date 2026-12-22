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
//! that comes from an environment variable or a file is not the form's, and a key that was typed is
//! sent back only in the answer that refuses it. What each run did is the report
//! [`AppSync`](crate::apps::AppSync) keeps.

use askama::Template;
use axum::body::Body;
use axum::http::{Response, StatusCode};
use fusenet_config::toml_edit::{DocumentMut, Table, Value};
use fusenet_config::{App, AppKind, HttpUrl, MASK, SecretSource, SyncMode, ValueError, WriteError};

use super::form::{Errors, Field, NO_ERRORS, Rejected, Saved, Stamp, secret_note, settle};
use super::{Done, Frame, Who, done_at};
use crate::apps::arr::ArrError;
use crate::apps::{Effect, Outcome, Report, Runs, Task, missing_category};
use crate::config_edit::{put, tables};
use crate::domain::CategoryName;
use crate::domain::Timestamp;
use crate::domain::appsync::{facts, facts as facts_of};
use crate::http::ctx::field;
use crate::http::pages::render;
use crate::http::reply;
use crate::http::ui::{Chrome, Visit};
use crate::masked::{Address, Stored};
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
            fusenet_url: fusenet_address(&visit.address),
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

/// An address from what was typed: `Ok(None)` for nothing. `sonarr:8989`, which is what people
/// type, is `http://sonarr:8989`.
fn parsed(text: &str) -> Result<Option<HttpUrl>, String> {
    if text.is_empty() {
        return Ok(None);
    }
    let scheme = text.split_once("://").map(|(scheme, _)| scheme);
    let is_http =
        |scheme: &str| scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https");
    match scheme {
        None => match format!("http://{text}").parse() {
            Ok(url) => Ok(Some(url)),
            Err(_) => text.parse().map(Some),
        },
        Some(scheme) if is_http(scheme) => text.parse().map(Some),
        Some(_) => return Err("Start the address with http:// or https://.".to_owned()),
    }
    .map_err(|error: ValueError| error.to_string())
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
        &[facts(change.kind).default_newznab],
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
    /// What the app said, when `text` puts it in fusenet's words. Empty otherwise.
    pub raw: String,
    pub bad: bool,
}

/// One sentence under an app's name: what it last did, with the time in the middle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Say {
    /// `sync`, `test` or `disconnect`, for the script and the tests.
    pub kind: &'static str,
    pub bad: bool,
    /// The words before the time: "Synced", "Tried to sync".
    pub lead: String,
    pub at: Option<Stamp>,
    /// The words after it, with the full stop.
    pub text: String,
    /// A second time the sentence ends with: "Last good sync" and when.
    pub then: Option<(String, Stamp)>,
}

/// Where an app stands, as the chip and the sentences under it say.
#[derive(Debug)]
pub struct Standing {
    pub chip: &'static str,
    pub label: String,
    pub says: Vec<Say>,
    pub steps: Vec<Step>,
}

/// `text` as a sentence: it ends in a full stop, a question mark or an exclamation mark.
fn sentence(text: &str) -> String {
    let text = text.trim();
    if text.ends_with(['.', '?', '!']) {
        text.to_owned()
    } else {
        format!("{text}.")
    }
}

fn failed_lines(report: &Report) -> usize {
    report
        .lines
        .iter()
        .filter(|line| line.effect.is_failure())
        .count()
}

/// The sentence a run's report is, and whether it went wrong.
fn say_of(report: &Report, last_good: Option<Timestamp>, app_name: &str) -> Say {
    let at = Some(Stamp::of(report.at));
    let (kind, bad, lead, text, then) = match (report.task, &report.outcome) {
        (Task::Sync, Outcome::Failed(why)) => (
            "sync",
            true,
            "Tried to sync".to_owned(),
            format!(": {}", sentence(why)),
            last_good.map(|good| ("Last good sync".to_owned(), Stamp::of(good))),
        ),
        (Task::Sync, Outcome::Off) => (
            "sync",
            false,
            "Sync is off. fusenet leaves this app alone.".to_owned(),
            String::new(),
            None,
        ),
        (Task::Sync, Outcome::Done) if report.is_ok() => {
            ("sync", false, "Synced".to_owned(), ".".to_owned(), None)
        }
        (Task::Sync, Outcome::Done) => (
            "sync",
            true,
            "Synced".to_owned(),
            format!(
                ", but {} of {} entries could not be set.",
                failed_lines(report),
                report.lines.len()
            ),
            None,
        ),
        (Task::Test, Outcome::Failed(why)) => (
            "test",
            true,
            "Could not test".to_owned(),
            format!(": {}", sentence(why)),
            None,
        ),
        (Task::Test, Outcome::Done) if report.is_ok() => (
            "test",
            false,
            "Tested".to_owned(),
            if report.lines.is_empty() {
                format!(": fusenet has nothing in {app_name} to test.")
            } else {
                ": all passed.".to_owned()
            },
            None,
        ),
        (Task::Test, _) => (
            "test",
            true,
            "Tested".to_owned(),
            format!(
                ": {} of {} failed.",
                failed_lines(report),
                report.lines.len()
            ),
            None,
        ),
        (Task::Disconnect, Outcome::Failed(why)) => (
            "disconnect",
            true,
            "Could not disconnect".to_owned(),
            format!(
                ": {} Try again when {app_name} is up, or use Remove from fusenet only (what fusenet added to {app_name} stays there).",
                sentence(why)
            ),
            None,
        ),
        (Task::Disconnect, _) => (
            "disconnect",
            !report.is_ok(),
            "Could not disconnect".to_owned(),
            format!(
                ": some of what fusenet added is still in {app_name}. Try again, or use Remove from fusenet only (what fusenet added to {app_name} stays there)."
            ),
            None,
        ),
    };
    Say {
        kind,
        bad,
        lead,
        at,
        text,
        then,
    }
}

fn blank_standing(chip: &'static str, label: &str, say: Option<&str>) -> Standing {
    Standing {
        chip,
        label: label.to_owned(),
        says: say
            .map(|text| Say {
                kind: "sync",
                bad: false,
                lead: text.to_owned(),
                at: None,
                text: String::new(),
                then: None,
            })
            .into_iter()
            .collect(),
        steps: Vec::new(),
    }
}

/// What the app said when it refused, in fusenet's words when fusenet knows the refusal: Sonarr,
/// Radarr and Lidarr refuse a download client whose category (`TvCategory`, `MovieCategory`,
/// `MusicCategory`) fusenet does not have.
fn told(effect: &Effect, app: &App) -> (String, String) {
    let Effect::Failed(said) = effect else {
        return (effect.describe(), String::new());
    };
    let missing = said.split("; ").any(|part| {
        part.split_once(": ").is_some_and(|(field, message)| {
            field.ends_with("Category") && message == "Category does not exist"
        })
    });
    if missing {
        let text = format!(
            "{}'s download client asks for the category {}, which fusenet does not have. Add it in Categories.",
            facts(app.kind).app_name,
            app.category
        );
        (text, said.clone())
    } else {
        (effect.describe(), String::new())
    }
}

fn standing(app: Option<&App>, runs: Option<&Runs>) -> Standing {
    let Some(app) = app else {
        return blank_standing("off", "", None);
    };
    let app_name = facts(app.kind).app_name;
    let Some(runs) = runs else {
        return if app.sync == SyncMode::Off {
            blank_standing(
                "off",
                "Sync is off",
                Some("Sync is off. fusenet leaves this app alone."),
            )
        } else {
            blank_standing(
                "wait",
                "Not synced yet",
                Some(
                    "fusenet has not synced this app since it started. It does within a minute, or press Sync now.",
                ),
            )
        };
    };
    let disconnect_failed = runs.latest == Task::Disconnect
        && runs
            .disconnect
            .as_ref()
            .is_some_and(|report| !report.is_ok());
    let mut says = Vec::new();
    if let Some(sync) = &runs.sync {
        says.push(say_of(sync, runs.last_good_sync, app_name));
    }
    if let Some(test) = &runs.test {
        says.push(say_of(test, None, app_name));
    }
    if disconnect_failed && let Some(report) = &runs.disconnect {
        says.push(say_of(report, None, app_name));
    }
    let test_failed = runs.test.as_ref().is_some_and(|test| !test.is_ok());
    let (chip, label) = if disconnect_failed {
        ("bad", "Not disconnected")
    } else if app.sync == SyncMode::Off {
        ("off", "Sync is off")
    } else {
        match &runs.sync {
            None => ("wait", "Not synced yet"),
            Some(sync) => match &sync.outcome {
                Outcome::Failed(_) => ("bad", "Cannot sync"),
                Outcome::Off => ("off", "Sync is off"),
                Outcome::Done if !sync.is_ok() => ("bad", "Needs attention"),
                Outcome::Done if test_failed => ("bad", "Test failed"),
                Outcome::Done => ("on", "In step"),
            },
        }
    };
    let steps_of = |report: &Report, prefix: &str| -> Vec<Step> {
        report
            .lines
            .iter()
            .filter(|line| prefix.is_empty() || line.effect.is_failure())
            .map(|line| {
                let (text, raw) = told(&line.effect, app);
                Step {
                    subject: format!("{prefix}{}", line.subject),
                    text,
                    raw,
                    bad: line.effect.is_failure(),
                }
            })
            .collect()
    };
    let mut steps = Vec::new();
    if disconnect_failed && let Some(report) = &runs.disconnect {
        steps.extend(steps_of(report, ""));
    } else if let Some(sync) = &runs.sync {
        steps.extend(steps_of(sync, ""));
    }
    if let Some(test) = runs.test.as_ref().filter(|test| !test.is_ok()) {
        steps.extend(steps_of(test, "Test: "));
    }
    Standing {
        chip,
        label: label.to_owned(),
        says,
        steps,
    }
}

/// One app as the page prints it.
#[derive(Debug)]
pub struct Card {
    pub anchor: String,
    pub title: String,
    /// The kind of app, when the name does not already say it. Empty otherwise.
    pub kind_chip: String,
    pub address: String,
    pub is_new: bool,
    /// Whether the form is open: it is the one a submit came back to, or there is nothing else.
    pub open: bool,
    pub off: bool,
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
    /// The field that is wrong now, which a link to the row goes to. Empty for none.
    pub mend: String,
}

/// Where an app reaches fusenet, as far as the address this browser used says: that address
/// when it is a name or an address other machines can use, and nothing for a loopback one, which
/// an app in another container cannot reach.
fn fusenet_address(visited: &str) -> String {
    let host = visited
        .split_once("://")
        .map_or(visited, |(_, rest)| rest)
        .split('/')
        .next()
        .unwrap_or_default();
    let name = match host.strip_prefix('[') {
        Some(inside) => inside.split(']').next().unwrap_or_default(),
        None => host.split(':').next().unwrap_or_default(),
    };
    let loopback = name.eq_ignore_ascii_case("localhost")
        || name.starts_with("127.")
        || name == "::1"
        || name == "0.0.0.0"
        || name.is_empty();
    if loopback {
        String::new()
    } else {
        visited.to_owned()
    }
}

fn card(
    visit: &Visit,
    index: Option<usize>,
    app: Option<&App>,
    values: &Values,
    errors: &Errors,
    runs: Option<&Runs>,
) -> Card {
    let errors = &errors.in_words();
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
        values.api_key.as_deref().unwrap_or_default(),
    );
    if values.api_key.is_none() {
        let note = app.and_then(|app| {
            secret_note(
                app.api_key.as_ref(),
                visit.snap.app_keys.contains_key(&app.name),
            )
        });
        key = key.disabled(&note.unwrap_or_default());
    }
    let by_kind = |text: &dyn Fn(AppKind) -> String| -> Vec<(&'static str, String)> {
        AppKind::ALL
            .iter()
            .map(|kind| (kind.name(), text(*kind)))
            .collect()
    };
    let mut fields = Vec::new();
    if app.is_none() {
        fields.push(Field::select(&prefix, "kind", "App", &values.kind, &KINDS));
        fields.push(
            Field::text(&prefix, "name", "Name", &values.name).by_kind(by_kind(&|kind| {
                format!("Empty: {}.", facts_of(kind).app_name)
            })),
        );
    }
    fields.push(Field::text(
        &prefix,
        "url",
        "Address of the app",
        &values.url,
    ));
    fields.push(key);
    let mut fusenet = Field::text(
        &prefix,
        "fusenet_url",
        "Address of fusenet",
        &values.fusenet_url,
    );
    fusenet = if app.is_none() {
        fusenet.by_kind(by_kind(&|kind| {
            format!(
                "Use the name {} knows fusenet by, for example http://fusenet:7272.",
                facts_of(kind).app_name
            )
        }))
    } else {
        fusenet
    };
    fields.push(fusenet);
    let mut category = Field::text(&prefix, "category", "Category", &values.category);
    category = if app.is_none() {
        category.by_kind(by_kind(&|kind| {
            format!("Empty: {}.", facts_of(kind).default_category)
        }))
    } else {
        category.hint(&format!("Empty: {}.", facts.default_category))
    };
    fields.push(category);
    fields.push(Field::check(&prefix, "sync", "Keep in step", values.sync));
    let fields = fields.into_iter().map(|f| f.with_error(errors)).collect();
    let mut standing = standing(app, runs);
    let mut fails = runs.and_then(|runs| fails(runs, app_name));
    if let Some(why) = app.and_then(|app| missing_category(app, &visit.snap.settings.categories)) {
        fails = Some("category");
        standing.chip = "bad";
        "Needs attention".clone_into(&mut standing.label);
        standing.says.insert(
            0,
            Say {
                kind: "category",
                bad: true,
                lead: why,
                at: None,
                text: String::new(),
                then: None,
            },
        );
    }
    let title = match app {
        Some(app) => app.name.clone(),
        None => "Connect app".to_owned(),
    };
    Card {
        anchor,
        kind_chip: match app {
            Some(_) if !title.eq_ignore_ascii_case(app_name) => app_name.to_owned(),
            _ => String::new(),
        },
        address: app
            .map(|app| app.url.as_str().to_owned())
            .unwrap_or_default(),
        title,
        is_new: app.is_none(),
        open: false,
        off: app.is_some_and(|app| app.sync == SyncMode::Off),
        fields,
        errors: errors.general.clone(),
        changed: errors.changed,
        was: app.map(|app| app.name.clone()).unwrap_or_default(),
        save: at(if app.is_some() { "save" } else { "connect" }),
        sync: at("sync"),
        test: at("test"),
        disconnect: at("disconnect"),
        forget: at("forget"),
        can_forget: runs.is_some_and(|runs| {
            runs.latest == Task::Disconnect
                && runs
                    .disconnect
                    .as_ref()
                    .is_some_and(|report| !report.is_ok())
        }),
        mend: fails.map_or_else(String::new, |name| format!("{prefix}-{name}")),
        standing,
    }
}

/// The field a sync that got nowhere is about: the key when the app refused it, else the address.
fn fails(runs: &Runs, app: &'static str) -> Option<&'static str> {
    match &runs.sync.as_ref()?.outcome {
        Outcome::Failed(why) if *why == ArrError::BadKey { app }.to_string() => Some("api_key"),
        Outcome::Failed(_) => Some("url"),
        Outcome::Done | Outcome::Off => None,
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
            let mut card = card(
                visit,
                Some(index),
                Some(app),
                &values,
                errors,
                visit.app.apps().runs(&app.name).as_ref(),
            );
            card.open = on_this.is_some();
            card
        })
        .collect::<Vec<_>>();
    let mut new = match edited.as_ref().filter(|e| e.target.is_none()) {
        Some(e) => card(visit, None, None, &e.values, &e.errors, None),
        None => card(visit, None, None, &Values::blank(visit), &NO_ERRORS, None),
    };
    new.open = edited.as_ref().is_some_and(|e| e.target.is_none()) || cards.is_empty();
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
        Action::Forget(index) => forget(visit, chrome, index, fields, false).await,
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
        (KeyChange::Keep, Some(app)) => match visit
            .snap
            .kept(Stored::App(&app.name), &Address::of_url(&change.url))
            .secret()
        {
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
                ArrError::BadKey { .. } => "api_key",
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
    if let Some(app) = existing
        && matches!(change.key, KeyChange::Keep)
        && let Err(text) = visit
            .snap
            .kept(Stored::App(&app.name), &Address::of_url(&change.url))
            .saved("API key")
    {
        let mut errors = Errors::default();
        errors.field("api_key", text);
        return rejected(visit, chrome, index, values, errors).await;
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
            let done = if index.is_some() {
                Done::Saved
            } else {
                Done::Connected(name.clone())
            };
            done_at(visit, "/settings/apps", Some(&anchor), &done)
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

/// The page at the row of an app a button just asked: `ran` tells the script that no link named the
/// row, so its form stays shut.
fn ran(visit: &Visit, index: usize) -> Response<Body> {
    super::go(visit, &format!("/settings/apps?ran=1#app-{index}"))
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
    ran(visit, index)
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
        return ran(visit, index);
    }
    forget(visit, chrome, index, fields, true).await
}

/// Takes the app out of the settings, and what fusenet remembers of it.
async fn forget(
    visit: &Visit,
    chrome: &Chrome,
    index: usize,
    fields: &[(String, String)],
    disconnected: bool,
) -> Response<Body> {
    let was = field(fields, "was").to_owned();
    let name = was.clone();
    let outcome = if disconnected {
        Done::Disconnected(name.clone())
    } else {
        Done::Removed(name.clone())
    };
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
            done_at(visit, "/settings/apps", None, &outcome)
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
    use crate::apps::Line;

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

    fn report(task: Task, at: i64, outcome: Outcome) -> Report {
        Report {
            task,
            at: Timestamp::from_secs(at),
            outcome,
            lines: Vec::new(),
        }
    }

    fn app() -> App {
        let doc = document(
            "[[app]]\nname = \"tv\"\nkind = \"sonarr\"\nurl = \"http://s:1\"\napi_key = \"k\"\nfusenet_url = \"http://f:1\"\ncategory = \"tv\"\n",
        );
        apps_of(&doc).remove(0)
    }

    #[test]
    fn a_test_refused_for_a_missing_category_says_so_in_fusenets_words_and_keeps_the_apps_below() {
        let mut runs = Runs::first(report(Task::Sync, 100, Outcome::Done));
        let mut test = report(Task::Test, 150, Outcome::Done);
        test.lines.push(Line {
            subject: "Download client fusenet".into(),
            effect: Effect::Failed("TvCategory: Category does not exist".into()),
        });
        runs.record(test);
        let stood = standing(Some(&app()), Some(&runs));
        let step = stood.steps.iter().find(|step| step.bad).unwrap();
        assert_eq!(
            step.text,
            "Sonarr's download client asks for the category tv, which fusenet does not have. Add it in Categories."
        );
        assert_eq!(step.raw, "TvCategory: Category does not exist");
    }

    #[test]
    fn a_failed_sync_says_it_tried_and_names_the_last_good_one() {
        let mut runs = Runs::first(report(Task::Sync, 100, Outcome::Done));
        runs.record(report(
            Task::Sync,
            200,
            Outcome::Failed("Nothing answers at 127.0.0.1:9. Is Sonarr running?".into()),
        ));
        let standing = standing(Some(&app()), Some(&runs));
        assert_eq!(
            (standing.chip, standing.label.as_str()),
            ("bad", "Cannot sync")
        );
        let say = &standing.says[0];
        assert_eq!(say.lead, "Tried to sync");
        assert_eq!(
            say.text,
            ": Nothing answers at 127.0.0.1:9. Is Sonarr running?"
        );
        assert_eq!(say.then.as_ref().unwrap().0, "Last good sync");
        assert_eq!(say.then.as_ref().unwrap().1.secs, 100);
    }

    #[test]
    fn a_test_does_not_hide_the_sync_and_a_failed_disconnect_says_what_to_do() {
        let mut runs = Runs::first(report(Task::Sync, 100, Outcome::Done));
        runs.record(report(Task::Test, 150, Outcome::Done));
        let stood = standing(Some(&app()), Some(&runs));
        assert_eq!(stood.chip, "on");
        let kinds: Vec<_> = stood
            .says
            .iter()
            .map(|say| (say.kind, say.lead.as_str()))
            .collect();
        assert_eq!(kinds, [("sync", "Synced"), ("test", "Tested")]);

        runs.record(report(
            Task::Disconnect,
            300,
            Outcome::Failed("Sonarr does not answer".into()),
        ));
        let stood = standing(Some(&app()), Some(&runs));
        assert_eq!(stood.label, "Not disconnected");
        let say = stood.says.last().unwrap();
        assert_eq!(say.lead, "Could not disconnect");
        assert!(say.text.contains("Sonarr does not answer."), "{}", say.text);
        assert!(
            say.text.contains("Remove from fusenet only"),
            "{}",
            say.text
        );
        assert_eq!(runs.trouble().as_deref(), Some("Sonarr does not answer"));
        runs.record(report(Task::Sync, 400, Outcome::Done));
        assert_eq!(
            runs.trouble(),
            None,
            "a good sync after it ends the trouble"
        );
    }

    #[test]
    fn fusenet_is_offered_as_the_address_of_the_visit_only_when_an_app_could_use_it() {
        assert_eq!(fusenet_address("http://127.0.0.1:7272"), "");
        assert_eq!(fusenet_address("http://localhost:7272"), "");
        assert_eq!(fusenet_address("http://[::1]:7272"), "");
        assert_eq!(fusenet_address("http://0.0.0.0:7272"), "");
        assert_eq!(
            fusenet_address("http://nas.lan:7272"),
            "http://nas.lan:7272"
        );
        assert_eq!(
            fusenet_address("https://192.168.1.5:7272"),
            "https://192.168.1.5:7272"
        );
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
