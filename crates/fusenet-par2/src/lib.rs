//! PAR2 parse and rename-by-hash. Sync, CPU-bound.
//!
//! [`scan`] reads the packets of one PAR2 file (an index or a recovery volume);
//! [`RecoverySet::from_scans`] merges the scans of all files of a post into one validated
//! recovery set. [`RecoverySet::identify`] finds which described file a renamed file is from the
//! MD5 of its first 16 KiB.
//!
//! Nothing here trusts its input. Packets are accepted only when their MD5 holds, lengths are
//! checked against the real input size before anything is allocated, recovery slice data is
//! never held in memory, and file names are data that the caller must check before using as
//! paths.

mod error;
mod ids;
mod scan;
mod set;
mod source;

pub use error::{Inconsistency, Par2Error};
pub use ids::{FileId, SetId};
pub use scan::{Scan, looks_like_par2, scan};
pub use set::{
    FileDescription, MAX_SLICE_SIZE, RecoveryBlock, RecoverySet, SliceChecksum, first_16k_md5,
};
