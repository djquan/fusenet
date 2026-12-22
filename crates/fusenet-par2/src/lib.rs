//! PAR2 parse, verify, rename-by-hash and repair. Sync, CPU-bound.
//!
//! [`scan`] reads the packets of one PAR2 file (an index or a recovery volume);
//! [`RecoverySet::from_scans`] merges the scans of all files of a post into one validated
//! recovery set. [`RecoverySet::identify`] finds which described file a renamed file is from the
//! MD5 of its first 16 KiB, and [`RecoverySet::verify`] checks files slice by slice and reports
//! exactly which slices are bad.
//!
//! [`RecoverySet::plan_repair`] picks recovery blocks for a damage report and solves for the lost
//! slices without touching a file. [`RecoverySet::repair`] then rebuilds them in memory-bounded
//! passes through a [`RepairStorage`] and checks each rebuilt slice against its recorded
//! checksum. Arithmetic is GF(2^16): log and exp tables for the scalar reference, split-nibble
//! table lookups on NEON, SSSE3 or AVX2, and `gf2p8affineqb` matrix products on x86_64 with GFNI
//! and AVX-512BW (the x86_64 kernels detected at run time) for the bulk of repair.
//!
//! Nothing here trusts its input. Packets are accepted only when their MD5 holds, lengths are
//! checked against the real input size before anything is allocated, recovery slice data is
//! never held in memory beyond one bounded pass of a repair, and file names are data that the
//! caller must check before using as paths.

mod error;
#[cfg(feature = "fuzzing")]
#[doc(hidden)]
pub mod fuzzing;
mod gf;
mod ids;
mod md5_lanes;
mod plan;
mod repair;
mod scan;
mod set;
mod solve;
mod source;
mod verify;

pub use error::{Inconsistency, Par2Error, RepairError};
pub use ids::{FileId, SetId};
pub use plan::{MAX_LOST_SLICES, RepairPlan};
pub use repair::{ReadAt, RepairOptions, RepairStats, RepairStorage};
pub use scan::{Kept, Scan, looks_like_par2, scan, scan_keeping};
pub use set::{
    FileDescription, MAX_SLICE_SIZE, RecoveryBlock, RecoverySet, SliceChecksum, first_16k_md5,
};
pub use verify::{
    DamageReport, FileHashes, FileState, FileStatus, SliceBatch, SliceHasher, Source,
};
