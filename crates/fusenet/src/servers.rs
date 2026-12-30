//! What the scheduler knows about each server: whether it can be used, how many connections
//! it may have, which of them are free, and how much trouble it has caused.
//!
//! The rules live here as methods that take the time as an argument, so they are tested without
//! a clock or a socket.

use std::collections::VecDeque;
use std::sync::Arc;

use fusenet_nntp::{Connector, ServerAddr, Timeouts};
use tokio::time::{Duration, Instant};

use crate::config::{ConfigError, ServerConfig, validate_servers};
use crate::events::ServerFailure;
use crate::ids::ServerId;
use crate::messages::{ConnId, Phase};
use crate::report::ServerReport;
use crate::tuning::Tuning;

/// A server the engine can open connections to.
#[derive(Clone)]
pub(crate) struct ServerRuntime {
    pub(crate) id: ServerId,
    pub(crate) priority: u8,
    pub(crate) connector: Arc<Connector>,
    pub(crate) max_connections: u16,
    /// Requests each connection may have in flight.
    pub(crate) pipeline_depth: usize,
}

/// The servers a job is submitted with: the caller's settings, and a runtime for each, by server
/// id, which is the server's position in the list.
#[derive(Clone)]
pub(crate) struct ServerList {
    pub(crate) configs: Arc<[ServerConfig]>,
    pub(crate) runtimes: Vec<ServerRuntime>,
}

impl ServerList {
    /// Checks the list as [`Engine::new`](crate::Engine::new) does and makes a connector for each
    /// server. Nothing connects yet.
    pub(crate) fn new(configs: Vec<ServerConfig>, tuning: &Tuning) -> Result<Self, ConfigError> {
        validate_servers(&configs)?;
        let runtimes = configs
            .iter()
            .enumerate()
            .map(|(position, server)| {
                let id = ServerId::new(u32::try_from(position).unwrap_or(u32::MAX));
                Ok(ServerRuntime {
                    id,
                    priority: server.priority,
                    connector: Arc::new(connector(id, server, tuning)?),
                    max_connections: server.max_connections,
                    pipeline_depth: usize::from(server.pipeline_depth),
                })
            })
            .collect::<Result<_, ConfigError>>()?;
        Ok(Self {
            configs: configs.into(),
            runtimes,
        })
    }
}

/// What opens connections to `server`, with the timeouts of `tuning`. `id` names the server in
/// the error.
pub(crate) fn connector(
    id: ServerId,
    server: &ServerConfig,
    tuning: &Tuning,
) -> Result<Connector, ConfigError> {
    let address = ServerAddr {
        host: server.host.clone(),
        port: server.port,
        tls: server.tls,
        tls_roots: server.tls_roots.clone(),
    };
    let timeouts = Timeouts {
        connect: tuning.connect_timeout,
        tls: tuning.tls_timeout,
        read_idle: tuning.read_idle_timeout,
    };
    Connector::new(address, server.credentials.clone(), timeouts).map_err(|error| {
        ConfigError::Tls {
            server: id,
            reason: error.text,
        }
    })
}

/// Whether the job can use a server at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Health {
    Usable,
    /// The server will not be used again in this job.
    Disabled(ServerFailure),
}

/// What a failure of a connection means for its server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// Nothing beyond the connection's own backoff.
    Retry,
    /// The server gets no connections for a while.
    Penalise(Duration),
    /// The server has never let a connection in, and one connection keeps failing: it is not
    /// in an outage but wrong.
    Disable,
}

/// What the server has delivered so far.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct ServerStats {
    pub(crate) articles_fetched: u32,
    pub(crate) articles_missing: u32,
    pub(crate) bytes_fetched: u64,
    pub(crate) retries: u32,
}

/// The way back from "too many connections". A server often says that because it still counts
/// the sessions of the job before, so the connections it cost the job are tried again: one after
/// a [`Tuning::penalty`], and twice as many after each further one in which none was refused. A
/// refusal starts again at one, after twice the wait, up to 16 times the first.
#[derive(Debug, Default, Clone, Copy)]
struct Regain {
    /// When to try the next ones.
    at: Option<Instant>,
    /// How many were tried last, or 0 when the last answer was a refusal.
    tried: u16,
    /// Tries in a row that ended in a refusal.
    refused: u32,
}

pub(crate) struct ServerState {
    pub(crate) runtime: ServerRuntime,
    pub(crate) health: Health,
    /// A connection to it has been made, so a failure now is an outage and not a mistake.
    proven: bool,
    /// Connections it is configured for, or as many as the job has use for.
    configured: u16,
    /// Connections it may have now. Falls when the server says it has too many, and rises again
    /// as [`regain`](Self::regain) says.
    target: u16,
    /// While `target` is below `configured`: how the job finds out whether the server has room
    /// again.
    regain: Regain,
    /// Connections that are not parked.
    active: u16,
    /// Failures since an article last came back, connection or transfer, once it is proven.
    failures: u32,
    /// Connections that nothing answered before it was proven, on any of its connections.
    unanswered: u32,
    penalty_until: Option<Instant>,
    /// Whether a run of failures has been reported yet.
    pub(crate) reported_failing: bool,
    pub(crate) last_failure: Option<ServerFailure>,
    idle_linked: VecDeque<ConnId>,
    idle_unlinked: VecDeque<ConnId>,
    pub(crate) stats: ServerStats,
}

impl ServerState {
    pub(crate) fn new(runtime: ServerRuntime, connections: u16) -> Self {
        Self {
            runtime,
            health: Health::Usable,
            proven: false,
            configured: connections,
            target: connections,
            regain: Regain::default(),
            active: connections,
            failures: 0,
            unanswered: 0,
            penalty_until: None,
            reported_failing: false,
            last_failure: None,
            idle_linked: VecDeque::new(),
            idle_unlinked: VecDeque::new(),
            stats: ServerStats::default(),
        }
    }

    pub(crate) fn id(&self) -> ServerId {
        self.runtime.id
    }

    /// Whether the job may still ask the server, now or later.
    pub(crate) fn usable(&self) -> bool {
        self.health == Health::Usable
    }

    /// Whether the server may be given work right now.
    pub(crate) fn available(&self, now: Instant) -> bool {
        self.usable() && self.penalty_until.is_none_or(|until| now >= until)
    }

    /// When the penalty ends. It stays set until [`end_penalty`](Self::end_penalty) sees it
    /// has run out, so the scheduler wakes for it however late it looks.
    pub(crate) fn penalty_until(&self) -> Option<Instant> {
        self.penalty_until
    }

    /// Lets the server out of the penalty box if its time is up.
    pub(crate) fn end_penalty(&mut self, now: Instant) {
        if self.penalty_until.is_some_and(|until| now >= until) {
            self.penalty_until = None;
        }
    }

    pub(crate) fn target(&self) -> u16 {
        self.target
    }

    pub(crate) fn disable(&mut self, failure: ServerFailure) {
        self.last_failure = Some(failure.clone());
        self.health = Health::Disabled(failure);
        self.penalty_until = None;
    }

    pub(crate) fn note_connected(&mut self) {
        self.proven = true;
    }

    /// An article, or an answer that it is not there, came back: the server works.
    pub(crate) fn note_answer(&mut self) {
        self.failures = 0;
        self.penalty_until = None;
        self.reported_failing = false;
    }

    /// A connection to the server failed, or the server failed it, in a way that may pass.
    /// `in_a_row` counts the failures of that connection since it last brought an answer,
    /// this one included.
    ///
    /// A server that has never let a connection in is wrong once a connection has failed
    /// `penalty_after` times in a row, each try after its backoff. The connections a job opens
    /// at once can all be turned away by a server that is busy for a moment, and that says
    /// nothing about the next try. Connections nothing answered are the exception: refused or
    /// timed out, they say nothing is at the address, so `penalty_after` of them on any
    /// connections are enough, and a host that is down is given up in about one timeout.
    pub(crate) fn note_failure(
        &mut self,
        failure: &ServerFailure,
        phase: Phase,
        in_a_row: u32,
        now: Instant,
        tuning: &Tuning,
    ) -> Verdict {
        self.last_failure = Some(failure.clone());
        if !self.proven {
            if phase == Phase::Unanswered {
                self.unanswered += 1;
            }
            return if in_a_row.max(self.unanswered) >= tuning.penalty_after {
                Verdict::Disable
            } else {
                Verdict::Retry
            };
        }
        self.failures += 1;
        if self.failures < tuning.penalty_after {
            return Verdict::Retry;
        }
        self.failures = 0;
        self.penalty_until = Some(now + tuning.penalty);
        Verdict::Penalise(tuning.penalty)
    }

    /// The server said it has no room for another connection. Returns whether the connection
    /// that was refused is parked: the server's limit is lower than the number of connections the
    /// job holds on it.
    pub(crate) fn note_connection_limit(&mut self, now: Instant, tuning: &Tuning) -> bool {
        if self.regain.tried > 0 {
            self.regain.tried = 0;
            self.regain.refused += 1;
            self.regain.at = None;
        }
        let wait = tuning.penalty * (1 << self.regain.refused.min(4));
        self.regain.at.get_or_insert(now + wait);
        self.target = self.target.saturating_sub(1).max(1);
        if self.active > self.target {
            self.active -= 1;
            true
        } else {
            false
        }
    }

    /// How many parked connections may try again now.
    pub(crate) fn regain(&mut self, now: Instant, tuning: &Tuning) -> u16 {
        if self.target >= self.configured {
            self.regain = Regain::default();
            return 0;
        }
        if self.regain.at.is_none_or(|at| now < at) || !self.usable() {
            return 0;
        }
        let more = match self.regain.tried {
            0 => 1,
            held => {
                self.regain.refused = 0;
                held.saturating_mul(2)
            }
        };
        let more = more.min(self.configured - self.target);
        self.target += more;
        self.active += more;
        self.regain.tried = more;
        self.regain.at = Some(now + tuning.penalty);
        more
    }

    /// When [`regain`](Self::regain) next has a connection to give back.
    pub(crate) fn regain_at(&self) -> Option<Instant> {
        self.regain
            .at
            .filter(|_| self.target < self.configured && self.usable())
    }

    /// Connections the job makes tasks for, the parked ones included.
    pub(crate) fn configured(&self) -> u16 {
        self.configured
    }

    /// The job closed every connection and starts new ones, all but `target` of them parked.
    pub(crate) fn reset_connections(&mut self) {
        self.idle_linked.clear();
        self.idle_unlinked.clear();
        self.active = self.target;
    }

    /// A connection of the server has nothing to do. `linked` says whether it still holds a
    /// socket, which makes it the first to be given work.
    pub(crate) fn make_idle(&mut self, conn: ConnId, linked: bool) {
        if linked {
            self.idle_linked.push_back(conn);
        } else {
            self.idle_unlinked.push_back(conn);
        }
    }

    /// A connection that failed is no longer free, whatever room it had.
    pub(crate) fn forget(&mut self, conn: ConnId) {
        self.idle_linked.retain(|&idle| idle != conn);
        self.idle_unlinked.retain(|&idle| idle != conn);
    }

    /// An idle connection hung up.
    pub(crate) fn note_hung_up(&mut self, conn: ConnId) {
        if let Some(at) = self.idle_linked.iter().position(|&idle| idle == conn) {
            self.idle_linked.remove(at);
            self.idle_unlinked.push_back(conn);
        }
    }

    pub(crate) fn has_idle(&self) -> bool {
        !self.idle_linked.is_empty() || !self.idle_unlinked.is_empty()
    }

    /// The next free connection, one that holds a socket before one that must connect.
    pub(crate) fn take_idle(&mut self) -> Option<ConnId> {
        self.idle_linked
            .pop_front()
            .or_else(|| self.idle_unlinked.pop_front())
    }

    pub(crate) fn report(&self) -> ServerReport {
        ServerReport {
            server: self.id(),
            articles_fetched: self.stats.articles_fetched,
            articles_missing: self.stats.articles_missing,
            segments_supplied: 0,
            segments_rescued: 0,
            is_backup: false,
            bytes_fetched: self.stats.bytes_fetched,
            retries: self.stats.retries,
            unavailable: match &self.health {
                Health::Usable => None,
                Health::Disabled(failure) => Some(failure.clone()),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fusenet_nntp::{ServerAddr, Timeouts, TlsMode};

    fn runtime() -> ServerRuntime {
        let address = ServerAddr::new("127.0.0.1", 1, TlsMode::None);
        ServerRuntime {
            id: ServerId::new(0),
            priority: 0,
            connector: Arc::new(Connector::new(address, None, Timeouts::default()).unwrap()),
            max_connections: 4,
            pipeline_depth: 1,
        }
    }

    fn server(connections: u16) -> ServerState {
        ServerState::new(runtime(), connections)
    }

    fn down() -> ServerFailure {
        ServerFailure::Unreachable("refused".into())
    }

    #[test]
    fn five_failures_in_a_row_put_a_server_that_has_answered_in_the_penalty_box() {
        let tuning = Tuning::default();
        let start = Instant::now();
        let mut server = server(4);
        server.note_connected();
        for _ in 0..4 {
            assert_eq!(
                server.note_failure(&down(), Phase::Connecting, 1, start, &tuning),
                Verdict::Retry
            );
        }
        assert_eq!(
            server.note_failure(&down(), Phase::Connecting, 1, start, &tuning),
            Verdict::Penalise(Duration::from_secs(60))
        );
        assert!(!server.available(start));
        assert!(!server.available(start + Duration::from_secs(59)));
        assert!(server.available(start + Duration::from_secs(60)));
        assert!(server.usable(), "a penalised server is not a lost one");
        assert_eq!(
            server.penalty_until(),
            Some(start + Duration::from_secs(60))
        );
    }

    #[test]
    fn a_penalty_ends_only_once_its_time_is_up() {
        let tuning = Tuning::default();
        let start = Instant::now();
        let mut server = server(4);
        server.note_connected();
        for _ in 0..5 {
            server.note_failure(&down(), Phase::Connecting, 1, start, &tuning);
        }
        let until = start + Duration::from_secs(60);
        server.end_penalty(start + Duration::from_secs(59));
        assert_eq!(server.penalty_until(), Some(until));
        server.end_penalty(until);
        assert_eq!(server.penalty_until(), None);
        assert!(server.available(until));
    }

    #[test]
    fn the_count_starts_again_after_a_penalty_and_after_an_answer() {
        let tuning = Tuning::default();
        let now = Instant::now();
        let mut server = server(4);
        server.note_connected();
        for _ in 0..5 {
            server.note_failure(&down(), Phase::Connecting, 1, now, &tuning);
        }
        for _ in 0..4 {
            assert_eq!(
                server.note_failure(&down(), Phase::Connecting, 1, now, &tuning),
                Verdict::Retry
            );
        }
        server.note_answer();
        for _ in 0..4 {
            assert_eq!(
                server.note_failure(&down(), Phase::Connecting, 1, now, &tuning),
                Verdict::Retry
            );
        }
        assert!(matches!(
            server.note_failure(&down(), Phase::Connecting, 1, now, &tuning),
            Verdict::Penalise(_)
        ));
    }

    #[test]
    fn an_answer_lifts_the_penalty_because_the_server_plainly_works() {
        let tuning = Tuning::default();
        let now = Instant::now();
        let mut server = server(4);
        server.note_connected();
        for _ in 0..5 {
            server.note_failure(&down(), Phase::Connecting, 1, now, &tuning);
        }
        assert!(!server.available(now));
        server.note_answer();
        assert!(server.available(now));
    }

    #[test]
    fn a_server_that_never_let_a_connection_in_is_disabled_when_one_connection_fails_five_times_in_a_row()
     {
        let tuning = Tuning::default();
        let now = Instant::now();
        let mut server = server(4);
        for _ in 0..40 {
            assert_eq!(
                server.note_failure(&down(), Phase::Connecting, 1, now, &tuning),
                Verdict::Retry,
                "first failures of many connections at once"
            );
        }
        for in_a_row in 2..=4 {
            assert_eq!(
                server.note_failure(&down(), Phase::Connecting, in_a_row, now, &tuning),
                Verdict::Retry
            );
        }
        assert!(server.available(now), "no penalty before it is proven");
        assert_eq!(
            server.note_failure(&down(), Phase::Connecting, 5, now, &tuning),
            Verdict::Disable
        );
        server.disable(down());
        assert!(!server.usable() && !server.available(now));
        assert_eq!(server.report().unavailable, Some(down()));
    }

    #[test]
    fn a_server_that_never_let_a_connection_in_is_disabled_once_nothing_answered_five_connections()
    {
        let tuning = Tuning::default();
        let now = Instant::now();
        let mut server = server(4);
        for _ in 0..4 {
            assert_eq!(
                server.note_failure(&down(), Phase::Unanswered, 1, now, &tuning),
                Verdict::Retry
            );
        }
        assert_eq!(
            server.note_failure(&down(), Phase::Unanswered, 1, now, &tuning),
            Verdict::Disable
        );
    }

    #[test]
    fn unanswered_connections_after_a_server_let_one_in_are_an_outage() {
        let tuning = Tuning::default();
        let now = Instant::now();
        let mut server = server(4);
        server.note_connected();
        for _ in 0..4 {
            assert_eq!(
                server.note_failure(&down(), Phase::Unanswered, 1, now, &tuning),
                Verdict::Retry
            );
        }
        assert!(matches!(
            server.note_failure(&down(), Phase::Unanswered, 1, now, &tuning),
            Verdict::Penalise(_)
        ));
    }

    #[test]
    fn a_server_that_says_it_is_full_loses_one_connection_each_time_down_to_one() {
        let mut server = server(3);
        assert!(
            server.note_connection_limit(Instant::now(), &Tuning::default()),
            "three held, two allowed: park"
        );
        assert_eq!(server.target(), 2);
        assert!(
            server.note_connection_limit(Instant::now(), &Tuning::default()),
            "two held, one allowed: park"
        );
        assert_eq!(server.target(), 1);
        assert!(
            !server.note_connection_limit(Instant::now(), &Tuning::default()),
            "the last connection is never parked"
        );
        assert_eq!(server.target(), 1);
    }

    #[test]
    fn a_server_with_one_connection_keeps_it_whatever_it_says() {
        let mut server = server(1);
        assert!(!server.note_connection_limit(Instant::now(), &Tuning::default()));
        assert_eq!(server.target(), 1);
    }

    #[test]
    fn connections_lost_to_a_full_server_come_back_one_then_two_then_four_a_penalty_apart() {
        let tuning = Tuning::default();
        let start = Instant::now();
        let after = |penalties: u32| start + tuning.penalty * penalties;
        let mut server = server(10);
        for _ in 0..9 {
            assert!(server.note_connection_limit(start, &tuning));
        }
        assert_eq!((server.target(), server.regain_at()), (1, Some(after(1))));
        assert_eq!(server.regain(start, &tuning), 0, "not at once");
        assert_eq!(server.regain(after(1), &tuning), 1);
        assert_eq!(server.regain(after(1), &tuning), 0);
        assert_eq!(server.regain(after(2), &tuning), 2);
        assert_eq!(server.regain(after(3), &tuning), 4);
        assert_eq!(
            server.regain(after(4), &tuning),
            2,
            "no more than configured"
        );
        assert_eq!((server.target(), server.regain_at()), (10, None));
        assert_eq!(server.regain(after(5), &tuning), 0);
    }

    #[test]
    fn a_server_that_is_still_full_is_tried_with_one_connection_ever_less_often() {
        let tuning = Tuning::default();
        let mut now = Instant::now();
        let mut server = server(10);
        for _ in 0..6 {
            server.note_connection_limit(now, &tuning);
        }
        for penalties in [1, 2, 4, 8, 16, 16] {
            let at = server.regain_at().unwrap();
            assert_eq!(at, now + tuning.penalty * penalties);
            assert_eq!(server.regain(at, &tuning), 1);
            assert!(server.note_connection_limit(at, &tuning), "refused again");
            assert_eq!(server.target(), 4);
            now = at;
        }
    }

    #[test]
    fn free_connections_that_hold_a_socket_are_used_first() {
        let mut server = server(3);
        server.make_idle(0, false);
        server.make_idle(1, true);
        server.make_idle(2, false);
        assert!(server.has_idle());
        assert_eq!(server.take_idle(), Some(1));
        assert_eq!(server.take_idle(), Some(0));
        server.make_idle(3, true);
        server.note_hung_up(3);
        server.note_hung_up(9);
        assert_eq!(server.take_idle(), Some(2));
        assert_eq!(server.take_idle(), Some(3));
        assert_eq!(server.take_idle(), None);
        assert!(!server.has_idle());
    }

    #[test]
    fn a_forgotten_connection_is_not_handed_out() {
        let mut server = server(3);
        server.make_idle(0, true);
        server.make_idle(1, false);
        server.make_idle(2, true);
        server.forget(0);
        server.forget(1);
        server.forget(7);
        assert_eq!(server.take_idle(), Some(2));
        assert_eq!(server.take_idle(), None);
    }
}
