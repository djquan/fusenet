//! Settings, Security: the password, the keys, who may reach the UI without a password, the
//! proxies and names that are believed, and the sessions.
//!
//! A password or key change ends every session (HP15), but for the calendar key's, which opens no
//! page. The visitor who made the change is given a new session in the same answer, so changing the
//! password does not send them to the login page; every other browser has to log in again.
//!
//! A secret that the file takes from an environment variable or a file is not the form's to
//! change: the page says where it is, and a request that tries is refused with the same words
//! `fusenet_config` uses.
//!
//! The answer that refuses a password change has the three passwords the request sent in their
//! fields, and no other answer has one.

use askama::Template;
use axum::body::Body;
use axum::http::{Response, StatusCode};
use fusenet_config::toml_edit::{Array, DocumentMut, Item, Table, Value};
use fusenet_config::{AuthMode, Secret, WebSecret, WriteError, generate_key};

use super::form::{Errors, Field, NO_ERRORS, Saved, entries, secret_note, settle};
use super::{Frame, Who, go, plain};
use crate::config_edit::put;
use crate::config_writer::ConfigWriterError;
use crate::http::auth::{password, session};
use crate::http::ctx::{Entry, field};
use crate::http::pages::render;
use crate::http::reply;
use crate::http::ui::{Chrome, Visit};

const ACCESS_KEYS: [(&str, &str); 5] = [
    ("auth", "auth"),
    ("local_networks", "local_networks"),
    ("auth_header", "auth_header"),
    ("trusted_proxies", "trusted_proxies"),
    ("allowed_hosts", "allowed_hosts"),
];

/// A key fusenet makes, and so can make again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Api,
    Nzb,
    Feed,
    Calendar,
}

impl Key {
    const ALL: [Self; 4] = [Self::Api, Self::Nzb, Self::Feed, Self::Calendar];

    fn name(self) -> &'static str {
        match self {
            Self::Api => "api",
            Self::Nzb => "nzb",
            Self::Feed => "feed",
            Self::Calendar => "calendar",
        }
    }

    fn secret(self) -> WebSecret {
        match self {
            Self::Api => WebSecret::ApiKey,
            Self::Nzb => WebSecret::NzbKey,
            Self::Feed => WebSecret::FeedKey,
            Self::Calendar => WebSecret::CalendarKey,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Password,
    Access,
    Rotate(Key),
}

pub fn parse(rest: &[&str]) -> Option<Action> {
    match rest {
        ["password"] => Some(Action::Password),
        ["access"] => Some(Action::Access),
        ["rotate", name] => Key::ALL
            .into_iter()
            .find(|key| key.name() == *name)
            .map(Action::Rotate),
        _ => None,
    }
}

#[derive(Debug, Clone)]
pub struct AccessValues {
    auth: String,
    local_networks: String,
    auth_header: String,
    trusted_proxies: String,
    allowed_hosts: String,
}

impl AccessValues {
    fn of(web: &fusenet_config::Web) -> Self {
        let lines = |items: Vec<String>| items.join("\n");
        Self {
            auth: web.auth.name().to_owned(),
            local_networks: lines(web.local_networks.iter().map(ToString::to_string).collect()),
            auth_header: web.auth_header.clone().unwrap_or_default(),
            trusted_proxies: lines(
                web.trusted_proxies
                    .iter()
                    .map(ToString::to_string)
                    .collect(),
            ),
            allowed_hosts: lines(web.allowed_hosts.iter().map(ToString::to_string).collect()),
        }
    }

    fn from_form(fields: &[(String, String)]) -> Self {
        Self {
            auth: field(fields, "auth").trim().to_owned(),
            local_networks: field(fields, "local_networks").to_owned(),
            auth_header: field(fields, "auth_header").trim().to_owned(),
            trusted_proxies: field(fields, "trusted_proxies").to_owned(),
            allowed_hosts: field(fields, "allowed_hosts").to_owned(),
        }
    }
}

#[derive(Debug, Clone)]
struct Access {
    auth: AuthMode,
    auth_header: String,
    local_networks: Vec<String>,
    trusted_proxies: Vec<String>,
    allowed_hosts: Vec<String>,
}

fn check_access(values: &AccessValues) -> Result<Access, Errors> {
    let mut errors = Errors::default();
    let auth = AuthMode::ALL
        .iter()
        .copied()
        .find(|mode| mode.name() == values.auth)
        .unwrap_or_else(|| {
            errors.field(
                "auth",
                "Who needs a password is one of the choices in the list.",
            );
            AuthMode::Required
        });
    if errors.is_empty() {
        Ok(Access {
            auth,
            auth_header: values.auth_header.clone(),
            local_networks: entries(&values.local_networks),
            trusted_proxies: entries(&values.trusted_proxies),
            allowed_hosts: entries(&values.allowed_hosts),
        })
    } else {
        Err(errors)
    }
}

fn list_key(table: &mut dyn fusenet_config::toml_edit::TableLike, key: &str, items: &[String]) {
    if items.is_empty() {
        table.remove(key);
    } else {
        put(
            table,
            key,
            Value::from(items.iter().map(String::as_str).collect::<Array>()),
        );
    }
}

fn apply_access(document: &mut DocumentMut, access: &Access) {
    let item = document
        .entry("web")
        .or_insert_with(|| Item::Table(Table::new()));
    let Some(web) = item.as_table_like_mut() else {
        return;
    };
    if access.auth != AuthMode::Required || web.contains_key("auth") {
        put(web, "auth", Value::from(access.auth.name()));
    }
    if access.auth_header.is_empty() {
        web.remove("auth_header");
    } else {
        put(web, "auth_header", Value::from(access.auth_header.clone()));
    }
    list_key(web, "local_networks", &access.local_networks);
    list_key(web, "trusted_proxies", &access.trusted_proxies);
    list_key(web, "allowed_hosts", &access.allowed_hosts);
}

/// What the dialog asks before a key is replaced, and what that does to the apps and browsers.
fn rotation_question(key: Key) -> String {
    let browsers = "Other browsers are logged out; this one stays in.";
    match key {
        Key::Api => format!(
            "Make a new API key? Apps on the Apps page get it by themselves; any other app stops working until you paste the new key. {browsers}"
        ),
        Key::Nzb => format!(
            "Make a new NZB key? Any app that uses the old one stops working until you paste the new key. {browsers}"
        ),
        Key::Feed => format!(
            "Make a new feed key? Any app that holds a link with the old one stops working until it has the new link. {browsers}"
        ),
        Key::Calendar => "Make a new calendar key? A calendar that follows the old link gets nothing more until it has the new link.".to_owned(),
    }
}

#[derive(Debug)]
pub struct KeyRow {
    pub label: &'static str,
    /// The label inside a sentence: "feed key", and "API key" as it is.
    pub named: &'static str,
    pub value: String,
    pub note: String,
    pub rotate: String,
    pub confirm: String,
    pub can_rotate: bool,
    pub error: String,
}

#[derive(Template)]
#[template(path = "settings_security.html")]
struct Page<'a> {
    chrome: &'a Chrome,
    frame: &'a Frame,
    password_set: bool,
    password_note: String,
    password_fields: Vec<Field>,
    password_errors: Vec<String>,
    password_action: String,
    keys: Vec<KeyRow>,
    access_fields: Vec<Field>,
    access_errors: Vec<String>,
    access_changed: bool,
    access_action: String,
    logout_all: String,
}

/// What the password form sent.
#[derive(Default, Clone)]
struct Passwords {
    current: String,
    new: String,
    confirm: String,
}

/// What a submit that went wrong leaves on the page.
#[derive(Default)]
pub struct Edited {
    password: Errors,
    passwords: Passwords,
    access: Option<(AccessValues, Errors)>,
    key: Option<(Key, Errors)>,
}

async fn view(
    visit: &Visit,
    chrome: &Chrome,
    status: StatusCode,
    edited: Option<Edited>,
) -> Response<Body> {
    let frame = Frame::of(visit, "security").await;
    let snap = &visit.snap;
    let web = &snap.settings.web;
    let edited = edited.unwrap_or_default();
    let base = &visit.base;

    let password_note =
        secret_note(web.password_hash.as_ref(), snap.password_hash.is_some()).unwrap_or_default();
    let typed = &edited.passwords;
    let mut password_fields = Vec::new();
    if snap.password_set() {
        password_fields.push(Field::secret(
            "pw",
            "current",
            "Current password",
            &typed.current,
        ));
    }
    password_fields.push(
        Field::secret("pw", "new", "New password", &typed.new)
            .min_length(password::MIN_LEN)
            .hint(&format!("At least {} characters.", password::MIN_LEN)),
    );
    password_fields.push(Field::secret(
        "pw",
        "confirm",
        "New password again",
        &typed.confirm,
    ));
    let password_fields = password_fields
        .into_iter()
        .map(|f| f.with_error(&edited.password))
        .collect();

    let keys = Key::ALL
        .into_iter()
        .map(|key| {
            let (label, named, value, source) = match key {
                Key::Api => (
                    "API key",
                    "API key",
                    snap.keys.api_key(),
                    web.api_key.as_ref(),
                ),
                Key::Nzb => (
                    "NZB key",
                    "NZB key",
                    snap.keys.nzb_key(),
                    web.nzb_key.as_ref(),
                ),
                Key::Feed => (
                    "Feed key",
                    "feed key",
                    snap.keys.feed_key(),
                    web.feed_key.as_ref(),
                ),
                Key::Calendar => (
                    "Calendar key",
                    "calendar key",
                    snap.keys.calendar_key(),
                    web.calendar_key.as_ref(),
                ),
            };
            let note = secret_note(source, !value.is_empty()).unwrap_or_default();
            let error = edited
                .key
                .as_ref()
                .filter(|(which, _)| *which == key)
                .map(|(_, errors)| errors.all_messages().join(" "))
                .unwrap_or_default();
            KeyRow {
                label,
                named,
                value: value.to_owned(),
                can_rotate: note.is_empty(),
                note,
                rotate: format!("{base}/settings/security/rotate/{}", key.name()),
                confirm: rotation_question(key),
                error,
            }
        })
        .collect();

    let own = AccessValues::of(web);
    let (values, errors) = match &edited.access {
        Some((values, errors)) => (values, errors),
        None => (&own, &NO_ERRORS),
    };
    let access_fields = vec![
        Field::select(
            "ac",
            "auth",
            "Who needs a password",
            &values.auth,
            &[
                ("required", "Everyone"),
                (
                    "local_bypass",
                    "Everyone but this machine and the networks below",
                ),
                ("external", "Nobody the proxy below has already signed in"),
            ],
        ),
        Field::lines(
            "ac",
            "local_networks",
            "Networks that skip the password",
            &values.local_networks,
        )
        .hint("One per line, like 192.168.1.0/24. Empty: everyone needs the password."),
        Field::text(
            "ac",
            "auth_header",
            "Header with the signed-in user",
            &values.auth_header,
        ),
        Field::lines(
            "ac",
            "trusted_proxies",
            "Reverse proxies",
            &values.trusted_proxies,
        )
        .hint("One per line. Never a whole Docker network."),
        Field::lines(
            "ac",
            "allowed_hosts",
            "Names fusenet answers to",
            &values.allowed_hosts,
        )
        .hint("One per line. *.example.com covers every name below it."),
    ]
    .into_iter()
    .map(|f| f.with_error(errors))
    .collect();

    reply::html(
        status,
        render(&Page {
            chrome,
            frame: &frame,
            password_set: snap.password_set(),
            password_note,
            password_fields,
            password_errors: edited.password.general.clone(),
            keys,
            access_fields,
            access_errors: errors.general.clone(),
            access_changed: errors.changed,
            access_action: format!("{base}/settings/security/access"),
            password_action: format!("{base}/settings/security/password"),
            logout_all: format!("{base}/logout/everywhere"),
        }),
    )
}

pub async fn page(visit: &Visit, chrome: &Chrome) -> Response<Body> {
    view(visit, chrome, StatusCode::OK, None).await
}

pub async fn run(
    visit: &Visit,
    chrome: &Chrome,
    who: &Who,
    action: Action,
    fields: &[(String, String)],
) -> Response<Body> {
    match action {
        Action::Access => access(visit, chrome, fields).await,
        Action::Password => change_password(visit, chrome, who, fields).await,
        Action::Rotate(key) => rotate(visit, chrome, who, key).await,
    }
}

async fn access(visit: &Visit, chrome: &Chrome, fields: &[(String, String)]) -> Response<Body> {
    let values = AccessValues::from_form(fields);
    let failed = |errors| async {
        view(
            visit,
            chrome,
            StatusCode::UNPROCESSABLE_ENTITY,
            Some(Edited {
                access: Some((values.clone(), errors)),
                ..Edited::default()
            }),
        )
        .await
    };
    let access = match check_access(&values) {
        Ok(access) => access,
        Err(errors) => return failed(errors).await,
    };
    let answer = visit
        .app
        .writer()
        .run(move |file| {
            file.edit(|document| apply_access(document, &access))
                .map(|()| Ok(()))
        })
        .await;
    match settle(answer, "", &ACCESS_KEYS) {
        Saved::Done => go(visit, "/settings/security?saved=1#access"),
        Saved::Stale => failed(Errors::one("The settings changed. Reload the page.")).await,
        Saved::Failed(errors) => failed(errors).await,
    }
}

/// The answer to a change of a credential that went through: the page, and for a visitor who
/// has a session, a new one, because the change ended every session there was.
async fn renewed(visit: &Visit, who: &Who, anchor: &str) -> Response<Body> {
    let response = go(visit, &format!("/settings/security?saved=1#{anchor}"));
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
            go(visit, "/login")
        }
    }
}

async fn change_password(
    visit: &Visit,
    chrome: &Chrome,
    who: &Who,
    fields: &[(String, String)],
) -> Response<Body> {
    let failed = |errors: Errors| async {
        view(
            visit,
            chrome,
            StatusCode::UNPROCESSABLE_ENTITY,
            Some(Edited {
                password: errors,
                passwords: Passwords {
                    current: field(fields, "current").to_owned(),
                    new: field(fields, "new").to_owned(),
                    confirm: field(fields, "confirm").to_owned(),
                },
                ..Edited::default()
            }),
        )
        .await
    };
    if let Some(note) = secret_note(
        visit.snap.settings.web.password_hash.as_ref(),
        visit.snap.password_hash.is_some(),
    ) {
        return failed(Errors::one(format!(
            "The password cannot be changed here. {note}"
        )))
        .await;
    }
    let mut errors = Errors::default();
    let ip = who.ip;
    if let Some(stored) = visit.snap.password_hash.as_ref() {
        let attempt = match visit.app.login_try(
            ip,
            "a password change that ended before its current password was checked failed",
        ) {
            Ok(attempt) => attempt,
            Err(wait) => {
                errors.field(
                    "current",
                    format!(
                        "Too many wrong passwords. Wait {} seconds.",
                        wait.as_secs().max(1)
                    ),
                );
                return failed(errors).await;
            }
        };
        let offered = field(fields, "current").to_owned();
        if !visit
            .app
            .hasher()
            .verify(offered, stored.expose().to_owned())
            .await
        {
            attempt.failed("a password change with a wrong current password failed");
            errors.field("current", "That is not the current password.");
        } else {
            attempt.succeeded();
        }
    }
    let new = field(fields, "new");
    if let Err(message) = password::check_new_sentence(new) {
        errors.field("new", message);
    } else if new != field(fields, "confirm") {
        errors.field("confirm", "The two new passwords are not the same.");
    }
    if !errors.is_empty() {
        return failed(errors).await;
    }
    let hash = match visit.app.hasher().hash(new.to_owned()).await {
        Ok(hash) => hash,
        Err(error) => {
            tracing::error!(%error, "could not hash the password");
            return failed(Errors::one("The password could not be hashed.")).await;
        }
    };
    let stored = visit
        .app
        .writer()
        .store_secrets(vec![(WebSecret::PasswordHash, Secret::new(hash))])
        .await;
    match stored {
        Ok(_) => renewed(visit, who, "password").await,
        Err(error) => failed(Errors::one(refusal(&error))).await,
    }
}

/// What a refused store of a secret says.
fn refusal(error: &ConfigWriterError) -> String {
    match error {
        ConfigWriterError::Write(WriteError::Invalid(error)) => error.to_string(),
        other => other.to_string(),
    }
}

async fn rotate(visit: &Visit, chrome: &Chrome, who: &Who, key: Key) -> Response<Body> {
    let made = generate_key();
    let stored = match made {
        Ok(secret) => {
            visit
                .app
                .writer()
                .store_secrets(vec![(key.secret(), secret)])
                .await
        }
        Err(error) => Err(ConfigWriterError::Write(error)),
    };
    match stored {
        Ok(_) => {
            tracing::info!(
                key = key.name(),
                "a key was replaced from the settings page"
            );
            // The calendar key opens no page, so no session ended with it.
            if key == Key::Calendar {
                return go(visit, "/settings/security?saved=1#keys");
            }
            renewed(visit, who, "keys").await
        }
        Err(error) => {
            let message = refusal(&error);
            if visit.htmx {
                return plain(StatusCode::UNPROCESSABLE_ENTITY, message);
            }
            view(
                visit,
                chrome,
                StatusCode::UNPROCESSABLE_ENTITY,
                Some(Edited {
                    key: Some((key, Errors::one(message))),
                    ..Edited::default()
                }),
            )
            .await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fusenet_config::SecretSource;

    #[test]
    fn each_button_names_one_action() {
        assert_eq!(parse(&["password"]), Some(Action::Password));
        assert_eq!(parse(&["access"]), Some(Action::Access));
        assert_eq!(parse(&["rotate", "api"]), Some(Action::Rotate(Key::Api)));
        assert_eq!(parse(&["rotate", "nzb"]), Some(Action::Rotate(Key::Nzb)));
        assert_eq!(parse(&["rotate", "feed"]), Some(Action::Rotate(Key::Feed)));
        assert_eq!(
            parse(&["rotate", "calendar"]),
            Some(Action::Rotate(Key::Calendar))
        );
        for rest in [
            &[][..],
            &["rotate"],
            &["rotate", "prowlarr"],
            &["rotate", "API"],
            &["rotate", "api", "x"],
            &["password", "x"],
        ] {
            assert_eq!(parse(rest), None, "{rest:?}");
        }
    }

    #[test]
    fn the_access_form_reads_lists_from_lines_and_commas_and_writes_them_back() {
        let mut doc: DocumentMut = "# mine\n[web]\nlisten = \"0.0.0.0:7272\"\n"
            .parse()
            .unwrap();
        let values = AccessValues {
            auth: "local_bypass".into(),
            local_networks: "192.168.1.0/24\n10.0.0.0/8, fe80::/10".into(),
            auth_header: String::new(),
            trusted_proxies: String::new(),
            allowed_hosts: "fusenet.example.com".into(),
        };
        apply_access(&mut doc, &check_access(&values).unwrap());
        let text = doc.to_string();
        assert!(text.starts_with("# mine\n[web]\n"));
        let web = fusenet_config::Settings::parse(&text).unwrap().web;
        assert_eq!(web.auth, AuthMode::LocalBypass);
        assert_eq!(web.local_networks.len(), 3);
        assert_eq!(web.allowed_hosts.len(), 1);
        let back = AccessValues::of(&web);
        assert_eq!(back.local_networks, "192.168.1.0/24\n10.0.0.0/8\nfe80::/10");
        assert_eq!(back.auth, "local_bypass");
    }

    #[test]
    fn an_empty_list_takes_its_key_out_and_the_default_mode_is_not_written() {
        let mut doc: DocumentMut = "[web]\ntrusted_proxies = [\"10.0.0.1\"]\nauth_header = \"X\"\n"
            .parse()
            .unwrap();
        let values = AccessValues::of(&fusenet_config::Settings::default().web);
        apply_access(&mut doc, &check_access(&values).unwrap());
        let text = doc.to_string();
        for key in ["trusted_proxies", "auth_header", "auth ="] {
            assert!(!text.contains(key), "{key}: {text}");
        }
    }

    #[test]
    fn a_mode_that_is_not_a_choice_is_refused_on_its_field() {
        let mut values = AccessValues::of(&fusenet_config::Settings::default().web);
        values.auth = "anyone".into();
        assert!(check_access(&values).unwrap_err().of("auth").is_some());
    }

    #[test]
    fn a_secret_that_lives_outside_the_file_is_named_with_where() {
        assert!(secret_note(None, true).is_none());
        let env = SecretSource::Env("API_KEY".into());
        assert_eq!(
            secret_note(Some(&env), true).unwrap(),
            "From the environment variable API_KEY. Change it there."
        );
        assert_eq!(
            secret_note(Some(&env), false).unwrap(),
            "API_KEY is not set."
        );
    }
}
