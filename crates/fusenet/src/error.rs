//! The errors of submitting a job and of running one.

use std::io;
use std::path::PathBuf;

use fusenet_nzb::ParseError;
pub use fusenet_rar::{CorruptReason as RarCorruption, Unsupported as RarUnsupported};

use crate::config::ConfigError;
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
    /// The job's output directory exists and holds something, or is not a directory: a link to
    /// one is refused too, so the job's files never land where it points. fusenet never
    /// overwrites.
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
    /// A disk the job needs has less free space than the job needs beside what the engine's
    /// other jobs are promised there, so it would fail part way with a full disk. Nothing was
    /// fetched, and a work directory made for it is gone. The job fits once the disk has
    /// `needed` free beside what is promised then ([`Engine::promised_at`](crate::Engine::promised_at)).
    ///
    /// The figures are the NZB's sizes, which are about 2% over the decoded files, and a job
    /// that unpacks counts its archives twice.
    #[error(
        "not enough free space on the disk that holds {}: the job needs {} and {} is free{}",
        path.display(), human_size(*needed), human_size(*available), promised_to_others(*promised)
    )]
    DiskFull {
        /// The work or output directory on the disk that is short.
        path: PathBuf,
        /// Bytes the job itself needs on that disk.
        needed: u64,
        /// Bytes the engine's jobs that have not ended are still promised on that disk.
        promised: u64,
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
    /// The servers named for the job ([`Engine::submit_to`](crate::Engine::submit_to)) are a
    /// list [`Engine::new`](crate::Engine::new) would refuse.
    #[error("the servers cannot be used: {0}")]
    Servers(#[source] ConfigError),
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
    /// Segments were lost because connections to the servers failed, not because a server said
    /// it lacks them, and without them the job fails with `verdict`. A server that logs in and
    /// then fails every article, a broken proxy for one, ends a job this way, where a post
    /// whose articles are gone ends it with the verdict alone.
    ///
    /// The work directory stays, and running the job again asks for those segments again.
    #[error(
        "{} {} lost to failing connections, not to articles the servers lack{}; as fetched, \
         the job fails: {verdict}",
        plural(*lost_segments, "segment"),
        agree(*lost_segments, "was", "were"),
        describe_servers(failures)
    )]
    ServersFailed {
        /// Segments lost to failing connections: asked for again as often as the engine
        /// retries, and never delivered.
        lost_segments: u32,
        /// The last failure of each server that had one.
        failures: Vec<(ServerId, ServerFailure)>,
        /// What the job fails with when it is judged on what arrived. It is about the post
        /// ([`JobError::Incomplete`], [`JobError::Unrepairable`], [`JobError::Damaged`],
        /// [`JobError::RepairFailed`] or [`JobError::ExtractFailed`]).
        verdict: Box<JobError>,
    },
    /// The disk has no room left.
    #[error("the disk is full while writing {}", path.display())]
    DiskFull {
        /// The file being written.
        path: PathBuf,
        /// The free bytes its disk must have for the step that failed to be made, when the engine
        /// knows them: what the archives unpack to, what a repair has still to write, or what is
        /// still to be copied to the output. The archives and PAR2 files say it, so it may be any
        /// number.
        needed: Option<u64>,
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
    /// A file matched the job's list of unwanted extensions.
    #[error("the download contains an unwanted file: {file}")]
    UnwantedFile {
        /// Its path in the output.
        file: String,
    },
    /// Cleanup would leave the job with no files.
    #[error("cleanup would remove every file in the download")]
    EmptyOutput,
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
    /// The caller suspended the job. The work directory stays, and submitting the same NZB
    /// and options again continues from what it holds.
    #[error("the job was suspended; running it again resumes it from {}", work_dir.display())]
    Suspended {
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
    /// The optional system decoder or its resource limiter is missing.
    #[error("extended unpacking needs /usr/bin/7z and /usr/bin/prlimit")]
    DecoderUnavailable,
    /// The decoder refused the archive, or the listing did not describe its output.
    #[error("7-Zip could not read the archive or verify its contents")]
    DecoderFailed,
    /// An archive exceeded a limit on expanded bytes, entries, nesting or processing time.
    #[error("the archive exceeds the limits for extended unpacking")]
    ArchiveLimit,
    /// An archive contains a link or another special file.
    #[error("the archive contains a link or a special file")]
    SpecialFile,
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

fn promised_to_others(promised: u64) -> String {
    if promised == 0 {
        String::new()
    } else {
        format!(
            ", of which {} is promised to the jobs already running",
            human_size(promised)
        )
    }
}

fn plural(count: u32, noun: &str) -> String {
    format!("{count} {noun}{}", if count == 1 { "" } else { "s" })
}

/// The verb that agrees with `count` things: `one` for 1, `many` otherwise.
fn agree(count: u32, one: &'static str, many: &'static str) -> &'static str {
    if count == 1 { one } else { many }
}

/// ` (server 1: why; server 2: why)`, or nothing when no server has a failure to give.
fn describe_servers(failures: &[(ServerId, ServerFailure)]) -> String {
    if failures.is_empty() {
        return String::new();
    }
    let each: Vec<String> = failures
        .iter()
        .map(|(server, failure)| format!("server {server}: {failure}"))
        .collect();
    format!(" ({})", each.join("; "))
}

fn describe_failures(failures: &[(ServerId, ServerFailure)]) -> String {
    let mut text = String::from("no server could be used");
    for (server, failure) in failures {
        text.push_str(&format!("; server {server}: {failure}"));
    }
    text
}

/// What kind of failure a [`JobError`] is, as a name a program can store and compare. Many
/// errors of one kind carry different figures; the kind is what a caller decides by.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub enum FailureKind {
    /// Articles are missing from files that no PAR2 data covers ([`JobError::Incomplete`]).
    Incomplete,
    /// Files are damaged and the job did not repair them ([`JobError::Damaged`]).
    Damaged,
    /// The post holds too few recovery blocks to repair the damage ([`JobError::Unrepairable`]).
    Unrepairable,
    /// Repair could not be completed, or its result does not verify
    /// ([`JobError::RepairFailed`]).
    RepairFailed,
    /// An archive could not be unpacked, or a cleanup rule refused the output.
    ExtractFailed,
    /// An archive is encrypted and the job has no password ([`JobError::PasswordRequired`]).
    PasswordRequired,
    /// The job's password does not open the archive ([`JobError::WrongPassword`]).
    WrongPassword,
    /// A RAR archive uses something the engine does not unpack
    /// ([`JobError::UnsupportedArchive`]).
    UnsupportedArchive,
    /// The servers could not be used, or could not deliver what the job needs
    /// ([`JobError::AllServersFailed`]).
    ServerFailure,
    /// The disk has no room left ([`JobError::DiskFull`]).
    DiskFull,
    /// A file operation failed ([`JobError::Io`]).
    Io,
    /// The caller cancelled the job ([`JobError::Cancelled`]).
    Cancelled,
    /// The engine shut down while the job ran ([`JobError::Interrupted`]).
    Interrupted,
    /// The caller suspended the job ([`JobError::Suspended`]).
    Suspended,
    /// A bug: the engine broke one of its own invariants ([`JobError::Internal`]).
    Internal,
}

impl FailureKind {
    /// The kind's name: lower case words joined by `_`, the same on every release, as in
    /// `server_failure`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Incomplete => "incomplete",
            Self::Damaged => "damaged",
            Self::Unrepairable => "unrepairable",
            Self::RepairFailed => "repair_failed",
            Self::ExtractFailed => "extract_failed",
            Self::PasswordRequired => "password_required",
            Self::WrongPassword => "wrong_password",
            Self::UnsupportedArchive => "unsupported_archive",
            Self::ServerFailure => "server_failure",
            Self::DiskFull => "disk_full",
            Self::Io => "io",
            Self::Cancelled => "cancelled",
            Self::Interrupted => "interrupted",
            Self::Suspended => "suspended",
            Self::Internal => "internal",
        }
    }
}

/// What kind of refusal a [`SubmitError`] is, as a name a program can store and compare.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub enum SubmitKind {
    /// The bytes are not an NZB the engine can read ([`SubmitError::InvalidNzb`]).
    InvalidNzb,
    /// The NZB lists only PAR2 recovery volumes ([`SubmitError::NothingToDownload`]).
    NothingToDownload,
    /// The output directory exists and holds something ([`SubmitError::OutputExists`]).
    OutputExists,
    /// The work directory belongs to something else ([`SubmitError::WorkDirMismatch`]).
    WorkDirMismatch,
    /// Another run holds the work directory ([`SubmitError::WorkDirInUse`]).
    WorkDirInUse,
    /// A disk the job needs has too little free space ([`SubmitError::DiskFull`]).
    DiskFull,
    /// This engine is already running the job ([`SubmitError::AlreadyRunning`]).
    AlreadyRunning,
    /// The engine was shut down ([`SubmitError::EngineShutDown`]).
    EngineShutDown,
    /// Preparing the work directory, or looking at the output directory, failed
    /// ([`SubmitError::Io`]).
    Io,
    /// The servers named for the job cannot be used ([`SubmitError::Servers`]).
    Servers,
}

impl SubmitKind {
    /// The kind's name: lower case words joined by `_`, the same on every release, as in
    /// `work_dir_in_use`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InvalidNzb => "invalid_nzb",
            Self::NothingToDownload => "nothing_to_download",
            Self::OutputExists => "output_exists",
            Self::WorkDirMismatch => "work_dir_mismatch",
            Self::WorkDirInUse => "work_dir_in_use",
            Self::DiskFull => "disk_full",
            Self::AlreadyRunning => "already_running",
            Self::EngineShutDown => "engine_shut_down",
            Self::Io => "io",
            Self::Servers => "servers",
        }
    }
}

impl SubmitError {
    /// What kind of refusal this is.
    pub fn kind(&self) -> SubmitKind {
        match self {
            Self::InvalidNzb(_) => SubmitKind::InvalidNzb,
            Self::NothingToDownload => SubmitKind::NothingToDownload,
            Self::OutputExists { .. } => SubmitKind::OutputExists,
            Self::WorkDirMismatch { .. } => SubmitKind::WorkDirMismatch,
            Self::WorkDirInUse { .. } => SubmitKind::WorkDirInUse,
            Self::DiskFull { .. } => SubmitKind::DiskFull,
            Self::AlreadyRunning { .. } => SubmitKind::AlreadyRunning,
            Self::EngineShutDown => SubmitKind::EngineShutDown,
            Self::Io { .. } => SubmitKind::Io,
            Self::Servers(_) => SubmitKind::Servers,
        }
    }
}

impl JobError {
    /// What kind of failure this is.
    pub fn kind(&self) -> FailureKind {
        match self {
            Self::Incomplete { .. } => FailureKind::Incomplete,
            Self::AllServersFailed { .. } | Self::ServersFailed { .. } => {
                FailureKind::ServerFailure
            }
            Self::DiskFull { .. } => FailureKind::DiskFull,
            Self::Io { .. } => FailureKind::Io,
            Self::Damaged { .. } => FailureKind::Damaged,
            Self::Unrepairable { .. } => FailureKind::Unrepairable,
            Self::RepairFailed { .. } => FailureKind::RepairFailed,
            Self::PasswordRequired => FailureKind::PasswordRequired,
            Self::WrongPassword => FailureKind::WrongPassword,
            Self::UnsupportedArchive { .. } => FailureKind::UnsupportedArchive,
            Self::ExtractFailed { .. } | Self::EmptyOutput | Self::UnwantedFile { .. } => {
                FailureKind::ExtractFailed
            }
            Self::Cancelled => FailureKind::Cancelled,
            Self::Interrupted { .. } => FailureKind::Interrupted,
            Self::Suspended { .. } => FailureKind::Suspended,
            Self::Internal(_) => FailureKind::Internal,
        }
    }

    /// Whether the job failed because the servers could not be used or could not deliver, which
    /// says nothing about the post: [`JobError::AllServersFailed`] and
    /// [`JobError::ServersFailed`].
    pub fn is_server_failure(&self) -> bool {
        matches!(
            self,
            Self::AllServersFailed { .. } | Self::ServersFailed { .. }
        )
    }

    /// Whether running the job again may succeed with nothing changed but the world: the servers
    /// come back, the disk gets room, or the engine runs again after a shutdown or a suspend.
    /// True for [`FailureKind::ServerFailure`], [`FailureKind::DiskFull`],
    /// [`FailureKind::Interrupted`] and [`FailureKind::Suspended`].
    ///
    /// This says whether a retry could work. It does not say what a caller should do about it.
    pub fn is_transient(&self) -> bool {
        matches!(
            self.kind(),
            FailureKind::ServerFailure
                | FailureKind::DiskFull
                | FailureKind::Interrupted
                | FailureKind::Suspended
        )
    }

    /// Maps a failed file operation, so a full disk is a [`JobError::DiskFull`] and nothing
    /// else is.
    pub(crate) fn from_io(path: impl Into<PathBuf>, source: io::Error) -> Self {
        let path = path.into();
        if is_disk_full(&source) {
            Self::DiskFull { path, needed: None }
        } else {
            Self::Io { path, source }
        }
    }

    /// Says of a full disk that the step that met it needs `bytes` free there.
    pub(crate) fn needing(self, bytes: u64) -> Self {
        match self {
            Self::DiskFull { path, .. } => Self::DiskFull {
                path,
                needed: Some(bytes),
            },
            other => other,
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
                JobError::DiskFull {
                    path: reported,
                    needed: None,
                } => assert_eq!(reported, path, "{kind:?}"),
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
            promised: 0,
            available: 1536,
        };
        assert_eq!(
            error.to_string(),
            "not enough free space on the disk that holds /work: the job needs 3.0 GiB and 1.5 KiB is free"
        );
        let beside = SubmitError::DiskFull {
            path: "/work".into(),
            needed: 3 * 1024 * 1024 * 1024,
            promised: 2 * 1024 * 1024 * 1024,
            available: 4 * 1024 * 1024 * 1024,
        };
        assert_eq!(
            beside.to_string(),
            "not enough free space on the disk that holds /work: the job needs 3.0 GiB and 4.0 GiB is free, of which 2.0 GiB is promised to the jobs already running"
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

    /// One of each variant of `JobError`, with the kind and the name it must have.
    fn every_job_error() -> Vec<(JobError, FailureKind, &'static str)> {
        let path = PathBuf::from("/work/job");
        vec![
            (
                JobError::Incomplete {
                    missing_segments: 1,
                    total_segments: 2,
                    work_dir: path.clone(),
                },
                FailureKind::Incomplete,
                "incomplete",
            ),
            (
                JobError::AllServersFailed {
                    failures: Vec::new(),
                },
                FailureKind::ServerFailure,
                "server_failure",
            ),
            (
                JobError::ServersFailed {
                    lost_segments: 3,
                    failures: Vec::new(),
                    verdict: Box::new(JobError::Incomplete {
                        missing_segments: 3,
                        total_segments: 3,
                        work_dir: path.clone(),
                    }),
                },
                FailureKind::ServerFailure,
                "server_failure",
            ),
            (
                JobError::DiskFull {
                    path: path.clone(),
                    needed: None,
                },
                FailureKind::DiskFull,
                "disk_full",
            ),
            (
                JobError::Io {
                    path: path.clone(),
                    source: io::Error::other("boom"),
                },
                FailureKind::Io,
                "io",
            ),
            (
                JobError::Damaged {
                    files: 1,
                    blocks_needed: 2,
                    blocks_available: 3,
                },
                FailureKind::Damaged,
                "damaged",
            ),
            (
                JobError::Unrepairable {
                    needed: 2,
                    available: 1,
                },
                FailureKind::Unrepairable,
                "unrepairable",
            ),
            (
                JobError::RepairFailed {
                    reason: RepairFailure::InconsistentRecoveryData,
                },
                FailureKind::RepairFailed,
                "repair_failed",
            ),
            (
                JobError::PasswordRequired,
                FailureKind::PasswordRequired,
                "password_required",
            ),
            (
                JobError::WrongPassword,
                FailureKind::WrongPassword,
                "wrong_password",
            ),
            (
                JobError::UnsupportedArchive {
                    reason: RarUnsupported::Symlink,
                },
                FailureKind::UnsupportedArchive,
                "unsupported_archive",
            ),
            (
                JobError::EmptyOutput,
                FailureKind::ExtractFailed,
                "extract_failed",
            ),
            (
                JobError::UnwantedFile {
                    file: "setup.exe".into(),
                },
                FailureKind::ExtractFailed,
                "extract_failed",
            ),
            (
                JobError::ExtractFailed {
                    archive: "a.rar".into(),
                    reason: ExtractFailure::Truncated,
                },
                FailureKind::ExtractFailed,
                "extract_failed",
            ),
            (JobError::Cancelled, FailureKind::Cancelled, "cancelled"),
            (
                JobError::Interrupted {
                    work_dir: path.clone(),
                },
                FailureKind::Interrupted,
                "interrupted",
            ),
            (
                JobError::Suspended { work_dir: path },
                FailureKind::Suspended,
                "suspended",
            ),
            (
                JobError::Internal("bug".into()),
                FailureKind::Internal,
                "internal",
            ),
        ]
    }

    #[test]
    fn every_job_error_has_a_kind_with_a_name_of_its_own() {
        let mut kind_of_name = std::collections::HashMap::new();
        for (error, kind, name) in every_job_error() {
            assert_eq!(error.kind(), kind, "{error}");
            assert_eq!(kind.as_str(), name, "{error}");
            assert!(
                name.chars().all(|c| c.is_ascii_lowercase() || c == '_'),
                "{name}"
            );
            assert_eq!(*kind_of_name.entry(name).or_insert(kind), kind, "{name}");
        }
        assert_eq!(kind_of_name.len(), 15, "one name for each kind");
    }

    #[test]
    fn only_the_errors_about_the_servers_are_server_failures() {
        for (error, kind, _) in every_job_error() {
            let about_the_servers = matches!(
                error,
                JobError::AllServersFailed { .. } | JobError::ServersFailed { .. }
            );
            assert_eq!(error.is_server_failure(), about_the_servers, "{error}");
            assert_eq!(kind == FailureKind::ServerFailure, about_the_servers);
        }
    }

    #[test]
    fn a_job_the_servers_failed_says_how_many_segments_and_what_it_would_have_said_without_them() {
        let verdict = || {
            Box::new(JobError::Incomplete {
                missing_segments: 3,
                total_segments: 120,
                work_dir: "/w".into(),
            })
        };
        let two = JobError::ServersFailed {
            lost_segments: 3,
            failures: vec![
                (
                    ServerId::new(0),
                    ServerFailure::Unreachable("connection reset".into()),
                ),
                (
                    ServerId::new(1),
                    ServerFailure::ConnectionLimit("502 too many".into()),
                ),
            ],
            verdict: verdict(),
        };
        assert_eq!(
            two.to_string(),
            "3 segments were lost to failing connections, not to articles the servers lack \
             (server 1: unreachable: connection reset; server 2: connection limit reached: \
             502 too many); as fetched, the job fails: 3 of 120 segments are missing and no \
             PAR2 data covers the loss, so it cannot be repaired; the partial files are in /w"
        );
        let one = JobError::ServersFailed {
            lost_segments: 1,
            failures: Vec::new(),
            verdict: verdict(),
        };
        assert!(
            one.to_string().starts_with(
                "1 segment was lost to failing connections, not to articles the servers lack; \
                 as fetched, the job fails: "
            ),
            "{one}"
        );
    }

    #[test]
    fn only_a_failure_that_a_second_try_can_cure_is_transient() {
        for (error, kind, _) in every_job_error() {
            let transient = matches!(
                kind,
                FailureKind::ServerFailure
                    | FailureKind::DiskFull
                    | FailureKind::Interrupted
                    | FailureKind::Suspended
            );
            assert_eq!(error.is_transient(), transient, "{error}");
        }
    }

    #[test]
    fn every_refused_submit_has_a_kind_with_a_name_of_its_own() {
        let path = PathBuf::from("/out");
        let cases = [
            (
                SubmitError::InvalidNzb(ParseError::NoFiles),
                SubmitKind::InvalidNzb,
                "invalid_nzb",
            ),
            (
                SubmitError::NothingToDownload,
                SubmitKind::NothingToDownload,
                "nothing_to_download",
            ),
            (
                SubmitError::OutputExists { path: path.clone() },
                SubmitKind::OutputExists,
                "output_exists",
            ),
            (
                SubmitError::WorkDirMismatch {
                    path: path.clone(),
                    reason: "another NZB".into(),
                },
                SubmitKind::WorkDirMismatch,
                "work_dir_mismatch",
            ),
            (
                SubmitError::WorkDirInUse { path: path.clone() },
                SubmitKind::WorkDirInUse,
                "work_dir_in_use",
            ),
            (
                SubmitError::DiskFull {
                    path: path.clone(),
                    needed: 2,
                    promised: 0,
                    available: 1,
                },
                SubmitKind::DiskFull,
                "disk_full",
            ),
            (
                SubmitError::AlreadyRunning {
                    job: JobId::from_nzb_bytes(b"job"),
                },
                SubmitKind::AlreadyRunning,
                "already_running",
            ),
            (
                SubmitError::EngineShutDown,
                SubmitKind::EngineShutDown,
                "engine_shut_down",
            ),
            (
                SubmitError::Io {
                    path,
                    source: io::Error::other("boom"),
                },
                SubmitKind::Io,
                "io",
            ),
            (
                SubmitError::Servers(ConfigError::NoServers),
                SubmitKind::Servers,
                "servers",
            ),
        ];
        let mut names = Vec::new();
        for (error, kind, name) in cases {
            assert_eq!(error.kind(), kind, "{error}");
            assert_eq!(kind.as_str(), name, "{error}");
            names.push(name);
        }
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), 10);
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
