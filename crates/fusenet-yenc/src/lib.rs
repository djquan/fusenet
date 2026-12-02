//! Scalar yEnc decoder and encoder. Pure, no IO.
//!
//! [`Decoder`] is fused with NNTP framing: it takes the BODY response chunk by chunk, removes
//! dot stuffing, finds the `\r\n.\r\n` terminator, checks the keyword lines and the CRC32, and
//! writes the decoded bytes into a caller-provided buffer. [`encode_article`] produces the
//! matching BODY payload.

mod crc;
mod decode;
mod encode;
mod error;
mod header;

pub use decode::{Crc, Decoder, Feed, MAX_KEYWORD_LINE, Part, Status};
pub use encode::{DEFAULT_LINE_LEN, EncodeOptions, PartInfo, encode_article};
pub use error::{DecodeError, HeaderLine};
