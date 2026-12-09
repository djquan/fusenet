//! Choosing the releases to grab.

use std::collections::{BTreeMap, BTreeSet};

use crate::{Quality, Resolution};

/// What resolution a show is wanted in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolutionFilter {
    /// Any resolution, the best one first.
    Any,
    /// Only this one.
    Only(Resolution),
}

/// The show a release must belong to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Show {
    /// The show's title keys, made with [`crate::title::key`]. An empty key matches nothing.
    pub keys: Vec<String>,
    /// TheTVDB id.
    pub tvdb: Option<u32>,
    /// TVmaze id.
    pub tvmaze: Option<u32>,
    /// The resolution wanted.
    pub resolution: ResolutionFilter,
}

/// What one season holds, for the season pack rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SeasonFacts {
    /// How many of its episodes are monitored.
    pub monitored: u32,
    /// Whether every episode of the season has aired.
    pub aired: bool,
}

/// What the show wants now.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Wants {
    /// The episodes wanted, as `(season, number)`.
    pub episodes: BTreeSet<(u16, u16)>,
    /// The season facts, by season number.
    pub seasons: BTreeMap<u16, SeasonFacts>,
}

/// One release from a search or a feed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    /// The indexer's number.
    pub indexer: u16,
    /// The indexer's priority, lower is better.
    pub priority: u8,
    /// The indexer's id for the release.
    pub guid: String,
    /// The release name.
    pub title: String,
    /// The size in bytes.
    pub size: u64,
    /// When it was posted, in unix seconds.
    pub posted: Option<i64>,
    /// The item's `tvdbid`.
    pub tvdb: Option<u32>,
    /// The item's `tvmazeid`.
    pub tvmaze: Option<u32>,
    /// Whether this title failed before.
    pub blocked: bool,
}

/// An offer to grab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pick {
    /// The offer's index in the slice given to [`choose`].
    pub offer: usize,
    /// The wanted episodes it holds, as `(season, number)`, in order.
    pub episodes: Vec<(u16, u16)>,
    /// Its quality.
    pub quality: Quality,
    /// Its revision.
    pub revision: u8,
}

/// The offers to grab, best first, none sharing an episode.
pub fn choose(_show: &Show, _wants: &Wants, _offers: &[Offer]) -> Vec<Pick> {
    Vec::new()
}
