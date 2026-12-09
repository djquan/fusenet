//! Reading a release name.

use crate::{AirDate, Quality};

/// The longest title [`parse`] reads, in bytes.
pub const MAX_TITLE_BYTES: usize = 1024;

/// The most episodes one release may name.
pub const MAX_EPISODES: usize = 50;

/// What a scene or P2P release name says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    /// The words before the numbering, as written.
    pub show: String,
    /// Which episodes the release holds.
    pub numbering: Numbering,
    /// The picture size and source.
    pub quality: Quality,
    /// 1, 2 for `PROPER` and `REPACK`, 3 for `REAL.PROPER`.
    pub revision: u8,
}

/// Which episodes a release holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Numbering {
    /// `S01E02`, `S01E02E03`, `S01E02-E04`, `1x02`, `S01.E02`.
    Episodes {
        /// The season.
        season: u16,
        /// The episodes, in the order the name gives them.
        episodes: Vec<u16>,
    },
    /// `S01`, `Season 1`, `S01.COMPLETE`.
    Season {
        /// The season.
        season: u16,
    },
    /// `2024.01.15`, `2024-01-15`. Parsed, not matched yet.
    Daily(AirDate),
}

/// Reads a release name or a file name. `None` when it has no numbering, is longer than
/// [`MAX_TITLE_BYTES`], or names more than [`MAX_EPISODES`] episodes.
pub fn parse(_title: &str) -> Option<Release> {
    None
}
