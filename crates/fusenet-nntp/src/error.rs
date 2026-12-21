use std::error::Error;
use std::fmt;
use std::io;
use std::time::Duration;

/// What the caller should do about a failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorKind {
    /// The server does not have the article. Try the next server.
    ArticleMissing,
    /// Timeouts, resets, `400` and other trouble that may pass. Reconnect with backoff.
    Transient,
    /// The server refused the credentials. Disable the server and tell the user.
    AuthFailed,
    /// The server has no room for another connection. Shrink this server's pool.
    ConnectionLimit,
    /// The server or the configuration is wrong in a way a retry cannot fix.
    Fatal,
}

impl fmt::Display for ErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::ArticleMissing => "article missing",
            Self::Transient => "transient failure",
            Self::AuthFailed => "authentication failed",
            Self::ConnectionLimit => "connection limit reached",
            Self::Fatal => "fatal failure",
        })
    }
}

/// Response texts that mean "no more connections", matched case-insensitively. Providers put
/// them on `400`, `481`, `482` and `502`, so the code alone cannot say.
const CONNECTION_LIMIT_PHRASES: &[&str] = &[
    "too many connection",
    "too many session",
    "too many simultaneous",
    "too many concurrent",
    "maximum number of connection",
    "maximum connection",
    "max connection",
    "max. connection",
    "connection limit",
    "connections limit",
];

fn says_connection_limit(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    CONNECTION_LIMIT_PHRASES
        .iter()
        .any(|phrase| text.contains(phrase))
}

/// The one place that maps a server response to an [`ErrorKind`]: the code first, the text only
/// where providers are known to reuse a code for a connection limit. No RFC has `451`: providers
/// answer it for an article taken down after a notice.
pub(crate) fn classify(code: u16, text: &str) -> ErrorKind {
    match code {
        430 | 423 | 411 | 451 => ErrorKind::ArticleMissing,
        400 | 481 | 482 | 502 if says_connection_limit(text) => ErrorKind::ConnectionLimit,
        400 | 403 => ErrorKind::Transient,
        480..=482 => ErrorKind::AuthFailed,
        _ => ErrorKind::Fatal,
    }
}

const MAX_TEXT_CHARS: usize = 200;

/// A failure of the NNTP session. Not generic over the sink, so it is the same type whatever
/// consumes the body; see [`BodyError`].
#[derive(Debug)]
pub struct NntpError {
    pub kind: ErrorKind,
    /// The server's status code, when the failure was a server response.
    pub code: Option<u16>,
    /// What the server said, or what this crate was doing when it failed. Cut to 200 characters,
    /// with U+FFFD for each control character, so it is safe to show on a terminal.
    pub text: String,
    source: Option<Box<dyn Error + Send + Sync>>,
}

impl NntpError {
    pub(crate) fn response(code: u16, text: &str) -> Self {
        Self {
            kind: classify(code, text),
            code: Some(code),
            text: shown(text),
            source: None,
        }
    }

    fn local(kind: ErrorKind, text: &str, source: Option<Box<dyn Error + Send + Sync>>) -> Self {
        Self {
            kind,
            code: None,
            text: shown(text),
            source,
        }
    }

    /// An IO failure while `doing` something. Resets and refusals pass; a certificate the client
    /// rejects does not.
    pub(crate) fn io(doing: &str, source: io::Error) -> Self {
        let kind = if is_certificate_problem(&source) {
            ErrorKind::Fatal
        } else {
            ErrorKind::Transient
        };
        Self::local(kind, doing, Some(Box::new(source)))
    }

    pub(crate) fn timeout(doing: &str, after: Duration) -> Self {
        Self::local(
            ErrorKind::Transient,
            &format!("timed out after {after:?} {doing}"),
            None,
        )
    }

    pub(crate) fn closed(doing: &str) -> Self {
        Self::local(
            ErrorKind::Transient,
            &format!("the server closed the connection {doing}"),
            None,
        )
    }

    /// The server sent something that is not NNTP.
    pub(crate) fn protocol(text: &str) -> Self {
        Self::local(ErrorKind::Fatal, text, None)
    }

    /// The caller or the configuration is wrong.
    pub(crate) fn config(text: &str) -> Self {
        Self::local(ErrorKind::Fatal, text, None)
    }

    pub(crate) fn unusable() -> Self {
        Self::local(
            ErrorKind::Transient,
            "the connection is unusable after an earlier failure; open a new one",
            None,
        )
    }

    pub(crate) fn tls(doing: &str, source: rustls::Error) -> Self {
        Self::local(ErrorKind::Fatal, doing, Some(Box::new(source)))
    }
}

fn shown(text: &str) -> String {
    text.chars()
        .take(MAX_TEXT_CHARS)
        .map(|c| if c.is_control() { '\u{fffd}' } else { c })
        .collect()
}

fn is_certificate_problem(error: &io::Error) -> bool {
    matches!(
        error
            .get_ref()
            .and_then(|inner| inner.downcast_ref::<rustls::Error>()),
        Some(rustls::Error::InvalidCertificate(_) | rustls::Error::PeerIncompatible(_))
    )
}

impl fmt::Display for NntpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.kind)?;
        match (self.code, self.text.is_empty()) {
            (Some(code), false) => write!(f, ": {code} {}", self.text)?,
            (Some(code), true) => write!(f, ": {code}")?,
            (None, false) => write!(f, ": {}", self.text)?,
            (None, true) => {}
        }
        if let Some(source) = &self.source {
            write!(f, ": {source}")?;
        }
        Ok(())
    }
}

impl Error for NntpError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        self.source
            .as_deref()
            .map(|source| source as &(dyn Error + 'static))
    }
}

/// Why [`Connection::body`](crate::Connection::body) failed: the session or the sink.
///
/// A sink error leaves the body half read, so the connection is unusable afterwards.
#[derive(Debug, thiserror::Error)]
pub enum BodyError<E: Error + 'static> {
    #[error(transparent)]
    Nntp(#[from] NntpError),
    #[error("the body sink failed: {0}")]
    Sink(#[source] E),
}

#[cfg(test)]
mod tests {
    use super::*;
    use ErrorKind::*;

    #[test]
    fn classification_table() {
        let rows: &[(u16, &str, ErrorKind)] = &[
            (430, "No such article", ArticleMissing),
            (430, "too many connections", ArticleMissing),
            (423, "No article with that number", ArticleMissing),
            (411, "No such group", ArticleMissing),
            (451, "Article removed", ArticleMissing),
            (400, "Service temporarily unavailable", Transient),
            (
                400,
                "Too many connections from your address",
                ConnectionLimit,
            ),
            (400, "", Transient),
            (403, "Internal fault", Transient),
            (480, "Authentication required", AuthFailed),
            (481, "Authentication failed", AuthFailed),
            (
                481,
                "TOO MANY CONNECTIONS for this account",
                ConnectionLimit,
            ),
            (
                481,
                "Maximum number of connections reached",
                ConnectionLimit,
            ),
            (482, "Out of sequence", AuthFailed),
            (482, "max connections exceeded", ConnectionLimit),
            (502, "Too many connections", ConnectionLimit),
            (
                502,
                "You have exceeded your connection limit",
                ConnectionLimit,
            ),
            (502, "Access denied", Fatal),
            (502, "", Fatal),
            (483, "Encryption required", Fatal),
            (412, "No newsgroup selected", Fatal),
            (420, "No current article", Fatal),
            (500, "What?", Fatal),
            (500, "too many connections", Fatal),
            (501, "Syntax error", Fatal),
            (503, "Not supported", Fatal),
            (200, "Service ready", Fatal),
            (222, "Body follows", Fatal),
            (999, "", Fatal),
        ];
        for &(code, text, expected) in rows {
            assert_eq!(classify(code, text), expected, "{code} {text:?}");
        }
    }

    #[test]
    fn server_text_is_cut_to_200_characters() {
        let error = NntpError::response(430, &"\u{e9}".repeat(500));
        assert_eq!(error.text.chars().count(), 200);
    }

    #[test]
    fn display_names_the_kind_the_code_and_the_cause() {
        let error = NntpError::response(481, "Authentication failed");
        assert_eq!(
            error.to_string(),
            "authentication failed: 481 Authentication failed"
        );
        let error = NntpError::io("reading", io::Error::other("boom"));
        assert_eq!(error.to_string(), "transient failure: reading: boom");
        assert!(error.source().is_some());
    }
}
