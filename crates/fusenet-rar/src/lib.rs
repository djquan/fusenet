//! RAR4/RAR5 container reader, native decompression, RAR5 decryption.
//!
//! [`Archive::open`] reads the headers of one volume or a whole multi-volume set, orders the
//! volumes by their header volume numbers, and lists the merged [`Entry`] values.
//! [`Archive::extract`] streams one entry to a writer, decrypting RAR 5.0 data, and verifies
//! its CRC32 or BLAKE2sp checksum. Stored (method 0) entries are extracted; compressed entries
//! report [`Unsupported::Compressed`] until the decompressors land.
//!
//! The reader is synchronous: volumes are anything that is `Read + Seek`. Headers are bounded
//! and checked before their sizes are trusted, so memory use follows the input, not the claims
//! in it.

mod archive;
pub mod blake2sp;
mod crypto;
mod cursor;
mod error;
#[cfg(feature = "fuzzing")]
#[doc(hidden)]
pub mod fuzzing;
mod model;
mod naming;
mod path;
mod rar4;
mod rar5;
// The dispatch in `archive.rs` lands with the RAR 5 decoder's merge; until then only tests use it.
#[cfg_attr(not(test), allow(dead_code))]
mod unpack3;
mod volume;

pub use archive::Archive;
pub use error::{CorruptReason, RarError, Unsupported};
pub use model::{Checksum, Entry, EntryKind, Format, Method};
pub use naming::group_volume_names;
pub use path::EntryPath;
