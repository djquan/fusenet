//! The errors of submitting a job and of running one.

use std::io;
use std::path::PathBuf;

use fusenet_nzb::ParseError;
pub use fusenet_rar::{CorruptReason as RarCorruption, Unsupported as RarUnsupported};

use crate::events::ServerFailure;
use crate::ids::{JobId, ServerId};
use crate::text::human_size;

/// Why [`Engine::submit`](crate::Engine::submit) refused an NZB. Nothing was downloaded.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum SubmitError {
    /// The bytes are not an NZB the engine can read.
    #[error("the NZB is invalid: {0}")]
    InvalidNzb(#[from] ParseError),
    /// Every file in the NZB is a PAR2 recovery volume, which a job fetches only to repair.
    #[error(
        "the NZB lists only PAR2 recovery volumes, which are fetched only when a repair needs them"
    )]
    NothingToDownload,
    /// The job's output directory exists and holds something, or is not a directory. fusenet
    /// never overwrites.
    #[error("{} already exists and is not an empty directory", path.display())]
    OutputExists {
        /// The directory.
        path: PathBuf,
    },
    /// The job's work directory belongs to something else: it holds another NZB, or a journal
    /// that another version of the engine wrote. Nothing in it is touched; deleting the
    /// directory starts the job over.
    #[error("the work directory {} is not this job's ({reason}); delete it to start over", path.display())]
    WorkDirMismatch {
        /// The directory.
        path: PathBuf,
        /// What does not match.
        reason: String,
    },
    /// Another process, or another engine, is running this job in its work directory.
    #[error("the work directory {} is in use by another run of this job", path.display())]
    WorkDirInUse {
        /// The directory.
        path: PathBuf,
    },
    /// A disk the job needs has less free space than the job does, so it would fail part way
    /// with a full disk. Nothing was fetched, and a work directory made for it is gone.
    ///
    /// The figures are the NZB's sizes, which are about 2% over the decoded files, and a job
    /// that unpacks counts its archives twice.
    #[error(
        "not enough free space on the disk that holds {}: the job needs {} and {} is free",
        path.display(), human_size(*needed), human_size(*available)
    )]
    DiskFull {
        /// The work or output directory on the disk that is short.
        path: PathBuf,
        /// Bytes the job needs on that disk.
        needed: u64,
        /// Bytes that disk has free.
        available: u64,
    },
    /// This engine is already running a job for the same NZB.
    #[error("job {job} is already running")]
    AlreadyRunning {
        /// The job.
        job: JobId,
    },
    /// The engine was shut down.
    #[error("the engine has shut down")]
    EngineShutDown,
    /// Preparing the work directory, or looking at the output directory, failed.
    #[error("cannot use {}: {source}", path.display())]
    Io {
        /// What the engine was working on.
        path: PathBuf,
        /// What the OS said.
        #[source]
        source: io::Error,
    },
}

/// Why a job did not complete.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum JobError {
    /// Articles are missing from files that no PAR2 data covers, so nothing can repair them or
    /// say whether the files are right. The partial files stay in the work directory.
    #[error(
        "{missing_segments} of {} {} missing and no PAR2 data covers the loss, so it cannot be \
         repaired; the partial files are in {}",
        plural(*total_segments, "segment"),
        agree(*missing_segments, "is", "are"),
        work_dir.display()
    )]
    Incomplete {
        /// Segments that are not in their files, listed or not.
        missing_segments: u32,
        /// Segments the job needed.
        total_segments: u32,
        /// Where the partial files are.
        work_dir: PathBuf,
    },
    /// No server can be used.
    #[error("{}", describe_failures(failures))]
    AllServersFailed {
        /// What went wrong with each server.
        failures: Vec<(ServerId, ServerFailure)>,
    },
    /// The disk has no room left.
    #[error("the disk is full while writing {}", path.display())]
    DiskFull {
        /// The file being written.
        path: PathBuf,
    },
    /// A file operation failed.
    #[error("i/o error on {}: {source}", path.display())]
    Io {
        /// What the engine was working on.
        path: PathBuf,
        /// What the OS said.
        #[source]
        source: io::Error,
    },
    /// Verification found damaged files and the job was asked to verify, not to repair. The
    /// files stay in the work directory.
    #[error(
        "{} {} damaged; repair needs {} and the post offers {blocks_available}",
        plural(*files, "file"),
        agree(*files, "is", "are"),
        plural(*blocks_needed, "recovery block")
    )]
    Damaged {
        /// Files that are not intact.
        files: u32,
        /// Recovery blocks a repair would use: the lost slices.
        blocks_needed: u32,
        /// Recovery blocks the post offers, downloaded or not. A volume not yet read whose name
        /// does not say its count offers as many as its size in the NZB allows, a guess when the
        /// NZB guessed at that size.
        blocks_available: u32,
    },
    /// The post does not hold enough PAR2 recovery blocks to repair the damage. The files stay
    /// in the work directory.
    #[error("repair needs {} and the post offers {available}", plural(*needed, "recovery block"))]
    Unrepairable {
        /// Recovery blocks a repair would use: the lost slices.
        needed: u32,
        /// Recovery blocks the post offers, downloaded or not. A volume not yet read whose name
        /// does not say its count offers as many as its size in the NZB allows, a guess when the
        /// NZB guessed at that size.
        available: u32,
    },
    /// Repair could not be completed, or its result does not verify. The files stay in the work
    /// directory.
    #[error("repair failed: {reason}")]
    RepairFailed {
        /// What went wrong.
        reason: RepairFailure,
    },
    /// An archive is encrypted and the job has no password.
    #[error("a password is required")]
    PasswordRequired,
    /// The job's password does not open the archive.
    #[error("the password is wrong")]
    WrongPassword,
    /// A RAR archive uses something the engine does not unpack.
    #[error("unsupported archive: {reason}")]
    UnsupportedArchive {
        /// What is not supported.
        reason: RarUnsupported,
    },
    /// An archive could not be unpacked. Nothing was deleted and nothing was published.
    #[error("cannot unpack {archive}: {reason}")]
    ExtractFailed {
        /// The archive's first volume.
        archive: String,
        /// What went wrong.
        reason: ExtractFailure,
    },
    /// The caller cancelled the job. Its work directory is gone.
    #[error("the job was cancelled")]
    Cancelled,
    /// The engine shut down while the job ran. The work directory stays, and submitting the
    /// same NZB again continues from what it holds.
    #[error("the job was interrupted; running it again resumes it from {}", work_dir.display())]
    Interrupted {
        /// Where the partial files are.
        work_dir: PathBuf,
    },
    /// A bug: the engine broke one of its own invariants.
    #[error("internal error: {0}")]
    Internal(String),
}

/// Why PAR2 repair stopped short of a verified result.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum RepairFailure {
    /// Recovery blocks exist in the number needed, but they cannot determine every lost slice,
    /// and the post has no more.
    #[error("the recovery blocks determine only {determined} of {}", plural(*needed, "lost slice"))]
    Singular {
        /// Slices to rebuild.
        needed: u32,
        /// How many of them the blocks determine.
        determined: u32,
    },
    /// More slices are lost than one repair solves.
    #[error("{lost} lost slices, repair solves at most {max} at once")]
    TooManyLost {
        /// Slices to rebuild.
        lost: u32,
        /// The most one repair solves.
        max: u32,
    },
    /// The recovery set has more slices than the format can repair.
    #[error("the recovery set has {slices} slices, repair supports at most 32768")]
    TooManySlices {
        /// Slices in the set.
        slices: u32,
    },
    /// A rebuilt slice does not match its checksum, so the recovery data is wrong.
    #[error("a rebuilt slice of {file} does not match its checksum")]
    BadRecoveryData {
        /// The file the slice belongs to.
        file: String,
    },
    /// Repair finished and verification still finds damage.
    #[error("{} {} still damaged after repair", plural(*files, "file"), agree(*files, "is", "are"))]
    StillDamaged {
        /// Files that do not verify.
        files: u32,
    },
    /// The PAR2 files of the post describe more than one recovery set. The engine verifies one.
    #[error("the post holds {sets} PAR2 recovery sets")]
    MultipleRecoverySets {
        /// How many.
        sets: u32,
    },
    /// The packets of the recovery set contradict each other.
    #[error("the PAR2 data contradicts itself")]
    InconsistentRecoveryData,
}

/// Why a RAR archive could not be unpacked.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ExtractFailure {
    /// A volume of the set is not in the job.
    #[error("volume {volume} is missing")]
    MissingVolume {
        /// The volume's number in the set, from zero.
        volume: u32,
    },
    /// A volume ends before the archive says it should.
    #[error("a volume is truncated")]
    Truncated,
    /// The archive's structure or compressed data is invalid.
    #[error("the archive is corrupt: {0}")]
    Corrupt(RarCorruption),
    /// A file's data does not match the checksum stored with it.
    #[error("{file} does not match its checksum")]
    ChecksumMismatch {
        /// The entry's path in the archive.
        file: String,
    },
    /// An entry's name would leave the output directory.
    #[error("unsafe entry name {name:?}")]
    UnsafeName {
        /// The name as stored.
        name: String,
    },
    /// An entry's path is taken by a file of another entry, so it has no directory to go in.
    #[error("{path} is both a file and a directory")]
    PathConflict {
        /// The entry's path.
        path: String,
    },
}

/// `count` and `noun`, with an `s` unless `count` is 1.
/// Why [`Engine::discard`](crate::Engine::discard) did not delete a job's work directory.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum DiscardError {
    /// This engine is running the job, or has it queued.
    #[error("job {0} is running")]
    Running(JobId),
    /// Another process, or another engine, is running the job in its work directory. Nothing
    /// was deleted.
    #[error("{} is in use", path.display())]
    InUse {
        /// The job's work directory.
        path: PathBuf,
    },
    /// Deleting failed, and some of the job's files may be gone.
    #[error("cannot delete {}: {source}", path.display())]
    Io {
        /// What the engine was deleting.
        path: PathBuf,
        /// What the OS said.
        #[source]
        source: io::Error,
    },
}

fn plural(count: u32, noun: &str) -> String {
    format!("{count} {noun}{}", if count == 1 { "" } else { "s" })
}

/// The verb that agrees with `count` things: `one` for 1, `many` otherwise.
fn agree(count: u32, one: &'static str, many: &'static str) -> &'static str {
    if count == 1 { one } else { many }
}

fn describe_failures(failures: &[(ServerId, ServerFailure)]) -> String {
    let mut text = String::from("no server could be used");
    for (server, failure) in failures {
        text.push_str(&format!("; server {server}: {failure}"));
    }
    text
}

impl JobError {
    /// Maps a failed file operation, so a full disk is a [`JobError::DiskFull`] and nothing
    /// else is.
    pub(crate) fn from_io(path: impl Into<PathBuf>, source: io::Error) -> Self {
        let path = path.into();
        if is_disk_full(&source) {
            Self::DiskFull { path }
        } else {
            Self::Io { path, source }
        }
    }
}

/// ENOSPC or a quota that ran out.
pub(crate) fn is_disk_full(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_disk_is_disk_full_and_other_failures_are_io() {
        let path = PathBuf::from("/work/job/partial/file-0");
        for source in [
            io::Error::from(io::ErrorKind::StorageFull),
            io::Error::from(io::ErrorKind::QuotaExceeded),
            io::Error::from_raw_os_error(28),
        ] {
            let kind = source.kind();
            match JobError::from_io(&path, source) {
                JobError::DiskFull { path: reported } => assert_eq!(reported, path, "{kind:?}"),
                other => panic!("{kind:?} became {other:?}"),
            }
        }
        for source in [
            io::Error::from(io::ErrorKind::PermissionDenied),
            io::Error::from(io::ErrorKind::NotFound),
            io::Error::other("boom"),
        ] {
            assert!(matches!(
                JobError::from_io(&path, source),
                JobError::Io { .. }
            ));
        }
    }

    #[test]
    fn a_disk_full_message_names_the_file() {
        let error = JobError::from_io("/w/f", io::Error::from(io::ErrorKind::StorageFull));
        assert_eq!(error.to_string(), "the disk is full while writing /w/f");
    }

    #[test]
    fn the_messages_of_a_failed_repair_state_the_counts() {
        let unrepairable = JobError::Unrepairable {
            needed: 19,
            available: 15,
        };
        assert_eq!(
            unrepairable.to_string(),
            "repair needs 19 recovery blocks and the post offers 15"
        );
        let damaged = JobError::Damaged {
            files: 2,
            blocks_needed: 4,
            blocks_available: 15,
        };
        assert_eq!(
            damaged.to_string(),
            "2 files are damaged; repair needs 4 recovery blocks and the post offers 15"
        );
        let failed = JobError::RepairFailed {
            reason: RepairFailure::StillDamaged { files: 1 },
        };
        assert_eq!(
            failed.to_string(),
            "repair failed: 1 file is still damaged after repair"
        );
    }

    #[test]
    fn a_count_of_one_takes_a_singular_noun_and_verb() {
        let cases = [
            (
                JobError::Incomplete {
                    missing_segments: 1,
                    total_segments: 1,
                    work_dir: "/w".into(),
                },
                "1 of 1 segment is missing and no PAR2 data covers the loss, so it cannot be \
                 repaired; the partial files are in /w",
            ),
            (
                JobError::Incomplete {
                    missing_segments: 3,
                    total_segments: 120,
                    work_dir: "/w".into(),
                },
                "3 of 120 segments are missing and no PAR2 data covers the loss, so it cannot be \
                 repaired; the partial files are in /w",
            ),
            (
                JobError::Damaged {
                    files: 1,
                    blocks_needed: 1,
                    blocks_available: 1,
                },
                "1 file is damaged; repair needs 1 recovery block and the post offers 1",
            ),
            (
                JobError::Unrepairable {
                    needed: 1,
                    available: 0,
                },
                "repair needs 1 recovery block and the post offers 0",
            ),
            (
                JobError::RepairFailed {
                    reason: RepairFailure::StillDamaged { files: 2 },
                },
                "repair failed: 2 files are still damaged after repair",
            ),
            (
                JobError::RepairFailed {
                    reason: RepairFailure::Singular {
                        needed: 1,
                        determined: 0,
                    },
                },
                "repair failed: the recovery blocks determine only 0 of 1 lost slice",
            ),
        ];
        for (error, text) in cases {
            assert_eq!(error.to_string(), text);
        }
    }

    #[test]
    fn a_refused_submit_names_the_directory_and_both_sizes() {
        let error = SubmitError::DiskFull {
            path: "/work".into(),
            needed: 3 * 1024 * 1024 * 1024,
            available: 1536,
        };
        assert_eq!(
            error.to_string(),
            "not enough free space on the disk that holds /work: the job needs 3.0 GiB and 1.5 KiB is free"
        );
    }

    #[test]
    fn the_messages_of_a_failed_unpack_name_the_archive_and_the_cause() {
        let missing = JobError::ExtractFailed {
            archive: "a.part1.rar".into(),
            reason: ExtractFailure::MissingVolume { volume: 2 },
        };
        assert_eq!(
            missing.to_string(),
            "cannot unpack a.part1.rar: volume 2 is missing"
        );
        let unsupported = JobError::UnsupportedArchive {
            reason: RarUnsupported::Symlink,
        };
        assert_eq!(
            unsupported.to_string(),
            "unsupported archive: symbolic link"
        );
        assert_eq!(
            JobError::PasswordRequired.to_string(),
            "a password is required"
        );
        assert_eq!(JobError::WrongPassword.to_string(), "the password is wrong");
    }

    #[test]
    fn server_failures_are_listed_by_server() {
        let error = JobError::AllServersFailed {
            failures: vec![(
                ServerId::new(0),
                ServerFailure::AuthFailed("481 nope".into()),
            )],
        };
        assert_eq!(
            error.to_string(),
            "no server could be used; server 1: authentication failed: 481 nope"
        );
    }
}
