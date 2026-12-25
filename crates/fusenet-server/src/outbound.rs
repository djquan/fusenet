//! The one outbound HTTP client, with every rule of HP12 in `docs/web-server/plan.md`: the
//! indexer client, `addurl`, the calls to apps and the notifications all go through it.
//!
//! ```text
//!   Purpose ──► Access ──┬─► before the request: scheme, and a host that is an address
//!                        ├─► Resolver: every address a name resolves to, and only a checked
//!                        │   one is connected to
//!                        └─► redirect policy: the same two checks at every hop, at most 5
//!   body ──► capped as it is read, after decompression (`BodyCap`)
//!   URL, error ──► `redact.rs` before they are logged or held in an `Error`
//! ```
//!
//! A client is built for one [`Purpose`], which says what private addresses it may reach, so the
//! caller states why it is fetching and gets a typed [`Refusal`] that names the setting to
//! change. Keys travel only in the query string, or in the body of a call that follows no
//! redirect. Only a fixed-origin WebSession can send a session cookie. A
//! redirect's `Location` replaces the query.

mod access;
mod address;
mod body;

use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use fusenet_config::HostPattern;
use reqwest::header::CONTENT_TYPE;
use reqwest::redirect::Policy;
pub use reqwest::{Method, StatusCode, Url, header::HeaderMap};
use rustls::ClientConfig;
use rustls_platform_verifier::BuilderVerifierExt;

use crate::plain::Phrase;
use crate::redact::Redactor;
use access::{Access, NoSuchName, Resolver};
pub use access::{Refusal, Setting};
pub use address::{Class, classify, host_address};
pub use body::BodyCap;

/// Redirects followed, as the plan has it.
const MAX_REDIRECTS: usize = 5;

/// What a call is for, which decides what private addresses it may reach and whether it follows
/// a redirect.
#[derive(Debug, Clone)]
pub enum Purpose {
    /// An indexer's caps, search and grab, and any link its answer supplies, every redirect of a
    /// grab included. Private addresses only with the indexer's `allow_private`.
    Indexer {
        /// The indexer's `allow_private`.
        allow_private: bool,
    },
    /// A call to the source of a show's metadata, TVmaze. Private addresses only when `[series]
    /// metadata_url` is not the default, which only the file sets: a TVmaze of the operator's own.
    /// Redirects are followed, as TVmaze's lookups answer with one.
    Metadata {
        /// Whether `metadata_url` is something other than the default.
        allow_private: bool,
    },
    /// A message to the service a destination of notifications is reached through. Private
    /// addresses only when the settings file gives the service an address of the operator's own.
    /// No redirect is followed: the body holds the keys.
    Notify {
        /// Whether the service is at another address than its default.
        allow_private: bool,
    },
    /// A call to an `[[app]]`: the operator typed its URL, so private addresses are allowed, and
    /// no redirect is followed.
    App,
    /// `addurl` with the full key: private addresses are allowed.
    AddUrlFullKey,
    /// `addurl` with the NZB key, which anyone who has seen a link may hold: a private address
    /// only for a host `addurl_allowed_hosts` lists, at every redirect as at the first request.
    AddUrlNzbKey {
        /// `[downloads] addurl_allowed_hosts`.
        allowed_hosts: Vec<HostPattern>,
    },
}

/// The three clocks of a call.
#[derive(Debug, Clone, Copy)]
pub struct Timeouts {
    /// To connect, a name lookup included.
    pub connect: Duration,
    /// Between one read and the next, and to the first byte of the answer.
    pub idle: Duration,
    /// From the start of the request to the last byte of the body.
    pub total: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(10),
            idle: Duration::from_secs(30),
            total: Duration::from_secs(600),
        }
    }
}

/// A body to send with a call to an app or to a service of notifications. It is never logged.
#[derive(Debug, Clone)]
pub struct Payload {
    /// Its `Content-Type`.
    pub content_type: &'static str,
    /// The bytes.
    pub bytes: Vec<u8>,
}

/// An answer, whatever its status: a 429 or an error body is the caller's to read.
#[derive(Debug)]
pub struct Reply {
    /// The status of the last response, after any redirect followed.
    pub status: StatusCode,
    /// Its headers.
    pub headers: HeaderMap,
    /// Its body, decompressed and at most the cap.
    pub body: Vec<u8>,
}

/// Why a call has no [`Reply`]. Every message here has been through the redactor, and none holds
/// a URL: the line that logs the failure names it.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The text is not a URL.
    #[error("not a URL: {0}")]
    BadUrl(String),
    /// The URL, or a redirect of it, is somewhere this call may not go.
    #[error("{0}")]
    Refused(#[from] Refusal),
    /// More than 5 redirects.
    #[error("more than {MAX_REDIRECTS} redirects")]
    TooManyRedirects,
    /// The body, once decompressed, is over its cap.
    #[error("the body is over the {} cap of {} bytes", .cap.name(), .cap.bytes())]
    TooLarge {
        /// The cap that was passed.
        cap: BodyCap,
    },
    /// A gzip body that is not gzip.
    #[error("the body is not valid gzip: {0}")]
    Decompress(String),
    /// A clock ran out: one of [`Timeouts`], or the caller's own.
    #[error("timed out after {} s", .after.as_secs())]
    TimedOut {
        /// How long the call had run.
        after: Duration,
    },
    /// Anything else: a refused connection, a name that does not resolve, a TLS failure, a reset.
    #[error("{text}")]
    Failed {
        /// What the failure comes to.
        cause: Cause,
        /// The host and the port the call was for, when the HTTP layer said.
        at: Option<(String, u16)>,
        /// The error and its causes on one line, for the log.
        text: String,
    },
}

/// What a failed connection comes to, read from the error and its causes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cause {
    /// Nothing listens at the port.
    ConnectionRefused,
    /// The name does not resolve.
    NoSuchName,
    /// A TLS handshake met something that is not TLS, such as a plain HTTP port.
    NotTls,
    /// The certificate is not trusted.
    Untrusted,
    /// Anything else: a reset, a connection that broke.
    Other,
}

impl Error {
    /// What the web UI says of this error (`plain.rs`). `what` names what was called as the
    /// user knows it: "The indexer", "Sonarr".
    pub fn plain(&self, what: &str) -> Phrase {
        let what = what.to_owned();
        match self {
            Self::BadUrl(_) => Phrase::NotAnAddress,
            Self::Refused(refusal) => refusal.plain(),
            Self::TooManyRedirects => Phrase::TooManyRedirects { what },
            Self::TooLarge { .. } => Phrase::TooLarge { what },
            Self::Decompress(_) => Phrase::Unreadable { what },
            Self::TimedOut { after } => Phrase::NoAnswer {
                secs: (after.as_secs_f64().round() as u64).max(1),
            },
            Self::Failed { cause, at, .. } => match (cause, at.clone()) {
                (Cause::ConnectionRefused, Some((host, port))) => {
                    Phrase::NothingAnswers { host, port }
                }
                (Cause::NoSuchName, Some((host, _))) => Phrase::NoSuchName { host },
                (Cause::NotTls, Some((host, port))) => Phrase::NotTls { host, port },
                (Cause::Untrusted, Some((host, _))) => Phrase::Untrusted { host },
                _ => Phrase::Unreachable { what },
            },
        }
    }
}

/// The client could not be built.
#[derive(Debug, thiserror::Error)]
#[error("the outbound HTTP client could not be built: {0}")]
pub struct BuildError(String);

/// The TLS of every client, which trusts what the system trusts, as reqwest's own does. The
/// certificates are most of what a client holds, so they are read once, by the first.
fn tls() -> Result<ClientConfig, rustls::Error> {
    static SHARED: OnceLock<ClientConfig> = OnceLock::new();
    if let Some(shared) = SHARED.get() {
        return Ok(shared.clone());
    }
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_platform_verifier()?
        .with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(SHARED.get_or_init(|| config).clone())
}

#[derive(Debug, thiserror::Error)]
#[error("more than {MAX_REDIRECTS} redirects")]
struct TooManyRedirects;

/// The client of one [`Purpose`]. Cloning shares its connections.
#[derive(Debug, Clone)]
pub struct Outbound {
    client: reqwest::Client,
    access: Access,
    redactor: Redactor,
}

/// A session on a single configured qBittorrent Web API. No address from the
/// network can become a request target. Login cookies never follow redirects.
pub(crate) struct WebSession {
    client: Outbound,
    root: String,
    headers: HeaderMap,
}

impl WebSession {
    pub fn new(base: &fusenet_config::HttpUrl, redactor: Redactor) -> Option<Self> {
        let root = format!("{}/api/v2/", base.as_str());
        let origin = Url::parse(&root).ok()?.origin().ascii_serialization();
        let mut headers = HeaderMap::new();
        headers.insert(reqwest::header::ORIGIN, origin.parse().ok()?);
        let client = Outbound::with_timeouts(
            Purpose::App,
            redactor,
            Timeouts {
                total: Duration::from_secs(15),
                ..Timeouts::default()
            },
        )
        .ok()?;
        Some(Self {
            client,
            root,
            headers,
        })
    }

    pub async fn login(&mut self, path: &'static str, body: Payload) -> Option<()> {
        let reply = self
            .call(Method::POST, path, Some(body), BodyCap::Notify)
            .await?;
        if reply.body != b"Ok." {
            return None;
        }
        for header in reply.headers.get_all(reqwest::header::SET_COOKIE) {
            let pair = header.to_str().ok()?.split(';').next()?.trim();
            let (name, value) = pair.split_once('=')?;
            if (name == "SID" || name.starts_with("QBT_SID_"))
                && !value.is_empty()
                && pair.len() <= 4096
            {
                let mut cookie = reqwest::header::HeaderValue::from_str(pair).ok()?;
                cookie.set_sensitive(true);
                self.headers.insert(reqwest::header::COOKIE, cookie);
                return Some(());
            }
        }
        None
    }

    pub async fn call(
        &self,
        method: Method,
        path: &'static str,
        payload: Option<Payload>,
        cap: BodyCap,
    ) -> Option<Reply> {
        let url = Url::parse(&format!("{}{path}", self.root)).ok()?;
        let reply = self
            .client
            .fetch(
                &method,
                url,
                payload,
                cap,
                Instant::now(),
                self.headers.clone(),
            )
            .await
            .ok()?;
        reply.status.is_success().then_some(reply)
    }
}

impl Outbound {
    pub(crate) async fn poster(&self, url: &str) -> Option<Vec<u8>> {
        let reply = self.get(url, BodyCap::Poster).await.ok()?;
        let is_jpeg = reply.body.starts_with(&[0xff, 0xd8, 0xff]);
        (reply.status == StatusCode::OK && is_jpeg).then_some(reply.body)
    }

    /// A client for `purpose` that logs through `redactor`, with the default [`Timeouts`].
    pub fn new(purpose: Purpose, redactor: Redactor) -> Result<Self, BuildError> {
        Self::with_timeouts(purpose, redactor, Timeouts::default())
    }

    /// A client for `purpose` that logs through `redactor`.
    pub fn with_timeouts(
        purpose: Purpose,
        redactor: Redactor,
        timeouts: Timeouts,
    ) -> Result<Self, BuildError> {
        let access = Access::new(&purpose);
        let redirects = match purpose {
            Purpose::App | Purpose::Notify { .. } => Policy::none(),
            Purpose::Indexer { .. }
            | Purpose::Metadata { .. }
            | Purpose::AddUrlFullKey
            | Purpose::AddUrlNzbKey { .. } => {
                let access = access.clone();
                Policy::custom(move |attempt| {
                    if attempt.previous().len() > MAX_REDIRECTS {
                        return attempt.error(TooManyRedirects);
                    }
                    match access.check_url(attempt.url()) {
                        Ok(()) => attempt.follow(),
                        Err(refusal) => attempt.error(refusal),
                    }
                })
            }
        };
        let tls = tls().map_err(|error| BuildError(error.to_string()))?;
        let client = reqwest::Client::builder()
            .tls_backend_preconfigured(tls)
            .no_proxy()
            .referer(false)
            .redirect(redirects)
            .dns_resolver(Arc::new(Resolver {
                access: access.clone(),
            }))
            .gzip(true)
            .user_agent(concat!("fusenet/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(timeouts.connect)
            .read_timeout(timeouts.idle)
            .timeout(timeouts.total)
            .build()
            .map_err(|error| BuildError(error.to_string()))?;
        Ok(Self {
            client,
            access,
            redactor,
        })
    }

    /// `GET url`.
    pub async fn get(&self, url: impl AsRef<str>, cap: BodyCap) -> Result<Reply, Error> {
        self.send(Method::GET, url, None, cap).await
    }

    /// `method url`, with a body if there is one. Logs one line: the answer's status at debug, a
    /// failure at warn.
    pub async fn send(
        &self,
        method: Method,
        url: impl AsRef<str>,
        payload: Option<Payload>,
        cap: BodyCap,
    ) -> Result<Reply, Error> {
        let url = match Url::parse(url.as_ref()) {
            Ok(url) => url,
            Err(error) => {
                let error = Error::BadUrl(error.to_string());
                tracing::warn!("{method} an unparseable URL: {error}");
                return Err(error);
            }
        };
        let shown = self.shown(&url);
        let started = Instant::now();
        let result = self
            .fetch(&method, url, payload, cap, started, HeaderMap::new())
            .await;
        match &result {
            Ok(reply) => {
                tracing::debug!(
                    "{method} {shown}: {} ({} bytes)",
                    reply.status,
                    reply.body.len()
                );
            }
            Err(error) => {
                let line = format!("{method} {shown}: {error}");
                tracing::warn!("{}", self.redactor.redact(&line));
            }
        }
        result
    }

    /// A notification URL may itself be a secret, including a token submitted for a test
    /// that the settings redactor has never seen. Never log the URL or the response.
    pub(crate) async fn send_notification(
        &self,
        method: Method,
        url: Url,
        payload: Option<Payload>,
    ) -> Result<Reply, Error> {
        self.fetch(
            &method,
            url,
            payload,
            BodyCap::Notify,
            Instant::now(),
            HeaderMap::new(),
        )
        .await
    }

    async fn fetch(
        &self,
        method: &Method,
        url: Url,
        payload: Option<Payload>,
        cap: BodyCap,
        started: Instant,
        headers: HeaderMap,
    ) -> Result<Reply, Error> {
        self.access.check_url(&url)?;
        let mut request = self.client.request(method.clone(), url).headers(headers);
        if let Some(payload) = payload {
            request = request
                .header(CONTENT_TYPE, payload.content_type)
                .body(payload.bytes);
        }
        let response = request
            .send()
            .await
            .map_err(|error| self.failure(error, started))?;
        let status = response.status();
        let headers = response.headers().clone();
        let body = body::read(response, cap)
            .await
            .map_err(|failure| match failure {
                body::Failure::TooLarge => Error::TooLarge { cap },
                body::Failure::Transport(error) => self.failure(error, started),
                body::Failure::Gzip(error) => {
                    Error::Decompress(self.redactor.redact(&error.to_string()).into_owned())
                }
            })?;
        Ok(Reply {
            status,
            headers,
            body,
        })
    }

    /// `url` as it may be logged: no user name or password, no fragment, and what the redactor
    /// blanks, blanked.
    fn shown(&self, url: &Url) -> String {
        let mut url = url.clone();
        let _ = url.set_username("");
        let _ = url.set_password(None);
        url.set_fragment(None);
        self.redactor.redact(url.as_str()).into_owned()
    }

    /// The typed form of what the HTTP layer reported for a call begun at `started`. Refusals
    /// come back through the chain of causes, whether the resolver or the redirect policy made
    /// them.
    fn failure(&self, error: reqwest::Error, started: Instant) -> Error {
        if let Some(refusal) = cause::<Refusal>(&error) {
            return Error::Refused(refusal.clone());
        }
        if cause::<TooManyRedirects>(&error).is_some() {
            return Error::TooManyRedirects;
        }
        if error.is_timeout() {
            return Error::TimedOut {
                after: started.elapsed(),
            };
        }
        if error.is_decode() {
            return Error::Decompress(self.describe(error));
        }
        let cause = cause_of(&error);
        let at = error
            .url()
            .and_then(|url| Some((url.host_str()?.to_owned(), url.port_or_known_default()?)));
        Error::Failed {
            cause,
            at,
            text: self.describe(error),
        }
    }

    /// The error and its causes on one line, without the URL reqwest puts in its own message.
    fn describe(&self, error: reqwest::Error) -> String {
        let error = error.without_url();
        let mut text = error.to_string();
        let mut next = std::error::Error::source(&error);
        while let Some(source) = next {
            text.push_str(": ");
            text.push_str(&source.to_string());
            next = source.source();
        }
        self.redactor.redact(&text).into_owned()
    }
}

/// What the chain of causes of a failed connection comes to. A TLS error and an OS error sit
/// inside an `io::Error`, often one `io::Error` inside another, and `source` skips past what an
/// `io::Error` holds, so each one is opened as well.
fn cause_of(error: &(dyn std::error::Error + 'static)) -> Cause {
    if cause::<NoSuchName>(error).is_some() {
        return Cause::NoSuchName;
    }
    let mut next = Some(error);
    while let Some(error) = next {
        let mut inner: Option<&(dyn std::error::Error + 'static)> = Some(error);
        while let Some(error) = inner {
            if let Some(tls) = error.downcast_ref::<rustls::Error>() {
                return match tls {
                    rustls::Error::InvalidCertificate(_) => Cause::Untrusted,
                    rustls::Error::InvalidMessage(_) => Cause::NotTls,
                    _ => Cause::Other,
                };
            }
            let Some(io) = error.downcast_ref::<std::io::Error>() else {
                break;
            };
            if io.kind() == std::io::ErrorKind::ConnectionRefused {
                return Cause::ConnectionRefused;
            }
            inner = io
                .get_ref()
                .map(|held| held as &(dyn std::error::Error + 'static));
        }
        next = error.source();
    }
    Cause::Other
}

/// The first error of type `T` in `error`'s chain of causes, `error` included.
fn cause<'a, T: std::error::Error + 'static>(
    error: &'a (dyn std::error::Error + 'static),
) -> Option<&'a T> {
    let mut next = Some(error);
    while let Some(error) = next {
        if let Some(found) = error.downcast_ref::<T>() {
            return Some(found);
        }
        next = error.source();
    }
    None
}
