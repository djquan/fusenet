//! The RAR 5.0 decompressor: LZ77 with Huffman-coded blocks, a sliding dictionary and four
//! post-processing filters.
//!
//! ```text
//! packed bytes ─▶ blocks ─▶ Huffman symbols ─▶ window ─▶ filters ─▶ output
//!                 (header,    literal | match    (ring of   (delta, x86,
//!                  tables)    | repeat | filter   history)   ARM)
//! ```

mod bits;
mod decoder;
mod filters;
mod huffman;
mod window;

#[cfg(test)]
pub(crate) use decoder::FilterCounts;
pub(crate) use decoder::Unpack5;
