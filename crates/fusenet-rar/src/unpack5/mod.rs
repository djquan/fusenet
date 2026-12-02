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
