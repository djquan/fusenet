//! PAR2 parse, verify and rename-by-hash. Sync, CPU-bound.
//!
//! [`scan`] reads the packets of one PAR2 file (an index or a recovery volume);
//! [`RecoverySet::from_scans`] merges the scans of all files of a post into one validated
//! recovery set. [`RecoverySet::identify`] finds which described file a renamed file is from the
//! MD5 of its first 16 KiB, and [`RecoverySet::verify`] checks files slice by slice and reports
//! exactly which slices are bad.
//!
//! Nothing here trusts its input. Packets are accepted only when their MD5 holds, lengths are
//! checked against the real input size before anything is allocated, recovery slice data is
//! never held in memory, and file names are data that the caller must check before using as
//! paths.

mod error;
#[allow(dead_code)]
mod gf;
mod ids;
mod plan;
mod scan;
mod set;
mod solve;
mod source;
mod verify;

pub use error::{Inconsistency, Par2Error, RepairError};
pub use ids::{FileId, SetId};
pub use plan::{MAX_LOST_SLICES, RepairPlan};
pub use scan::{Scan, looks_like_par2, scan};
pub use set::{
    FileDescription, MAX_SLICE_SIZE, RecoveryBlock, RecoverySet, SliceChecksum, first_16k_md5,
};
pub use verify::{DamageReport, FileState, FileStatus};
