//! The indexer client and what is built on it (the plan's "Indexers, presets and the Newznab
//! client"). This is the pure half: the rules a client of an indexer follows, each a function of
//! its inputs.

pub mod cache;
pub mod classify;
pub mod clock;
pub mod health;
pub mod ids;
pub mod limits;
pub mod presets;
pub mod scrub;
pub mod token;

pub use clock::Clock;
