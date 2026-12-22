//! `config&name=test_server`: a login to a news server, which `sab::server_test` reads and words.
//! The full key is the strongest credential there is, and a test of "a server" must not become a
//! way to reach what the server can reach and the caller cannot (HP12). So:
//!
//! - A host and port that are a `[[server]]` of the settings, enabled or not, are the operator's
//!   own and are tested as they are.
//! - Any other target is resolved here, and every address it has must be a public one
//!   (`outbound::classify`): a name with one private address among public ones is refused whole,
//!   since the engine would choose among them itself. A refused target is answered at once and
//!   nothing connects to it.
//! - A masked password is the stored one only at the host, port and TLS it was stored for
//!   (`masked`). At any other address it is answered as a password to type again, and nothing
//!   connects.
//! - One connection, one login, then goodbye. No other port is tried, as 4.5.4 tries 80, 119 and
//!   563 to guess what a failure meant.
//! - A test takes the time the request says up to 15 seconds, the lookup included, and at most two
//!   run at once: a third is told so at once.
//!
//! A name is resolved here and again by the engine when it connects, so a name whose answer
//! changes between the two is the limit of the check. The full key reaches private addresses
//! through `addurl` anyway (HP12), so this closes the one more way that would have told it which
//! of them listen. A refusal never says what a name resolved to.

use std::net::IpAddr;

use fusenet::{Credentials, ServerConfig, ServerFailure, TlsMode, Tuning};

use super::api::Call;
use super::sab::SabAnswer;
use super::sab::server_test::{Outcome, Password, ServerTest};
use crate::masked::{Address, Kept, Stored};
use crate::outbound::{Class, classify};
use crate::settings::Snapshot;

pub(super) async fn run(call: &Call<'_>, test: ServerTest) -> SabAnswer {
    let password = match &test.password {
        Password::Given(password) => password.clone(),
        Password::Masked { server } => {
            let at = Address::new(test.ssl, &test.host, test.port);
            let kept = call
                .snap
                .settings
                .servers
                .iter()
                .position(|stored| stored.name == *server)
                .map(|index| call.snap.kept(Stored::Server(index), &at));
            match kept {
                Some(Kept::Elsewhere(_)) => return test.answer(Outcome::Masked),
                kept => kept
                    .and_then(Kept::secret)
                    .map(|secret| secret.expose().to_owned())
                    .unwrap_or_default(),
            }
        }
    };
    let Ok(_place) = call.app.server_tests().try_acquire() else {
        return test.answer(Outcome::Busy);
    };
    let outcome = tokio::time::timeout(test.timeout, check(call.snap, &test, &password))
        .await
        .unwrap_or(Outcome::TimedOut);
    test.answer(outcome)
}

/// What a test of `test` with `password` comes to. It does not time itself.
async fn check(snap: &Snapshot, test: &ServerTest, password: &str) -> Outcome {
    let host = without_brackets(&test.host);
    if !is_a_configured_server(snap, host, test.port) {
        match judge(host, test.port).await {
            Judged::Public => {}
            Judged::NotPublic => return Outcome::NotPublic,
            Judged::NoAddress => return Outcome::NoAddress,
        }
    }
    let mut server = ServerConfig::new(host, test.port);
    server.tls = if test.ssl {
        TlsMode::Implicit
    } else {
        TlsMode::None
    };
    server.max_connections = 1;
    if !test.username.is_empty() && !password.is_empty() {
        server.credentials = Some(Credentials::new(&test.username, password));
    }
    let mut tuning = Tuning::default();
    tuning.connect_timeout = test.timeout;
    tuning.tls_timeout = test.timeout;
    tuning.read_idle_timeout = test.timeout;
    match fusenet::check_server(&server, &tuning).await {
        Ok(check) => match check.outcome {
            Ok(()) => Outcome::Accepted,
            Err(ServerFailure::AuthFailed(_)) if server.credentials.is_none() => {
                Outcome::LoginNeeded
            }
            Err(failure) => Outcome::of(&failure),
        },
        Err(_) => Outcome::Invalid,
    }
}

/// `[::1]` as a URL writes an address and `::1` as a connection takes it.
fn without_brackets(host: &str) -> &str {
    host.strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(host)
}

/// Whether the settings have a server at `host` and `port`, however its name is written.
fn is_a_configured_server(snap: &Snapshot, host: &str, port: u16) -> bool {
    let same = |a: &str, b: &str| {
        a.trim_end_matches('.')
            .eq_ignore_ascii_case(b.trim_end_matches('.'))
    };
    snap.settings
        .servers
        .iter()
        .any(|server| server.port == port && same(&server.host, host))
}

enum Judged {
    Public,
    NotPublic,
    NoAddress,
}

/// Resolves `host` as the system does, which reads `2130706433` and `0x7f.1` as the addresses they
/// are, and judges every address it has.
async fn judge(host: &str, port: u16) -> Judged {
    let addresses: Vec<IpAddr> = match host.parse::<IpAddr>() {
        Ok(address) => vec![address],
        Err(_) => match tokio::net::lookup_host((host, port)).await {
            Ok(found) => found.map(|socket| socket.ip()).collect(),
            Err(_) => return Judged::NoAddress,
        },
    };
    if addresses.is_empty() {
        Judged::NoAddress
    } else if addresses
        .iter()
        .all(|address| classify(*address) == Class::Public)
    {
        Judged::Public
    } else {
        Judged::NotPublic
    }
}
