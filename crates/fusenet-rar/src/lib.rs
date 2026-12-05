//! RAR4/RAR5 container reader, native decompression, RAR5 decryption.
//!
//! [`Archive::open`] reads the headers of volume 0 of a [`VolumeSource`] as far as its first
//! entry, and every header after that is read when the archive reaches it: [`Archive::entry`]
//! lists the merged [`Entry`] values as far as they are needed, [`Archive::list_all`] lists them
//! all, and [`Archive::extract`] streams one entry to a writer, reading the volumes it spans as
//! it goes. So a set can be unpacked while its last volumes are still arriving, and a volume's
//! data read while the rest of that volume is. [`VolumeSet`] is the source for volumes
//! that are all at hand: it orders them by their header volume numbers. [`OpenOptions`] sets the
//! password and the largest dictionary an archive may ask this crate to allocate. Extraction
//! decrypts RAR 5.0 data, decompresses it, and verifies its CRC32 or BLAKE2sp checksum. RAR 5.0
//! methods 1 to 5 are LZ with Huffman coding, the delta, x86 and ARM filters, solid archives and
//! dictionaries up to the cap; RAR 2.9 and 3.x are LZ and PPMd with the delta, E8, E8E9, RGB
//! and audio filters. Stored (method 0) entries are extracted as they are. RAR 4.x encryption
//! and the RAR 1.5 and 2.0 methods report [`Unsupported`].
//!
//! Solid archives: entries are decoded in order, because each continues the dictionary of the
//! one before. Extracting them in archive order decodes each once; asking for one out of order
//! decodes, and discards, the entries it depends on first.
//!
//! The reader is synchronous: volumes are anything that is `Read + Seek`, and a source that has
//! to wait for a volume, or a reader that waits for its bytes, makes the calling thread wait. Headers are bounded
//! and checked before their sizes are trusted, so memory use follows the input, not the claims
//! in it. The decompressor allocates its window as the data needs it, up to the declared
//! dictionary and never past [`OpenOptions::dictionary_cap`]; output is bounded by the entry's
//! declared size, which an archive can set as high as it likes, so a caller that wants a limit
//! on a decompression bomb passes a writer that stops accepting bytes.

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
mod packed;
mod path;
mod rar4;
mod rar5;
mod set;
mod source;
mod unpack3;
mod unpack5;
mod volume;

pub use archive::{Archive, DEFAULT_DICTIONARY_CAP, OpenOptions};
pub use error::{CorruptReason, RarError, Unsupported};
pub use model::{Checksum, Entry, EntryKind, Format, Method};
pub use naming::group_volume_names;
pub use path::EntryPath;
pub use source::{LabelReader, VolumeLabel, VolumeSet, VolumeSource, volume_order};
