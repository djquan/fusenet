use std::io;

use crate::ids::{FileId, SetId};

/// Why a PAR2 operation failed.
///
/// Callers match on the variant; none of the messages are meant to be parsed.
#[derive(Debug, thiserror::Error)]
pub enum Par2Error {
    /// Reading the input failed.
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    /// No scan held a Main packet, so there is no recovery set to build.
    #[error("no main packet found")]
    NoMainPacket,
    /// The scans hold Main packets of more than one recovery set. Pick one and call
    /// `RecoverySet::from_scans_for`.
    #[error("the scans hold {} recovery sets", .0.len())]
    MultipleRecoverySets(Vec<SetId>),
    /// The packets of the recovery set contradict each other or leave a gap.
    #[error("inconsistent recovery set: {reason}")]
    Inconsistent {
        /// What was wrong.
        reason: Inconsistency,
    },
    /// The caller named a file that is not in the recovery set.
    #[error("file {0} is not part of the recovery set")]
    UnknownFile(FileId),
    /// The caller supplied a reader for the same file twice.
    #[error("file {0} was supplied more than once")]
    DuplicateFile(FileId),
}

/// The specific way a recovery set is inconsistent.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Inconsistency {
    /// Two different Main packets carry the same set id.
    #[error("two different main packets carry the same set id")]
    ConflictingMain,
    /// The slice size is zero, not a multiple of 4, or above the supported maximum.
    #[error("slice size {0} is not supported")]
    SliceSize(u64),
    /// A file id is listed twice in the Main packet.
    #[error("file {0} is listed twice in the main packet")]
    DuplicateFileId(FileId),
    /// The Main packet lists a file with no File Description packet.
    #[error("no file description for file {0}")]
    MissingDescription(FileId),
    /// The Main packet lists a non-empty file with no Input File Slice Checksum packet.
    #[error("no slice checksums for file {0}")]
    MissingChecksums(FileId),
    /// Two different File Description packets share a file id.
    #[error("conflicting file descriptions for file {0}")]
    ConflictingDescription(FileId),
    /// Two different Input File Slice Checksum packets share a file id.
    #[error("conflicting slice checksums for file {0}")]
    ConflictingChecksums(FileId),
    /// The number of slice checksums does not match the file length and slice size.
    #[error("file {file} has {found} slice checksums, its length needs {expected}")]
    SliceCountMismatch {
        /// The file.
        file: FileId,
        /// `ceil(length / slice_size)`.
        expected: u64,
        /// Entries in the checksum packet.
        found: u64,
    },
    /// The set has more than 32768 input slices, which the format has no recovery constants
    /// for.
    #[error("the set has too many slices")]
    TooManySlices,
}

/// Why planning or running a repair failed.
///
/// Callers match on the variant; none of the messages are meant to be parsed.
#[derive(Debug, thiserror::Error)]
pub enum RepairError {
    /// Fewer usable recovery blocks exist than slices are lost. Nothing was read or written.
    #[error("repair needs {needed} recovery blocks, {available} are usable")]
    Unrepairable {
        /// Slices to rebuild: bad slices plus every slice of missing files.
        needed: u32,
        /// Recovery blocks the set has with an exponent the format allows (below 65535).
        available: u32,
    },
    /// Enough recovery blocks exist, but the ones planning tried, which is all of them unless
    /// thousands add nothing to the others, leave some lost slices undetermined. The spec's
    /// matrix is not invertible for every set of exponents.
    #[error("the usable recovery blocks determine only {rank} of {needed} lost slices")]
    Singular {
        /// Slices to rebuild.
        needed: u32,
        /// How many of them the blocks determine.
        rank: u32,
    },
    /// The set has more input slices than the format gives constants for.
    #[error("the set has {slices} slices, repair supports at most 32768")]
    TooManySlices {
        /// Slices in the set.
        slices: u32,
    },
    /// More slices are lost than one repair solves. The work grows with the cube of this number
    /// and the memory with its square.
    #[error("{lost} lost slices, repair solves at most {max} at once")]
    TooManyLost {
        /// Slices to rebuild.
        lost: u32,
        /// The most this set's repair solves for: [`MAX_LOST_SLICES`](crate::MAX_LOST_SLICES),
        /// or fewer for a set of small slices.
        max: u32,
    },
    /// The damage report is not a report of this recovery set.
    #[error("the damage report does not match the recovery set: {reason}")]
    ReportMismatch {
        /// What differed.
        reason: &'static str,
    },
    /// The plan was made for another recovery set.
    #[error("the repair plan belongs to recovery set {plan}, not {set}")]
    PlanMismatch {
        /// The set the plan was made for.
        plan: SetId,
        /// The set repair was called on.
        set: SetId,
    },
    /// A file that the report calls present, or partly present, could not be opened.
    #[error("input file {0} is gone")]
    InputMissing(FileId),
    /// A rebuilt slice does not match the checksum the set records for it, so the recovery data
    /// or an input slice it was combined with is wrong. The bytes were still written.
    #[error("rebuilt slice {slice} of file {file} does not match its checksum")]
    ChecksumMismatch {
        /// The file the slice belongs to.
        file: FileId,
        /// Index of the slice within the file.
        slice: u32,
    },
    /// Reading or writing failed.
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
}
