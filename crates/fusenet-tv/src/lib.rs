//! TV series and movies for fusenet. Pure, no IO.
//!
//! [`release::parse_as`] reads a scene or P2P release name of a show numbered by a [`Scheme`],
//! [`Numbers`] says which episodes its numbers are, [`title::key`] makes the key two show
//! titles are compared by, [`tvmaze`] reads TVmaze's JSON, and [`choose::choose`] picks the
//! releases to grab from what an indexer offers. [`movie`] does the same for a movie, and
//! [`tmdb`] reads TMDB's JSON.

pub mod choose;
mod date;
pub mod formats;
mod json;
pub mod movie;
pub mod preferences;
pub mod profile;
mod quality;
pub mod release;
mod scene;
mod scheme;
pub mod title;
pub mod tmdb;
pub mod tvmaze;
pub mod upgrade;
pub mod watchlist;

pub use date::{AirDate, parse_rfc3339};
pub use quality::{Quality, Resolution, Source, TextError};
pub use scene::{Scene, SceneError};
pub use scheme::{Listed, Numbers, Scheme};

/// The README's examples, compiled and run as doctests.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
