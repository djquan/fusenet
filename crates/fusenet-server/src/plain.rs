//! What the web UI says went wrong when fusenet talked to another program: an indexer, an app or
//! a news server (D4 of the UX plan). Each [`Phrase`] is a sentence in the names the user sees,
//! with no library text, no OS error number and no config key; the raw text goes to the log.
//! The caller adds the next step ("Is Sonarr running?").
//!
//! Only the web UI reads these. The SABnzbd, Newznab and Prowlarr APIs keep their own texts,
//! because apps match them.
//!
//! | Kind                              | Phrase                                                     |
//! | --------------------------------- | ---------------------------------------------------------- |
//! | Connection refused                | Nothing answers at {host}:{port}.                          |
//! | DNS                               | The name {host} does not resolve.                          |
//! | Timeout                           | No answer in {n} s.                                        |
//! | TLS on a plain port               | {host}:{port} does not speak TLS.                          |
//! | Untrusted certificate             | The TLS certificate of {host} is not trusted.              |
//! | HTTP 401/403, Newznab 100         | The API key was refused.                                   |
//! | HTTP 5xx or Newznab 900 with text | {what} answered with an error: {text}.                     |
//! | NNTP 481/482                      | Wrong user name or password.                               |
//! | NNTP 502                          | The server refused: too many connections.                  |
//! | Metadata host                     | {host} is not {allowed}, the only host this call reaches.  |
//! | Metadata over http                | The Movie Database is reached only over https.             |
//! | Metadata name on a private address | {subject} is on your own network, which this call does not reach. |

use std::fmt;

/// One thing that went wrong, as the web UI words it. `Display` is the sentence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Phrase {
    /// The connection was refused: nothing listens at that port.
    NothingAnswers {
        /// The host of the address.
        host: String,
        /// Its port.
        port: u16,
    },
    /// The name has no address.
    NoSuchName {
        /// The name.
        host: String,
    },
    /// No answer came in time.
    NoAnswer {
        /// How long fusenet waited, in whole seconds.
        secs: u64,
    },
    /// A TLS handshake met something that is not TLS, such as a plain HTTP port.
    NotTls {
        /// The host of the address.
        host: String,
        /// Its port.
        port: u16,
    },
    /// The certificate is not one the system trusts.
    Untrusted {
        /// The host it was for.
        host: String,
    },
    /// Any other failure to reach `what`: a reset, a connection that broke mid-answer.
    Unreachable {
        /// What was called, as the user knows it: "the indexer", "Sonarr".
        what: String,
    },
    /// The answer was over the size fusenet reads.
    TooLarge {
        /// What sent it.
        what: String,
    },
    /// The answer could not be read: a broken gzip body.
    Unreadable {
        /// What sent it.
        what: String,
    },
    /// More redirects than fusenet follows.
    TooManyRedirects {
        /// What redirected.
        what: String,
    },
    /// The text is no address.
    NotAnAddress,
    /// An address on the user's own network that this indexer may not reach.
    PrivateAddress {
        /// The host, with the address it resolved to when it is a name.
        subject: String,
    },
    /// An address on the user's own network that a link added with the NZB key may not reach.
    PrivateForNzbKey {
        /// The host, with the address it resolved to when it is a name.
        subject: String,
    },
    /// An address fusenet never reaches: link-local, multicast, reserved or documentation.
    NeverReached {
        /// The host, with the address it resolved to when it is a name.
        subject: String,
    },
    /// A scheme other than http and https.
    NotHttp,
    /// A metadata call named a host other than the one it reaches.
    OnlyHost {
        /// The host that was asked for.
        host: String,
        /// The only host the call reaches.
        allowed: &'static str,
    },
    /// The metadata host resolved to an address on the operator's own network.
    ClosedNetwork {
        /// The host, with the address it resolved to when it is a name.
        subject: String,
    },
    /// The metadata host was named with `http`.
    NotHttps,
    /// HTTP 401 or 403, or a Newznab error from 100 to 199. `text` is what the indexer said when
    /// it says more than that the key is wrong: "Account suspended".
    KeyRefused {
        /// The indexer's words, if they add to the phrase.
        text: Option<String>,
    },
    /// An HTTP 5xx, or a Newznab error 900, with the text that came with it if any.
    Answered {
        /// What answered.
        what: String,
        /// What it said, if it said anything.
        text: Option<String>,
        /// The HTTP status.
        status: u16,
    },
    /// The indexer said its request limit is reached (a 429, or Newznab error 500 to 503).
    IndexerLimit,
    /// The indexer has taken the release down.
    Removed,
    /// A caps or search request found nothing at the indexer's API path.
    NoApiAtPath {
        /// The HTTP status: 404 or 410.
        status: u16,
    },
    /// The indexer refused the request itself: a parameter or a function it lacks.
    RequestRefused {
        /// What it said.
        text: String,
    },
    /// The indexer's answer is not Newznab: a login page, a firewall's page.
    NotNewznab {
        /// The HTTP status of the answer.
        status: u16,
    },
    /// NNTP 481 or 482.
    WrongLogin,
    /// NNTP 502, or another refusal for too many connections.
    TooManyConnections,
}

impl fmt::Display for Phrase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NothingAnswers { host, port } => write!(f, "Nothing answers at {host}:{port}."),
            Self::NoSuchName { host } => write!(f, "The name {host} does not resolve."),
            Self::NoAnswer { secs } => write!(f, "No answer in {secs} s."),
            Self::NotTls { host, port } => write!(f, "{host}:{port} does not speak TLS."),
            Self::Untrusted { host } => {
                write!(f, "The TLS certificate of {host} is not trusted.")
            }
            Self::Unreachable { what } => write!(f, "Could not reach {what}."),
            Self::TooLarge { what } => write!(f, "{what} sent an answer that is too large."),
            Self::Unreadable { what } => write!(f, "{what} sent an answer that cannot be read."),
            Self::TooManyRedirects { what } => {
                write!(f, "{what} redirected more than 5 times.")
            }
            Self::NotAnAddress => f.write_str("That is not an address."),
            Self::PrivateAddress { subject } => write!(
                f,
                "{subject} is on your own network. Tick Allow private address to reach it."
            ),
            Self::PrivateForNzbKey { subject } => write!(
                f,
                "{subject} is on your own network, which a link added with the NZB key may not \
                 reach."
            ),
            Self::NeverReached { subject } => {
                write!(f, "{subject} is an address fusenet never reaches.")
            }
            Self::NotHttp => f.write_str("fusenet reaches only http and https addresses."),
            Self::OnlyHost { host, allowed } => {
                write!(
                    f,
                    "{host} is not {allowed}, the only host this call reaches."
                )
            }
            Self::ClosedNetwork { subject } => {
                write!(
                    f,
                    "{subject} is on your own network, which this call does not reach."
                )
            }
            Self::NotHttps => f.write_str("The Movie Database is reached only over https."),
            Self::KeyRefused { text: None } => f.write_str("The API key was refused."),
            Self::KeyRefused { text: Some(text) } => write!(
                f,
                "The API key was refused: {}.",
                text.trim().trim_end_matches('.')
            ),
            Self::Answered {
                what,
                text: Some(text),
                ..
            } => write!(
                f,
                "{what} answered with an error: {}.",
                text.trim().trim_end_matches('.')
            ),
            Self::Answered {
                what,
                text: None,
                status,
            } => write!(f, "{what} answered with an error (HTTP {status})."),
            Self::IndexerLimit => f.write_str("The indexer says its request limit is reached."),
            Self::Removed => f.write_str("The indexer has removed this release."),
            Self::NoApiAtPath { status } => write!(
                f,
                "The indexer has no API at this path (HTTP {status}). Check the API path."
            ),
            Self::RequestRefused { text } => write!(
                f,
                "The indexer refused the request: {}.",
                text.trim().trim_end_matches('.')
            ),
            Self::NotNewznab { status } => write!(
                f,
                "The answer is not Newznab (HTTP {status}). Check the address and the API path."
            ),
            Self::WrongLogin => f.write_str("Wrong user name or password."),
            Self::TooManyConnections => f.write_str("The server refused: too many connections."),
        }
    }
}

/// A wait in the words of a person, rounded up: minutes under an hour ("10 minutes"), hours up to a
/// day ("3 hours", "24 hours"), else days ("2 days"). Nobody reads "1437 minutes" as tomorrow.
pub fn wait(secs: u64) -> String {
    let minutes = secs.div_ceil(60).max(1);
    let (n, unit) = if minutes < 60 {
        (minutes, "minute")
    } else if secs <= 86_400 {
        (secs.div_ceil(3600), "hour")
    } else {
        (secs.div_ceil(86_400), "day")
    };
    if n == 1 {
        format!("1 {unit}")
    } else {
        format!("{n} {unit}s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(phrase: Phrase) -> String {
        phrase.to_string()
    }

    #[test]
    fn each_kind_of_the_table_is_one_sentence_in_the_users_words() {
        let host = || "nzb.example".to_owned();
        assert_eq!(
            said(Phrase::NothingAnswers {
                host: host(),
                port: 443
            }),
            "Nothing answers at nzb.example:443."
        );
        assert_eq!(
            said(Phrase::NoSuchName { host: host() }),
            "The name nzb.example does not resolve."
        );
        assert_eq!(said(Phrase::NoAnswer { secs: 15 }), "No answer in 15 s.");
        assert_eq!(
            said(Phrase::NotTls {
                host: host(),
                port: 80
            }),
            "nzb.example:80 does not speak TLS."
        );
        assert_eq!(
            said(Phrase::Untrusted { host: host() }),
            "The TLS certificate of nzb.example is not trusted."
        );
        assert_eq!(
            said(Phrase::KeyRefused { text: None }),
            "The API key was refused."
        );
        assert_eq!(
            said(Phrase::KeyRefused {
                text: Some("Account suspended".into())
            }),
            "The API key was refused: Account suspended."
        );
        assert_eq!(
            said(Phrase::Answered {
                what: "The indexer".into(),
                text: Some("Internal error, the database is down".into()),
                status: 500,
            }),
            "The indexer answered with an error: Internal error, the database is down."
        );
        assert_eq!(
            said(Phrase::OnlyHost {
                host: "127.0.0.1".into(),
                allowed: "api.themoviedb.org",
            }),
            "127.0.0.1 is not api.themoviedb.org, the only host this call reaches."
        );
        assert_eq!(
            said(Phrase::ClosedNetwork {
                subject: "api.themoviedb.org (10.0.0.5)".into(),
            }),
            "api.themoviedb.org (10.0.0.5) is on your own network, which this call does not reach."
        );
        assert_eq!(
            said(Phrase::NotHttps),
            "The Movie Database is reached only over https."
        );
        assert_eq!(said(Phrase::WrongLogin), "Wrong user name or password.");
        assert_eq!(
            said(Phrase::TooManyConnections),
            "The server refused: too many connections."
        );
    }

    #[test]
    fn a_text_that_ends_its_own_sentence_gets_no_second_full_stop() {
        assert_eq!(
            said(Phrase::Answered {
                what: "Sonarr".into(),
                text: Some("Database is locked. ".into()),
                status: 500,
            }),
            "Sonarr answered with an error: Database is locked."
        );
        assert_eq!(
            said(Phrase::RequestRefused {
                text: "Function not available.".into()
            }),
            "The indexer refused the request: Function not available."
        );
    }

    #[test]
    fn an_error_with_no_text_says_its_status() {
        assert_eq!(
            said(Phrase::Answered {
                what: "The indexer".into(),
                text: None,
                status: 503,
            }),
            "The indexer answered with an error (HTTP 503)."
        );
    }

    #[test]
    fn a_wait_is_rounded_up_to_minutes_under_an_hour_hours_up_to_a_day_and_days_beyond() {
        assert_eq!(wait(0), "1 minute");
        assert_eq!(wait(1), "1 minute");
        assert_eq!(wait(61), "2 minutes");
        assert_eq!(wait(600), "10 minutes");
        assert_eq!(wait(3599), "1 hour");
        assert_eq!(wait(3600), "1 hour");
        assert_eq!(wait(3601), "2 hours");
        assert_eq!(wait(5_400), "2 hours");
        assert_eq!(wait(86_220), "24 hours");
        assert_eq!(wait(86_400), "24 hours");
        assert_eq!(wait(86_401), "2 days");
        assert_eq!(
            wait(u64::MAX),
            format!("{} days", u64::MAX.div_ceil(86_400))
        );
    }
}
