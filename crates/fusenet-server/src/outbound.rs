//! The one outbound HTTP client, with every rule of HP12 in `docs/web-server/plan.md`: the
//! indexer client, `addurl` and the calls to apps all go through it.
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
//! change. Keys travel only in the query string: the client has no way to set a header, so no
//! key can follow a redirect in one, and a redirect's `Location` replaces the query.

mod access;
mod address;
mod body;

use std::sync::Arc;
use std::time::Duration;

use fusenet_config::HostPattern;
use reqwest::header::CONTENT_TYPE;
use reqwest::redirect::Policy;
pub use reqwest::{Method, StatusCode, Url, header::HeaderMap};

use crate::redact::Redactor;
use access::{Access, Resolver};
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

/// A body to send with a call to an app.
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
    /// A clock of [`Timeouts`] ran out.
    #[error("timed out")]
    TimedOut,
    /// Anything else: a refused connection, a name that does not resolve, a TLS failure, a reset.
    #[error("{0}")]
    Failed(String),
}

/// The client could not be built.
#[derive(Debug, thiserror::Error)]
#[error("the outbound HTTP client could not be built: {0}")]
pub struct BuildError(String);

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

impl Outbound {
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
            Purpose::App => Policy::none(),
            Purpose::Indexer { .. } | Purpose::AddUrlFullKey | Purpose::AddUrlNzbKey { .. } => {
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
        let client = reqwest::Client::builder()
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
        let result = self.fetch(&method, url, payload, cap).await;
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

    async fn fetch(
        &self,
        method: &Method,
        url: Url,
        payload: Option<Payload>,
        cap: BodyCap,
    ) -> Result<Reply, Error> {
        self.access.check_url(&url)?;
        let mut request = self.client.request(method.clone(), url);
        if let Some(payload) = payload {
            request = request
                .header(CONTENT_TYPE, payload.content_type)
                .body(payload.bytes);
        }
        let response = request.send().await.map_err(|error| self.failure(error))?;
        let status = response.status();
        let headers = response.headers().clone();
        let body = body::read(response, cap)
            .await
            .map_err(|failure| match failure {
                body::Failure::TooLarge => Error::TooLarge { cap },
                body::Failure::Transport(error) => self.failure(error),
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

    /// The typed form of what the HTTP layer reported. Refusals come back through the chain of
    /// causes, whether the resolver or the redirect policy made them.
    fn failure(&self, error: reqwest::Error) -> Error {
        if let Some(refusal) = cause::<Refusal>(&error) {
            return Error::Refused(refusal.clone());
        }
        if cause::<TooManyRedirects>(&error).is_some() {
            return Error::TooManyRedirects;
        }
        if error.is_timeout() {
            return Error::TimedOut;
        }
        let decoding = error.is_decode();
        let text = self.describe(error);
        if decoding {
            Error::Decompress(text)
        } else {
            Error::Failed(text)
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
