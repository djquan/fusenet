//! RAR4/RAR5 container reader, native decompression, RAR5 decryption.

pub mod blake2sp;
mod error;
mod naming;
mod path;

pub use error::{CorruptReason, RarError, Unsupported};
pub use naming::group_volume_names;
pub use path::EntryPath;
