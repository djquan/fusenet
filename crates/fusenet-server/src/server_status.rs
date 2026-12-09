//! What fusenet knows of each news server's health, in the words the UI uses.
//!
//! ```text
//!   Test (Setup, Servers) ─────────► probe ──┬─► the answer the page shows
//!   start, a server saved ─────────► probe ──┤
//!   a failing server, every 2 min ─► probe ──┤
//!   engine events (follow.rs) ───────────────┴─► ServerStatus ──► Servers row, System, Queue, `servererror`
//! ```
//!
//! One [`probe`] connects and logs in as a job's connections do, and every page that tests a
//! server shows its [`Probe`]: green with the time it took, or red with a [`Problem`] in the words
//! of [`crate::plain`]. The raw text goes to a muted line of the Test result and nowhere else.
//! [`ServerStatus`] keeps the last outcome of each server and when it was seen.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use fusenet::{Credentials, ServerConfig, ServerFailure, TlsMode, Tuning};
use sha2::{Digest, Sha256};

use crate::domain::Timestamp;
use crate::plain::Phrase;
use crate::settings::Snapshot;

/// How long a probe waits for a server before it says nothing answers.
pub const PROBE_TIME: Duration = Duration::from_secs(15);

/// How often a failing server is probed again.
const RECHECK: Duration = Duration::from_secs(120);

/// How often a failing server is probed again: every two minutes, and every 200 ms in a build with
/// `crash-points` that asks for `FUSENET_TEST_TUNING=quick`, as the dispatcher's clocks do.
pub fn recheck_for_process() -> Duration {
    #[cfg(feature = "crash-points")]
    if std::env::var("FUSENET_TEST_TUNING").as_deref() == Ok("quick") {
        return Duration::from_millis(200);
    }
    RECHECK
}

/// What is wrong with a server, as a person reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    /// The sentence: "Nothing answers at news.example.com:563."
    pub text: String,
    /// What to try next, or nothing.
    pub next: String,
    /// The library's own words, for a muted line under the sentence. Never on a page that is not a
    /// Test result.
    pub detail: String,
    /// Whether the server was reached and refused the login, as against not being reached.
    pub login: bool,
    /// Whether trying the login again can lock the account ([`locks_out`]). The recheck timer
    /// leaves such a server alone.
    pub lockout: bool,
}

/// What a probe found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Probe {
    /// The server accepted the connection and the login in `ms` milliseconds.
    Ok {
        /// How long connecting and logging in took.
        ms: u64,
    },
    /// It did not.
    Failed(Problem),
}

impl Probe {
    /// The words of a failure ahead of its time: "Cannot log in: Wrong user name or password."
    /// "Cannot connect: Nothing answers at news.example.com:563."
    pub fn headline(&self) -> String {
        match self {
            Self::Ok { .. } => "Working".to_owned(),
            Self::Failed(problem) if problem.login => format!("Cannot log in: {}", problem.text),
            Self::Failed(problem) => format!("Cannot connect: {}", problem.text),
        }
    }
}

/// What a probe of one server asks.
#[derive(Debug, Clone)]
pub struct Target {
    /// The host.
    pub host: String,
    /// The port.
    pub port: u16,
    /// Whether the connection starts with TLS.
    pub tls: bool,
    /// The user name and password, if the server wants a login.
    pub login: Option<(String, String)>,
}

/// Connects to the server and logs in, as a job's connections would, and says what it found.
pub async fn probe(target: &Target) -> Probe {
    let mut config = ServerConfig::new(&target.host, target.port);
    config.tls = if target.tls {
        TlsMode::Implicit
    } else {
        TlsMode::None
    };
    config.credentials = target
        .login
        .as_ref()
        .map(|(user, password)| Credentials::new(user, password));
    let started = std::time::Instant::now();
    let checked = tokio::time::timeout(
        PROBE_TIME,
        fusenet::check_server(&config, &Tuning::default()),
    )
    .await;
    match checked {
        Ok(Ok(check)) => match check.outcome {
            Ok(()) => Probe::Ok {
                ms: u64::try_from(check.elapsed.as_millis()).unwrap_or(u64::MAX),
            },
            Err(failure) => Probe::Failed(problem_of(&failure, target, started.elapsed())),
        },
        Ok(Err(error)) => Probe::Failed(Problem {
            text: format!("{}:{} cannot be used.", target.host, target.port),
            next: "Check the host and the port.".to_owned(),
            detail: error.to_string(),
            login: false,
            lockout: false,
        }),
        Err(_) => Probe::Failed(problem_of(
            &ServerFailure::Unreachable("timed out".to_owned()),
            target,
            PROBE_TIME,
        )),
    }
}

/// The failure of a server as a problem: the phrase of its kind, what to try, and its own text.
pub fn problem_of(failure: &ServerFailure, target: &Target, waited: Duration) -> Problem {
    let (host, port) = (target.host.clone(), target.port);
    let (text, next, login) = match failure {
        ServerFailure::AuthFailed(_) => (
            Phrase::WrongLogin,
            "Check the user name and the password.".to_owned(),
            true,
        ),
        ServerFailure::ConnectionLimit(_) => (
            Phrase::TooManyConnections,
            "Lower Connections to what your provider allows.".to_owned(),
            true,
        ),
        ServerFailure::Unreachable(raw) | ServerFailure::Protocol(raw) => {
            let raw = raw.to_ascii_lowercase();
            let has = |words: &[&str]| words.iter().any(|word| raw.contains(word));
            if has(&["refused"]) {
                (
                    Phrase::NothingAnswers { host, port },
                    "Check the port (563 with TLS, 119 without).".to_owned(),
                    false,
                )
            } else if has(&[
                "lookup address",
                "name or service not known",
                "no such host",
                "not known",
                "name resolution",
                "no address associated",
            ]) {
                (
                    Phrase::NoSuchName { host },
                    "Check the host name.".to_owned(),
                    false,
                )
            } else if has(&["timed out", "timeout"]) {
                (
                    Phrase::NoAnswer {
                        secs: waited.as_secs().max(1),
                    },
                    "Check the host name and the port.".to_owned(),
                    false,
                )
            } else if has(&["certificate"]) {
                (
                    Phrase::Untrusted { host },
                    "It may be the wrong host name for this certificate.".to_owned(),
                    false,
                )
            } else if has(&["tls", "handshake", "corrupt message", "invalidcontenttype"]) {
                (
                    Phrase::NotTls { host, port },
                    "Turn off Use TLS, or use the port the server has for TLS.".to_owned(),
                    false,
                )
            } else {
                (
                    Phrase::Unreachable {
                        what: format!("{host}:{port}"),
                    },
                    "Check the host name and the port.".to_owned(),
                    false,
                )
            }
        }
        _ => (
            Phrase::Unreachable {
                what: format!("{host}:{port}"),
            },
            String::new(),
            false,
        ),
    };
    Problem {
        text: text.to_string(),
        next,
        detail: failure.to_string(),
        login,
        lockout: locks_out(failure),
    }
}

/// Whether trying the login again after `failure` can lock the account: the server refused the
/// user name or password. A server full of connections, or one that cannot be reached, is not.
/// Both the recheck timer and the probe of a queue held for the servers leave such a server alone.
pub fn locks_out(failure: &ServerFailure) -> bool {
    matches!(failure, ServerFailure::AuthFailed(_))
}

/// The last outcome of a probe of a server and when it was made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checked {
    /// When.
    pub at: Timestamp,
    /// What it found.
    pub probe: Probe,
}

#[derive(Debug)]
struct Entry {
    checked: Checked,
    /// A digest of what was probed, so the same server is not probed again for nothing.
    made_from: [u8; 32],
}

/// The last outcome of each news server, by name. Cloning shares it.
#[derive(Debug, Clone, Default)]
pub struct ServerStatus {
    inner: Arc<Mutex<BTreeMap<String, Entry>>>,
    /// The servers a probe is out for: a refresh while it waits does not send another.
    probing: Arc<Mutex<BTreeSet<Probing>>>,
}

/// A server a probe is out for: its name and what the probe is made from.
type Probing = (String, [u8; 32]);

impl ServerStatus {
    fn entries(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Entry>> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The last outcome of the server called `name`.
    pub fn get(&self, name: &str) -> Option<Checked> {
        self.entries().get(name).map(|entry| entry.checked.clone())
    }

    /// Notes what a probe or the engine found of the server `name`.
    pub fn record(&self, name: &str, made_from: [u8; 32], probe: Probe) {
        self.entries().insert(
            name.to_owned(),
            Entry {
                checked: Checked {
                    at: Timestamp::now(),
                    probe,
                },
                made_from,
            },
        );
    }

    /// Notes a failure the engine reported while it ran a job, keeping what a probe made the
    /// server out of.
    pub fn note_failure(&self, name: &str, problem: Problem) {
        let mut entries = self.entries();
        let made_from = entries.get(name).map_or([0; 32], |entry| entry.made_from);
        entries.insert(
            name.to_owned(),
            Entry {
                checked: Checked {
                    at: Timestamp::now(),
                    probe: Probe::Failed(problem),
                },
                made_from,
            },
        );
    }

    /// Notes that the server `name` delivered articles while the engine ran a job: a failure it
    /// had is over. A server with no failure is left as its probe found it.
    pub fn note_working(&self, name: &str) {
        if let Some(entry) = self.entries().get_mut(name)
            && matches!(entry.checked.probe, Probe::Failed(_))
        {
            entry.checked = Checked {
                at: Timestamp::now(),
                probe: Probe::Ok { ms: 0 },
            };
        }
    }

    /// Every server whose last outcome is a failure, with it.
    pub fn failing(&self) -> Vec<(String, Problem, Timestamp)> {
        self.entries()
            .iter()
            .filter_map(|(name, entry)| match &entry.checked.probe {
                Probe::Failed(problem) => Some((name.clone(), problem.clone(), entry.checked.at)),
                Probe::Ok { .. } => None,
            })
            .collect()
    }

    /// Probes each enabled server of `snap` that was not probed as it is now, in the background,
    /// and forgets the servers `snap` no longer has or has turned off.
    pub fn refresh(&self, snap: &Snapshot) {
        self.probe_where(snap, |_| false);
    }

    /// [`refresh`](Self::refresh), and probes again each server whose last outcome is a failure,
    /// whether a probe or a job found it: a failure ends when the server answers, with no job to
    /// show it. A refused login is not tried again, as some providers lock an account after
    /// repeated bad logins; a change to the server, a Test or a job ends it.
    pub fn recheck(&self, snap: &Snapshot) {
        self.probe_where(
            snap,
            |entry| matches!(&entry.checked.probe, Probe::Failed(problem) if !problem.lockout),
        );
    }

    /// Probes in the background each enabled server of `snap` that has no outcome, was probed as
    /// it was before, or for which `again` holds, and forgets the rest.
    fn probe_where(&self, snap: &Snapshot, again: impl Fn(&Entry) -> bool) {
        let wanted = targets(snap);
        self.entries()
            .retain(|name, _| wanted.iter().any(|(kept, _, _)| kept == name));
        for (name, made_from, target) in wanted {
            let current = self
                .entries()
                .get(&name)
                .is_some_and(|entry| entry.made_from == made_from && !again(entry));
            if current {
                continue;
            }
            let Ok(runtime) = tokio::runtime::Handle::try_current() else {
                continue;
            };
            let key = (name.clone(), made_from);
            if !self
                .probing
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(key.clone())
            {
                continue;
            }
            let status = self.clone();
            runtime.spawn(async move {
                let found = probe(&target).await;
                status.record(&name, made_from, found);
                status
                    .probing
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remove(&key);
            });
        }
    }

    /// Notes what a Test of the server at `index` found, when the Test was of the server as it is
    /// stored: a Test of a form with other values says nothing of the server. Gives the server's
    /// name when it noted it.
    pub fn tested(
        &self,
        snap: &Snapshot,
        index: usize,
        target: &Target,
        found: &Probe,
    ) -> Option<String> {
        let (name, made_from, stored) = stored_target(snap, index)?;
        if digest_of(target) != digest_of(&stored) {
            return None;
        }
        self.record(&name, made_from, found.clone());
        Some(name)
    }
}

/// The enabled servers of `snap` as probes are made of them: name, digest and target.
fn targets(snap: &Snapshot) -> Vec<(String, [u8; 32], Target)> {
    (0..snap.settings.servers.len())
        .filter_map(|index| stored_target(snap, index))
        .filter(|(name, _, _)| {
            snap.settings
                .servers
                .iter()
                .any(|server| server.enabled && &server.name == name)
        })
        .collect()
}

/// The server at `index` as a probe target, with its name and digest.
fn stored_target(snap: &Snapshot, index: usize) -> Option<(String, [u8; 32], Target)> {
    let server = snap.settings.servers.get(index)?;
    let login = server.username.as_ref().and_then(|user| {
        let password = snap
            .server_passwords
            .get(index)
            .and_then(Option::as_ref)
            .map(|secret| secret.expose().to_owned())?;
        Some((user.clone(), password))
    });
    let target = Target {
        host: server.host.clone(),
        port: server.port,
        tls: server.tls,
        login,
    };
    Some((server.name.clone(), digest_of(&target), target))
}

/// A digest of what a probe is made from. It stands for the password and is not reversible.
pub fn digest_of(target: &Target) -> [u8; 32] {
    let mut digest = Sha256::new();
    let mut put = |text: &str| {
        digest.update(text.len().to_le_bytes());
        digest.update(text.as_bytes());
    };
    put(&target.host);
    put(&target.port.to_string());
    put(if target.tls { "tls" } else { "plain" });
    if let Some((user, password)) = &target.login {
        put(user);
        put(password);
    }
    digest.finalize().into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(host: &str, port: u16, tls: bool) -> Target {
        Target {
            host: host.to_owned(),
            port,
            tls,
            login: None,
        }
    }

    fn failed(probe: Probe) -> Problem {
        match probe {
            Probe::Failed(problem) => problem,
            Probe::Ok { .. } => panic!("the probe passed"),
        }
    }

    #[tokio::test]
    async fn a_port_nothing_listens_on_is_nothing_answers_with_the_next_step() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let problem = failed(probe(&target("127.0.0.1", port, false)).await);
        assert_eq!(
            problem.text,
            format!("Nothing answers at 127.0.0.1:{port}.")
        );
        assert_eq!(problem.next, "Check the port (563 with TLS, 119 without).");
        assert!(!problem.login);
        assert!(!problem.text.contains("os error"), "{}", problem.text);
        assert!(problem.detail.to_ascii_lowercase().contains("refused"));
    }

    #[tokio::test]
    async fn a_name_that_does_not_exist_is_a_name_that_does_not_resolve() {
        let problem = failed(probe(&target("nothing.invalid", 119, false)).await);
        assert_eq!(problem.text, "The name nothing.invalid does not resolve.");
    }

    #[tokio::test]
    async fn a_plain_listener_met_with_tls_does_not_speak_tls() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            use tokio::io::AsyncWriteExt;
            while let Ok((mut socket, _)) = listener.accept().await {
                let _ = socket.write_all(b"200 hello, I am not TLS\r\n").await;
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        });
        let problem = failed(probe(&target("127.0.0.1", port, true)).await);
        assert_eq!(
            problem.text,
            format!("127.0.0.1:{port} does not speak TLS.")
        );
    }

    #[test]
    fn a_refused_login_and_a_full_server_are_logins_and_only_the_refused_login_can_lock_out() {
        let t = target("news.example.com", 563, true);
        let waited = Duration::from_secs(3);
        let wrong = problem_of(&ServerFailure::AuthFailed("481 no".into()), &t, waited);
        assert_eq!(wrong.text, "Wrong user name or password.");
        assert!(wrong.login);
        assert!(wrong.lockout);
        let full = problem_of(&ServerFailure::ConnectionLimit("502".into()), &t, waited);
        assert_eq!(full.text, "The server refused: too many connections.");
        assert!(full.login);
        assert!(!full.lockout);
        let slow = problem_of(
            &ServerFailure::Unreachable("connecting: timed out after 10s".into()),
            &t,
            waited,
        );
        assert_eq!(slow.text, "No answer in 3 s.");
        assert!(!slow.lockout);
        let cert = problem_of(
            &ServerFailure::Protocol(
                "in the TLS handshake: invalid peer certificate: UnknownIssuer".into(),
            ),
            &t,
            waited,
        );
        assert_eq!(
            cert.text,
            "The TLS certificate of news.example.com is not trusted."
        );
        assert_eq!(
            Probe::Failed(wrong).headline(),
            "Cannot log in: Wrong user name or password."
        );
        assert_eq!(
            Probe::Failed(slow).headline(),
            "Cannot connect: No answer in 3 s."
        );
    }

    #[test]
    fn the_status_keeps_the_last_outcome_by_name_and_lists_the_failing() {
        let status = ServerStatus::default();
        status.record("a", [1; 32], Probe::Ok { ms: 5 });
        status.record(
            "b",
            [2; 32],
            Probe::Failed(problem_of(
                &ServerFailure::AuthFailed("481".into()),
                &target("b", 119, false),
                Duration::ZERO,
            )),
        );
        assert_eq!(status.get("a").unwrap().probe, Probe::Ok { ms: 5 });
        let failing = status.failing();
        assert_eq!(failing.len(), 1);
        assert_eq!(failing[0].0, "b");
        assert!(status.get("c").is_none());
    }

    #[test]
    fn a_failure_the_engine_noted_is_over_once_the_server_delivers_and_keeps_what_was_probed() {
        let status = ServerStatus::default();
        status.record("a", [7; 32], Probe::Ok { ms: 5 });
        let lost = problem_of(
            &ServerFailure::Unreachable("connection refused".into()),
            &target("a", 119, false),
            Duration::ZERO,
        );
        status.note_failure("a", lost.clone());
        assert_eq!(
            status.failing(),
            [("a".to_owned(), lost, status.get("a").unwrap().at)]
        );
        status.note_working("a");
        assert!(status.failing().is_empty());
        assert!(matches!(status.get("a").unwrap().probe, Probe::Ok { .. }));
        assert_eq!(status.entries().get("a").unwrap().made_from, [7; 32]);
        status.note_working("never-probed");
        assert!(status.get("never-probed").is_none());
    }

    #[test]
    fn what_a_probe_is_made_from_changes_the_digest_and_hides_the_password() {
        let mut t = target("h", 1, true);
        let plain = digest_of(&t);
        t.login = Some(("u".into(), "p".into()));
        let with_login = digest_of(&t);
        assert_ne!(plain, with_login);
        t.login = Some(("u".into(), "q".into()));
        assert_ne!(with_login, digest_of(&t));
    }
}
