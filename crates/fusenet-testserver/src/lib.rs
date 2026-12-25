//! A real NNTP server for tests, with fault injection. Not published.
//!
//! [`TestServer`] listens on a TCP socket (with TLS if asked), speaks enough of RFC 3977 to
//! serve `BODY`, `STAT`, `GROUP`, `DATE` and `AUTHINFO`, and builds its articles from an
//! [`ArticleSource`] with `fusenet-yenc`'s encoder. [`Faults`] break it on purpose, and can be
//! changed while it runs. Several servers can run at once. It knows nothing about the client
//! under test. [`IndexerServer`] is a fake Newznab indexer, [`TvmazeServer`] a fake TVmaze,
//! [`TmdbServer`] a fake TMDB and [`PushoverServer`] a fake Pushover, each a real HTTP server with
//! faults of its own.

mod dead;
mod disk;
mod faults;
mod indexer;
mod notification;
mod pushover;
mod server;
mod session;
mod source;
mod synthetic;
mod tamper;
mod tls;
mod tmdb;
mod tvmaze;
mod web;

pub use dead::DeadAddress;
pub use disk::{DiskFiller, MOST_FILLED};
pub use faults::{BODY_ORDER_LIMIT, CONNECTION_TIMES_LIMIT, Faults, Stats};
pub use indexer::{
    ErrorReply, IndexerConfig, IndexerFaults, IndexerServer, LinkKey, Malformed, Release, SeenKind,
    SeenRequest, Takedown, dated_episodes, full_caps,
};
pub use notification::{Delivery, NotificationServer};
pub use pushover::{PushedMessage, PushoverConfig, PushoverServer};
pub use server::{ServerConfig, TestServer};
pub use source::{ArticleSource, GROUP};
pub use tls::test_ca_der;
pub use tmdb::{FakeMovie, ReleaseKind, TmdbConfig, TmdbServer, TmdbShow};
pub use tvmaze::{FakeShow, TvmazeConfig, TvmazeServer};
pub use web::HttpFaults;

/// The README's examples, compiled and run as doctests.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
