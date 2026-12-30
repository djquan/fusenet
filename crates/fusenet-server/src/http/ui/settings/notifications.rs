//! Settings, Notifications: the destinations, each with Test, Edit and Turn off, through the config
//! writer (`docs/features/plan.md`).
//!
//! ```text
//!   GET  /settings/notifications               ──► a row for each [[notify]] with its form behind
//!                                                  Edit, and the form to add behind one button
//!   POST /settings/notifications/add            ──► Values ──► parse ──► notify_edit ──► the file
//!   POST /settings/notifications/{n}/save       ──► the same, for the table n
//!   POST /settings/notifications/{n}/{on|off}   ──► `enabled` only
//!   POST /settings/notifications/{n}/delete     ──► the table n leaves the file
//!   POST /settings/notifications/[{n}/]test     ──► a message through what the form holds
//! ```
//!
//! A destination is told apart by its place in the file and the name it had when the page was made
//! (`was`): a page that is out of date is refused, not applied to another destination.

use askama::Template;
use axum::body::Body;
use axum::http::{Response, StatusCode};
use fusenet_config::{
    Delivery, Destination, MASK, NoticeKind, SecretSource, Transport, TransportKind, WriteError,
};

use super::form::{Errors, Fact, Field, NO_ERRORS, Rejected, Saved, secret_note, settle};
use super::{Done, Frame, done_at, plain, saved_at};
use crate::config_writer::ConfigWriterError;
use crate::http::ctx::field;
use crate::http::pages::render;
use crate::http::reply;
use crate::http::ui::notice::{Kind, with_notice};
use crate::http::ui::{Chrome, Visit};
use crate::notify;
use crate::notify::pushover::SOUNDS;
use crate::notify::transport::{Clients, SendError, Transport as Way};
use crate::notify_edit::{self, Change, Fields, Service};
use crate::settings::Snapshot;

/// The keys of a `[[notify]]` and the field each is.
const KEYS: [(&str, &str); 12] = [
    ("endpoint", "endpoint"),
    ("bot_token", "bot_token"),
    ("chat_id", "chat_id"),
    ("plex_token", "plex_token"),
    ("server_url", "server_url"),
    ("section", "section"),
    ("name", "name"),
    ("user_key", "user_key"),
    ("app_token", "app_token"),
    ("device", "device"),
    ("sound", "sound"),
    ("events", "events"),
];

const PAGE: &str = "/settings/notifications";

/// What a button of the page asks. A destination is named by its place in the file, as a server
/// is, and the form says the name it had when the page was made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Save a new destination.
    Add,
    /// Save the destination at this place.
    Save(usize),
    /// Send a message through what the form holds, of a new destination or of the one at this
    /// place.
    Test(Option<usize>),
    /// Turn it on, or off.
    Enable(usize, bool),
    /// Snooze automatic delivery or lift a snooze.
    Snooze(usize),
    /// Take it out of the file.
    Delete(usize),
}

pub fn parse(rest: &[&str]) -> Option<Action> {
    let at = |text: &str| text.parse::<usize>().ok();
    match rest {
        ["add"] => Some(Action::Add),
        ["test"] => Some(Action::Test(None)),
        [place, "save"] => at(place).map(Action::Save),
        [place, "test"] => at(place).map(|place| Action::Test(Some(place))),
        [place, "on"] => at(place).map(|place| Action::Enable(place, true)),
        [place, "off"] => at(place).map(|place| Action::Enable(place, false)),
        [place, "snooze"] => at(place).map(Action::Snooze),
        [place, "delete"] => at(place).map(Action::Delete),
        _ => None,
    }
}

/// What a kind of notification is called, on its tick and in a row.
const fn label(kind: NoticeKind) -> &'static str {
    match kind {
        NoticeKind::Episode => "Episodes",
        NoticeKind::Movie => "Movies",
        NoticeKind::Failed => "Failed downloads",
        NoticeKind::Stopped => "Servers and indexers",
        NoticeKind::Attention => "Needs attention",
        NoticeKind::Finished => "Other downloads",
    }
}

/// What the form holds, as text: the page's values, or what a submit sent.
#[derive(Clone)]
struct Values {
    kind: TransportKind,
    invalid_kind: bool,
    name: String,
    endpoint: Option<String>,
    bot_token: Option<String>,
    chat_id: Option<String>,
    plex_token: Option<String>,
    server_url: String,
    section: String,
    allow_private: bool,
    /// `None`: the form had no field for it, which is a key that is not the form's to change.
    user_key: Option<String>,
    app_token: Option<String>,
    device: String,
    sound: String,
    events: Vec<NoticeKind>,
    unresolved_only: bool,
    quiet_start: String,
    quiet_end: String,
    digest_at: String,
}

impl Values {
    fn blank(kind: TransportKind) -> Self {
        Self {
            kind,
            invalid_kind: false,
            endpoint: None,
            bot_token: None,
            chat_id: None,
            plex_token: None,
            server_url: String::new(),
            section: String::new(),
            allow_private: false,
            name: String::new(),
            user_key: Some(String::new()),
            app_token: Some(String::new()),
            device: String::new(),
            sound: String::new(),
            unresolved_only: false,
            quiet_start: String::new(),
            quiet_end: String::new(),
            digest_at: String::new(),
            events: if kind == TransportKind::Plex {
                vec![NoticeKind::Episode, NoticeKind::Movie]
            } else {
                NoticeKind::DEFAULT.to_vec()
            },
        }
    }

    fn of(destination: &Destination) -> Self {
        let shown = |source: &SecretSource| {
            matches!(source, SecretSource::Inline(_)).then(|| MASK.to_owned())
        };
        let mut values = Self::blank(destination.transport.kind());
        values.name = destination.name.clone();
        values.events = destination.events.clone();
        values.unresolved_only = destination.unresolved_only;
        if let Some((start, end)) = destination.delivery.quiet {
            values.quiet_start = start.to_string();
            values.quiet_end = end.to_string();
        }
        if let Some(time) = destination.delivery.digest_at {
            values.digest_at = time.to_string();
        }
        match &destination.transport {
            Transport::Pushover(to) => {
                values.user_key = shown(&to.user_key);
                values.app_token = shown(&to.app_token);
                values.device = to.device.clone().unwrap_or_default();
                values.sound = to.sound.clone().unwrap_or_default();
            }
            Transport::Webhook {
                endpoint,
                allow_private,
            }
            | Transport::Discord {
                endpoint,
                allow_private,
            } => {
                values.endpoint = shown(endpoint);
                values.allow_private = *allow_private;
            }
            Transport::Telegram {
                bot_token, chat_id, ..
            } => {
                values.bot_token = shown(bot_token);
                values.chat_id = shown(chat_id);
            }
            Transport::Plex {
                server_url,
                section,
                plex_token,
            } => {
                values.server_url = server_url.as_str().to_owned();
                values.section = section.to_string();
                values.plex_token = shown(plex_token);
            }
        }
        values
    }

    fn from_form(fields: &[(String, String)]) -> Self {
        let has = |name: &str| fields.iter().any(|(key, _)| key == name);
        let typed = |name: &str| field(fields, name).trim().to_owned();
        let kind = if has("kind") {
            TransportKind::ALL
                .iter()
                .copied()
                .find(|k| k.name() == field(fields, "kind"))
        } else {
            Some(TransportKind::Pushover)
        };
        Self {
            invalid_kind: kind.is_none(),
            kind: kind.unwrap_or(TransportKind::Pushover),
            name: typed("name"),
            endpoint: has("endpoint").then(|| typed("endpoint")),
            bot_token: has("bot_token").then(|| typed("bot_token")),
            chat_id: has("chat_id").then(|| typed("chat_id")),
            plex_token: has("plex_token").then(|| typed("plex_token")),
            server_url: typed("server_url"),
            section: typed("section"),
            allow_private: has("allow_private"),
            unresolved_only: has("unresolved_only") && has("failed"),
            quiet_start: typed("quiet_start"),
            quiet_end: typed("quiet_end"),
            digest_at: typed("digest_at"),
            user_key: has("user_key").then(|| typed("user_key")),
            app_token: has("app_token").then(|| typed("app_token")),
            device: typed("device").replace(' ', ""),
            sound: typed("sound"),
            events: NoticeKind::ALL
                .iter()
                .copied()
                .filter(|kind| has(kind.name()))
                .collect(),
        }
    }

    /// The form as a change to the file, or what is wrong with it. `saved` is the destination it
    /// edits, whose keys a mask or a field that is not there keeps.
    fn check(&self, saved: Option<&Destination>) -> Result<Fields, Errors> {
        let mut errors = Errors::default();
        if self.name.is_empty() {
            errors.field("name", "Give a name.");
        } else if self.name.chars().any(char::is_control) {
            errors.field("name", "The name cannot hold a control character.");
        }
        let mut secret =
            |key: &'static str, typed: &Option<String>, what: &str| match typed.as_deref() {
                None | Some(MASK) if saved.is_some() => None,
                None | Some("" | MASK) => {
                    errors.field(key, format!("Give the {what}."));
                    None
                }
                Some(text)
                    if self.kind == TransportKind::Pushover
                        && !text.bytes().all(|b| b.is_ascii_alphanumeric()) =>
                {
                    errors.field(key, format!("The {what} is letters and digits only."));
                    None
                }
                Some(text) => Some(text.to_owned()),
            };
        let service = match self.kind {
            TransportKind::Pushover => Service::Pushover {
                user_key: secret("user_key", &self.user_key, "user key"),
                app_token: secret("app_token", &self.app_token, "application token"),
                device: self.device.clone(),
                sound: self.sound.clone(),
            },
            TransportKind::Webhook | TransportKind::Discord => {
                let endpoint = secret("endpoint", &self.endpoint, "webhook URL");
                let allow_private = self.allow_private;
                if self.kind == TransportKind::Discord {
                    Service::Discord {
                        endpoint,
                        allow_private,
                    }
                } else {
                    Service::Webhook {
                        endpoint,
                        allow_private,
                    }
                }
            }
            TransportKind::Telegram => Service::Telegram {
                bot_token: secret("bot_token", &self.bot_token, "bot token"),
                chat_id: secret("chat_id", &self.chat_id, "chat ID"),
            },
            TransportKind::Plex => {
                let plex_token = secret("plex_token", &self.plex_token, "access token");
                let section = self.section.parse::<u32>().unwrap_or_default();
                if section == 0 {
                    errors.field("section", "Invalid library section ID");
                }
                let server_url = match self.server_url.parse::<fusenet_config::HttpUrl>() {
                    Ok(url) => url.as_str().to_owned(),
                    Err(_) => {
                        errors.field("server_url", "Invalid server URL");
                        String::new()
                    }
                };
                Service::Plex {
                    server_url,
                    section,
                    plex_token,
                }
            }
        };
        if self.invalid_kind || saved.is_some_and(|to| to.transport.kind() != self.kind) {
            errors.general("Invalid service");
        }
        if !service.keeps_token_scope(saved) {
            errors.field("plex_token", "A new server needs its own token");
        }
        let delivery = match Delivery::parse(&self.quiet_start, &self.quiet_end, &self.digest_at) {
            Ok(delivery) => delivery,
            Err(why) => {
                errors.general(why);
                return Err(errors);
            }
        };
        if !errors.is_empty() {
            return Err(errors);
        }
        Ok(Fields {
            delivery,
            name: self.name.clone(),
            events: self.events.clone(),
            unresolved_only: self.unresolved_only,
            service,
        })
    }

    /// The values as an answer that does not refuse the form may hold them: no typed key.
    fn without_typed_keys(self) -> Self {
        let masked = |key: Option<String>| {
            key.map(|typed| match typed.as_str() {
                MASK => typed,
                _ => String::new(),
            })
        };
        Self {
            user_key: masked(self.user_key),
            app_token: masked(self.app_token),
            endpoint: masked(self.endpoint),
            bot_token: masked(self.bot_token),
            chat_id: masked(self.chat_id),
            plex_token: masked(self.plex_token),
            ..self
        }
    }
}

/// The refusal of a new key in place of one that is not in the settings file.
fn refuse_source(saved: &Destination, fields: &Fields) -> Result<(), Rejected> {
    if saved.transport.kind() != fields.service.kind()
        || !fields.service.keeps_token_scope(Some(saved))
    {
        return Err(Rejected::Stale);
    }
    for (key, source) in saved.transport.secrets() {
        let error = match source {
            SecretSource::Env(variable) => WriteError::FromEnv {
                key,
                variable: variable.clone(),
            },
            SecretSource::File(path) => WriteError::FromFile {
                key,
                path: path.clone(),
            },
            SecretSource::Inline(_) => continue,
        };
        if fields.service.typed(key).is_some() {
            return Err(Rejected::Message(error.to_string()));
        }
    }
    Ok(())
}

/// What a Test came to.
#[derive(Debug, Clone)]
struct Tested {
    /// Why nothing was sent. Empty when it was.
    why: String,
}

/// One destination as the page prints it.
#[derive(Debug)]
struct Card {
    /// Its place in the file. `None` for one that is not made yet.
    place: Option<usize>,
    anchor: String,
    /// The name it has in the file.
    was: String,
    service: &'static str,
    daily: &'static str,
    time_zone: std::sync::Arc<str>,
    kind: &'static str,
    enabled: bool,
    fields: Vec<Field>,
    kinds: Vec<Field>,
    prefix: String,
    quiet_start: String,
    quiet_end: String,
    digest_at: String,
    snoozed: Option<super::Stamp>,
    errors: Vec<String>,
    changed: bool,
    open: bool,
    tested: Option<Tested>,
    facts: Vec<Fact>,
    /// Why the last message to it was given up. Empty for none.
    trouble: String,
    at: String,
}

impl Card {
    fn is_new(&self) -> bool {
        self.place.is_none()
    }

    /// The address of one of its buttons.
    fn action(&self, name: &str) -> String {
        match self.place {
            Some(place) => format!("{}/{place}/{name}", self.at),
            None => format!("{}/{name}", self.at),
        }
    }

    fn toggle(&self) -> String {
        self.action(if self.enabled { "off" } else { "on" })
    }
}

/// Which form a submit was of, with what it sent and what came of it.
struct Edited {
    place: Option<usize>,
    values: Values,
    errors: Errors,
    tested: Option<Tested>,
}

/// The form of `values` for the destination `saved`, or for a new one.
fn card(
    visit: &Visit,
    snap: &Snapshot,
    saved: Option<(usize, &Destination)>,
    values: &Values,
    errors: &Errors,
) -> Card {
    let place = saved.map(|(place, _)| place);
    let number = match place {
        Some(place) => place.to_string(),
        None if values.kind == TransportKind::Pushover => "new".to_owned(),
        None => format!("new-{}", values.kind.name()),
    };
    let prefix = format!("n{number}");
    let secret = |key: &'static str, label: &str, value: &Option<String>| {
        let mut shown = Field::secret(&prefix, key, label, value.as_deref().unwrap_or_default());
        if let Some((_, destination)) = saved
            && let Some((_, source)) = destination
                .transport
                .secrets()
                .find(|(known, _)| *known == key)
        {
            let name = destination.name.clone();
            let found = snap.notify_secrets.contains_key(&(name, key));
            if let Some(note) = secret_note(Some(source), found) {
                shown.value.clear();
                shown = shown.disabled(&note);
            }
        }
        shown
    };
    let mut sounds = vec![("", "Default")];
    sounds.extend(SOUNDS);
    if !sounds.iter().any(|(known, _)| *known == values.sound) {
        sounds.push((&values.sound, &values.sound));
    }
    let private = || {
        Field::check(
            &prefix,
            "allow_private",
            "Allow private addresses",
            values.allow_private,
        )
    };
    let (service, mut fields) = match values.kind {
        TransportKind::Pushover => (
            "Pushover",
            vec![
                secret("user_key", "User key", &values.user_key),
                secret("app_token", "Application token", &values.app_token),
                Field::text(&prefix, "device", "Device", &values.device),
                Field::select(&prefix, "sound", "Sound", &values.sound, &sounds),
            ],
        ),
        TransportKind::Webhook => (
            "Webhook",
            vec![
                secret("endpoint", "Webhook URL", &values.endpoint),
                private(),
            ],
        ),
        TransportKind::Discord => (
            "Discord",
            vec![
                secret("endpoint", "Discord webhook URL", &values.endpoint),
                private(),
            ],
        ),
        TransportKind::Telegram => (
            "Telegram",
            vec![
                secret("bot_token", "Bot token", &values.bot_token),
                secret("chat_id", "Chat ID", &values.chat_id),
            ],
        ),
        TransportKind::Plex => (
            "Plex",
            vec![
                Field::text(&prefix, "server_url", "Server URL", &values.server_url),
                Field::number(&prefix, "section", "Library section ID", &values.section),
                secret("plex_token", "Access token", &values.plex_token),
            ],
        ),
    };
    fields.push(Field::text(&prefix, "name", "Name", &values.name));
    let mut ticks: Vec<_> = NoticeKind::ALL
        .iter()
        .filter(|kind| {
            values.kind != TransportKind::Plex
                || matches!(kind, NoticeKind::Movie | NoticeKind::Episode)
        })
        .map(|kind| {
            Field::check(
                &prefix,
                kind.name(),
                label(*kind),
                values.events.contains(kind),
            )
        })
        .collect();
    if values.kind != TransportKind::Plex {
        ticks.push(Field::check(
            &prefix,
            "unresolved_only",
            "Only failures still unresolved after 5 min",
            values.unresolved_only,
        ));
    }
    let time_zone = visit.app.live().engine().zone().name;
    Card {
        place,
        anchor: format!("destination-{number}"),
        was: saved.map_or_else(String::new, |(_, to)| to.name.clone()),
        service,
        daily: if values.kind == TransportKind::Plex {
            "Daily refresh"
        } else {
            "Daily digest"
        },
        kind: values.kind.name(),
        enabled: saved.is_none_or(|(_, to)| to.enabled),
        fields: fields.into_iter().map(|f| f.with_error(errors)).collect(),
        kinds: ticks,
        prefix,
        quiet_start: values.quiet_start.clone(),
        quiet_end: values.quiet_end.clone(),
        digest_at: values.digest_at.clone(),
        snoozed: saved
            .and_then(|(_, to)| to.snooze_until)
            .filter(|until| *until > visit.app.indexers().clock().now().secs())
            .map(|until| super::Stamp::of(crate::domain::Timestamp::from_secs(until))),
        errors: errors.general.clone(),
        changed: errors.changed,
        open: false,
        tested: None,
        facts: saved.map_or_else(Vec::new, |(_, destination)| facts(destination, &time_zone)),
        time_zone,
        trouble: String::new(),
        at: visit.at(PAGE),
    }
}

/// What the row says without the form: what it is sent, and the devices when not every one.
fn facts(destination: &Destination, zone: &str) -> Vec<Fact> {
    let kinds: Vec<&str> = destination
        .events
        .iter()
        .map(|kind| {
            if *kind == NoticeKind::Failed && destination.unresolved_only {
                "Unresolved failures"
            } else {
                label(*kind)
            }
        })
        .collect();
    let sent = if kinds.is_empty() {
        "Nothing".to_owned()
    } else {
        kinds.join(", ")
    };
    let mut facts = vec![Fact::text("Sends", sent)];
    if let Some((start, end)) = destination.delivery.quiet {
        facts.push(Fact::text("Quiet", format!("{start}–{end} {zone}")));
    }
    if let Some(digest) = destination.delivery.digest_at {
        facts.push(Fact::text("Daily", format!("{digest} {zone}")));
    }
    match &destination.transport {
        Transport::Pushover(to) => facts.extend(
            to.device
                .iter()
                .map(|name| Fact::text("Device", name.replace(',', ", "))),
        ),
        Transport::Plex { section, .. } => facts.push(Fact::text("Library", section.to_string())),
        _ => {}
    }
    facts
}

/// The rows of the destinations `snap` has, each with what a submit sent in its form's place when
/// one did.
async fn cards(visit: &Visit, snap: &Snapshot, edited: Option<&Edited>) -> Vec<Card> {
    let trouble = notify::trouble(&visit.app, snap).await;
    let destinations = snap.settings.notify.iter().enumerate();
    destinations
        .map(|(place, destination)| {
            let on_this = edited.filter(|e| e.place == Some(place));
            let own = Values::of(destination);
            let (values, errors) = on_this.map_or((&own, &NO_ERRORS), |e| (&e.values, &e.errors));
            let why = trouble.iter().find(|(name, _)| *name == destination.name);
            Card {
                open: on_this.is_some(),
                tested: on_this.and_then(|e| e.tested.clone()),
                trouble: why.map(|(_, why)| why.clone()).unwrap_or_default(),
                ..card(visit, snap, Some((place, destination)), values, errors)
            }
        })
        .collect()
}

#[derive(Template)]
#[template(path = "settings_notifications.html")]
struct Page<'a> {
    chrome: &'a Chrome,
    frame: &'a Frame,
    cards: Vec<Card>,
    new: Vec<Card>,
}

/// One destination's row, which a button htmx sent swaps for the one it changed.
#[derive(Template)]
#[template(path = "settings_notifications_row.html")]
struct Row<'a> {
    card: &'a Card,
    csrf: &'a str,
}

#[derive(Template)]
#[template(path = "settings_notifications_test.html")]
struct Outcome<'a> {
    tested: &'a Tested,
}

async fn view(
    visit: &Visit,
    chrome: &Chrome,
    status: StatusCode,
    edited: Option<Edited>,
) -> Response<Body> {
    let frame = Frame::of(visit, "notifications").await;
    let snap = &visit.snap;
    let cards = cards(visit, snap, edited.as_ref()).await;
    let of_new = edited.filter(|e| e.place.is_none());
    let new = TransportKind::ALL
        .iter()
        .copied()
        .map(|kind| {
            let blank = Values::blank(kind);
            let own = of_new.as_ref().filter(|e| e.values.kind == kind);
            let (values, errors) = own.map_or((&blank, &NO_ERRORS), |e| (&e.values, &e.errors));
            Card {
                open: own.is_some()
                    || (of_new.is_none() && cards.is_empty() && kind == TransportKind::Pushover),
                tested: own.and_then(|e| e.tested.clone()),
                ..card(visit, snap, None, values, errors)
            }
        })
        .collect();
    let page = Page {
        chrome,
        frame: &frame,
        cards,
        new,
    };
    reply::html(status, render(&page))
}

pub async fn page(visit: &Visit, chrome: &Chrome) -> Response<Body> {
    view(visit, chrome, StatusCode::OK, None).await
}

pub async fn run(
    visit: &Visit,
    chrome: &Chrome,
    action: Action,
    fields: &[(String, String)],
) -> Response<Body> {
    match action {
        Action::Add => save(visit, chrome, None, fields).await,
        Action::Save(place) => save(visit, chrome, Some(place), fields).await,
        Action::Test(place) => test(visit, chrome, place, fields).await,
        Action::Enable(place, on) => enable(visit, chrome, place, on, fields).await,
        Action::Snooze(place) => snooze(visit, chrome, place, fields).await,
        Action::Delete(place) => delete(visit, chrome, place, fields).await,
    }
}

/// What the file says of the destination `was` names at `place`, or why the page is out of date.
fn current<'a>(
    destinations: &'a [Destination],
    place: usize,
    was: &str,
) -> Result<&'a Destination, Rejected> {
    destinations
        .get(place)
        .filter(|destination| destination.name == was)
        .ok_or(Rejected::Stale)
}

/// Makes `change` on the config writer's thread, when the destination at `place` is still the one
/// the page showed as `was`.
async fn write(
    visit: &Visit,
    place: Option<usize>,
    was: String,
    change: Change,
) -> Result<Result<(), Rejected>, ConfigWriterError> {
    let writer = visit.app.writer();
    writer
        .run(move |file| {
            if let Some(place) = place {
                let saved = match current(&file.settings().notify, place, &was) {
                    Ok(saved) => saved,
                    Err(rejected) => return Ok(Err(rejected)),
                };
                if let Change::Update { fields, .. } = &change
                    && let Err(rejected) = refuse_source(saved, fields)
                {
                    return Ok(Err(rejected));
                }
            }
            let mut missing = false;
            file.edit(|document| missing = notify_edit::apply(document, &change).is_err())?;
            Ok(if missing {
                Err(Rejected::Stale)
            } else {
                Ok(())
            })
        })
        .await
}

/// A destination was changed, so why messages to it were given up before says nothing of it now.
async fn forget_trouble(visit: &Visit, name: &str) {
    let forgotten = visit.app.store().forget_trouble(name.to_owned()).await;
    if let Err(error) = forgotten {
        tracing::warn!(%error, "why a notification was given up could not be forgotten");
    }
}

async fn save(
    visit: &Visit,
    chrome: &Chrome,
    place: Option<usize>,
    fields: &[(String, String)],
) -> Response<Body> {
    let values = Values::from_form(fields);
    let was = field(fields, "was").to_owned();
    let destinations = &visit.snap.settings.notify;
    let saved = place.and_then(|place| current(destinations, place, &was).ok());
    if place.is_some() && saved.is_none() {
        return stale(visit, chrome).await;
    }
    let refused = |values: Values, errors: Errors| {
        let edited = Edited {
            place,
            values: values.without_typed_keys(),
            errors,
            tested: None,
        };
        view(
            visit,
            chrome,
            StatusCode::UNPROCESSABLE_ENTITY,
            Some(edited),
        )
    };
    let checked = match values.check(saved) {
        Ok(checked) => checked,
        Err(errors) => return refused(values, errors).await,
    };
    let name = checked.name.clone();
    let change = match place {
        Some(_) => Change::Update {
            name: was.clone(),
            fields: checked,
        },
        None => Change::Add(checked),
    };
    let at = place.unwrap_or(destinations.len());
    let scope = format!("[[notify]] number {}", at + 1);
    match settle(write(visit, place, was, change).await, &scope, &KEYS) {
        Saved::Done => {
            forget_trouble(visit, &name).await;
            saved_at(visit, PAGE, &format!("destination-{at}"))
        }
        Saved::Stale => stale(visit, chrome).await,
        Saved::Failed(errors) => refused(values, errors.in_words()).await,
    }
}

const STALE: &str =
    "The destinations changed since this page was made. Reload the page and try again.";

/// The page was made from a file that has changed since: nothing was written, and the page is
/// made again.
async fn stale(visit: &Visit, chrome: &Chrome) -> Response<Body> {
    if visit.htmx {
        return plain(StatusCode::CONFLICT, STALE.into());
    }
    view(visit, chrome, StatusCode::CONFLICT, None).await
}

/// A button that failed: the reason as plain text for the page's script to show when htmx sent
/// it, else the page again with the reason on the destination's form.
async fn button_failed(
    visit: &Visit,
    chrome: &Chrome,
    place: usize,
    errors: Errors,
) -> Response<Body> {
    let status = StatusCode::UNPROCESSABLE_ENTITY;
    if visit.htmx {
        return plain(status, errors.all_messages().join(" "));
    }
    let Some(destination) = visit.snap.settings.notify.get(place) else {
        return stale(visit, chrome).await;
    };
    let edited = Edited {
        place: Some(place),
        values: Values::of(destination),
        errors,
        tested: None,
    };
    view(visit, chrome, status, Some(edited)).await
}

async fn delete(
    visit: &Visit,
    chrome: &Chrome,
    place: usize,
    fields: &[(String, String)],
) -> Response<Body> {
    let was = field(fields, "was").to_owned();
    let change = Change::Delete(was.clone());
    let answer = write(visit, Some(place), was.clone(), change).await;
    match settle(answer, "", &KEYS) {
        Saved::Done => {
            forget_trouble(visit, &was).await;
            done_at(visit, PAGE, None, &Done::Deleted(was))
        }
        Saved::Stale => stale(visit, chrome).await,
        Saved::Failed(errors) => button_failed(visit, chrome, place, errors).await,
    }
}

async fn snooze(
    visit: &Visit,
    chrome: &Chrome,
    place: usize,
    fields: &[(String, String)],
) -> Response<Body> {
    let was = field(fields, "was").to_owned();
    let until = match field(fields, "hours").parse::<i64>() {
        Ok(0) => None,
        Ok(hours @ (1 | 8 | 24)) => Some(
            visit
                .app
                .indexers()
                .clock()
                .now()
                .secs()
                .saturating_add(hours * 3600),
        ),
        _ => return reply::text(StatusCode::BAD_REQUEST, "Invalid snooze duration"),
    };
    let change = Change::Snooze(was.clone(), until);
    let answer = write(visit, Some(place), was, change).await;
    match settle(answer, "", &KEYS) {
        Saved::Done if visit.htmx => row(visit, chrome, place, None).await,
        Saved::Done => saved_at(visit, PAGE, &format!("destination-{place}")),
        Saved::Stale => stale(visit, chrome).await,
        Saved::Failed(errors) => button_failed(visit, chrome, place, errors).await,
    }
}

async fn enable(
    visit: &Visit,
    chrome: &Chrome,
    place: usize,
    on: bool,
    fields: &[(String, String)],
) -> Response<Body> {
    let was = field(fields, "was").to_owned();
    let change = Change::Enable(was.clone(), on);
    let answer = write(visit, Some(place), was.clone(), change).await;
    let scope = format!("[[notify]] number {}", place + 1);
    match settle(answer, &scope, &KEYS) {
        Saved::Done => {
            forget_trouble(visit, &was).await;
            let done = if on {
                Done::TurnedOn(was)
            } else {
                Done::TurnedOff(was)
            };
            if visit.htmx {
                let row = row(visit, chrome, place, None).await;
                return with_notice(row, Kind::Ok, &done.sentence());
            }
            let anchor = format!("destination-{place}");
            done_at(visit, PAGE, Some(&anchor), &done)
        }
        Saved::Stale => stale(visit, chrome).await,
        Saved::Failed(errors) => button_failed(visit, chrome, place, errors).await,
    }
}

/// The row of the destination at `place` as the settings are now, with `tested` in it.
async fn row(
    visit: &Visit,
    chrome: &Chrome,
    place: usize,
    tested: Option<Tested>,
) -> Response<Body> {
    let snap = visit.app.live().snapshot();
    let Some(mut card) = cards(visit, &snap, None).await.into_iter().nth(place) else {
        return plain(StatusCode::CONFLICT, STALE.into());
    };
    card.tested = tested;
    let row = Row {
        card: &card,
        csrf: &chrome.csrf,
    };
    reply::html(StatusCode::OK, render(&row))
}

/// Sends a message through what the form holds: a key the form leaves as the mask is the stored
/// one. A row's Test (`where=row`) is of the destination as it is saved, whatever its form holds,
/// and one that arrives ends what Needs attention says of it.
async fn test(
    visit: &Visit,
    chrome: &Chrome,
    place: Option<usize>,
    fields: &[(String, String)],
) -> Response<Body> {
    let snap = &visit.snap;
    let was = field(fields, "was");
    let saved = place.map(|place| current(&snap.settings.notify, place, was));
    let saved = match saved.transpose() {
        Ok(saved) => saved,
        Err(_) => return stale(visit, chrome).await,
    };
    let of_row = place.filter(|_| field(fields, "where") == "row");
    let mut values = Values::from_form(fields);
    if let (Some(_), Some(saved)) = (of_row, saved) {
        values = Values::of(saved);
    }
    // A Test needs no name.
    let named = Values {
        name: "Test".to_owned(),
        ..values.clone()
    };
    let sent = match named.check(saved) {
        Err(errors) => Err(SendError::Refused(errors.all_messages().join(" "))),
        Ok(form) => send(visit, saved, &form.service).await,
    };
    if let (Ok(()), Some(_), Some(saved)) = (&sent, of_row, saved) {
        forget_trouble(visit, &saved.name).await;
    }
    let tested = Tested {
        why: sent
            .err()
            .map(|error| error.why().to_owned())
            .unwrap_or_default(),
    };
    if let Some(place) = of_row.filter(|_| visit.htmx) {
        return row(visit, chrome, place, Some(tested)).await;
    }
    if visit.htmx {
        return reply::html(StatusCode::OK, render(&Outcome { tested: &tested }));
    }
    let edited = Edited {
        place,
        values: values.without_typed_keys(),
        tested: Some(tested),
        errors: NO_ERRORS.clone(),
    };
    view(visit, chrome, StatusCode::OK, Some(edited)).await
}

async fn send(visit: &Visit, saved: Option<&Destination>, form: &Service) -> Result<(), SendError> {
    let clients = Clients::new(visit.app.live().redactor()).map_err(|error| {
        tracing::error!(%error, "a Test could not be sent");
        SendError::Later("The Test could not be sent.".to_owned())
    })?;
    let way = Way::of_form(&clients, &visit.snap, saved, form)?;
    notify::test(&visit.app, &visit.snap, &way).await
}

#[cfg(test)]
mod tests {
    use fusenet_config::Settings;

    use super::*;

    fn saved(text: &str) -> Destination {
        Settings::parse(text).unwrap().notify.remove(0)
    }

    const INLINE: &str = "[[notify]]\nname = \"Phone\"\nkind = \"pushover\"\n\
                          user_key = \"leakuser\"\napp_token_env = \"TOKEN\"\n";

    fn form(pairs: &[(&str, &str)]) -> Values {
        let fields: Vec<(String, String)> = pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect();
        Values::from_form(&fields)
    }

    fn keys(fields: &Fields) -> (Option<&str>, Option<&str>) {
        let Service::Pushover {
            user_key,
            app_token,
            ..
        } = &fields.service
        else {
            panic!("expected Pushover")
        };
        (user_key.as_deref(), app_token.as_deref())
    }

    #[test]
    fn each_path_names_one_action_and_the_rest_name_none() {
        assert_eq!(parse(&["add"]), Some(Action::Add));
        assert_eq!(parse(&["test"]), Some(Action::Test(None)));
        assert_eq!(parse(&["1", "test"]), Some(Action::Test(Some(1))));
        assert_eq!(parse(&["0", "off"]), Some(Action::Enable(0, false)));
        for rest in [
            &[][..],
            &["x", "save"],
            &["-1", "save"],
            &["0"],
            &["0", "save", "x"],
        ] {
            assert_eq!(parse(rest), None, "{rest:?}");
        }
    }

    #[test]
    fn a_page_holds_the_mask_and_never_a_key() {
        let values = Values::of(&saved(INLINE));
        assert_eq!(values.user_key.as_deref(), Some(MASK));
        assert_eq!(values.app_token, None, "it is not the form's to change");
    }

    #[test]
    fn a_new_destination_needs_both_keys_and_a_name() {
        let errors = form(&[("user_key", MASK), ("app_token", "")]).check(None);
        let errors = errors.unwrap_err();
        for (name, message) in [
            ("name", "Give a name."),
            ("user_key", "Give the user key."),
            ("app_token", "Give the application token."),
        ] {
            assert_eq!(errors.of(name), Some(message));
        }
    }

    #[test]
    fn the_mask_and_a_field_that_is_not_there_keep_the_key_and_a_cleared_one_does_not() {
        let destination = saved(INLINE);
        let kept = form(&[("name", "Phone"), ("user_key", MASK)]).check(Some(&destination));
        assert_eq!(keys(&kept.unwrap()), (None, None));
        let cleared = form(&[("name", "Phone"), ("user_key", "")]).check(Some(&destination));
        assert_eq!(
            cleared.unwrap_err().of("user_key"),
            Some("Give the user key.")
        );
        let pasted = form(&[("name", "Phone"), ("user_key", " new \n")]).check(Some(&destination));
        assert_eq!(keys(&pasted.unwrap()), (Some("new"), None));
        let hostile = form(&[("name", "a"), ("user_key", "a&token=b")]).check(Some(&destination));
        assert!(hostile.unwrap_err().of("user_key").is_some());
    }

    #[test]
    fn a_key_from_the_environment_is_not_replaced() {
        let destination = saved(INLINE);
        let typed = form(&[("name", "Phone"), ("user_key", MASK), ("app_token", "new")]);
        let fields = typed.check(Some(&destination)).unwrap();
        let Err(Rejected::Message(why)) = refuse_source(&destination, &fields) else {
            panic!("it is refused");
        };
        assert!(why.contains("TOKEN"), "{why}");
    }

    #[test]
    fn a_tick_that_is_not_sent_is_off() {
        let values = form(&[("episode", "on"), ("finished", "on")]);
        assert_eq!(values.events, [NoticeKind::Episode, NoticeKind::Finished]);
    }
}
