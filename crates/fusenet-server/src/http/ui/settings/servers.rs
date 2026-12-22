//! Settings, News servers: add, edit, enable, delete and test, each through the config writer.
//!
//! ```text
//!   GET  /settings/servers                ──► a row for each [[server]] with its form behind Edit,
//!                                            and the form to add behind one button
//!   POST /settings/servers/{n|new}/save   ──► Values ──► parse ──► Change ──► apply ──► the file
//!   POST /settings/servers/{n}/delete      ──► the table n leaves the file
//!   POST /settings/servers/{n}/enable      ──► `enabled` only
//!   POST /settings/servers/{n|new}/test    ──► fusenet::check_server with what the form holds
//! ```
//!
//! A server is told apart by its place in the file and the name it had when the page was made
//! (`was`): a page that is out of date is refused, not applied to another server.

use axum::body::Body;
use axum::http::{Response, StatusCode};
use fusenet_config::toml_edit::{DocumentMut, Table, Value};
use fusenet_config::{MASK, SecretSource, Server, WriteError};

use super::form::{Errors, Fact, Field, NO_ERRORS, Rejected, Saved, Stamp, secret_note, settle};
use super::{Done, Frame, Who, done_at, plain, saved_at};
use crate::config_edit::{put, tables};
use crate::domain::Timestamp;
use crate::domain::stats::{Calendar, ServerDays, server_stats};
use crate::http::ctx::field;
use crate::http::pages::render;
use crate::http::reply;
use crate::http::ui::notice::{Kind, with_notice};
use crate::http::ui::{Chrome, Visit, fmt};
use crate::masked::{Address, Kept, Stored};
use crate::server_status::{self, Checked, Probe, Problem, Target as Asked};
use crate::settings::Snapshot;
use askama::Template;

/// The form's keys of the file, and the field each is.
const KEYS: [(&str, &str); 8] = [
    ("name", "name"),
    ("host", "host"),
    ("port", "port"),
    ("tls", "tls"),
    ("username", "username"),
    ("password", "password"),
    ("connections", "connections"),
    ("priority", "priority"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Index(usize),
    New,
}

impl Target {
    /// What the ids of the fields of its form start with.
    fn prefix(self) -> String {
        match self {
            Self::Index(i) => format!("s{i}"),
            Self::New => "snew".to_owned(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Save(Target),
    Test(Target),
    Delete(usize),
    Enable(usize, bool),
}

/// The action a path under `/settings/servers/` names.
pub fn parse(rest: &[&str]) -> Option<Action> {
    let index = |text: &str| {
        (!text.is_empty() && text.len() <= 4 && text.bytes().all(|b| b.is_ascii_digit()))
            .then(|| text.parse::<usize>().ok())
            .flatten()
    };
    match rest {
        ["new", "save"] => Some(Action::Save(Target::New)),
        ["new", "test"] => Some(Action::Test(Target::New)),
        [n, "save"] => Some(Action::Save(Target::Index(index(n)?))),
        [n, "test"] => Some(Action::Test(Target::Index(index(n)?))),
        [n, "delete"] => Some(Action::Delete(index(n)?)),
        [n, "enable"] => Some(Action::Enable(index(n)?, true)),
        [n, "disable"] => Some(Action::Enable(index(n)?, false)),
        _ => None,
    }
}

/// What the form holds, as text: the page's values, or what a submit sent.
#[derive(Debug, Clone)]
pub struct Values {
    name: String,
    host: String,
    port: String,
    tls: bool,
    username: String,
    /// `None`: the form had no password field, which is a server whose password is not the
    /// form's to change.
    password: Option<String>,
    connections: String,
    priority: String,
}

impl Values {
    fn blank() -> Self {
        Self {
            name: String::new(),
            host: String::new(),
            port: String::new(),
            tls: true,
            username: String::new(),
            password: Some(String::new()),
            connections: "10".into(),
            priority: "0".into(),
        }
    }

    fn of(server: &Server, explicit_name: bool) -> Self {
        let default_port = if server.tls { 563 } else { 119 };
        Self {
            name: if explicit_name {
                server.name.clone()
            } else {
                String::new()
            },
            host: server.host.clone(),
            port: if server.port == default_port {
                String::new()
            } else {
                server.port.to_string()
            },
            tls: server.tls,
            username: server.username.clone().unwrap_or_default(),
            password: match &server.password {
                Some(SecretSource::Inline(_)) => Some(MASK.to_owned()),
                Some(_) => None,
                None => Some(String::new()),
            },
            connections: server.connections.to_string(),
            priority: server.priority.to_string(),
        }
    }

    fn from_form(fields: &[(String, String)]) -> Self {
        let has = |name: &str| fields.iter().any(|(key, _)| key == name);
        Self {
            name: field(fields, "name").trim().to_owned(),
            host: field(fields, "host").trim().to_owned(),
            port: field(fields, "port").trim().to_owned(),
            tls: has("tls"),
            username: field(fields, "username").trim().to_owned(),
            password: has("password").then(|| field(fields, "password").to_owned()),
            connections: field(fields, "connections").trim().to_owned(),
            priority: field(fields, "priority").trim().to_owned(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PasswordChange {
    Keep,
    Clear,
    Set(String),
}

/// A server the form describes, checked as far as the form can check it. The file's own checks
/// come when it is written.
#[derive(Debug, Clone)]
struct Change {
    name: Option<String>,
    host: String,
    port: Option<u16>,
    tls: bool,
    username: Option<String>,
    password: PasswordChange,
    connections: Option<u16>,
    priority: Option<u8>,
}

fn number<T: std::str::FromStr + PartialOrd + From<u8>>(text: &str) -> Result<Option<T>, ()> {
    if text.is_empty() {
        return Ok(None);
    }
    if !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(());
    }
    text.parse::<T>().map(Some).map_err(|_| ())
}

/// `values` as a change, or what is wrong with them. `had_password` says whether the server has
/// a password now, which a form that leaves the mask in the field keeps.
fn check(values: &Values, had_password: bool) -> Result<Change, Errors> {
    let mut errors = Errors::default();
    if values.host.is_empty() {
        errors.field("host", "Give the host name of the news server.");
    }
    let port = match number::<u16>(&values.port) {
        Ok(Some(0)) | Err(()) => {
            errors.field("port", "The port is a number from 1 to 65535.");
            None
        }
        Ok(port) => port,
    };
    let connections = match number::<u16>(&values.connections) {
        Ok(Some(0)) | Err(()) => {
            errors.field("connections", "Connections is a whole number, 1 or more.");
            None
        }
        Ok(connections) => connections,
    };
    let priority = match number::<u8>(&values.priority) {
        Err(()) => {
            errors.field("priority", "Priority is a whole number from 0 to 255.");
            None
        }
        Ok(priority) => priority,
    };
    let username = (!values.username.is_empty()).then(|| values.username.clone());
    let password = match values.password.as_deref() {
        None | Some(MASK) => PasswordChange::Keep,
        Some("") => PasswordChange::Clear,
        Some(text) => PasswordChange::Set(text.to_owned()),
    };
    let has_password = match &password {
        PasswordChange::Keep => had_password,
        PasswordChange::Clear => false,
        PasswordChange::Set(_) => true,
    };
    if username.is_some() && !has_password {
        errors.field(
            "password",
            "Give the password that goes with the user name, or clear the user name.",
        );
    } else if username.is_none() && has_password {
        errors.field(
            "username",
            "Give the user name that goes with the password, or clear the password.",
        );
    }
    let control = |text: &str| text.chars().any(char::is_control);
    if username.as_deref().is_some_and(control) {
        errors.field("username", "The user name cannot hold a control character.");
    }
    if matches!(&password, PasswordChange::Set(text) if control(text)) {
        errors.field("password", "The password cannot hold a control character.");
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    Ok(Change {
        name: (!values.name.is_empty()).then(|| values.name.clone()),
        host: values.host.clone(),
        port,
        tls: values.tls,
        username,
        password,
        connections,
        priority,
    })
}

/// Gives `key` the value, or takes the key out when there is none.
fn set(table: &mut Table, key: &str, new: Option<Value>) {
    match new {
        Some(new) => put(table, key, new),
        None => {
            table.remove(key);
        }
    }
}

/// Writes `change` into the `[[server]]` table at `index`, or into a new one at the end.
/// Keys the form does not know (`ca_file`, `pipeline_depth`) stay as they are, and so do
/// comments. A boolean that is its default is written only where the file already has the key.
fn apply(document: &mut DocumentMut, index: Option<usize>, change: &Change) {
    let Some(servers) = tables(document, "server", true) else {
        return;
    };
    let at = match index {
        Some(at) => at,
        None => {
            servers.push(Table::new());
            servers.len().saturating_sub(1)
        }
    };
    let Some(table) = servers.get_mut(at) else {
        return;
    };
    set(table, "name", change.name.clone().map(Value::from));
    put(table, "host", Value::from(change.host.clone()));
    set(
        table,
        "port",
        change.port.map(|port| Value::from(i64::from(port))),
    );
    if !change.tls || table.contains_key("tls") {
        put(table, "tls", Value::from(change.tls));
    }
    set(table, "username", change.username.clone().map(Value::from));
    match &change.password {
        PasswordChange::Keep => {}
        PasswordChange::Clear => {
            table.remove("password");
        }
        PasswordChange::Set(password) => put(table, "password", Value::from(password.clone())),
    }
    set(
        table,
        "connections",
        change.connections.map(|n| Value::from(i64::from(n))),
    );
    set(
        table,
        "priority",
        change.priority.map(|n| Value::from(i64::from(n))),
    );
}

fn remove(document: &mut DocumentMut, index: usize) {
    if let Some(servers) = tables(document, "server", false)
        && index < servers.len()
    {
        servers.remove(index);
    }
}

fn set_enabled(document: &mut DocumentMut, index: usize, enabled: bool) {
    if let Some(table) =
        tables(document, "server", false).and_then(|servers| servers.get_mut(index))
    {
        if enabled && !table.contains_key("enabled") {
            return;
        }
        put(table, "enabled", Value::from(enabled));
    }
}

/// What the file says of the server `was` names at `index`, or why the page is out of date.
fn current<'a>(servers: &'a [Server], index: usize, was: &str) -> Result<&'a Server, Rejected> {
    servers
        .get(index)
        .filter(|server| server.name == was)
        .ok_or(Rejected::Stale)
}

/// The refusal of a password change for a server whose password is not in the file.
fn refuse_source(source: Option<&SecretSource>, change: &PasswordChange) -> Result<(), Rejected> {
    if *change == PasswordChange::Keep {
        return Ok(());
    }
    let error = match source {
        Some(SecretSource::Env(variable)) => WriteError::FromEnv {
            key: "password",
            variable: variable.clone(),
        },
        Some(SecretSource::File(path)) => WriteError::FromFile {
            key: "password",
            path: path.clone(),
        },
        _ => return Ok(()),
    };
    Err(Rejected::Message(error.to_string()))
}

/// One server as the page prints it.
#[derive(Debug)]
pub struct Card {
    pub anchor: String,
    pub title: String,
    pub is_new: bool,
    pub enabled: bool,
    pub fields: Vec<Field>,
    pub errors: Vec<String>,
    pub tested: Option<Probe>,
    pub was: String,
    pub save: String,
    pub test: String,
    pub delete: String,
    pub toggle: String,
    pub result: String,
    pub changed: bool,
    /// Whether the form is open: it is the one a submit came back to, or there is nothing else.
    pub open: bool,
    /// `news.example.com:563`, as the row names the server. Empty for a server not made yet.
    pub address: String,
    /// What the row says without the form: connections, priority and the bytes sent.
    pub facts: Vec<Fact>,
    /// What the last probe or the engine found of the server, for an enabled one that has been
    /// looked at.
    pub health: Option<Health>,
    /// The field that is wrong now, which a link to the row goes to. Empty for none.
    pub mend: String,
}

/// How a server last answered, as its row says it: "Working, checked 2 minutes ago", or "Cannot
/// log in, 2 minutes ago: Wrong user name or password."
#[derive(Debug)]
pub struct Health {
    /// `on` for a server that works and `bad` for one that does not.
    pub look: &'static str,
    /// The words before the time: "Working, checked" or "Cannot log in,".
    pub lead: &'static str,
    /// What went wrong, after the time. Empty for a server that works.
    pub problem: String,
    pub at: Stamp,
}

impl Health {
    fn of(checked: &Checked) -> Self {
        let (look, lead, problem) = match &checked.probe {
            Probe::Ok { .. } => ("on", "Working, checked", String::new()),
            Probe::Failed(problem) if problem.login => {
                ("bad", "Cannot log in,", problem.text.clone())
            }
            Probe::Failed(problem) => ("bad", "Cannot connect,", problem.text.clone()),
        };
        Self {
            look,
            lead,
            problem,
            at: Stamp::of(checked.at),
        }
    }
}

fn card(
    base: &str,
    target: Target,
    was: &str,
    enabled: bool,
    values: &Values,
    errors: &Errors,
    password_note: Option<String>,
) -> Card {
    let prefix = target.prefix();
    let (anchor, path) = match target {
        Target::Index(i) => (format!("server-{i}"), i.to_string()),
        Target::New => ("server-new".to_owned(), "new".to_owned()),
    };
    let at = |action: &str| format!("{base}/settings/servers/{path}/{action}");
    let mut password = Field::secret(
        &prefix,
        "password",
        "Password",
        values.password.as_deref().unwrap_or_default(),
    );
    if values.password.is_none() {
        password = password.disabled(&password_note.unwrap_or_default());
    }
    let fields = vec![
        Field::text(&prefix, "host", "Host", &values.host),
        Field::number(&prefix, "port", "Port", &values.port)
            .hint("Empty: 563 with TLS, 119 without."),
        Field::check(&prefix, "tls", "Use TLS", values.tls),
        Field::text(&prefix, "username", "User name", &values.username),
        password,
        Field::number(&prefix, "connections", "Connections", &values.connections),
        Field::number(&prefix, "priority", "Priority", &values.priority).hint("0 is asked first."),
        Field::text(&prefix, "name", "Name", &values.name),
    ]
    .into_iter()
    .map(|f| f.with_error(errors))
    .collect();
    Card {
        anchor,
        title: match target {
            Target::New => "Add server".to_owned(),
            Target::Index(_) => was.to_owned(),
        },
        is_new: target == Target::New,
        enabled,
        fields,
        errors: errors.general.clone(),
        tested: None,
        was: was.to_owned(),
        save: at("save"),
        test: at("test"),
        delete: at("delete"),
        toggle: at(if enabled { "disable" } else { "enable" }),
        result: format!("test-{prefix}"),
        changed: errors.changed,
        open: false,
        address: String::new(),
        facts: Vec::new(),
        health: None,
        mend: String::new(),
    }
}

/// The field of `server` that `problem` is about: the login it refuses, the connections it has too
/// many of, or the host that does not answer.
fn fails(problem: &Problem, server: &Server) -> &'static str {
    match (problem.login, problem.lockout) {
        (false, _) => "host",
        (true, _) if server.username.is_none() => "username",
        (true, true) => "password",
        (true, false) => "connections",
    }
}

/// `host:port` and whether the connection is encrypted.
fn address(server: &Server) -> String {
    let tls = if server.tls { "TLS" } else { "no TLS" };
    format!("{}:{}, {tls}", server.host, server.port)
}

fn facts(server: &Server, days: &ServerDays) -> Vec<Fact> {
    let sums = days.sums;
    vec![
        Fact::text("Connections", server.connections.to_string()),
        Fact::text("Priority", server.priority.to_string()),
        Fact::text("Today", fmt::bytes(sums.day)),
        Fact::counted("This week", fmt::bytes(sums.week)),
        Fact::counted("In total", fmt::bytes(sums.total)),
    ]
}

/// The row and form of the server at `index`, with what a submit sent in the form's place when
/// one did. The row always says what is saved.
fn existing(
    base: &str,
    index: usize,
    server: &Server,
    days: &ServerDays,
    health: Option<&Checked>,
    edited: Option<(&Values, &Errors)>,
    password_found: bool,
) -> Card {
    // `name` is the host when the file gives none, which the form shows as an empty field.
    let explicit = server.name != server.host;
    let own = Values::of(server, explicit);
    let (values, errors) = edited.unwrap_or((&own, &NO_ERRORS));
    let mut values = values.clone();
    if own.password.is_none() {
        values.password = None;
    }
    let mut card = card(
        base,
        Target::Index(index),
        &server.name,
        server.enabled,
        &values,
        errors,
        secret_note(server.password.as_ref(), password_found),
    );
    card.address = address(server);
    card.facts = facts(server, days);
    let health = health.filter(|_| server.enabled);
    if let Some(Probe::Failed(problem)) = health.map(|checked| &checked.probe) {
        card.mend = format!("s{index}-{}", fails(problem, server));
    }
    card.health = health.map(Health::of);
    card
}

/// A submit that did not go through, or a test that was run: the page again with it in place.
pub struct Edited {
    target: Target,
    values: Values,
    errors: Errors,
    tested: Option<Probe>,
}

#[derive(Template)]
#[template(path = "settings_servers.html")]
struct Page<'a> {
    chrome: &'a Chrome,
    frame: &'a Frame,
    cards: Vec<Card>,
    new: Card,
    engine: bool,
}

#[derive(Template)]
#[template(path = "server_test.html")]
struct Tested<'a> {
    probe: &'a Probe,
}

/// What a Test says on one field of the form, which the page's script puts under it.
#[derive(Template)]
#[template(path = "field_note.html")]
struct FieldNote<'a> {
    field: &'a str,
    message: &'a str,
}

/// One server's row, which a button htmx sent swaps for the one it changed.
#[derive(Template)]
#[template(path = "settings_server_row.html")]
struct Row<'a> {
    card: &'a Card,
    csrf: &'a str,
}

/// The rows of the servers `snap` has, each with what a submit sent in its form's place when one
/// did.
async fn cards(visit: &Visit, snap: &Snapshot, edited: Option<&Edited>) -> Vec<Card> {
    let configured: Vec<String> = snap
        .settings
        .servers
        .iter()
        .map(|server| server.name.clone())
        .collect();
    let days = visit.app.store().server_days().await.unwrap_or_default();
    let stats = server_stats(&days, &configured, &Calendar::of(Timestamp::now()));
    let nothing = ServerDays::default();
    snap.settings
        .servers
        .iter()
        .enumerate()
        .map(|(index, server)| {
            let on_this = edited.filter(|e| e.target == Target::Index(index));
            let mut card = existing(
                &visit.base,
                index,
                server,
                stats.servers.get(&server.name).unwrap_or(&nothing),
                visit.app.server_status().get(&server.name).as_ref(),
                on_this.map(|e| (&e.values, &e.errors)),
                snap.server_passwords
                    .get(index)
                    .is_some_and(Option::is_some),
            );
            card.open = on_this.is_some();
            if let Some(tested) = on_this.and_then(|e| e.tested.clone()) {
                card.tested = Some(tested);
            }
            card
        })
        .collect()
}

/// The row of the server at `index` as the settings are now, with `tested` in it: the answer to
/// a row's Test or Turn off that htmx sent.
async fn row(
    visit: &Visit,
    chrome: &Chrome,
    index: usize,
    tested: Option<Probe>,
) -> Response<Body> {
    let snap = visit.app.live().snapshot();
    let Some(mut card) = cards(visit, &snap, None).await.into_iter().nth(index) else {
        return plain(
            StatusCode::CONFLICT,
            "The servers changed since this page was made. Reload the page and try again.".into(),
        );
    };
    card.tested = tested;
    reply::html(
        StatusCode::OK,
        render(&Row {
            card: &card,
            csrf: &chrome.csrf,
        }),
    )
}

async fn view(
    visit: &Visit,
    chrome: &Chrome,
    status: StatusCode,
    edited: Option<Edited>,
) -> Response<Body> {
    let frame = Frame::of(visit, "servers").await;
    let cards = cards(visit, &visit.snap, edited.as_ref()).await;
    let mut new = match edited.as_ref().filter(|e| e.target == Target::New) {
        Some(e) => {
            let mut card = card(
                &visit.base,
                Target::New,
                "",
                true,
                &e.values,
                &e.errors,
                None,
            );
            if let Some(tested) = e.tested.clone() {
                card.tested = Some(tested);
            }
            card
        }
        None => card(
            &visit.base,
            Target::New,
            "",
            true,
            &Values::blank(),
            &NO_ERRORS,
            None,
        ),
    };
    new.open = edited.as_ref().is_some_and(|e| e.target == Target::New) || cards.is_empty();
    reply::html(
        status,
        render(&Page {
            chrome,
            frame: &frame,
            cards,
            new,
            engine: visit.app.live().engine().get().is_some(),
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
        Action::Save(target) => save(visit, chrome, target, fields).await,
        Action::Test(target) => test(visit, chrome, target, fields).await,
        Action::Delete(index) => delete(visit, chrome, index, fields).await,
        Action::Enable(index, on) => enable(visit, chrome, index, on, fields).await,
    }
}

fn had_password(visit: &Visit, target: Target) -> bool {
    match target {
        Target::Index(i) => visit
            .snap
            .settings
            .servers
            .get(i)
            .is_some_and(|server| server.password.is_some()),
        Target::New => false,
    }
}

async fn save(
    visit: &Visit,
    chrome: &Chrome,
    target: Target,
    fields: &[(String, String)],
) -> Response<Body> {
    let values = Values::from_form(fields);
    let was = field(fields, "was").to_owned();
    let change = match check(&values, had_password(visit, target)).and_then(|change| {
        kept_here(visit, target, &was, &change)?;
        Ok(change)
    }) {
        Ok(change) => change,
        Err(errors) => {
            return view(
                visit,
                chrome,
                StatusCode::UNPROCESSABLE_ENTITY,
                Some(Edited {
                    target,
                    values,
                    errors,
                    tested: None,
                }),
            )
            .await;
        }
    };
    let index = match target {
        Target::Index(i) => Some(i),
        Target::New => None,
    };
    let scope = format!(
        "[[server]] number {}",
        index.unwrap_or(visit.snap.settings.servers.len()) + 1
    );
    let answer = visit
        .app
        .writer()
        .run(move |file| {
            if let Some(i) = index {
                let server = match current(&file.settings().servers, i, &was) {
                    Ok(server) => server,
                    Err(rejected) => return Ok(Err(rejected)),
                };
                if let Err(rejected) = refuse_source(server.password.as_ref(), &change.password) {
                    return Ok(Err(rejected));
                }
            }
            file.edit(|document| apply(document, index, &change))
                .map(|()| Ok(()))
        })
        .await;
    let anchor = format!(
        "server-{}",
        index.unwrap_or(visit.snap.settings.servers.len())
    );
    finish(visit, chrome, target, values, answer, &scope, &anchor).await
}

async fn finish(
    visit: &Visit,
    chrome: &Chrome,
    target: Target,
    values: Values,
    answer: Result<Result<(), Rejected>, crate::config_writer::ConfigWriterError>,
    scope: &str,
    anchor: &str,
) -> Response<Body> {
    match settle(answer, scope, &KEYS) {
        Saved::Done => saved_at(visit, "/settings/servers", anchor),
        Saved::Stale => stale(visit, chrome).await,
        Saved::Failed(errors) => {
            view(
                visit,
                chrome,
                StatusCode::UNPROCESSABLE_ENTITY,
                Some(Edited {
                    target,
                    values,
                    errors,
                    tested: None,
                }),
            )
            .await
        }
    }
}

/// The page was made from a file that has changed since: nothing was written, and the page is
/// made again.
async fn stale(visit: &Visit, chrome: &Chrome) -> Response<Body> {
    if visit.htmx {
        return plain(
            StatusCode::CONFLICT,
            "The servers changed since this page was made. Reload the page and try again.".into(),
        );
    }
    view(visit, chrome, StatusCode::CONFLICT, None).await
}

async fn delete(
    visit: &Visit,
    chrome: &Chrome,
    index: usize,
    fields: &[(String, String)],
) -> Response<Body> {
    let was = field(fields, "was").to_owned();
    let deleted = was.clone();
    let answer = visit
        .app
        .writer()
        .run(move |file| {
            if let Err(rejected) = current(&file.settings().servers, index, &was) {
                return Ok(Err(rejected));
            }
            file.edit(|document| remove(document, index))
                .map(|()| Ok(()))
        })
        .await;
    match settle(answer, "", &KEYS) {
        Saved::Done => done_at(visit, "/settings/servers", None, &Done::Deleted(deleted)),
        Saved::Stale => stale(visit, chrome).await,
        Saved::Failed(errors) => button_failed(visit, chrome, index, errors).await,
    }
}

/// A button that failed: the reason as plain text for the page's script to show when htmx sent
/// it, else the page again with the reason on the server's form.
async fn button_failed(
    visit: &Visit,
    chrome: &Chrome,
    index: usize,
    errors: Errors,
) -> Response<Body> {
    if visit.htmx {
        return plain(
            StatusCode::UNPROCESSABLE_ENTITY,
            errors.all_messages().join(" "),
        );
    }
    let Some(server) = visit.snap.settings.servers.get(index) else {
        return stale(visit, chrome).await;
    };
    let values = Values::of(server, server.name != server.host);
    view(
        visit,
        chrome,
        StatusCode::UNPROCESSABLE_ENTITY,
        Some(Edited {
            target: Target::Index(index),
            values,
            errors,
            tested: None,
        }),
    )
    .await
}

async fn enable(
    visit: &Visit,
    chrome: &Chrome,
    index: usize,
    on: bool,
    fields: &[(String, String)],
) -> Response<Body> {
    let was = field(fields, "was").to_owned();
    let named = was.clone();
    let answer = visit
        .app
        .writer()
        .run(move |file| {
            if let Err(rejected) = current(&file.settings().servers, index, &was) {
                return Ok(Err(rejected));
            }
            file.edit(|document| set_enabled(document, index, on))
                .map(|()| Ok(()))
        })
        .await;
    match settle(answer, &format!("[[server]] number {}", index + 1), &KEYS) {
        Saved::Done if visit.htmx => {
            let done = if on {
                Done::TurnedOn(named)
            } else {
                Done::TurnedOff(named)
            };
            with_notice(
                row(visit, chrome, index, None).await,
                Kind::Ok,
                &done.sentence(),
            )
        }
        Saved::Done => done_at(
            visit,
            "/settings/servers",
            Some(&format!("server-{index}")),
            &if on {
                Done::TurnedOn(named)
            } else {
                Done::TurnedOff(named)
            },
        ),
        Saved::Stale => stale(visit, chrome).await,
        Saved::Failed(errors) => button_failed(visit, chrome, index, errors).await,
    }
}

/// Connects to the server the form describes and logs in, as a job's connections do, and says
/// what happened. A password the form leaves as the mask is the stored one, at the address it was
/// stored for; at another nothing is connected to, and the page asks for the password as a save
/// does. A row's Test (`where=row`) tests the server as it is saved, whatever its form holds.
async fn test(
    visit: &Visit,
    chrome: &Chrome,
    target: Target,
    fields: &[(String, String)],
) -> Response<Body> {
    let values = Values::from_form(fields);
    let saved = match target {
        Target::Index(index) if field(fields, "where") == "row" => {
            visit.snap.settings.servers.get(index)
        }
        _ => None,
    };
    let probed = saved.map_or_else(
        || values.clone(),
        |server| Values::of(server, server.name != server.host),
    );
    let ready = check(&probed, had_password(visit, target))
        .map_err(|errors| format!("Fix the form first. {}", errors.all_messages().join(" ")))
        .and_then(|change| {
            let kept = match target {
                Target::Index(i) => visit.snap.kept(Stored::Server(i), &sent_to(&change)),
                Target::New => Kept::Here(None),
            };
            if change.password == PasswordChange::Keep {
                kept.saved("password")?;
            }
            let stored = kept.secret().map(|secret| secret.expose().to_owned());
            Ok((change, stored))
        });
    let mut errors = Errors::default();
    let found = match ready {
        Err(text) => Probe::Failed(Problem {
            text,
            next: String::new(),
            detail: String::new(),
            login: false,
            lockout: false,
        }),
        Ok((change, stored)) => {
            let (asked, found) = probe(&change, stored).await;
            if let Target::Index(index) = target {
                visit
                    .app
                    .server_status()
                    .tested(&visit.snap, index, &asked, &found);
            }
            if let Some(needed) = found.login_needed(asked.login.as_ref()) {
                errors.field("username", needed);
            }
            found
        }
    };
    if visit.htmx {
        if let Target::Index(index) = target
            && field(fields, "where") == "row"
        {
            return row(visit, chrome, index, Some(found)).await;
        }
        let piece = match errors.of("username") {
            Some(message) => render(&FieldNote {
                field: &format!("{}-username", target.prefix()),
                message,
            }),
            None => render(&Tested { probe: &found }),
        };
        return reply::html(StatusCode::OK, piece);
    }
    // A typed password goes back only in an answer that refuses the form, which a test is not.
    let values = Values {
        password: values.password.map(|typed| match typed.as_str() {
            MASK => typed,
            _ => String::new(),
        }),
        ..values
    };
    view(
        visit,
        chrome,
        StatusCode::OK,
        Some(Edited {
            target,
            values,
            tested: errors.is_empty().then_some(found),
            errors,
        }),
    )
    .await
}

fn port(change: &Change) -> u16 {
    change.port.unwrap_or(if change.tls { 563 } else { 119 })
}

fn sent_to(change: &Change) -> Address {
    Address::new(change.tls, &change.host, port(change))
}

/// Refuses a save that keeps the stored password for an address it was not stored for. A page
/// made for another server is left to the writer, which says it is out of date.
fn kept_here(visit: &Visit, target: Target, was: &str, change: &Change) -> Result<(), Errors> {
    let Target::Index(i) = target else {
        return Ok(());
    };
    if change.password != PasswordChange::Keep
        || current(&visit.snap.settings.servers, i, was).is_err()
    {
        return Ok(());
    }
    visit
        .snap
        .kept(Stored::Server(i), &sent_to(change))
        .saved("password")
        .map_err(|text| {
            let mut errors = Errors::default();
            errors.field("password", text);
            errors
        })
}

async fn probe(change: &Change, stored: Option<String>) -> (Asked, Probe) {
    let port = port(change);
    let password = match &change.password {
        PasswordChange::Keep => stored,
        PasswordChange::Clear => None,
        PasswordChange::Set(password) => Some(password.clone()),
    };
    let target = Asked {
        host: change.host.clone(),
        port,
        tls: change.tls,
        login: change.username.clone().zip(password),
    };
    let found = server_status::probe(&target).await;
    (target, found)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn document(text: &str) -> DocumentMut {
        text.parse().unwrap()
    }

    fn change() -> Change {
        Change {
            name: None,
            host: "news.example".into(),
            port: None,
            tls: true,
            username: None,
            password: PasswordChange::Keep,
            connections: Some(8),
            priority: Some(0),
        }
    }

    fn form(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    #[test]
    fn each_button_of_the_page_names_one_action() {
        assert_eq!(parse(&["new", "save"]), Some(Action::Save(Target::New)));
        assert_eq!(parse(&["new", "test"]), Some(Action::Test(Target::New)));
        assert_eq!(parse(&["2", "save"]), Some(Action::Save(Target::Index(2))));
        assert_eq!(parse(&["0", "test"]), Some(Action::Test(Target::Index(0))));
        assert_eq!(parse(&["3", "delete"]), Some(Action::Delete(3)));
        assert_eq!(parse(&["1", "enable"]), Some(Action::Enable(1, true)));
        assert_eq!(parse(&["1", "disable"]), Some(Action::Enable(1, false)));
    }

    #[test]
    fn a_path_that_is_no_server_action_names_none() {
        for rest in [
            &[][..],
            &["new"],
            &["new", "delete"],
            &["new", "enable"],
            &["-1", "save"],
            &["+1", "save"],
            &["1x", "save"],
            &["", "save"],
            &["99999", "save"],
            &["1", "explode"],
            &["1", "save", "extra"],
        ] {
            assert_eq!(parse(rest), None, "{rest:?}");
        }
    }

    #[test]
    fn a_form_is_checked_for_the_numbers_and_the_pair_of_user_name_and_password() {
        let mut values = Values::blank();
        values.host = "news.example".into();
        assert!(check(&values, false).is_ok());
        values.port = "99999".into();
        values.connections = "0".into();
        values.priority = "256".into();
        let errors = check(&values, false).unwrap_err();
        assert!(errors.of("port").is_some());
        assert!(errors.of("connections").is_some());
        assert!(errors.of("priority").is_some());
        values.port = "-3".into();
        assert!(check(&values, false).unwrap_err().of("port").is_some());
        values.port = String::new();
        values.connections = "5".into();
        values.priority = "1".into();
        values.username = "me".into();
        values.password = Some(String::new());
        assert!(check(&values, false).unwrap_err().of("password").is_some());
        values.password = Some("secret".into());
        values.username = String::new();
        assert!(check(&values, false).unwrap_err().of("username").is_some());
        values.username = "me".into();
        assert!(check(&values, false).is_ok());
        values.password = Some(MASK.into());
        assert!(check(&values, false).unwrap_err().of("password").is_some());
        assert!(
            check(&values, true).is_ok(),
            "the mask keeps the stored one"
        );
        values.host = String::new();
        assert!(check(&values, true).unwrap_err().of("host").is_some());
    }

    #[test]
    fn a_password_field_that_is_not_in_the_form_keeps_the_password() {
        let values = Values::from_form(&form(&[("host", "h"), ("username", "u")]));
        assert_eq!(values.password, None);
        let change = check(&values, true).unwrap();
        assert_eq!(change.password, PasswordChange::Keep);
    }

    #[test]
    fn a_new_server_is_added_after_the_others_and_the_comments_stay() {
        let mut doc =
            document("# mine\n[[server]]\nhost = \"a\"  # first\n\n[[server]]\nhost = \"b\"\n");
        let mut new = change();
        new.name = Some("fill".into());
        new.username = Some("u".into());
        new.password = PasswordChange::Set("p".into());
        apply(&mut doc, None, &new);
        let text = doc.to_string();
        assert!(text.starts_with("# mine\n[[server]]\nhost = \"a\"  # first\n"));
        let settings = fusenet_config::Settings::parse(&text).unwrap();
        assert_eq!(settings.servers.len(), 3);
        let added = &settings.servers[2];
        assert_eq!(
            (added.name.as_str(), added.host.as_str(), added.connections),
            ("fill", "news.example", 8)
        );
        assert!(added.enabled && added.tls && added.port == 563);
        assert!(
            !text.contains("enabled") && !text.contains("tls ="),
            "defaults are not written"
        );
    }

    #[test]
    fn an_edit_changes_the_keys_it_names_and_leaves_the_others() {
        let mut doc = document(
            "[[server]]\nhost = \"a\"\nca_file = \"ca.pem\"\npipeline_depth = 4\nusername = \"u\"\npassword = \"old\"\nport = 5000\n",
        );
        let mut next = change();
        next.host = "b".into();
        next.username = Some("u2".into());
        next.password = PasswordChange::Set("new".into());
        next.tls = true;
        apply(&mut doc, Some(0), &next);
        let text = doc.to_string();
        assert!(text.contains("ca_file = \"ca.pem\"") && text.contains("pipeline_depth = 4"));
        assert!(
            !text.contains("port"),
            "an empty port is the default: {text}"
        );
        let settings = fusenet_config::Settings::parse(&text).unwrap();
        let server = &settings.servers[0];
        assert_eq!(server.host, "b");
        assert_eq!(server.username.as_deref(), Some("u2"));
        assert!(server.enabled, "an edit leaves a server on or off as it is");
    }

    #[test]
    fn keeping_the_password_leaves_it_and_clearing_the_user_and_password_removes_both() {
        let mut doc = document("[[server]]\nhost = \"a\"\nusername = \"u\"\npassword = \"old\"\n");
        let mut keep = change();
        keep.username = Some("u".into());
        apply(&mut doc, Some(0), &keep);
        assert!(doc.to_string().contains("password = \"old\""));
        let mut clear = change();
        clear.password = PasswordChange::Clear;
        apply(&mut doc, Some(0), &clear);
        let text = doc.to_string();
        assert!(
            !text.contains("password") && !text.contains("username"),
            "{text}"
        );
    }

    #[test]
    fn a_server_is_removed_from_an_inline_list_too_and_enabling_adds_no_default_key() {
        let mut doc = document("server = [{ host = \"a\" }, { host = \"b\", enabled = false }]\n");
        set_enabled(&mut doc, 0, true);
        assert!(!doc.to_string().contains("enabled = true"), "{doc}");
        set_enabled(&mut doc, 1, true);
        remove(&mut doc, 0);
        let settings = fusenet_config::Settings::parse(&doc.to_string()).unwrap();
        assert_eq!(settings.servers.len(), 1);
        assert_eq!(settings.servers[0].host, "b");
        assert!(settings.servers[0].enabled);
    }

    #[test]
    fn a_password_that_lives_elsewhere_is_not_the_forms_to_change() {
        let env = SecretSource::Env("NEWS_PW".into());
        let file = SecretSource::File("/run/secrets/pw".into());
        for source in [&env, &file] {
            let Err(Rejected::Message(message)) =
                refuse_source(Some(source), &PasswordChange::Set("x".into()))
            else {
                panic!("a change of a password from outside the file is refused");
            };
            assert!(message.contains("change it there"), "{message}");
            assert!(refuse_source(Some(source), &PasswordChange::Clear).is_err());
            assert!(refuse_source(Some(source), &PasswordChange::Keep).is_ok());
        }
        assert!(refuse_source(None, &PasswordChange::Set("x".into())).is_ok());
    }

    #[test]
    fn a_page_made_for_another_server_is_stale() {
        let settings =
            fusenet_config::Settings::parse("[[server]]\nhost = \"a\"\n[[server]]\nhost = \"b\"\n")
                .unwrap();
        assert!(current(&settings.servers, 1, "b").is_ok());
        assert_eq!(
            current(&settings.servers, 1, "a").unwrap_err(),
            Rejected::Stale
        );
        assert_eq!(
            current(&settings.servers, 5, "a").unwrap_err(),
            Rejected::Stale
        );
    }
}
