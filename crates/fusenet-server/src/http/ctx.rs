//! One request as a handler sees it: the settings it was judged by, where it came from, and
//! whether it may use the UI (HP8).

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{HeaderMap, HeaderValue, Method, Response, StatusCode, header};
use fusenet_config::AuthMode;

use super::auth::host::host_name;
use super::auth::proxy::Client;
use super::auth::session::{self, Standing};
use super::reply;
use super::router::Routed;
use super::ui::{Chrome, csrf};
use crate::app::AppState;
use crate::domain::Timestamp;
use crate::settings::Snapshot;

/// The most a form's body may hold, and how long reading it may take. A form is a few hundred
/// bytes; the router reads no body but `/api`'s, so these bound the others.
const FORM_LIMIT: usize = 64 * 1024;
const FORM_TIME: Duration = Duration::from_secs(10);

/// The most a JSON body may hold: a list of releases to grab, each a few hundred bytes when a
/// client sends back what a search gave it.
const JSON_LIMIT: usize = 1 << 20;

/// How a request got to the UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    /// Not at all.
    Nobody,
    /// With the cookie of a session; the hash is its row.
    Session([u8; 32]),
    /// By its address, under `auth = local_bypass`.
    Bypass,
    /// By the user a trusted proxy named, under `auth = external`.
    External(String),
}

impl Entry {
    pub fn is_somebody(&self) -> bool {
        *self != Self::Nobody
    }
}

/// A request, with what it is judged by.
pub struct Ctx {
    pub app: AppState,
    pub snap: Arc<Snapshot>,
    pub request: Routed,
    pub client: Client,
}

impl Ctx {
    pub fn new(app: &AppState, request: Routed) -> Self {
        let snap = app.snapshot();
        let client = Client::of(
            request.peer,
            &request.head.headers,
            &snap.settings.web.trusted_proxies,
        );
        Self {
            app: app.clone(),
            snap,
            request,
            client,
        }
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.request
            .head
            .headers
            .get(name)
            .and_then(|value| value.to_str().ok())
    }

    pub fn is_post(&self) -> bool {
        self.request.head.method == Method::POST
    }

    /// Whether the TCP peer is a proxy the settings trust.
    fn peer_is_trusted(&self) -> bool {
        self.snap
            .settings
            .web
            .trusted_proxies
            .iter()
            .any(|range| range.contains(self.client.peer))
    }

    /// The peer, when the request carries forwarded headers and the peer is not a proxy the
    /// settings trust: a request that a proxy touched and the settings do not believe.
    pub fn untrusted_forwarder(&self) -> Option<std::net::IpAddr> {
        (self.client.forwarded && !self.peer_is_trusted()).then_some(self.client.peer)
    }

    /// The name the client addressed: `Host`, or `X-Forwarded-Host` when a trusted proxy says so.
    pub fn host(&self) -> &str {
        let forwarded = self
            .peer_is_trusted()
            .then(|| self.header("x-forwarded-host"))
            .flatten()
            .and_then(|value| value.split(',').next())
            .map(str::trim);
        forwarded
            .or_else(|| self.header("host"))
            .or_else(|| self.request.head.uri.authority().map(|a| a.as_str()))
            .unwrap_or("")
    }

    /// The `url_base` when the request carried it, else nothing: a link that goes back to the
    /// client stays in the addressing the client used, so a proxy that strips the base works.
    pub fn prefix(&self) -> &str {
        let carried = self.request.head.uri.path().len() != self.request.path().len();
        if carried {
            self.app.startup().url_base.as_str()
        } else {
            ""
        }
    }

    /// `path` as the client should be sent to it.
    pub fn at(&self, path: &str) -> String {
        format!("{}{path}", self.prefix())
    }

    /// Where a link back to fusenet should point: `public_url` when the settings have it, else the
    /// address this request used, in the form it used (with the base path only if it carried it).
    pub fn address(&self) -> String {
        match &self.snap.settings.web.public_url {
            Some(url) => url.as_str().trim_end_matches('/').to_owned(),
            None => {
                let scheme = if self.secure() { "https" } else { "http" };
                let host = match self.host() {
                    "" => self.app.startup().listen.to_string(),
                    host => host.to_owned(),
                };
                format!("{scheme}://{host}{}", self.prefix())
            }
        }
    }

    /// The cookie's `Path`.
    pub fn cookie_path(&self) -> &str {
        match self.app.startup().url_base.as_str() {
            "" => "/",
            base => base,
        }
    }

    /// Whether the site is served over HTTPS, so its cookie is `Secure`.
    pub fn secure(&self) -> bool {
        if self.app.startup().tls {
            return true;
        }
        if let Some(url) = &self.snap.settings.web.public_url {
            return url.is_https();
        }
        self.peer_is_trusted()
            && self
                .header("x-forwarded-proto")
                .is_some_and(|proto| proto.eq_ignore_ascii_case("https"))
    }

    /// Whether `auth = local_bypass` could let this request in by its address.
    pub fn bypass_eligible(&self) -> bool {
        self.snap.settings.web.auth == AuthMode::LocalBypass
            && self.client.is_local(&self.snap.settings.web.local_networks)
    }

    /// Whether the `Host` header is checked for a request that reaches the UI (HP8): while no
    /// password is set, and for a request whose address is its only credential.
    pub fn host_is_checked(&self) -> bool {
        !self.snap.password_set() || self.bypass_eligible()
    }

    /// The 403 page for a `Host` the allow-list does not accept, or `None` if the request may
    /// go on.
    pub fn refuse_host(&self) -> Option<Response<Body>> {
        if !self.host_is_checked() || self.snap.hosts.allows(self.host()) {
            return None;
        }
        let shown = host_name(self.host()).unwrap_or_else(|| "(none)".to_owned());
        self.app.refused(
            self.client.ip,
            &format!("a request for the host {shown} was refused"),
        );
        Some(reply::html(
            StatusCode::FORBIDDEN,
            crate::http::pages::refused(
                &Chrome::bare(self),
                &shown,
                &self.app.startup().config_path,
            ),
        ))
    }

    /// How the request got to the UI, if it did. The future owns what it needs, so a handler may
    /// hold it across other awaits: the request's body is not `Sync`, and a borrow of the whole
    /// request could not be held.
    pub fn entry(&self) -> impl Future<Output = Entry> + Send + use<> {
        let early = self.early_entry();
        let hash = self.session_hash();
        let app = self.app.clone();
        async move {
            if let Some(entry) = early {
                return entry;
            }
            match hash {
                Some(hash) if lookup_session(&app, hash).await => Entry::Session(hash),
                _ => Entry::Nobody,
            }
        }
    }

    fn early_entry(&self) -> Option<Entry> {
        early_entry(&self.snap, &self.client, &self.request.head.headers)
    }

    /// The hash of the session token in the request's cookies, if one is shaped like a token.
    fn session_hash(&self) -> Option<[u8; 32]> {
        let cookies = self
            .request
            .head
            .headers
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok());
        session::token_hash(session::from_cookies(cookies)?)
    }

    /// Whether the request carries a cookie shaped like a session's: a browser of this site whose
    /// session has ended, or one that never had one.
    pub fn carries_a_session_cookie(&self) -> bool {
        self.session_hash().is_some()
    }

    /// Whether a request that changes state came from this site's own page: its `Origin`, or
    /// failing that its `Referer`, names the host the request was sent to. A cross-site form
    /// post carries the other site's. A request with neither header is not from a browser's
    /// cross-site post, and passes.
    pub fn same_origin(&self) -> bool {
        let named = |value: &str| {
            let rest = value.split_once("://")?.1;
            Some(
                rest.split(['/', '?', '#'])
                    .next()
                    .unwrap_or("")
                    .to_ascii_lowercase(),
            )
        };
        let host = self.host().to_ascii_lowercase();
        if let Some(origin) = self.header("origin") {
            return named(origin).is_some_and(|name| name == host);
        }
        match self.header("referer") {
            Some(referer) => named(referer).is_some_and(|name| name == host),
            None => true,
        }
    }

    /// The 403 for a state change that is not from this site.
    pub fn refuse_origin() -> Response<Body> {
        reply::text(
            StatusCode::FORBIDDEN,
            "this request did not come from this site's own page",
        )
    }

    /// A 429 for a source that has failed too often.
    pub fn too_many(wait: Duration) -> Response<Body> {
        Self::retry_after(
            reply::text(
                StatusCode::TOO_MANY_REQUESTS,
                "too many failed attempts; wait a minute and try again",
            ),
            wait,
        )
    }

    /// `response` with the `Retry-After` of a wait.
    pub fn retry_after(mut response: Response<Body>, wait: Duration) -> Response<Body> {
        let seconds = wait.as_secs().max(1);
        if let Ok(value) = HeaderValue::from_str(&seconds.to_string()) {
            response.headers_mut().insert(header::RETRY_AFTER, value);
        }
        response
    }

    /// Whether the request's body is a urlencoded form.
    fn is_urlencoded(&self) -> bool {
        self.header(header::CONTENT_TYPE.as_str())
            .is_some_and(|value| {
                value.split(';').next().is_some_and(|kind| {
                    kind.trim()
                        .eq_ignore_ascii_case("application/x-www-form-urlencoded")
                })
            })
    }

    /// The 403 for a state change that carries no token of its visitor.
    pub fn refuse_token() -> Response<Body> {
        reply::text(
            StatusCode::FORBIDDEN,
            "this page is out of date or did not come from this site: reload it and try again",
        )
    }

    /// The gate of every state change a visitor makes through the UI: the request came from
    /// this site's own page (`Origin` or `Referer`), and it carries `who`'s CSRF token, in the
    /// `X-CSRF-Token` header, which htmx adds to each request, or in a form's `csrf` field.
    /// Returns the form's fields, or none when the body is no form. A call by key never comes
    /// here: it carries no cookie to ride on.
    pub async fn guarded_post(
        &mut self,
        who: &Entry,
    ) -> Result<Vec<(String, String)>, Response<Body>> {
        if !self.same_origin() {
            return Err(Self::refuse_origin());
        }
        let fields = if self.is_urlencoded() {
            self.form().await?
        } else {
            Vec::new()
        };
        let offered = self
            .header("x-csrf-token")
            .unwrap_or_else(|| field(&fields, "csrf"));
        if csrf::accepts(self.snap.keys.api_key(), who, offered) {
            Ok(fields)
        } else {
            Err(Self::refuse_token())
        }
    }

    /// The fields of a urlencoded form body: at most 64 KiB, in at most 10 seconds.
    pub async fn form(&mut self) -> Result<Vec<(String, String)>, Response<Body>> {
        let declared = self
            .header(header::CONTENT_LENGTH.as_str())
            .and_then(|value| value.parse::<usize>().ok());
        if declared.is_some_and(|len| len > FORM_LIMIT) {
            return Err(reply::text(
                StatusCode::PAYLOAD_TOO_LARGE,
                "the form is too large",
            ));
        }
        if !self.is_urlencoded() {
            return Err(reply::text(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "send the form as application/x-www-form-urlencoded",
            ));
        }
        let bytes = match self.read_body(FORM_LIMIT).await {
            Ok(bytes) => bytes,
            Err(Unread::TooLarge) => {
                return Err(reply::text(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "the form is too large",
                ));
            }
            Err(Unread::TooSlow) => {
                return Err(reply::text(
                    StatusCode::REQUEST_TIMEOUT,
                    "the form took too long",
                ));
            }
        };
        serde_urlencoded::from_bytes(&bytes)
            .map_err(|_| reply::text(StatusCode::BAD_REQUEST, "the form is not valid"))
    }
}

/// What stopped a body from being read.
enum Unread {
    TooLarge,
    TooSlow,
}

impl Ctx {
    /// Takes the request's body: at most `limit` bytes, in at most 10 seconds.
    async fn read_body(&mut self, limit: usize) -> Result<axum::body::Bytes, Unread> {
        let body = std::mem::replace(&mut self.request.body, Body::empty());
        match tokio::time::timeout(FORM_TIME, axum::body::to_bytes(body, limit)).await {
            Ok(Ok(bytes)) => Ok(bytes),
            Ok(Err(_)) => Err(Unread::TooLarge),
            Err(_) => Err(Unread::TooSlow),
        }
    }

    /// The body as JSON, whatever its `Content-Type`: at most 1 MiB, in at most 10 seconds. A
    /// refusal is a JSON `{"message": ...}`, as Prowlarr's API answers.
    pub async fn json(&mut self) -> Result<serde_json::Value, Response<Body>> {
        let refuse = |status: StatusCode, message: &str| {
            reply::json(status, &serde_json::json!({ "message": message }))
        };
        let declared = self
            .header(header::CONTENT_LENGTH.as_str())
            .and_then(|value| value.parse::<usize>().ok());
        if declared.is_some_and(|len| len > JSON_LIMIT) {
            return Err(refuse(
                StatusCode::PAYLOAD_TOO_LARGE,
                "the body is too large",
            ));
        }
        let bytes = match self.read_body(JSON_LIMIT).await {
            Ok(bytes) => bytes,
            Err(Unread::TooLarge) => {
                return Err(refuse(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "the body is too large",
                ));
            }
            Err(Unread::TooSlow) => {
                return Err(refuse(
                    StatusCode::REQUEST_TIMEOUT,
                    "the body took too long",
                ));
            }
        };
        serde_json::from_slice(&bytes)
            .map_err(|_| refuse(StatusCode::BAD_REQUEST, "the body is not JSON"))
    }
}

/// The value of `name` among a form's fields, or empty.
pub fn field<'a>(form: &'a [(String, String)], name: &str) -> &'a str {
    form.iter()
        .find(|(key, _)| key == name)
        .map_or("", |(_, value)| value.as_str())
}

/// The ways in that need no lookup, as `snap` judges a request from `client` with `headers`: the
/// user a trusted proxy named, and the address. An event stream let in this way is judged again
/// against each new snapshot.
pub(crate) fn early_entry(snap: &Snapshot, client: &Client, headers: &HeaderMap) -> Option<Entry> {
    let web = &snap.settings.web;
    let trusted = web
        .trusted_proxies
        .iter()
        .any(|range| range.contains(client.peer));
    if web.auth == AuthMode::External
        && trusted
        && let Some(name) = &web.auth_header
        && let Some(user) = headers
            .get(name.as_str())
            .and_then(|value| value.to_str().ok())
            .map(str::trim)
            .filter(|user| !user.is_empty())
    {
        return Some(Entry::External(user.to_owned()));
    }
    let bypass = web.auth == AuthMode::LocalBypass && client.is_local(&web.local_networks);
    (snap.password_set() && bypass).then_some(Entry::Bypass)
}

/// Whether the session with this token hash is good. A session past its limits, or made under
/// credentials that are not the live ones, is removed here; one not used for an hour has its time
/// written.
pub(crate) async fn lookup_session(app: &AppState, hash: [u8; 32]) -> bool {
    let Ok(Some(row)) = app.store().session(hash).await else {
        return false;
    };
    let now = Timestamp::now();
    let store = app.store().clone();
    let standing = if row.credentials == Some(app.snapshot().credentials_digest()) {
        session::standing(&row, now)
    } else {
        Standing::Expired
    };
    match standing {
        Standing::Fresh => true,
        Standing::Stale => {
            tokio::spawn(async move {
                let _ = store.touch_session(hash, now).await;
            });
            true
        }
        Standing::Expired => {
            tokio::spawn(async move {
                let _ = store.delete_session(hash).await;
            });
            false
        }
    }
}
