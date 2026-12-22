//! `config&name=test_server`: SABnzbd 4.5.4's test of a news server (`test_nntp_server_dict`), which
//! takes `host`, `port`, `username`, `password`, `connections`, `ssl`, `ssl_verify`, `ssl_ciphers`,
//! `timeout` and `server`, and answers `{"value":{"result":<bool>,"message":<text>}}`.
//!
//! This file reads a request as 4.5.4 does and says what each outcome is called, with its texts.
//! The test itself, and the rules that keep it from being a way to reach the network behind the
//! server (`http/server_test.rs`), are the runner's. The words of every failure are fixed texts that
//! name the host and port the caller gave and nothing the server found or was told: no password,
//! no address a name resolved to, no text of a remote server.
//!
//! What differs from 4.5.4: it does not probe ports 80, 119 and 563 to guess what a failed
//! connection was meant to be; and `ssl_verify` and `ssl_ciphers` are read by nobody (the check
//! always verifies the certificate, against the platform's roots).

use std::fmt;
use std::time::Duration;

use fusenet::ServerFailure;
use fusenet_config::Settings;
use serde::Serialize;

use super::params::SabParams;
use super::reply::SabAnswer;

/// How long a test takes when the request does not say, which is 4.5.4's
/// `DEF_NETWORKING_TEST_TIMEOUT`.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);

/// The longest a test may take, whatever the request says.
pub const LONGEST_TIMEOUT: Duration = Duration::from_secs(15);

/// How many tests may run at once.
pub const AT_ONCE: usize = 2;

const MASKED: &str = "Password masked in ******, please re-enter";

/// The password of a request. Its `Debug` leaves out what the request gave, since a plan is
/// printed where a test fails.
#[derive(Clone, PartialEq, Eq)]
pub enum Password {
    /// What the request gave, which may be empty.
    Given(String),
    /// Only stars, which stand for the password stored for the server `server` names, at the
    /// address it was stored for.
    Masked { server: String },
}

impl fmt::Debug for Password {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Given(_) => f.write_str("Given(**********)"),
            Self::Masked { server } => f.debug_struct("Masked").field("server", server).finish(),
        }
    }
}

/// A request to test a server, read the way 4.5.4 reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerTest {
    pub host: String,
    pub port: u16,
    /// Implicit TLS.
    pub ssl: bool,
    pub username: String,
    pub password: Password,
    /// At most [`LONGEST_TIMEOUT`].
    pub timeout: Duration,
}

impl ServerTest {
    /// Reads `params` in the order of `test_nntp_server_dict`. `Err` is the text answered before
    /// anything is touched. A value is the first one of its parameter, stripped of white space; one
    /// that is not a whole number is 0, as `int_conv` reads it.
    pub(super) fn parse(params: &SabParams<'_>) -> Result<Self, String> {
        let text = |key: &str| params.given(key).map_or("", str::trim);
        let host = text("host");
        if host.is_empty() {
            return Err("The hostname is not set.".to_owned());
        }
        if params.integer("connections").unwrap_or(0) == 0 {
            return Err(
                "There are no connections set. Please set at least one connection.".to_owned(),
            );
        }
        let ssl = params.integer("ssl").unwrap_or(0) != 0;
        let port = match params.integer("port").unwrap_or(0) {
            0 if ssl => 563,
            0 => 119,
            number => u16::try_from(number)
                .map_err(|_| format!("Server address \"{host}:{number}\" is not valid."))?,
        };
        let timeout = params
            .integer("timeout")
            .and_then(|secs| u64::try_from(secs).ok())
            .filter(|secs| *secs > 0)
            .map_or(DEFAULT_TIMEOUT, |secs| {
                Duration::from_secs(secs).min(LONGEST_TIMEOUT)
            });
        let password = text("password");
        let password = if password.contains('*') && password.trim_matches('*').is_empty() {
            Password::Masked {
                server: text("server").to_owned(),
            }
        } else {
            Password::Given(password.to_owned())
        };
        Ok(Self {
            host: host.to_owned(),
            port,
            ssl,
            username: text("username").to_owned(),
            password,
            timeout,
        })
    }

    /// The test, if its masked password names a server of `settings`: 4.5.4 takes the stored
    /// password from the server of that name and says so when there is none.
    pub(super) fn with_known_server(self, settings: &Settings) -> Result<Self, String> {
        match &self.password {
            Password::Masked { server } if !settings.servers.iter().any(|s| s.name == *server) => {
                Err(MASKED.to_owned())
            }
            _ => Ok(self),
        }
    }

    /// The answer to the test, which came out as `outcome`.
    pub fn answer(&self, outcome: Outcome) -> SabAnswer {
        let (host, port) = (&self.host, self.port);
        let accepted = outcome == Outcome::Accepted;
        let message = match outcome {
            Outcome::Accepted => "Connection Successful!".to_owned(),
            Outcome::AuthFailed => "Authentication failed, check username/password.".to_owned(),
            Outcome::LoginNeeded => "Server requires username and password.".to_owned(),
            Outcome::TooManyConnections => {
                "Too many connections, please pause downloading or try again later".to_owned()
            }
            Outcome::TimedOut if port == 119 || self.ssl => "Timed out".to_owned(),
            Outcome::TimedOut => {
                "Timed out: Try enabling SSL or connecting on a different port.".to_owned()
            }
            Outcome::TlsRefused => {
                "Unknown SSL protocol: Try disabling SSL or connecting on a different port."
                    .to_owned()
            }
            Outcome::CertificateRefused => {
                "The server's certificate could not be verified.".to_owned()
            }
            Outcome::Unreachable => format!("Could not connect to {host} on port {port}."),
            Outcome::NoAddress => format!("Server address \"{host}:{port}\" is not valid."),
            Outcome::Undetermined => "Could not determine connection result.".to_owned(),
            Outcome::Invalid => "Invalid server details".to_owned(),
            Outcome::NotPublic => format!(
                "Server address \"{host}:{port}\" is not a public address and not a news server of the settings, so it was not tested."
            ),
            Outcome::Busy => {
                "Two server tests are running already, try again in a moment.".to_owned()
            }
            Outcome::Masked => MASKED.to_owned(),
        };
        tested(accepted, &message)
    }
}

/// What a test came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The server let the client in.
    Accepted,
    /// The login was refused.
    AuthFailed,
    /// The server wants a login and the request has none.
    LoginNeeded,
    /// The server has no room for another connection.
    TooManyConnections,
    /// The server did not answer in time.
    TimedOut,
    /// The TLS handshake failed: the port does not speak TLS, or the protocols differ.
    TlsRefused,
    /// The TLS handshake failed because the certificate is not one the platform trusts, or is not
    /// for this name.
    CertificateRefused,
    /// Nothing could be connected to.
    Unreachable,
    /// The name has no address.
    NoAddress,
    /// The server answered in a way that is neither a yes nor a no.
    Undetermined,
    /// The details cannot make a server at all.
    Invalid,
    /// The address is not public and is not one of the settings' servers, so nothing was connected
    /// to it.
    NotPublic,
    /// Two tests are running already.
    Busy,
    /// The password is the mask, at an address the server's password was not stored for, so
    /// nothing was connected to.
    Masked,
}

impl Outcome {
    /// What a server's failure to let the client in comes to. The failure's own text is read for
    /// its kind and never repeated: a timeout, a certificate and a TLS handshake are told by it, in
    /// the failures that may pass (`Unreachable`) and the ones that cannot (`Protocol`, which is
    /// where a certificate that is refused lands).
    pub fn of(failure: &ServerFailure) -> Self {
        match failure {
            ServerFailure::AuthFailed(_) => Self::AuthFailed,
            ServerFailure::ConnectionLimit(_) => Self::TooManyConnections,
            ServerFailure::Unreachable(text) => Self::read(text, Self::Unreachable),
            ServerFailure::Protocol(text) => Self::read(text, Self::Undetermined),
            _ => Self::Undetermined,
        }
    }

    fn read(text: &str, otherwise: Self) -> Self {
        let text = text.to_ascii_lowercase();
        if text.contains("timed out") || text.contains("timeout") {
            Self::TimedOut
        } else if text.contains("certificate") {
            Self::CertificateRefused
        } else if text.contains("tls") || text.contains("handshake") {
            Self::TlsRefused
        } else {
            otherwise
        }
    }
}

#[derive(Serialize)]
struct Tested<'a> {
    result: bool,
    message: &'a str,
}

fn tested(result: bool, message: &str) -> SabAnswer {
    SabAnswer::value(&Tested { result, message })
}

/// A test that was not made, because the request cannot be one: `message` is the text.
pub(super) fn refused(message: &str) -> SabAnswer {
    tested(false, message)
}
