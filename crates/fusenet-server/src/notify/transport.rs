//! How a destination is reached. A service is a file beside this one and a variant of
//! [`Transport`], made of its variant in the settings (`fusenet_config::Transport`). The README of
//! this crate lists every place a second service touches ("A second service").

use std::collections::BTreeMap;

use fusenet_config::{DEFAULT_TELEGRAM_URL, Destination, Secret, Settings, Transport as Saved};
use sha2::{Digest, Sha256};

use super::pushover::Pushover;
use crate::domain::Timestamp;
use crate::notify_edit::Service;
use crate::outbound::{self, BuildError, Method, Outbound, Payload, Purpose, Reply, Timeouts, Url};
use crate::redact::Redactor;
use crate::settings::Snapshot;

/// Bind an outbox row to the resolved recipient across edits and restarts.
/// Use length-prefixed fields in a fixed order. Keep delivery times, sounds,
/// selection and network policy out of the identity so ordinary edits preserve
/// pending deliveries. The database receives only the digest.
pub(crate) fn recipient(
    settings: &Settings,
    secrets: &BTreeMap<(String, &'static str), Secret>,
    to: &Destination,
) -> [u8; 32] {
    let mut digest = Sha256::new();
    let mut field = |value: &str| {
        digest.update((value.len() as u64).to_le_bytes());
        digest.update(value.as_bytes());
    };
    field("fusenet notification recipient v1");
    field(to.transport.kind().name());
    for (key, _) in to.transport.secrets() {
        field(key);
        field(
            secrets
                .get(&(to.name.clone(), key))
                .map_or("", Secret::expose),
        );
    }
    match &to.transport {
        Saved::Pushover(phone) => {
            field(&settings.pushover.url);
            field(phone.device.as_deref().unwrap_or_default());
        }
        Saved::Telegram { api_url, .. } => field(api_url),
        Saved::Plex {
            server_url,
            section,
            ..
        } => {
            field(server_url.as_str());
            field(&section.to_string());
        }
        Saved::Webhook { .. } | Saved::Discord { .. } => {}
    }
    digest.finalize().into()
}

/// A message as every service is given it, with no key in it. Cutting it to what a service takes
/// is the service's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outgoing {
    /// The wire name of the notification, or `test`.
    pub kind: &'static str,
    /// Its first line.
    pub title: String,
    /// What follows.
    pub body: String,
    /// The page of it, as a phone opens it.
    pub link: Option<String>,
    /// The authenticated action offered by the linked page.
    pub action: &'static str,
    /// When what it tells of happened.
    pub at: Timestamp,
}

/// Why a message was not sent, in a sentence for Needs attention that holds no key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendError {
    /// The service refuses it, and would refuse it again.
    Refused(String),
    /// The service did not answer, or says to try later.
    Later(String),
}

impl SendError {
    /// The sentence.
    pub fn why(&self) -> &str {
        match self {
            Self::Refused(why) | Self::Later(why) => why,
        }
    }
}

/// The HTTP clients every service sends through.
#[derive(Debug, Clone)]
pub struct Clients {
    public: Outbound,
    own: Outbound,
}

impl Clients {
    /// Clients that log through `redactor`.
    pub fn new(redactor: &Redactor) -> Result<Self, BuildError> {
        let client = |allow_private| {
            Outbound::with_timeouts(
                Purpose::Notify { allow_private },
                redactor.clone(),
                Timeouts {
                    connect: super::SEND_TIME,
                    idle: super::SEND_TIME,
                    total: super::SEND_TIME,
                },
            )
        };
        Ok(Self {
            public: client(false)?,
            own: client(true)?,
        })
    }

    /// The client for a service at an address that the settings file gives in place of the
    /// default (`own`), which may be private, or for the service itself, which may not.
    pub(super) fn of(&self, own: bool) -> Outbound {
        let client = if own { &self.own } else { &self.public };
        client.clone()
    }
}

/// A service with the keys to send through it.
#[derive(Debug, Clone)]
pub enum Transport {
    /// Pushover.
    Pushover(Pushover),
    /// A JSON webhook.
    Webhook(Outbound, Secret),
    /// A Discord channel webhook.
    Discord(Outbound, Secret),
    /// A bot and its chat.
    Telegram(Outbound, String, Secret, Secret),
    /// A library section and its access token.
    Plex(Outbound, String, u32, Secret),
}

impl Transport {
    /// The service of `destination`, with the keys the settings hold. Refused when one of them is
    /// not there: an environment variable that is not set.
    pub fn of(
        clients: &Clients,
        snap: &Snapshot,
        destination: &Destination,
    ) -> Result<Self, SendError> {
        let form = match &destination.transport {
            Saved::Pushover(to) => Service::Pushover {
                user_key: None,
                app_token: None,
                device: to.device.clone().unwrap_or_default(),
                sound: to.sound.clone().unwrap_or_default(),
            },
            Saved::Discord { allow_private, .. } => Service::Discord {
                endpoint: None,
                allow_private: *allow_private,
            },
            Saved::Webhook { allow_private, .. } => Service::Webhook {
                endpoint: None,
                allow_private: *allow_private,
            },
            Saved::Telegram { .. } => Service::Telegram {
                bot_token: None,
                chat_id: None,
            },
            Saved::Plex {
                server_url,
                section,
                ..
            } => Service::Plex {
                server_url: server_url.as_str().to_owned(),
                section: *section,
                plex_token: None,
            },
        };
        Self::of_form(clients, snap, Some(destination), &form)
    }

    /// The service as a form describes it, for its Test. A key the form does not give is the one
    /// `saved`, the destination it edits, has.
    pub fn of_form(
        clients: &Clients,
        snap: &Snapshot,
        saved: Option<&Destination>,
        form: &Service,
    ) -> Result<Self, SendError> {
        let secret = |typed: &Option<String>, key| match typed {
            Some(typed) => Some(fusenet_config::Secret::new(typed.as_str())),
            None => {
                let name = saved?.name.clone();
                snap.notify_secrets.get(&(name, key)).cloned()
            }
        };
        let given = |text: &String| (!text.is_empty()).then(|| text.clone());
        let required = |typed: &Option<String>, key| {
            secret(typed, key).ok_or_else(|| SendError::Refused(format!("Missing {key}")))
        };
        if saved.is_some_and(|to| to.transport.kind() != form.kind()) {
            return Err(SendError::Refused("Service changed".to_owned()));
        }
        match form {
            Service::Webhook {
                endpoint,
                allow_private,
            } => Ok(Self::Webhook(
                clients.of(*allow_private),
                required(endpoint, "endpoint")?,
            )),
            Service::Discord {
                endpoint,
                allow_private,
            } => Ok(Self::Discord(
                clients.of(*allow_private),
                required(endpoint, "endpoint")?,
            )),
            Service::Telegram { bot_token, chat_id } => {
                let api = match saved.map(|to| &to.transport) {
                    Some(Saved::Telegram { api_url, .. }) => api_url.as_str(),
                    _ => DEFAULT_TELEGRAM_URL,
                };
                Ok(Self::Telegram(
                    clients.of(api != DEFAULT_TELEGRAM_URL),
                    api.to_owned(),
                    required(bot_token, "bot_token")?,
                    required(chat_id, "chat_id")?,
                ))
            }
            Service::Plex {
                server_url,
                section,
                plex_token,
            } => {
                if !form.keeps_token_scope(saved) {
                    return Err(SendError::Refused(
                        "A new server needs its own token".to_owned(),
                    ));
                }
                Ok(Self::Plex(
                    clients.of(true),
                    server_url.clone(),
                    *section,
                    required(plex_token, "plex_token")?,
                ))
            }
            Service::Pushover {
                user_key,
                app_token,
                device,
                sound,
            } => Pushover::new(
                clients,
                &snap.settings.pushover,
                secret(user_key, "user_key"),
                secret(app_token, "app_token"),
                given(device),
                given(sound),
            )
            .map(Self::Pushover),
        }
    }

    /// Sends the message.
    pub async fn send(&self, message: &Outgoing) -> Result<(), SendError> {
        match self {
            Self::Pushover(to) => to.send(message).await,
            Self::Webhook(client, url) => super::webhook::send(client, url, message).await,
            Self::Discord(client, url) => super::discord::send(client, url, message).await,
            Self::Telegram(client, api, token, chat) => {
                super::telegram::send(client, api, token, chat, message).await
            }
            Self::Plex(client, url, section, token) => {
                super::plex::send(client, url, *section, token, message.kind == "test").await
            }
        }
    }

    /// Finds what the service would take in silence: a device it does not know.
    pub async fn check(&self) -> Result<(), SendError> {
        match self {
            Self::Pushover(to) => to.check().await,
            _ => Ok(()),
        }
    }
}

impl Outgoing {
    pub(super) fn text(&self, limit: usize) -> String {
        let text = format!("{}\n{}", self.title, self.body);
        let suffix = self
            .link
            .as_ref()
            .map(|link| format!("\n{} · {link}", self.action))
            .filter(|link| link.encode_utf16().count() < limit)
            .unwrap_or_default();
        // Keep the action whole, even when a title occupies the entire message.
        let mut left = limit - suffix.encode_utf16().count();
        text.chars()
            .take_while(|c| {
                let Some(rem) = left.checked_sub(c.len_utf16()) else {
                    return false;
                };
                left = rem;
                true
            })
            .chain(suffix.chars())
            .collect()
    }
}

pub(super) fn endpoint(text: &str) -> Result<Url, SendError> {
    Url::parse(text)
        .ok()
        .filter(|url| {
            matches!(url.scheme(), "http" | "https")
                && url.username().is_empty()
                && url.password().is_none()
                && url.fragment().is_none()
                && !text.chars().any(char::is_whitespace)
        })
        .ok_or_else(|| SendError::Refused("Invalid notification URL".to_owned()))
}

pub(super) async fn post(
    client: &Outbound,
    url: Url,
    body: serde_json::Value,
) -> Result<Reply, SendError> {
    let payload = Payload {
        content_type: "application/json",
        bytes: body.to_string().into_bytes(),
    };
    deliver(client, Method::POST, url, Some(payload)).await
}

pub(super) async fn deliver(
    client: &Outbound,
    method: Method,
    url: Url,
    body: Option<Payload>,
) -> Result<Reply, SendError> {
    let reply = client
        .send_notification(method, url, body)
        .await
        .map_err(|error| match error {
            outbound::Error::Refused(_) | outbound::Error::BadUrl(_) => {
                SendError::Refused("Notification URL refused".to_owned())
            }
            _ => SendError::Later("The notification service did not answer".to_owned()),
        })?;
    let status = reply.status;
    if status.is_success() {
        return Ok(reply);
    }
    let why = format!("Notification service returned HTTP {}", status.as_u16());
    if status.is_server_error() || matches!(status.as_u16(), 408 | 429) {
        Err(SendError::Later(why))
    } else {
        Err(SendError::Refused(why))
    }
}
