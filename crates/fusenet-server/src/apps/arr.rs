//! The client of Sonarr's, Radarr's and Lidarr's API, for the few calls a sync makes: the status,
//! and the list, schema, create, update, delete and test of indexers and download clients.
//!
//! Every call goes through the outbound client of `Purpose::App` (HP12): the operator typed the
//! address, so a private one is fine, and no redirect is followed. The client has no way to set a
//! header, so the key goes in the query as `apikey`, which these apps accept as they accept
//! `X-Api-Key`, and which every log line has redacted by value and by name.

use fusenet_config::{AppKind, HttpUrl};
use serde_json::Value;

use crate::domain::appsync::{Facts, facts};
use crate::outbound::{BodyCap, Error, Method, Outbound, Payload, Reply, StatusCode, Url};
use crate::plain::Phrase;
use crate::redact::blank_named;

/// Which list of an app a call is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resource {
    /// The indexers.
    Indexer,
    /// The download clients.
    Client,
}

impl Resource {
    const fn path(self) -> &'static str {
        match self {
            Self::Indexer => "indexer",
            Self::Client => "downloadclient",
        }
    }

    /// The provider fusenet is: a Newznab indexer, a SABnzbd client.
    pub const fn implementation(self) -> &'static str {
        match self {
            Self::Indexer => "Newznab",
            Self::Client => "Sabnzbd",
        }
    }

    const fn noun(self) -> &'static str {
        match self {
            Self::Indexer => "indexer",
            Self::Client => "download client",
        }
    }
}

/// Why a call to an app did not give what it asked for. Each message is for a person to read, and
/// holds no key.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ArrError {
    /// Nothing answered, or the address is not one a call may go to.
    #[error("{0}")]
    Unreachable(String),
    /// The app answered 401 or 403.
    #[error("{app} did not accept the API key. Copy it from Settings, General in {app}.")]
    BadKey {
        /// The app's name.
        app: &'static str,
    },
    /// Something answered, and it is not the app that was asked for, or not as that app does.
    #[error("{0}")]
    NotThatApp(String),
    /// The app refused, with its own words.
    #[error("{0}")]
    Rejected(String),
}

/// What `system/status` says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    /// The app's version.
    pub version: String,
}

/// An app, as a sync reaches it.
#[derive(Debug, Clone)]
pub struct Arr {
    out: Outbound,
    root: String,
    key: String,
    facts: &'static Facts,
}

impl Arr {
    /// The app of `kind` at `url` (its address as the settings have it, a path included), reached
    /// with `key`.
    pub fn new(out: Outbound, kind: AppKind, url: &HttpUrl, key: &str) -> Self {
        let facts = facts(kind);
        Self {
            out,
            root: format!("{}{}", url.as_str(), facts.api_root),
            key: key.to_owned(),
            facts,
        }
    }

    fn app(&self) -> &'static str {
        self.facts.app_name
    }

    /// The app's own answer to `system/status`, checked to be this kind of app.
    pub async fn status(&self) -> Result<Status, ArrError> {
        let body = self.call(Method::GET, "system/status", &[], None).await?;
        let name = body.get("appName").and_then(Value::as_str);
        if name != Some(self.app()) {
            return Err(ArrError::NotThatApp(match name {
                Some(other) => {
                    format!("That address is {}, not {}.", clip(other), self.app())
                }
                None => format!(
                    "That address does not answer as {} does. Check the address, and the URL base if {} has one.",
                    self.app(),
                    self.app()
                ),
            }));
        }
        Ok(Status {
            version: body
                .get("version")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
        })
    }

    /// The schema's entry for the provider fusenet is, a new entry as the app would start it.
    pub async fn schema(&self, resource: Resource) -> Result<Value, ArrError> {
        let schema = self
            .call(
                Method::GET,
                &format!("{}/schema", resource.path()),
                &[],
                None,
            )
            .await?;
        schema
            .as_array()
            .and_then(|all| {
                all.iter().find(|entry| {
                    entry.get("implementation").and_then(Value::as_str)
                        == Some(resource.implementation())
                })
            })
            .cloned()
            .ok_or_else(|| {
                ArrError::NotThatApp(format!(
                    "{} has no {} provider to add.",
                    self.app(),
                    resource.implementation()
                ))
            })
    }

    /// Everything the app has of this kind, the user's as well as fusenet's.
    pub async fn list(&self, resource: Resource) -> Result<Vec<Value>, ArrError> {
        match self.call(Method::GET, resource.path(), &[], None).await? {
            Value::Array(all) => Ok(all),
            _ => Err(ArrError::NotThatApp(format!(
                "{} did not list its {}s as a list.",
                self.app(),
                resource.noun()
            ))),
        }
    }

    /// Adds `body`, as the app's page does when it saves. The app tests it first, so an entry
    /// that cannot work is refused with the reason. Gives the entry as the app made it.
    pub async fn create(&self, resource: Resource, body: &Value) -> Result<Value, ArrError> {
        self.call(
            Method::POST,
            resource.path(),
            &[("forceSave", "true")],
            Some(body),
        )
        .await
    }

    /// Replaces entry `id` with `body`, tested as a new one is.
    pub async fn update(&self, resource: Resource, id: i64, body: &Value) -> Result<(), ArrError> {
        self.call(
            Method::PUT,
            &format!("{}/{id}", resource.path()),
            &[("forceSave", "true")],
            Some(body),
        )
        .await
        .map(drop)
    }

    /// Removes entry `id`. An entry that is not there is gone, as asked.
    pub async fn delete(&self, resource: Resource, id: i64) -> Result<(), ArrError> {
        let path = format!("{}/{id}", resource.path());
        let reply = self.send(Method::DELETE, &path, &[], None).await?;
        if reply.status == StatusCode::NOT_FOUND {
            return Ok(());
        }
        self.judge(&path, reply).map(drop)
    }

    /// The app's own test of an entry: it connects as it would to use it.
    pub async fn test(&self, resource: Resource, body: &Value) -> Result<(), ArrError> {
        self.call(
            Method::POST,
            &format!("{}/test", resource.path()),
            &[],
            Some(body),
        )
        .await
        .map(drop)
    }

    pub(super) async fn call(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, &str)],
        body: Option<&Value>,
    ) -> Result<Value, ArrError> {
        let reply = self.send(method, path, query, body).await?;
        self.judge(path, reply)
    }

    async fn send(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, &str)],
        body: Option<&Value>,
    ) -> Result<Reply, ArrError> {
        let mut url = Url::parse(&format!("{}/{path}", self.root))
            .map_err(|_| ArrError::Unreachable(Phrase::NotAnAddress.to_string()))?;
        {
            let mut pairs = url.query_pairs_mut();
            pairs.append_pair("apikey", &self.key);
            for (name, value) in query {
                pairs.append_pair(name, value);
            }
        }
        let payload = body.map(|body| Payload {
            content_type: "application/json",
            bytes: body.to_string().into_bytes(),
        });
        self.out
            .send(method, url.as_str(), payload, BodyCap::App)
            .await
            .map_err(|error| self.unreachable(&error))
    }

    /// The words of a call that got no answer (`plain.rs`), with the next step when there is one.
    fn unreachable(&self, error: &Error) -> ArrError {
        let app = self.app();
        let phrase = error.plain(app);
        let next = match &phrase {
            Phrase::NothingAnswers { .. }
            | Phrase::NoAnswer { .. }
            | Phrase::Unreachable { .. } => {
                format!(" Is {app} running?")
            }
            Phrase::NoSuchName { .. } => " Check the address.".to_owned(),
            Phrase::NotTls { .. } => " Try the address with http, not https.".to_owned(),
            _ => String::new(),
        };
        ArrError::Unreachable(format!("{phrase}{next}"))
    }

    fn judge(&self, path: &str, reply: Reply) -> Result<Value, ArrError> {
        let status = reply.status;
        if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
            return Err(ArrError::BadKey { app: self.app() });
        }
        if status.is_redirection() {
            let to = reply
                .headers
                .get("location")
                .and_then(|value| value.to_str().ok())
                .map(clip);
            return Err(ArrError::NotThatApp(format!(
                "{} answered with a redirect ({}){}. fusenet does not follow redirects: give the address it redirects to.",
                self.app(),
                status.as_u16(),
                to.map(|to| format!(" to {to}")).unwrap_or_default()
            )));
        }
        if status == StatusCode::NOT_FOUND && !path.starts_with("system") {
            return Err(ArrError::Rejected(format!(
                "{} has no {path}: it is gone, or this is not {}.",
                self.app(),
                self.app()
            )));
        }
        if status.is_success() {
            if reply.body.iter().all(u8::is_ascii_whitespace) {
                return Ok(Value::Null);
            }
            return serde_json::from_slice(&reply.body).map_err(|_| {
                ArrError::NotThatApp(format!(
                    "That address did not answer as {} does: what came back is not JSON. Check the address, and the URL base if {} has one.",
                    self.app(),
                    self.app()
                ))
            });
        }
        Err(ArrError::Rejected(refusal(&reply.body).unwrap_or_else(
            || format!("{} answered HTTP {}.", self.app(), status.as_u16()),
        )))
    }
}

/// The most reasons of one refusal that are kept. An app gives one for each field it finds wrong.
const MOST_REASONS: usize = 5;

/// The most characters of each thing an app says that are kept: the page prints them.
const LONGEST: usize = 300;

/// What an app says, with no key of a URL in it, cut to what a person reads.
fn clip(text: &str) -> String {
    blank_named(text).chars().take(LONGEST).collect()
}

/// What an app says when it refuses: a list of validation failures, or one message. It may name
/// the URL of a call it made to fusenet, whose key goes.
fn refusal(body: &[u8]) -> Option<String> {
    let body: Value = serde_json::from_slice(body).ok()?;
    let one = |value: &Value| {
        let message = value
            .get("errorMessage")
            .or_else(|| value.get("message"))
            .and_then(Value::as_str)?;
        Some(match value.get("propertyName").and_then(Value::as_str) {
            Some(name) if !name.is_empty() => format!("{}: {}", clip(name), clip(message)),
            _ => clip(message),
        })
    };
    let said: Vec<String> = match &body {
        Value::Array(all) => all.iter().filter_map(one).take(MOST_REASONS).collect(),
        other => one(other).into_iter().collect(),
    };
    (!said.is_empty()).then(|| said.join("; "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_is_the_apps_own_words_whichever_shape_it_uses() {
        let validation = br#"[{"propertyName":"BaseUrl","errorMessage":"Unable to connect to indexer","severity":"error"},{"propertyName":"","errorMessage":"Second thing"}]"#;
        assert_eq!(
            refusal(validation).as_deref(),
            Some("BaseUrl: Unable to connect to indexer; Second thing")
        );
        assert_eq!(
            refusal(br#"{"message":"Not Found"}"#).as_deref(),
            Some("Not Found")
        );
        assert_eq!(refusal(b"<html>"), None);
        assert_eq!(refusal(b"[]"), None);
        let long = format!(r#"{{"message":"{}"}}"#, "x".repeat(1000));
        assert_eq!(refusal(long.as_bytes()).unwrap().len(), 300);
    }
}
