//! Newznab requests, caps and RSS. Pure, no IO.
//!
//! A Newznab indexer answers `GET /api?t=...&apikey=...` with XML: [`read_caps`] and
//! [`read_feed`] read what an indexer sends and record what they could not parse instead of
//! failing the whole document, and [`write_caps`] and [`write_feed`] write what fusenet answers
//! a client with. [`Request`] is what the client sends.

mod caps;
mod category;
mod date;
mod error;
mod feed;
mod ids;
mod request;
mod xml;

pub use caps::{
    Caps, CapsCategory, CapsSubcategory, Limits, SearchCap, SearchEngine, SearchParam, Searching,
    read_caps, write_caps,
};
pub use category::{
    CUSTOM_CATEGORY_START, STANDARD_CATEGORIES, StandardCategory, Subcategory, category_matches,
    category_name, parent_category,
};
pub use date::{civil_from_days, days_from_civil, format_rfc822, parse_rfc822, weekday};
pub use error::{ApiError, Problem, ProblemKind, ReadError, code};
pub use feed::{
    ApiLimits, Feed, Item, MAX_ITEM_CATEGORIES, MAX_NAME_BYTES, MAX_URL_BYTES, Response, read_feed,
    write_error, write_feed,
};
pub use ids::Ids;
pub use request::{ApiKey, Episode, Function, MAX_CATEGORIES, Request, Season};

/// The longest caps document [`read_caps`] reads.
pub const MAX_CAPS_BYTES: usize = 1 << 20;

/// The longest RSS document [`read_feed`] reads.
pub const MAX_FEED_BYTES: usize = 16 << 20;

fn check_size(bytes: &[u8], limit: usize) -> Result<(), ReadError> {
    if bytes.len() > limit {
        return Err(ReadError::TooLarge {
            len: bytes.len(),
            limit,
        });
    }
    Ok(())
}

/// The README's examples, compiled and run as doctests.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
