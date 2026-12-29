//! Pushover (<https://pushover.net/api>): a message is a form posted to `/1/messages.json` with the
//! token of the operator's application and the key of a user or a group.
//!
//! ```text
//!   status 1             ─► sent
//!   a 4xx                ─► refused: it would be again, and an address that repeats them is blocked
//!   a 5xx, no answer, or
//!   an answer that is not
//!   Pushover's           ─► later
//! ```

use fusenet_config::{DEFAULT_PUSHOVER_URL, PushoverApi, Secret};
use serde::Deserialize;

use super::transport::{Clients, Outgoing, SendError};
use crate::domain::notice::{cut, plain};
use crate::outbound::{self, BodyCap, Method, Outbound, Payload, Reply};
use crate::plain::Phrase;
use crate::redact::Redactor;

/// The most characters Pushover takes in each field. It counts characters, not bytes.
const TITLE: usize = 250;
const MESSAGE: usize = 1_024;
const LINK: usize = 512;

/// The most characters of Pushover's own words that a sentence quotes.
const QUOTED: usize = 200;

const WHAT: &str = "Pushover";

/// The sounds Pushover has, by the name a message gives and the one its app shows. A user may add
/// others.
pub const SOUNDS: [(&str, &str); 23] = [
    ("pushover", "Pushover"),
    ("bike", "Bike"),
    ("bugle", "Bugle"),
    ("cashregister", "Cash Register"),
    ("classical", "Classical"),
    ("cosmic", "Cosmic"),
    ("falling", "Falling"),
    ("gamelan", "Gamelan"),
    ("incoming", "Incoming"),
    ("intermission", "Intermission"),
    ("magic", "Magic"),
    ("mechanical", "Mechanical"),
    ("pianobar", "Piano Bar"),
    ("siren", "Siren"),
    ("spacealarm", "Space Alarm"),
    ("tugboat", "Tug Boat"),
    ("alien", "Alien Alarm (long)"),
    ("climb", "Climb (long)"),
    ("persistent", "Persistent (long)"),
    ("echo", "Pushover Echo (long)"),
    ("updown", "Up Down (long)"),
    ("vibrate", "Vibrate Only"),
    ("none", "None (silent)"),
];

/// One user or group, and the application that writes to them.
#[derive(Debug, Clone)]
pub struct Pushover {
    client: Outbound,
    url: String,
    user_key: Secret,
    app_token: Secret,
    device: Option<String>,
    sound: Option<String>,
}

/// What Pushover answers, of which only this is read.
#[derive(Deserialize)]
struct Answer {
    status: i64,
    #[serde(default)]
    errors: Vec<String>,
    /// `invalid` when the user key is what is wrong, or the device.
    user: Option<serde_json::Value>,
    /// The same of the application token.
    token: Option<serde_json::Value>,
}

impl Pushover {
    /// The user at the Pushover of `api`. Refused without both keys.
    pub fn new(
        clients: &Clients,
        api: &PushoverApi,
        user_key: Option<Secret>,
        app_token: Option<Secret>,
        device: Option<String>,
        sound: Option<String>,
    ) -> Result<Self, SendError> {
        let missing = |what: &str| SendError::Refused(format!("There is no {what}."));
        Ok(Self {
            client: clients.of(api.url != DEFAULT_PUSHOVER_URL),
            url: api.url.clone(),
            user_key: user_key.ok_or_else(|| missing("user key"))?,
            app_token: app_token.ok_or_else(|| missing("application token"))?,
            device,
            sound,
        })
    }

    /// Sends the message, cut to what Pushover takes.
    pub async fn send(&self, message: &Outgoing) -> Result<(), SendError> {
        let mut fields = fields_of(message);
        fields.extend(self.device.iter().map(|name| ("device", name.clone())));
        fields.extend(self.sound.iter().map(|name| ("sound", name.clone())));
        self.post("/1/messages.json", fields).await
    }

    /// Whether Pushover knows the device. A message to one it does not know goes to every device,
    /// with no word of it. The keys need no check of their own: a message is refused for them.
    pub async fn check(&self) -> Result<(), SendError> {
        let Some(names) = &self.device else {
            return Ok(());
        };
        for name in names.split(',') {
            let fields = vec![("device", name.to_owned())];
            self.post("/1/users/validate.json", fields).await?;
        }
        Ok(())
    }

    async fn post(
        &self,
        path: &str,
        mut fields: Vec<(&'static str, String)>,
    ) -> Result<(), SendError> {
        fields.push(("token", self.app_token.expose().to_owned()));
        fields.push(("user", self.user_key.expose().to_owned()));
        let body = serde_urlencoded::to_string(&fields)
            .map_err(|_| SendError::Refused("The message cannot be sent.".to_owned()))?;
        let payload = Payload {
            content_type: "application/x-www-form-urlencoded",
            bytes: body.into_bytes(),
        };
        let url = format!("{}{path}", self.url);
        let answer = self
            .client
            .send(Method::POST, url, Some(payload), BodyCap::Notify)
            .await;
        match answer {
            Ok(reply) => {
                let keys = Redactor::new();
                keys.replace([self.user_key.expose(), self.app_token.expose()]);
                judge(&reply, &keys)
            }
            Err(error) => {
                let why = error.plain(WHAT).to_string();
                Err(match error {
                    outbound::Error::Refused(_) | outbound::Error::BadUrl(_) => {
                        SendError::Refused(why)
                    }
                    _ => SendError::Later(why),
                })
            }
        }
    }
}

/// The fields of a message that no key is in. A link that is too long is left out: a part of one
/// goes nowhere.
fn fields_of(message: &Outgoing) -> Vec<(&'static str, String)> {
    let mut fields = vec![
        ("title", cut(&message.title, TITLE)),
        ("message", cut(&message.body, MESSAGE)),
        ("timestamp", message.at.secs().to_string()),
    ];
    let link = message.link.as_ref();
    if let Some(link) = link.filter(|link| link.chars().count() <= LINK) {
        fields.push(("url", link.clone()));
        fields.push(("url_title", message.action.to_owned()));
    }
    fields
}

/// What the answer comes to, with none of the `keys` in it.
fn judge(reply: &Reply, keys: &Redactor) -> Result<(), SendError> {
    let status = reply.status;
    let answer: Option<Answer> = serde_json::from_slice(&reply.body).ok();
    if status.is_client_error() {
        return Err(SendError::Refused(refusal(answer, status.as_u16(), keys)));
    }
    match answer {
        Some(answer) if status.is_success() && answer.status == 1 => Ok(()),
        Some(answer) if status.is_success() => Err(SendError::Refused(refusal(
            Some(answer),
            status.as_u16(),
            keys,
        ))),
        None if status.is_success() => {
            let what = WHAT.to_owned();
            Err(SendError::Later(Phrase::Unreadable { what }.to_string()))
        }
        _ => Err(SendError::Later(answered(None, status.as_u16()))),
    }
}

/// The refusal in the words of the form, or in Pushover's own.
fn refusal(answer: Option<Answer>, status: u16, keys: &Redactor) -> String {
    let Some(answer) = answer else {
        return answered(None, status);
    };
    let said = cut(&keys.redact(&plain(&answer.errors.join(", "))), QUOTED);
    let invalid = |value: Option<serde_json::Value>| {
        value.is_some_and(|value| value.as_str().is_some_and(|word| word.contains("invalid")))
    };
    if invalid(answer.token) {
        "The application token is not valid.".to_owned()
    } else if said.contains("device name") {
        "The device is not one of this user.".to_owned()
    } else if invalid(answer.user) {
        "The user key is not valid.".to_owned()
    } else {
        answered(Some(said).filter(|said| !said.is_empty()), status)
    }
}

fn answered(text: Option<String>, status: u16) -> String {
    Phrase::Answered {
        what: WHAT.to_owned(),
        text,
        status,
    }
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::Timestamp;
    use crate::outbound::{HeaderMap, StatusCode};

    fn message(title: &str, body: &str, link: Option<String>) -> Outgoing {
        Outgoing {
            kind: "test",
            action: "Open fusenet",
            title: title.to_owned(),
            body: body.to_owned(),
            link,
            at: Timestamp::from_secs(1_700_000_000),
        }
    }

    fn field<'a>(fields: &'a [(&'static str, String)], name: &str) -> Option<&'a str> {
        let found = fields.iter().find(|(known, _)| *known == name);
        found.map(|(_, value)| value.as_str())
    }

    #[test]
    fn a_message_is_cut_to_pushovers_limits_by_characters_and_not_by_bytes() {
        let fits = message(&"é".repeat(250), &"👩".repeat(1_024), None);
        let fields = fields_of(&fits);
        assert_eq!(field(&fields, "title"), Some(fits.title.as_str()));
        assert_eq!(field(&fields, "message"), Some(fits.body.as_str()));
        let long = message(&"é".repeat(251), &"👩".repeat(1_025), None);
        let fields = fields_of(&long);
        for (name, limit) in [("title", 250), ("message", 1_024)] {
            let value = field(&fields, name).unwrap();
            assert_eq!(value.chars().count(), limit, "{name}");
            assert!(value.ends_with('…'), "{name}");
        }
    }

    #[test]
    fn a_link_is_sent_whole_or_not_at_all() {
        let site = "https://fusenet.example/";
        let fits = format!("{site}{}", "a".repeat(512 - site.len()));
        let fields = fields_of(&message("t", "b", Some(fits.clone())));
        assert_eq!(field(&fields, "url"), Some(fits.as_str()));
        let fields = fields_of(&message("t", "b", Some(format!("{fits}a"))));
        assert_eq!(
            (field(&fields, "url"), field(&fields, "url_title")),
            (None, None)
        );
    }

    #[test]
    fn a_4xx_is_refused_in_the_words_of_the_form_and_anything_else_that_is_not_taken_is_later() {
        let judged = |status: u16, body: &str| {
            let reply = Reply {
                status: StatusCode::from_u16(status).unwrap(),
                headers: HeaderMap::new(),
                body: body.as_bytes().to_vec(),
            };
            judge(&reply, &Redactor::new())
        };
        let refused = |why: &str| Err(SendError::Refused(why.to_owned()));
        let later = |why: &str| Err(SendError::Later(why.to_owned()));
        assert_eq!(judged(200, r#"{"status":1,"request":"x"}"#), Ok(()));
        for (status, body, why) in [
            (
                400,
                r#"{"token":"invalid","errors":["application token is invalid"],"status":0}"#,
                "The application token is not valid.",
            ),
            (
                400,
                r#"{"user":"invalid","errors":["user identifier is not a valid user"],"status":0}"#,
                "The user key is not valid.",
            ),
            (
                400,
                r#"{"device":"invalid","errors":["device name is not valid for user"],"status":0}"#,
                "The device is not one of this user.",
            ),
            (
                400,
                r#"{"message":"cannot be blank","errors":["message\u202e cannot\nbe blank"],"status":0}"#,
                "Pushover answered with an error: message cannot be blank.",
            ),
            (
                429,
                r#"{"errors":["application is over its monthly message limit"],"status":0}"#,
                "Pushover answered with an error: application is over its monthly message limit.",
            ),
            (403, "<html>", "Pushover answered with an error (HTTP 403)."),
            (
                200,
                r#"{"status":0,"errors":[]}"#,
                "Pushover answered with an error (HTTP 200).",
            ),
        ] {
            assert_eq!(judged(status, body), refused(why), "{status} {body}");
        }
        let unreadable = "Pushover sent an answer that cannot be read.";
        assert_eq!(judged(200, "<html>Sign in to the WiFi"), later(unreadable));
        for status in [302, 500, 503] {
            let why = format!("Pushover answered with an error (HTTP {status}).");
            assert_eq!(judged(status, r#"{"status":0}"#), later(&why));
        }
    }
}
