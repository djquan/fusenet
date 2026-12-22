//! A fake Pushover: a real HTTP server on a real socket that takes the messages of one application
//! for the users it knows, checks each as Pushover does, keeps them for a test to read, and
//! misbehaves on request.

use std::io;
use std::net::SocketAddr;
use std::sync::{Mutex, PoisonError};

use axum::body::Body;
use axum::http::{Method, Response, header};
use serde_json::{Value, json};

use crate::web::{Asked, Fake, HttpFaults, Service, json_reply, reply};

/// The most characters each field of a message may have, as Pushover's API says.
const LIMITS: [(&str, usize); 4] = [
    ("message", 1024),
    ("title", 250),
    ("url", 512),
    ("url_title", 100),
];

/// How a [`PushoverServer`] starts.
#[derive(Debug, Clone)]
pub struct PushoverConfig {
    /// The token of the application it knows.
    pub app_token: String,
    /// The key of the user it knows.
    pub user_key: String,
    /// The names of the user's devices.
    pub devices: Vec<String>,
    /// How many messages the application has left this month.
    pub remaining: u32,
    /// Whether a message is refused with the keys it was sent with in the words of the refusal.
    pub quotes_keys: bool,
    /// What is wrong at the start.
    pub faults: HttpFaults,
}

impl PushoverConfig {
    /// A Pushover that knows this application and this user, whose one device is `phone`, with
    /// 10,000 messages left and no faults.
    pub fn new(app_token: impl Into<String>, user_key: impl Into<String>) -> Self {
        Self {
            app_token: app_token.into(),
            user_key: user_key.into(),
            devices: vec!["phone".to_owned()],
            remaining: 10_000,
            quotes_keys: false,
            faults: HttpFaults::default(),
        }
    }
}

/// A message Pushover took.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushedMessage {
    fields: Vec<(String, String)>,
}

impl PushedMessage {
    /// What the request gave the field `name`: `message`, `title`, `url`, `sound`.
    pub fn field(&self, name: &str) -> Option<&str> {
        let found = self.fields.iter().find(|(known, _)| known == name);
        found.map(|(_, value)| value.as_str())
    }
}

struct Desk {
    config: PushoverConfig,
    taken: Mutex<Vec<PushedMessage>>,
}

/// A fake Pushover on `127.0.0.1` at a port the system picks.
///
/// It serves `POST /1/messages.json` and `POST /1/users/validate.json`. A message is refused with
/// `400` and Pushover's words for a token, a user or a device it does not know, for no message,
/// and for a field that is too long, and with `429` when none are left this month. Every request
/// is subject to the [`HttpFaults`]: one whose answer is lost was taken.
pub struct PushoverServer {
    fake: Fake<Desk>,
}

impl PushoverServer {
    /// Binds a port and starts serving.
    pub async fn start(mut config: PushoverConfig) -> io::Result<Self> {
        let faults = std::mem::take(&mut config.faults);
        let desk = Desk {
            config,
            taken: Mutex::default(),
        };
        let fake = Fake::start(desk, faults).await?;
        Ok(Self { fake })
    }

    /// The address it listens on.
    pub fn addr(&self) -> SocketAddr {
        self.fake.addr()
    }

    /// `http://127.0.0.1:PORT`, which is what `[pushover] url` points at.
    pub fn url(&self) -> String {
        self.fake.url()
    }

    /// The messages it took, in order.
    pub fn messages(&self) -> Vec<PushedMessage> {
        let taken = &self.fake.service().taken;
        taken.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Replaces the faults. The next request sees the new set.
    pub fn set_faults(&self, faults: HttpFaults) {
        self.fake.set_faults(faults);
    }

    /// The path of every request received so far, in order, whatever it was answered with.
    pub fn requests(&self) -> Vec<String> {
        self.fake.requests()
    }

    /// Stops listening, wakes a request that is held, and waits until the server has stopped.
    pub async fn shutdown(self) {
        self.fake.shutdown().await;
    }
}

impl Desk {
    /// The field that is wrong with who sends or who is sent to, and Pushover's words for it.
    fn stranger(&self, asked: &Asked) -> Option<(&'static str, &'static str)> {
        if asked.field("token") != Some(self.config.app_token.as_str()) {
            return Some(("token", "application token is invalid"));
        }
        if asked.field("user") != Some(self.config.user_key.as_str()) {
            return Some((
                "user",
                "user identifier is not a valid user, group, or subscribed user key",
            ));
        }
        None
    }

    fn knows_a_device_of(&self, names: &str) -> bool {
        names
            .split(',')
            .any(|name| self.config.devices.iter().any(|known| known == name))
    }
}

impl Service for Desk {
    fn answer(&self, _origin: &str, asked: &Asked) -> Response<Body> {
        let messages = match asked.path.as_str() {
            "/1/messages.json" => true,
            "/1/users/validate.json" => false,
            _ => return self.error(404),
        };
        if asked.method != Method::POST {
            return self.error(405);
        }
        if let Some((field, words)) = self.stranger(asked) {
            return refused(field, words);
        }
        let device = asked.field("device").unwrap_or_default();
        if !messages {
            if !device.is_empty() && !self.knows_a_device_of(device) {
                return refused("device", "device name is not valid for user");
            }
            return json_reply(
                200,
                &json!({
                    "status": 1,
                    "group": 0,
                    "devices": self.config.devices,
                    "licenses": ["Android"],
                    "request": REQUEST,
                }),
            );
        }
        if self.config.quotes_keys {
            let key = |name| asked.field(name).unwrap_or_default();
            let words = format!("no message by {} to {}", key("token"), key("user"));
            return refused("message", &words);
        }
        if asked.field("message").unwrap_or_default().is_empty() {
            return refused("message", "message cannot be blank");
        }
        for (field, limit) in LIMITS {
            let long = asked.field(field).map_or(0, |text| text.chars().count()) > limit;
            if long {
                return refused(
                    field,
                    &format!("{field} is too long (maximum is {limit} characters)"),
                );
            }
        }
        let mut taken = self.taken.lock().unwrap_or_else(PoisonError::into_inner);
        let sent = u32::try_from(taken.len()).unwrap_or(u32::MAX);
        if sent >= self.config.remaining {
            return self.error(429);
        }
        taken.push(PushedMessage {
            fields: asked.form.clone(),
        });
        let left = (self.config.remaining - sent - 1).to_string();
        reply(
            200,
            &[
                (header::CONTENT_TYPE, "application/json; charset=utf-8"),
                (
                    header::HeaderName::from_static("x-limit-app-remaining"),
                    &left,
                ),
            ],
            json!({ "status": 1, "request": REQUEST })
                .to_string()
                .into_bytes(),
        )
    }

    fn error(&self, status: u16) -> Response<Body> {
        let words = match status {
            429 => "application is over its monthly message limit",
            404 => "not found",
            _ => "something went wrong",
        };
        json_reply(
            status,
            &json!({ "status": 0, "errors": [words], "request": REQUEST }),
        )
    }
}

/// The id Pushover gives each request.
const REQUEST: &str = "647d2300-702c-4b38-8b2f-d56326ae460b";

fn refused(field: &str, words: &str) -> Response<Body> {
    let mut document = json!({ "errors": [words], "status": 0, "request": REQUEST });
    document[field] = Value::from("invalid");
    json_reply(400, &document)
}
