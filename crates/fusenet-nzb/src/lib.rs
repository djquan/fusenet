//! NZB parsing and model. Pure, no IO.
//!
//! [`parse`] turns the bytes of an NZB into an owned [`Nzb`]. Real-world NZBs are sloppy, so
//! parsing tolerates what the NZB spec says clients must tolerate and reports every dropped or
//! repaired item as a [`Warning`] instead of failing.

mod error;
mod model;
mod name;
mod parse;

pub use error::ParseError;
pub use model::{
    FileKind, InvalidSegment, MAX_SEGMENT_BYTES, MessageId, Meta, Nzb, NzbFile, Segment,
    SegmentNumber, Segments, SegmentsIter, Warning,
};
pub use name::{FileName, classify, split_filename_password};
pub use parse::parse;

/// The README's examples, compiled and run as doctests.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
