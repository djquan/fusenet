//! What fusenet knows of each news server's health, in the words the UI uses, and so which servers
//! the engine logs in to.
//!
//! ```text
//!   Test (Setup, Servers) ─────────► probe ──┬─► the answer the page shows
//!   start, a server saved ─────────► probe ──┤
//!   a failing server, every 2 min ─► probe ──┤
//!   a probe of a held queue ─────────────────┤
//!   engine events (follow.rs) ───────────────┴─► ServerStatus ──► Servers row, System, Queue, `servererror`
//!   the settings (Live) ─► the servers now ──────►     │
//!                                                     └─► usable: all but the refused, which
//!                                                         a job is submitted to and a probe asks
//! ```
//!
//! One [`probe`] connects and logs in as a job's connections do, and every page that tests a
//! server shows its [`Probe`]: green with the time it took, or red with a [`Problem`] in the words
//! of [`crate::plain`]. The raw text goes to a muted line of the Test result and nowhere else.
//! [`ServerStatus`] keeps the last outcome of each server and when it was seen, under a digest of
//! the login it was made with. It is the one place a refused login is kept: some providers lock an
//! account after repeated bad logins, so a server whose login was refused, as it is now, is left
//! out of the servers a job is submitted to, of the probes of a held queue and of the two-minute
//! recheck, until a save changes its login or a Test of it passes. An outcome made with a login
//! the server no longer has says nothing of it and is not kept.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use fusenet::{Credentials, ServerConfig, ServerFailure, TlsMode, Tuning};
use sha2::{Digest, Sha256};
use tokio::sync::watch;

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
    /// Whether trying the login again can lock the account ([`locks_out`]): the outcome is a
    /// refused login, which [`ServerStatus`] keeps the server out of every login for.
    pub lockout: bool,
}

impl Problem {
    /// The problem as a sentence about the server called `name`: "Kestrel News cannot log in.
    /// Wrong user name or password."
    pub fn of_server(&self, name: &str) -> String {
        let what = if self.login {
            "cannot log in"
        } else {
            "cannot be reached"
        };
        format!("{name} {what}. {}", self.text)
    }
}

/// What a probe found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Probe {
    /// The server accepted the connection, and the login if there is one.
    Ok {
        /// How long that took, in milliseconds.
        ms: u64,
        /// Whether a login was made, as against a server that wants none.
        logged_in: bool,
    },
    /// It did not.
    Failed(Problem),
}

impl Probe {
    /// What to say on the User name of a form whose `login` was tried: the server wants one, and
    /// the form has none.
    pub fn login_needed(&self, login: Option<&(String, String)>) -> Option<&str> {
        match self {
            Self::Failed(problem) if problem.lockout && login.is_none() => Some(&problem.text),
            _ => None,
        }
    }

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
                logged_in: target.login.is_some(),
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
        ServerFailure::AuthFailed(_) if target.login.is_none() => {
            (Phrase::LoginNeeded, String::new(), true)
        }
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

/// A news server as the settings give it now: its name, a digest of what logging in to it is made
/// of ([`login_of`]), and what the engine connects to it with.
#[derive(Debug, Clone)]
pub struct NewsServer {
    /// `[[server]] name`.
    pub name: String,
    /// The digest of its host, port, TLS, user name and password.
    pub login: [u8; 32],
    /// What the engine connects with.
    pub config: ServerConfig,
}

impl NewsServer {
    /// The server called `name` that the engine connects to with `config`.
    pub fn new(name: String, config: ServerConfig) -> Self {
        Self {
            name,
            login: login_of(&config),
            config,
        }
    }

    /// What a probe of it asks.
    pub fn target(&self) -> Target {
        target_of(&self.config)
    }
}

/// What a probe of the server the engine connects to with `config` asks.
pub fn target_of(config: &ServerConfig) -> Target {
    Target {
        host: config.host.clone(),
        port: config.port,
        tls: !matches!(config.tls, TlsMode::None),
        login: config
            .credentials
            .as_ref()
            .map(|login| (login.username.clone(), login.password.clone())),
    }
}

/// The digest of what logging in to the server `config` describes is made of: two outcomes made
/// with the same digest are about the same login.
pub fn login_of(config: &ServerConfig) -> [u8; 32] {
    digest_of(&target_of(config))
}

#[derive(Debug)]
struct Entry {
    checked: Checked,
    /// A digest of the login the outcome was made with.
    made_from: [u8; 32],
    /// [`Known::noted`] when it was noted.
    noted: u64,
}

/// The servers as the settings give them now, and the last outcome of each.
#[derive(Debug, Default)]
struct Known {
    /// The enabled servers, in the order of the settings.
    servers: Vec<NewsServer>,
    entries: BTreeMap<String, Entry>,
    /// How many outcomes were noted: what orders them, where `Checked::at` is to the second.
    noted: u64,
}

/// How many outcomes the status had noted when a probe began ([`ServerStatus::mark`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mark(u64);

impl Known {
    /// The entry of an outcome noted now.
    fn entry(&mut self, probe: Probe, made_from: [u8; 32]) -> Entry {
        self.noted += 1;
        Entry {
            checked: Checked {
                at: Timestamp::now(),
                probe,
            },
            made_from,
            noted: self.noted,
        }
    }

    /// The server `name`, when an outcome made with `made_from` is about it as it is now.
    fn current(&self, name: &str, made_from: [u8; 32]) -> Option<&NewsServer> {
        self.servers
            .iter()
            .find(|server| server.name == name && server.login == made_from)
    }

    /// Whether `server`, as it is now, refused the login.
    fn refused(&self, server: &NewsServer) -> bool {
        self.entries.get(&server.name).is_some_and(|entry| {
            entry.made_from == server.login
                && matches!(&entry.checked.probe, Probe::Failed(problem) if problem.lockout)
        })
    }

    /// The names of the servers that refused the login.
    fn refusals(&self) -> BTreeSet<String> {
        self.servers
            .iter()
            .filter(|server| self.refused(server))
            .map(|server| server.name.clone())
            .collect()
    }

    /// The servers that did not refuse the login, in the order of the settings.
    fn usable(&self) -> Vec<NewsServer> {
        self.servers
            .iter()
            .filter(|server| !self.refused(server))
            .cloned()
            .collect()
    }
}

/// The last outcome of each news server, by name, and the servers a job logs in to: every enabled
/// server of the settings but those whose login was refused. Cloning shares it.
#[derive(Debug, Clone)]
pub struct ServerStatus {
    known: Arc<Mutex<Known>>,
    /// The servers a probe is out for: a refresh while it waits does not send another.
    probing: Arc<Mutex<BTreeSet<Probing>>>,
    /// Counts the refusals that ended: a Test that logged in, a save that changed the login.
    returned: Arc<watch::Sender<u64>>,
}

impl Default for ServerStatus {
    fn default() -> Self {
        Self {
            known: Arc::default(),
            probing: Arc::default(),
            returned: Arc::new(watch::Sender::new(0)),
        }
    }
}

/// A server a probe is out for: its name and what the probe is made from.
type Probing = (String, [u8; 32]);

impl ServerStatus {
    fn known(&self) -> MutexGuard<'_, Known> {
        self.known.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes `servers` as the enabled servers of the settings and forgets each outcome that is not
    /// of a server they have with the login it has now. A server whose login changed is no longer
    /// refused, and nothing is known of it until a probe of the new login answers: the refusal was
    /// of the old login.
    pub fn follow(&self, servers: Vec<NewsServer>) {
        let mut known = self.known();
        let before = known.refusals();
        known.entries.retain(|name, entry| {
            servers
                .iter()
                .any(|server| &server.name == name && server.login == entry.made_from)
        });
        known.servers = servers;
        self.tell_returned(&known, &before);
    }

    /// The last outcome of the server called `name`.
    pub fn get(&self, name: &str) -> Option<Checked> {
        self.known()
            .entries
            .get(name)
            .map(|entry| entry.checked.clone())
    }

    /// Notes what a probe or the engine found of the server `name`, logged in to with the login
    /// `made_from` digests. An outcome of a login the server no longer has, or of a server the
    /// settings no longer have, is not noted.
    pub fn record(&self, name: &str, made_from: [u8; 32], probe: Probe) {
        self.note(name, made_from, probe, None);
    }

    /// Where the outcomes stand, for [`record_since`](Self::record_since): taken before a probe
    /// that may wait long for its answers.
    pub fn mark(&self) -> Mark {
        Mark(self.known().noted)
    }

    /// Notes what a probe begun at `begun` found, as [`record`](Self::record) does, unless an
    /// outcome of the server was noted since: a refusal noted while the probe waited is newer than
    /// a login the probe made before it.
    pub fn record_since(&self, name: &str, made_from: [u8; 32], probe: Probe, begun: Mark) {
        self.note(name, made_from, probe, Some(begun));
    }

    fn note(&self, name: &str, made_from: [u8; 32], probe: Probe, begun: Option<Mark>) {
        let mut known = self.known();
        let newer = known
            .entries
            .get(name)
            .is_some_and(|entry| begun.is_some_and(|Mark(at)| entry.noted > at));
        if newer || known.current(name, made_from).is_none() {
            return;
        }
        let before = known.refusals();
        let entry = known.entry(probe, made_from);
        known.entries.insert(name.to_owned(), entry);
        self.tell_returned(&known, &before);
    }

    /// Notes that a job's session to the server `name`, logged in to with the login `made_from`
    /// digests, delivered an article or said it does not have one: a failure it had is over. A
    /// server with no failure is left as its probe found it, and so is a refused login: a session
    /// that logged in before the provider began refusing still delivers, and says nothing of the
    /// login. A save of another login, a Test, or a probe that logs in ends a refusal.
    pub fn note_working(&self, name: &str, made_from: [u8; 32]) {
        let mut known = self.known();
        let Some(server) = known.current(name, made_from) else {
            return;
        };
        let logged_in = server.config.credentials.is_some();
        let before = known.refusals();
        if known.entries.get(name).is_some_and(
            |entry| matches!(&entry.checked.probe, Probe::Failed(problem) if !problem.lockout),
        ) {
            let entry = known.entry(Probe::Ok { ms: 0, logged_in }, made_from);
            known.entries.insert(name.to_owned(), entry);
        }
        self.tell_returned(&known, &before);
    }

    /// Wakes whoever waits for a refusal to end when one ended since `before`.
    fn tell_returned(&self, known: &Known, before: &BTreeSet<String>) {
        if !before.is_subset(&known.refusals()) {
            self.returned
                .send_modify(|count| *count = count.wrapping_add(1));
        }
    }

    /// The servers that did not refuse the login, as the settings give them now: those a job and
    /// a probe of a held queue log in to. Empty when every one refused once there is an engine,
    /// since the settings give the status its servers before they build the engine. Read it once
    /// for a decision and what it acts on, as a submit does, so a refusal that lands between the
    /// two cannot reach either.
    pub fn usable(&self) -> Vec<NewsServer> {
        self.known().usable()
    }

    /// Keep a refused login in the count without attempting it again.
    pub fn sample_targets(&self) -> (usize, Vec<NewsServer>) {
        let known = self.known();
        (known.servers.len(), known.usable())
    }

    /// Every enabled server, as the settings give it now.
    pub fn servers(&self) -> Vec<NewsServer> {
        self.known().servers.clone()
    }

    /// A receiver that wakes each time a refusal ends.
    pub fn returned(&self) -> watch::Receiver<u64> {
        self.returned.subscribe()
    }

    /// Every server whose last outcome is a failure, with it.
    pub fn failing(&self) -> Vec<(String, Problem, Timestamp)> {
        self.known()
            .entries
            .iter()
            .filter_map(|(name, entry)| match &entry.checked.probe {
                Probe::Failed(problem) => Some((name.clone(), problem.clone(), entry.checked.at)),
                Probe::Ok { .. } => None,
            })
            .collect()
    }

    /// Probes each server that was not probed with the login it has now, in the background.
    pub fn refresh(&self) {
        self.probe_where(|_| false);
    }

    /// [`refresh`](Self::refresh), and probes again each server whose last outcome is a failure,
    /// whether a probe or a job found it: a failure ends when the server answers, with no job to
    /// show it. A refused login is not tried again; a save of another login or a Test ends it.
    pub fn recheck(&self) {
        self.probe_where(
            |entry| matches!(&entry.checked.probe, Probe::Failed(problem) if !problem.lockout),
        );
    }

    /// Probes in the background each server that has no outcome, was probed with another login,
    /// or for which `again` holds.
    fn probe_where(&self, again: impl Fn(&Entry) -> bool) {
        let servers = self.known().servers.clone();
        for server in servers {
            let current = self
                .known()
                .entries
                .get(&server.name)
                .is_some_and(|entry| entry.made_from == server.login && !again(entry));
            if current {
                continue;
            }
            let Ok(runtime) = tokio::runtime::Handle::try_current() else {
                continue;
            };
            let key = (server.name.clone(), server.login);
            if !self
                .probing
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(key.clone())
            {
                continue;
            }
            let status = self.clone();
            let begun = self.mark();
            runtime.spawn(async move {
                match probe(&server.target()).await {
                    found @ Probe::Ok { .. } => {
                        status.record_since(&server.name, server.login, found, begun);
                    }
                    found @ Probe::Failed(_) => status.record(&server.name, server.login, found),
                }
                status
                    .probing
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remove(&key);
            });
        }
    }

    /// Notes what a Test of the server at `index` found, when the Test was of the server as it is
    /// stored: a Test of a form with other values says nothing of the server.
    pub fn tested(&self, snap: &Snapshot, index: usize, target: &Target, found: &Probe) {
        let Some((name, made_from, stored)) = stored_target(snap, index) else {
            return;
        };
        if digest_of(target) == digest_of(&stored) {
            self.record(&name, made_from, found.clone());
        }
    }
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

    fn worked(ms: u64) -> Probe {
        Probe::Ok {
            ms,
            logged_in: true,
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
        let mut t = target("news.example.com", 563, true);
        t.login = Some(("user".into(), "password".into()));
        let waited = Duration::from_secs(3);
        let wrong = problem_of(&ServerFailure::AuthFailed("481 no".into()), &t, waited);
        assert_eq!(wrong.text, "Wrong user name or password.");
        assert!(wrong.login);
        assert!(wrong.lockout);
        t.login = None;
        let wanted = problem_of(&ServerFailure::AuthFailed("480 login".into()), &t, waited);
        assert_eq!(wanted.text, "The server needs a user name and password.");
        assert!(wanted.login && wanted.lockout);
        let found = Probe::Failed(wanted);
        assert!(found.login_needed(None).is_some());
        assert!(
            found
                .login_needed(Some(&("u".into(), "p".into())))
                .is_none()
        );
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

    /// A server the engine connects to at `host`, logging in with `password`.
    fn server(name: &str, host: &str, password: &str) -> NewsServer {
        let mut config = ServerConfig::new(host, 119);
        config.tls = TlsMode::None;
        config.credentials = Some(Credentials::new("user", password));
        NewsServer::new(name.to_owned(), config)
    }

    fn refused_login(server: &NewsServer) -> Probe {
        Probe::Failed(problem_of(
            &ServerFailure::AuthFailed("481".into()),
            &server.target(),
            Duration::ZERO,
        ))
    }

    fn names(servers: &[NewsServer]) -> Vec<&str> {
        servers.iter().map(|server| server.name.as_str()).collect()
    }

    #[test]
    fn the_status_keeps_the_last_outcome_by_name_and_lists_the_failing() {
        let status = ServerStatus::default();
        let (a, b) = (server("a", "a.example", "p"), server("b", "b.example", "p"));
        status.follow(vec![a.clone(), b.clone()]);
        status.record("a", a.login, worked(5));
        status.record("b", b.login, refused_login(&b));
        assert_eq!(status.get("a").unwrap().probe, worked(5));
        let failing = status.failing();
        assert_eq!(failing.len(), 1);
        assert_eq!(failing[0].0, "b");
        assert!(status.get("c").is_none());
    }

    #[test]
    fn a_failure_the_engine_noted_is_over_once_the_server_delivers_and_keeps_what_was_probed() {
        let status = ServerStatus::default();
        let a = server("a", "a.example", "p");
        status.follow(vec![a.clone()]);
        status.record("a", a.login, worked(5));
        let lost = problem_of(
            &ServerFailure::Unreachable("connection refused".into()),
            &a.target(),
            Duration::ZERO,
        );
        status.record("a", a.login, Probe::Failed(lost.clone()));
        assert_eq!(
            status.failing(),
            [("a".to_owned(), lost, status.get("a").unwrap().at)]
        );
        status.note_working("a", a.login);
        assert!(status.failing().is_empty());
        assert!(matches!(status.get("a").unwrap().probe, Probe::Ok { .. }));
        assert_eq!(status.known().entries.get("a").unwrap().made_from, a.login);
        status.note_working("never-probed", a.login);
        assert!(status.get("never-probed").is_none());
    }

    #[test]
    fn an_article_a_job_delivers_after_the_login_was_refused_does_not_end_the_refusal() {
        // A session that logged in before the provider began refusing still delivers: that says
        // nothing of the login, which a new session would be refused.
        let status = ServerStatus::default();
        let a = server("a", "a.example", "p");
        status.follow(vec![a.clone()]);
        status.record("a", a.login, refused_login(&a));
        status.note_working("a", a.login);
        assert!(status.usable().is_empty(), "{:?}", status.get("a"));
        assert_eq!(status.failing().len(), 1);
    }

    #[test]
    fn a_probe_that_logged_in_ends_a_refusal_noted_before_it_began_and_not_one_noted_since() {
        let status = ServerStatus::default();
        let a = server("a", "a.example", "p");
        status.follow(vec![a.clone()]);
        let begun = status.mark();
        status.record("a", a.login, refused_login(&a));
        status.record_since("a", a.login, worked(5), begun);
        assert!(status.usable().is_empty(), "{:?}", status.get("a"));

        let begun = status.mark();
        status.record_since("a", a.login, worked(5), begun);
        assert_eq!(names(&status.usable()), ["a"]);
        assert_eq!(status.get("a").unwrap().probe, worked(5));

        // A probe that found nothing known of the server notes what it found.
        let b = server("b", "b.example", "p");
        status.follow(vec![a.clone(), b.clone()]);
        status.record_since("b", b.login, refused_login(&b), begun);
        assert_eq!(names(&status.usable()), ["a"]);
    }

    #[test]
    fn a_save_of_another_login_stops_showing_the_refusal_of_the_old_one_at_once() {
        // The Servers row, System and the Queue read get and failing: they say nothing of the
        // server until a probe of the new login answers.
        let status = ServerStatus::default();
        let (old, other) = (
            server("news", "news.example", "wrong"),
            server("other", "other.example", "p"),
        );
        status.follow(vec![old.clone(), other.clone()]);
        status.record("news", old.login, refused_login(&old));
        status.record("other", other.login, refused_login(&other));
        status.follow(vec![server("news", "news.example", "right"), other]);
        assert!(status.get("news").is_none(), "{:?}", status.get("news"));
        let failing: Vec<String> = status
            .failing()
            .into_iter()
            .map(|(name, ..)| name)
            .collect();
        assert_eq!(failing, ["other"], "a save of news keeps other's refusal");
    }

    #[test]
    fn an_outcome_of_a_login_the_server_no_longer_has_is_not_kept() {
        // A probe out with the old password comes back after a save of the right one.
        let status = ServerStatus::default();
        let old = server("news", "news.example", "wrong");
        let new = server("news", "news.example", "right");
        status.follow(vec![old.clone()]);
        status.follow(vec![new.clone()]);
        status.record("news", old.login, refused_login(&old));
        assert!(status.get("news").is_none());
        assert_eq!(names(&status.usable()), ["news"]);
        status.note_working("news", old.login);
        status.record("gone", old.login, worked(1));
        assert!(
            status.get("gone").is_none(),
            "a server the settings do not have"
        );
    }

    #[test]
    fn a_refused_login_keeps_the_server_out_until_its_login_changes_or_it_logs_in() {
        let status = ServerStatus::default();
        let mut returned = status.returned();
        let (a, b) = (server("a", "a.example", "p"), server("b", "b.example", "p"));
        status.follow(vec![a.clone(), b.clone()]);
        status.record("a", a.login, refused_login(&a));
        assert_eq!(names(&status.usable()), ["b"]);
        assert!(!returned.has_changed().unwrap());

        // A full server or one that cannot be reached is no refused login.
        let full = Probe::Failed(problem_of(
            &ServerFailure::ConnectionLimit("502".into()),
            &b.target(),
            Duration::ZERO,
        ));
        status.record("b", b.login, full);
        assert_eq!(names(&status.usable()), ["b"]);
        status.record("b", b.login, refused_login(&b));
        assert!(status.usable().is_empty());

        // A save of b's connections keeps its login, and a's refusal with it.
        let mut more = b.config.clone();
        more.max_connections = 9;
        status.follow(vec![a.clone(), NewsServer::new("b".to_owned(), more)]);
        assert!(status.usable().is_empty());
        assert!(!returned.has_changed().unwrap());

        // A Test of a that logs in ends its refusal, and says so.
        status.record("a", a.login, worked(3));
        assert_eq!(names(&status.usable()), ["a"]);
        assert!(returned.has_changed().unwrap());
        returned.mark_unchanged();

        // A save of b's password ends b's: the refusal was of the old one.
        status.follow(vec![a.clone(), server("b", "b.example", "q")]);
        assert_eq!(names(&status.usable()), ["a", "b"]);
        assert!(returned.has_changed().unwrap());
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
