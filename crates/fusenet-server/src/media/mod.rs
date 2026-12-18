//! TV metadata.
//!
//! [`tmdb`] asks The Movie Database for a series and fills the library the store already keeps.

pub mod import;
pub mod tmdb;

pub(crate) mod scheduler;
pub(crate) mod selection;
