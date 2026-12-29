//! The changes to `[[notify]]` that Settings, Notifications may make, as a type: add a destination,
//! change what its form has a field for, turn one on or off, delete one. As
//! [`crate::indexer_edit`] it can say nothing else. The caller runs
//! [`apply`] on the config writer, which checks the result with `Settings::parse` before the file
//! is replaced, so a change that makes the file invalid writes nothing.

use fusenet_config::toml_edit::{Array, ArrayOfTables, DocumentMut, Item, Table, Value};
use fusenet_config::{Delivery, NoticeKind, TransportKind};

use crate::config_edit::{put, put_secret, tables};

/// What the form of a destination says, checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fields {
    /// Its name.
    pub name: String,
    /// What it is told of.
    pub events: Vec<NoticeKind>,
    /// Whether to wait for unresolved failures.
    pub unresolved_only: bool,
    /// Daily timing of messages.
    pub delivery: Delivery,
    /// What its service needs.
    pub service: Service,
}

/// The fields of a service.
#[derive(Clone, PartialEq, Eq)]
pub enum Service {
    /// Pushover. A secret that is `None` stays as the file has it, wherever it comes from, and one
    /// that is given replaces it.
    Pushover {
        user_key: Option<String>,
        app_token: Option<String>,
        /// Empty for every device.
        device: String,
        /// Empty for the user's own sound.
        sound: String,
    },
    /// The entire URL, including any credentials, is secret.
    Webhook {
        endpoint: Option<String>,
        allow_private: bool,
    },
    /// The URL includes the channel's posting token.
    Discord {
        endpoint: Option<String>,
        allow_private: bool,
    },
    /// A bot and the chat it writes to.
    Telegram {
        bot_token: Option<String>,
        chat_id: Option<String>,
    },
    /// One section of a media server.
    Plex {
        server_url: String,
        section: u32,
        plex_token: Option<String>,
    },
}

impl Service {
    /// Which kind of destination may use these fields.
    pub fn kind(&self) -> TransportKind {
        match self {
            Self::Pushover { .. } => TransportKind::Pushover,
            Self::Webhook { .. } => TransportKind::Webhook,
            Self::Discord { .. } => TransportKind::Discord,
            Self::Telegram { .. } => TransportKind::Telegram,
            Self::Plex { .. } => TransportKind::Plex,
        }
    }

    /// A changed server must not receive a saved token, including on a test submission.
    pub fn keeps_token_scope(&self, saved: Option<&fusenet_config::Destination>) -> bool {
        match (self, saved.map(|to| &to.transport)) {
            (
                Self::Plex {
                    server_url,
                    plex_token: None,
                    ..
                },
                Some(fusenet_config::Transport::Plex {
                    server_url: old, ..
                }),
            ) => server_url == old.as_str(),
            _ => true,
        }
    }

    /// A typed key. An omitted or masked one keeps its secret source.
    pub fn typed(&self, key: &str) -> Option<&str> {
        match (self, key) {
            (Self::Pushover { user_key, .. }, "user_key") => user_key.as_deref(),
            (Self::Pushover { app_token, .. }, "app_token") => app_token.as_deref(),
            (Self::Discord { endpoint, .. } | Self::Webhook { endpoint, .. }, "endpoint") => {
                endpoint.as_deref()
            }
            (Self::Telegram { bot_token, .. }, "bot_token") => bot_token.as_deref(),
            (Self::Telegram { chat_id, .. }, "chat_id") => chat_id.as_deref(),
            (Self::Plex { plex_token, .. }, "plex_token") => plex_token.as_deref(),
            _ => None,
        }
    }
}

impl std::fmt::Debug for Service {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Pushover { device, sound, .. } => f
                .debug_struct("Pushover")
                .field("device", device)
                .field("sound", sound)
                .finish_non_exhaustive(),
            _ => f.debug_struct(self.kind().name()).finish_non_exhaustive(),
        }
    }
}

/// A change the page may make to the file. A destination is known by its name, in any case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// A new destination, with every secret given.
    Add(Fields),
    /// New values for the destination called `name`, which may give it another name.
    Update { name: String, fields: Fields },
    /// Turns one on or off.
    Enable(String, bool),
    /// Hold automatic delivery until a Unix timestamp, or resume now.
    Snooze(String, Option<i64>),
    /// Takes one out of the file.
    Delete(String),
}

/// There is no `[[notify]]` of this name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Missing(pub String);

fn is_called(table: &Table, name: &str) -> bool {
    table
        .get("name")
        .and_then(Item::as_str)
        .is_some_and(|have| have.eq_ignore_ascii_case(name))
}

fn table_of<'a>(tables: &'a mut ArrayOfTables, name: &str) -> Result<&'a mut Table, Missing> {
    tables
        .iter_mut()
        .find(|table| is_called(table, name))
        .ok_or_else(|| Missing(name.to_owned()))
}

/// Edits `document` as `change` says, keeping its comments, its order and every key the change
/// does not name. The result is not checked here: `ConfigFile::edit` does that before it writes.
/// On an error `document` is as it was.
pub fn apply(document: &mut DocumentMut, change: &Change) -> Result<(), Missing> {
    let (name, create) = match change {
        Change::Add(fields) => (&fields.name, true),
        Change::Update { name, .. }
        | Change::Enable(name, _)
        | Change::Snooze(name, _)
        | Change::Delete(name) => (name, false),
    };
    let tables = tables(document, "notify", create).ok_or_else(|| Missing(name.clone()))?;
    match change {
        Change::Add(fields) => {
            let mut table = Table::new();
            write_fields(&mut table, fields);
            tables.push(table);
        }
        Change::Update { fields, .. } => write_fields(table_of(tables, name)?, fields),
        Change::Enable(_, on) => {
            let table = table_of(tables, name)?;
            if *on {
                table.remove("enabled");
            } else {
                put(table, "enabled", Value::from(false));
            }
        }
        Change::Snooze(_, until) => {
            let table = table_of(tables, name)?;
            if let Some(until) = until {
                put(table, "snooze_until", Value::from(*until));
            } else {
                table.remove("snooze_until");
            }
        }
        Change::Delete(_) => {
            table_of(tables, name)?;
            tables.retain(|table| !is_called(table, name));
        }
    }
    Ok(())
}

fn write_fields(table: &mut Table, fields: &Fields) {
    put(table, "name", Value::from(fields.name.as_str()));
    put(table, "kind", Value::from(fields.service.kind().name()));
    match &fields.service {
        Service::Pushover {
            user_key,
            app_token,
            device,
            sound,
        } => {
            put_secret(table, "user_key", user_key.as_deref());
            put_secret(table, "app_token", app_token.as_deref());
            put_or_remove(table, "device", device);
            put_or_remove(table, "sound", sound);
        }
        Service::Discord {
            endpoint,
            allow_private,
        }
        | Service::Webhook {
            endpoint,
            allow_private,
        } => {
            put_secret(table, "endpoint", endpoint.as_deref());
            put(table, "allow_private", Value::from(*allow_private));
        }
        Service::Telegram { bot_token, chat_id } => {
            put_secret(table, "bot_token", bot_token.as_deref());
            put_secret(table, "chat_id", chat_id.as_deref());
        }
        Service::Plex {
            server_url,
            section,
            plex_token,
        } => {
            put(table, "server_url", Value::from(server_url.as_str()));
            put(table, "section", Value::from(i64::from(*section)));
            put_secret(table, "plex_token", plex_token.as_deref());
        }
    }
    let quiet = fields.delivery.quiet;
    for (key, time) in [
        ("quiet_start", quiet.map(|(start, _)| start)),
        ("quiet_end", quiet.map(|(_, end)| end)),
        ("digest_at", fields.delivery.digest_at),
    ] {
        if let Some(time) = time {
            put(table, key, Value::from(time.to_string()));
        } else {
            table.remove(key);
        }
    }
    if fields.unresolved_only {
        put(table, "unresolved_only", Value::from(true));
    } else {
        table.remove("unresolved_only");
    }
    if fields.events == NoticeKind::DEFAULT && !table.contains_key("events") {
        return;
    }
    let names: Array = fields.events.iter().map(|kind| kind.name()).collect();
    put(table, "events", Value::Array(names));
}

fn put_or_remove(table: &mut Table, key: &str, text: &str) {
    if text.is_empty() {
        table.remove(key);
    } else {
        put(table, key, Value::from(text));
    }
}

#[cfg(test)]
mod tests {
    use fusenet_config::{SecretSource, Settings, Transport};

    use super::*;

    const FILE: &str = r#"# mine
[[notify]]
name = "Phone" # the one in my pocket
kind = "pushover"
user_key_env = "USER_KEY"
app_token = "old"
"#;

    fn fields(name: &str) -> Fields {
        Fields {
            name: name.to_owned(),
            events: NoticeKind::DEFAULT.to_vec(),
            unresolved_only: false,
            delivery: Delivery::default(),
            service: Service::Pushover {
                user_key: None,
                app_token: None,
                device: String::new(),
                sound: String::new(),
            },
        }
    }

    fn edited(text: &str, change: &Change) -> Result<String, Missing> {
        let mut document: DocumentMut = text.parse().unwrap();
        apply(&mut document, change)?;
        let text = document.to_string();
        Settings::parse(&text).unwrap();
        Ok(text)
    }

    #[test]
    fn a_new_destination_says_only_what_is_not_the_default() {
        let new = Fields {
            service: Service::Pushover {
                user_key: Some("u".into()),
                app_token: Some("t".into()),
                device: String::new(),
                sound: "magic".into(),
            },
            ..fields("Phone")
        };
        assert_eq!(
            edited("", &Change::Add(new)).unwrap(),
            "[[notify]]\nname = \"Phone\"\nkind = \"pushover\"\nuser_key = \"u\"\n\
             app_token = \"t\"\nsound = \"magic\"\n"
        );
    }

    #[test]
    fn an_edit_keeps_the_comments_and_the_secrets_it_does_not_give() {
        let kept = Change::Update {
            name: "phone".into(),
            fields: Fields {
                events: vec![NoticeKind::Failed],
                ..fields("Tablet")
            },
        };
        let text = edited(FILE, &kept).unwrap();
        assert!(
            text.starts_with("# mine\n") && text.contains("\"Tablet\" # the one in my pocket"),
            "{text}"
        );
        assert!(text.contains("user_key_env = \"USER_KEY\""));
        let to = Settings::parse(&text).unwrap().notify.remove(0);
        assert_eq!(to.events, [NoticeKind::Failed]);

        let given = Change::Update {
            name: "Phone".into(),
            fields: Fields {
                service: Service::Pushover {
                    user_key: Some("new".into()),
                    app_token: None,
                    device: "one,two".into(),
                    sound: String::new(),
                },
                ..fields("Phone")
            },
        };
        let text = edited(FILE, &given).unwrap();
        let Transport::Pushover(to) = Settings::parse(&text).unwrap().notify.remove(0).transport
        else {
            panic!("expected Pushover")
        };
        assert!(matches!(&to.user_key, SecretSource::Inline(key) if key.expose() == "new"));
        assert!(matches!(&to.app_token, SecretSource::Inline(key) if key.expose() == "old"));
        assert_eq!(to.device.as_deref(), Some("one,two"));
    }

    #[test]
    fn a_destination_is_turned_off_and_on_and_deleted() {
        let off = edited(FILE, &Change::Enable("Phone".into(), false)).unwrap();
        assert!(!Settings::parse(&off).unwrap().notify[0].enabled);
        assert_eq!(
            edited(&off, &Change::Enable("Phone".into(), true)).unwrap(),
            FILE
        );
        let gone = edited(FILE, &Change::Delete("PHONE".into())).unwrap();
        assert!(Settings::parse(&gone).unwrap().notify.is_empty());
    }

    #[test]
    fn a_change_of_a_destination_that_is_not_there_changes_nothing() {
        for change in [
            Change::Enable("Tablet".into(), false),
            Change::Delete("Tablet".into()),
            Change::Update {
                name: "Tablet".into(),
                fields: fields("Tablet"),
            },
        ] {
            for text in ["", FILE] {
                assert_eq!(edited(text, &change), Err(Missing("Tablet".into())));
            }
        }
    }

    #[test]
    fn what_a_form_holds_is_never_shown_by_debug() {
        let service = Service::Pushover {
            user_key: Some("leakme".into()),
            app_token: Some("leakme".into()),
            device: String::new(),
            sound: String::new(),
        };
        assert!(!format!("{service:?}").contains("leakme"));
    }
}
