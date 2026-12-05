use std::collections::{HashMap, HashSet};
use std::time::Duration;

/// What goes wrong. Everything defaults to "nothing", and [`TestServer::set_faults`] swaps the
/// whole set while the server runs; sessions see the change on their next command.
///
/// Message-ids are the bare ids from the NZB, without `<>`.
///
/// [`TestServer::set_faults`]: crate::TestServer::set_faults
#[derive(Debug, Clone, Default)]
pub struct Faults {
    /// `BODY` and `STAT` answer `430`.
    pub missing: HashSet<String>,
    /// One data byte in the middle of the first data line is replaced, so the yEnc CRC32 no
    /// longer matches.
    pub corrupt: HashSet<String>,
    /// The article is intact but its `pcrc32` is wrong.
    pub bad_crc: HashSet<String>,
    /// The article is intact but its `=ybegin` line declares this file size, as a poster's
    /// client that mixes up parts of two uploads does.
    pub wrong_file_size: HashMap<String, u64>,
    /// The article is intact but its `=ybegin` line declares this file name.
    pub wrong_name: HashMap<String, String>,
    /// This many bytes of junk data lines are put between the article's data and its `=yend`
    /// line, so the body is far longer than the part it declares.
    pub pad_body: HashMap<String, usize>,
    /// The body ends early, at a line break, and is then terminated properly: a short article
    /// the NNTP layer takes for complete.
    pub truncate: HashSet<String>,
    /// The server sends the status line and half the body, then closes the connection.
    pub disconnect_mid_body: HashSet<String>,
    /// The server sends the status line and half the body, then goes silent with the
    /// connection open.
    pub stall: HashSet<String>,
    /// `BODY` and `STAT` for these ids answer with this status line instead of the article.
    pub respond_with: HashMap<String, (u16, String)>,
    /// `BODY` and `STAT` for the first id answer as for the second, under the first id's
    /// status line, as a server whose index points at the wrong article does. The first id's
    /// other faults apply to what is sent.
    pub serve_instead: HashMap<String, String>,
    /// Output is paced to about this many bytes per second.
    pub slow_bytes_per_sec: Option<u64>,
    /// `BODY` and `STAT` for these ids are counted and then not answered until
    /// [`TestServer::set_faults`] gives a set without the id; the answer then goes out under that
    /// set. A test holds the client in a state this way for as long as it needs, which must be
    /// shorter than the client's read timeout.
    pub hold: HashSet<String>,
    /// Each command is answered no sooner than this long after it arrived, as over a link with
    /// this round-trip time. Commands that arrive together wait together, so a client that
    /// pipelines pays it once per batch and not once per command.
    pub latency: Option<Duration>,
    /// Every write to the client is cut into pieces of these sizes, used in turn and repeated.
    /// A size of 0 acts as 1. Empty writes each reply whole.
    pub chunk_sizes: Vec<usize>,
    /// Every `AUTHINFO PASS` is answered `481`, whatever the password.
    pub auth_fail: bool,
    /// With more than this many sessions open, an authentication that would succeed is answered
    /// `481 Too many connections` instead.
    pub too_many_connections_after: Option<u16>,
    /// Every Nth `BODY`, counted across all sessions since the server started, is answered
    /// `400` and the connection is closed.
    pub transient_400_every: Option<u32>,
    /// `BODY` and `STAT` by message-id answer `412` until the session has selected this group.
    /// `GROUP` with any other name answers `411`.
    pub require_group: Option<String>,
    /// The connection is closed, without a reply, on the first this many `BODY` requests for
    /// each of these ids. Later requests are served.
    pub drop_first_bodies: HashMap<String, u32>,
    /// New sessions are closed at once, before the greeting: a server that is down while its
    /// port still answers.
    pub close_new_sessions: bool,
    /// New sessions get no greeting.
    pub stall_greeting: bool,
    /// On a TLS server, new sessions never answer the TLS handshake.
    pub stall_tls_handshake: bool,
}

/// How many `BODY` requests [`Stats::body_order`] and [`Stats::body_times`] remember.
pub const BODY_ORDER_LIMIT: usize = 1024;

/// How many sessions [`Stats::connection_times`] remembers.
pub const CONNECTION_TIMES_LIMIT: usize = 4096;

/// What the server has seen, from the moment it started.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Stats {
    pub connections_opened: u64,
    /// Connections turned away at the greeting because `max_connections` was reached.
    pub connections_refused: u64,
    /// The most sessions open at once.
    pub peak_connections: u64,
    /// Sessions the client ended with `QUIT`.
    pub quits: u64,
    /// The most commands one session had received and not yet answered, counting the one
    /// being answered: 1 for a client that waits for each answer, up to its depth for one that
    /// pipelines.
    pub peak_unanswered: u64,
    /// `AUTHINFO` attempts that reached a verdict.
    pub auth_attempts: u64,
    pub auth_successes: u64,
    pub group_commands: u64,
    /// `BODY` requests per message-id, whatever the answer was.
    pub bodies: HashMap<String, u64>,
    /// `BODY` commands read off the socket, counted as they arrive and before the server gets
    /// to them: the requests a pipelining client sent behind one the server holds count here.
    pub bodies_read: u64,
    /// `BODY` commands the server is done with: answered, refused, or dropped by a fault.
    /// `bodies_read` less this is how many a client is still waiting on.
    pub bodies_finished: u64,
    /// Bytes of `BODY` answers written after their status line: the article, dot-stuffed, and
    /// its terminating line, or the part of it a fault lets out.
    pub body_bytes: u64,
    /// The message-ids of the first [`BODY_ORDER_LIMIT`] `BODY` requests, in the order the
    /// server received them across all sessions.
    pub body_order: Vec<String>,
    /// When each of those requests arrived, as time since the server started.
    pub body_times: Vec<Duration>,
    /// When each of the first [`CONNECTION_TIMES_LIMIT`] sessions that were not turned away at
    /// the greeting began, as time since the server started.
    pub connection_times: Vec<Duration>,
    /// `STAT` requests per message-id.
    pub stats: HashMap<String, u64>,
}

impl Stats {
    pub fn body_count(&self, message_id: &str) -> u64 {
        self.bodies.get(message_id).copied().unwrap_or(0)
    }

    pub fn stat_count(&self, message_id: &str) -> u64 {
        self.stats.get(message_id).copied().unwrap_or(0)
    }

    pub fn total_bodies(&self) -> u64 {
        self.bodies.values().sum()
    }
}
