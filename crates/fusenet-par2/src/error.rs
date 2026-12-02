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
    /// The set has more slices than fit in a `u32`.
    #[error("the set has too many slices")]
    TooManySlices,
}
