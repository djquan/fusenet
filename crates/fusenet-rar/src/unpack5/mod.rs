//! The RAR 5.0 decompressor: LZ77 with Huffman-coded blocks, a sliding dictionary and four
//! post-processing filters.
//!
//! ```text
//! packed bytes ─▶ blocks ─▶ Huffman symbols ─▶ window ─▶ filters ─▶ output
//!                 (header,    literal | match    (ring of   (delta, x86,
//!                  tables)    | repeat | filter   history)   ARM)
//!                            └ helper threads ┘ └──── calling thread ────┘
//! ```
//!
//! Turning a block's bits into symbols needs only the bits and the tables, so later blocks go
//! through that stage on [`helpers`] while the calling thread applies earlier ones in order.
//!
//! The decoder is written from libarchive's BSD-licensed RAR5 reader (commit `f3c5857` records
//! that it had libarchive's window and filter length rule), and its edge behaviour was probed
//! against the `unrar` binary as a black box (commits `f3c5857` and `dd7606b`).

mod bits;
mod decoder;
mod filters;
mod helpers;
mod huffman;
mod symbols;
mod window;

#[cfg(test)]
pub(crate) use decoder::Coverage;
pub(crate) use decoder::Unpack5;
