//! yEnc decoder and encoder. Pure, no IO.
//!
//! [`Decoder`] is fused with NNTP framing: it takes the BODY response chunk by chunk, removes
//! dot stuffing, finds the `\r\n.\r\n` terminator, checks the keyword lines and the CRC32, and
//! writes the decoded bytes into a caller-provided buffer. [`encode_article`] produces the
//! matching BODY payload. The data lines are decoded by the fastest [`Kernel`] the CPU
//! supports; the scalar one is the reference.

mod crc;
mod decode;
mod encode;
mod error;
mod header;

pub use decode::{Crc, Decoder, Feed, Kernel, MAX_KEYWORD_LINE, Part, Placement, Status};
pub use encode::{DEFAULT_LINE_LEN, EncodeOptions, PartInfo, encode_article};
pub use error::{DecodeError, HeaderLine};

/// The README's examples, compiled and run as doctests.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
