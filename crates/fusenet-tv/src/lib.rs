//! TV series and movies for fusenet. Pure, no IO.
//!
//! [`release::parse`] reads a scene or P2P release name, [`title::key`] makes the key two show
//! titles are compared by, [`tvmaze`] reads TVmaze's JSON, and [`choose::choose`] picks the
//! releases to grab from what an indexer offers. [`movie`] does the same for a movie, and
//! [`tmdb`] reads TMDB's JSON.

pub mod choose;
mod date;
mod json;
pub mod movie;
mod quality;
pub mod release;
pub mod title;
pub mod tmdb;
pub mod tvmaze;
pub mod upgrade;

pub use date::{AirDate, parse_rfc3339};
pub use quality::{Quality, Resolution, Source, TextError};

/// The README's examples, compiled and run as doctests.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
