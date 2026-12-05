//! The ids of a show, a movie, an album or a book on the sites Newznab knows about.

/// Ids a request can search by and a release can carry, each a number. A search sends the
/// ones it knows; an item lists the ones the indexer matched.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Ids {
    /// IMDb, without the `tt` and without leading zeros. It is written with seven digits, as
    /// the spec has it, and read with or without `tt`.
    pub imdb: Option<u32>,
    /// TheMovieDB.
    pub tmdb: Option<u32>,
    /// TheTVDB, `tvdbid`.
    pub tvdb: Option<u32>,
    /// TVmaze, `tvmazeid`.
    pub tvmaze: Option<u32>,
    /// TVRage, `rid` in a request and `rageid` in an item.
    pub tvrage: Option<u32>,
    /// Trakt, `traktid`.
    pub trakt: Option<u32>,
    /// Douban, `doubanid`.
    pub douban: Option<u32>,
}

impl Ids {
    /// Whether no id is set.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// An IMDb id as indexers write it: digits, with or without `tt`.
pub(crate) fn parse_imdb(text: &str) -> Option<u32> {
    let digits = text.strip_prefix("tt").unwrap_or(text);
    parse_number(digits)
}

/// A number made only of ASCII digits. No sign, no spaces, nothing after the digits.
pub(crate) fn parse_number(text: &str) -> Option<u32> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}
