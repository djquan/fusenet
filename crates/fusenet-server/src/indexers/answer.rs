//! What the indexer code hands the HTTP layer: a status, a content type, a few headers and a
//! body, with no web framework in it, so the code behind a route can be called by a test as
//! plainly as by the router.

use fusenet_newznab::{ApiError, write_error};

use super::classify::Failure;
use super::scrub::{file_hint, percent_encode};
use super::token::{LinkSecret, sign};

/// Who is asking, for the event rows that count an indexer's requests.
#[derive(Debug, Clone, Default)]
pub struct Who {
    /// The `User-Agent` of the app.
    pub user_agent: Option<String>,
    /// Its address.
    pub host: Option<String>,
}

/// Where the links fusenet writes point: the address the app reached fusenet at, and the feed
/// key that opens the download route. The full key is never a link's key.
#[derive(Debug, Clone)]
pub struct Links {
    /// Scheme, host and any base path, with no trailing slash.
    pub base: String,
    /// The feed key.
    pub feed_key: String,
}

impl Links {
    /// The link for one release: `{base}/{indexer}/download?apikey=FEED&link=TOKEN&file=TITLE`.
    /// `issued` is the day the token is made on, so a release's link is the same all day.
    pub fn link(
        &self,
        secret: &LinkSecret,
        indexer: u16,
        release: i64,
        issued: u32,
        title: &str,
    ) -> String {
        let token = sign(secret, indexer, u64::try_from(release).unwrap_or(0), issued);
        format!(
            "{}/{indexer}/download?apikey={}&link={token}&file={}",
            self.base,
            self.feed_key,
            percent_encode(&file_hint(title))
        )
    }
}

/// An answer, ready to be sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    /// The HTTP status.
    pub status: u16,
    /// The `Content-Type`.
    pub content_type: &'static str,
    /// Other headers.
    pub headers: Vec<(&'static str, String)>,
    /// The body.
    pub body: Vec<u8>,
}

const XML: &str = "text/xml; charset=utf-8";

impl Answer {
    /// A Newznab `<error>` document at `status`.
    pub fn api_error(status: u16, error: &ApiError) -> Self {
        Self {
            status,
            content_type: XML,
            headers: Vec::new(),
            body: write_error(error).into_bytes(),
        }
    }

    /// What an app is told when the indexer could not give it what it wanted.
    pub fn failure(failure: &Failure) -> Self {
        let mut answer = Self::api_error(failure.status, &failure.error);
        if let Some(wait) = failure.retry_after {
            answer.headers.push(("Retry-After", wait.to_string()));
        }
        answer
    }

    /// An RSS document.
    pub fn rss(xml: String) -> Self {
        Self {
            status: 200,
            content_type: "application/rss+xml; charset=utf-8",
            headers: Vec::new(),
            body: xml.into_bytes(),
        }
    }

    /// A caps document.
    pub fn caps(xml: String) -> Self {
        Self {
            status: 200,
            content_type: XML,
            headers: Vec::new(),
            body: xml.into_bytes(),
        }
    }

    /// An NZB, named by `disposition`.
    pub fn nzb(bytes: Vec<u8>, disposition: String) -> Self {
        Self {
            status: 200,
            content_type: "application/x-nzb",
            headers: vec![("Content-Disposition", disposition)],
            body: bytes,
        }
    }

    /// A permanent redirect, which is what Prowlarr answers a grab with.
    pub fn redirect(location: String) -> Self {
        Self {
            status: 301,
            content_type: "text/plain; charset=utf-8",
            headers: vec![("Location", location)],
            body: Vec::new(),
        }
    }

    /// The value of a header this answer sets.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(known, _)| known.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// The body as text.
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}
