use fusenet::{FailureKind, SubmitKind};

/// Why a job is in history as failed, as the `fail_kind` column holds it. It is the engine's
/// kinds of failure and of refusal, and the three things only the server can say.
///
/// The text of an engine kind is the engine's own (`fusenet::FailureKind::as_str`), so a stored
/// row, the CLI's `--json` and a log line name a failure alike. A test holds the two to each
/// other.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FailKind {
    /// Articles are missing from files that no PAR2 data covers.
    Incomplete,
    /// Files are damaged and the job did not repair them.
    Damaged,
    /// The post holds too few recovery blocks to repair the damage.
    Unrepairable,
    /// Repair could not be completed, or its result does not verify.
    RepairFailed,
    /// An archive could not be unpacked.
    ExtractFailed,
    /// An archive is encrypted and the job has no password.
    PasswordRequired,
    /// The job's password does not open the archive.
    WrongPassword,
    /// A RAR archive uses something the engine does not unpack.
    UnsupportedArchive,
    /// The servers could not be used, or could not deliver what the job needs.
    ServerFailure,
    /// The disk has no room left.
    DiskFull,
    /// A file operation failed.
    Io,
    /// The job was cancelled while the engine ran it.
    Cancelled,
    /// A bug: the engine broke one of its own invariants.
    Internal,
    /// The engine does not take the bytes as an NZB.
    InvalidNzb,
    /// The NZB lists only PAR2 recovery volumes.
    NothingToDownload,
    /// The job's folder holds something, and the engine has no work directory for the job.
    OutputExists,
    /// The work directory belongs to another job.
    WorkDirMismatch,
    /// The server gave up fetching the NZB of an `addurl` job.
    FetchFailed,
    /// The outbound client refused the address of an `addurl` job.
    AddressRefused,
    /// The NZB file of a queued job is gone from `nzb/`.
    NzbLost,
    /// `no_dupes` is `fail` and the job has the content or the name of one that completed.
    Duplicate,
    /// The job's script ended with an exit code that is not 0, was killed, ran out of time, or
    /// was stopped by a restart.
    Script,
}

impl FailKind {
    /// Every kind.
    pub const ALL: [Self; 22] = [
        Self::Incomplete,
        Self::Damaged,
        Self::Unrepairable,
        Self::RepairFailed,
        Self::ExtractFailed,
        Self::PasswordRequired,
        Self::WrongPassword,
        Self::UnsupportedArchive,
        Self::ServerFailure,
        Self::DiskFull,
        Self::Io,
        Self::Cancelled,
        Self::Internal,
        Self::InvalidNzb,
        Self::NothingToDownload,
        Self::OutputExists,
        Self::WorkDirMismatch,
        Self::FetchFailed,
        Self::AddressRefused,
        Self::NzbLost,
        Self::Duplicate,
        Self::Script,
    ];

    /// The text the `fail_kind` column holds.
    pub const fn as_str(self) -> &'static str {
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
            Self::Internal => "internal",
            Self::InvalidNzb => "invalid_nzb",
            Self::NothingToDownload => "nothing_to_download",
            Self::OutputExists => "output_exists",
            Self::WorkDirMismatch => "work_dir_mismatch",
            Self::FetchFailed => "fetch_failed",
            Self::AddressRefused => "address_refused",
            Self::NzbLost => "nzb_lost",
            Self::Duplicate => "duplicate",
            Self::Script => "script",
        }
    }

    /// What went wrong in a few words and by the names the person sees. The engine's own message,
    /// which says how many articles were missing, is what the panel of a row in history holds.
    pub const fn headline(self) -> &'static str {
        match self {
            Self::Incomplete => "Missing articles",
            Self::Damaged => "Damaged and not repaired",
            Self::Unrepairable => "Not enough repair data",
            Self::RepairFailed => "Repair failed",
            Self::ExtractFailed => "Could not unpack",
            Self::PasswordRequired => "Needs a password",
            Self::WrongPassword => "Wrong password",
            Self::UnsupportedArchive => "Archive type not supported",
            Self::ServerFailure => "News servers did not deliver",
            Self::DiskFull => "Disk full",
            Self::Io => "File error on the disk",
            Self::Cancelled => "Cancelled",
            Self::Internal => "Internal error",
            Self::InvalidNzb => "Not a usable NZB",
            Self::NothingToDownload => "Nothing to download",
            Self::OutputExists => "Folder already exists",
            Self::WorkDirMismatch => "Work folder belongs to another job",
            Self::FetchFailed => "Could not fetch the NZB",
            Self::AddressRefused => "Link not allowed",
            Self::NzbLost => "NZB file lost",
            Self::Duplicate => "Duplicate of another job",
            Self::Script => "Script failed",
        }
    }

    /// Failures where correcting a shared service or storage problem can
    /// make the same NZBs work. Secrets, scripts and bad posts need review.
    pub(crate) const fn shared_problem(self) -> bool {
        matches!(
            self,
            Self::ServerFailure | Self::DiskFull | Self::Io | Self::FetchFailed
        )
    }

    /// The kind the column text names.
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == text)
    }

    /// The kind of a job's failure as the engine reports it, or `None` for `Interrupted` and
    /// `Suspended`: the engine is stopping, or the dispatcher stopped the job, so it is not failed
    /// and its row stays as it is. A kind the engine
    /// adds later is `Internal` until this learns it.
    pub fn from_job(kind: FailureKind) -> Option<Self> {
        Some(match kind {
            FailureKind::Incomplete => Self::Incomplete,
            FailureKind::Damaged => Self::Damaged,
            FailureKind::Unrepairable => Self::Unrepairable,
            FailureKind::RepairFailed => Self::RepairFailed,
            FailureKind::ExtractFailed => Self::ExtractFailed,
            FailureKind::PasswordRequired => Self::PasswordRequired,
            FailureKind::WrongPassword => Self::WrongPassword,
            FailureKind::UnsupportedArchive => Self::UnsupportedArchive,
            FailureKind::ServerFailure => Self::ServerFailure,
            FailureKind::DiskFull => Self::DiskFull,
            FailureKind::Io => Self::Io,
            FailureKind::Cancelled => Self::Cancelled,
            FailureKind::Interrupted | FailureKind::Suspended => return None,
            FailureKind::Internal => Self::Internal,
            _ => Self::Internal,
        })
    }

    /// The kind of a refusal at submit that ends a job, or `None` for the three that never do:
    /// `WorkDirInUse` and `AlreadyRunning` hold the job, and `EngineShutDown` leaves its row as it
    /// is. A kind the engine adds later is `Internal` until this learns it.
    pub fn from_submit(kind: SubmitKind) -> Option<Self> {
        Some(match kind {
            SubmitKind::InvalidNzb => Self::InvalidNzb,
            SubmitKind::NothingToDownload => Self::NothingToDownload,
            SubmitKind::OutputExists => Self::OutputExists,
            SubmitKind::WorkDirMismatch => Self::WorkDirMismatch,
            SubmitKind::DiskFull => Self::DiskFull,
            SubmitKind::Io => Self::Io,
            SubmitKind::WorkDirInUse | SubmitKind::AlreadyRunning | SubmitKind::EngineShutDown => {
                return None;
            }
            _ => Self::Internal,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn every_kind_has_its_own_text_and_parses_back() {
        let mut seen = HashSet::new();
        for kind in FailKind::ALL {
            assert!(seen.insert(kind.as_str()), "{kind:?} repeats a text");
            assert_eq!(FailKind::parse(kind.as_str()), Some(kind));
        }
        assert_eq!(FailKind::parse("Incomplete"), None);
        assert_eq!(FailKind::parse("tired"), None);
        assert_eq!(FailKind::parse(""), None);
    }

    #[test]
    fn every_kind_the_engine_reports_maps_to_the_text_the_engine_gives_it() {
        let every_job_kind = [
            FailureKind::Incomplete,
            FailureKind::Damaged,
            FailureKind::Unrepairable,
            FailureKind::RepairFailed,
            FailureKind::ExtractFailed,
            FailureKind::PasswordRequired,
            FailureKind::WrongPassword,
            FailureKind::UnsupportedArchive,
            FailureKind::ServerFailure,
            FailureKind::DiskFull,
            FailureKind::Io,
            FailureKind::Cancelled,
            FailureKind::Interrupted,
            FailureKind::Suspended,
            FailureKind::Internal,
        ];
        for engine in every_job_kind {
            match FailKind::from_job(engine) {
                Some(kind) => assert_eq!(kind.as_str(), engine.as_str(), "{engine:?}"),
                None => assert!(
                    matches!(engine, FailureKind::Interrupted | FailureKind::Suspended),
                    "{engine:?}"
                ),
            }
        }
        let every_submit_kind = [
            SubmitKind::InvalidNzb,
            SubmitKind::NothingToDownload,
            SubmitKind::OutputExists,
            SubmitKind::WorkDirMismatch,
            SubmitKind::WorkDirInUse,
            SubmitKind::DiskFull,
            SubmitKind::AlreadyRunning,
            SubmitKind::EngineShutDown,
            SubmitKind::Io,
        ];
        let mut ends_a_job = Vec::new();
        for engine in every_submit_kind {
            if let Some(kind) = FailKind::from_submit(engine) {
                assert_eq!(kind.as_str(), engine.as_str(), "{engine:?}");
                ends_a_job.push(engine);
            }
        }
        assert_eq!(
            ends_a_job,
            [
                SubmitKind::InvalidNzb,
                SubmitKind::NothingToDownload,
                SubmitKind::OutputExists,
                SubmitKind::WorkDirMismatch,
                SubmitKind::DiskFull,
                SubmitKind::Io,
            ],
            "only these refusals end a job; the other three hold it or leave it"
        );
    }

    #[test]
    fn an_interrupted_or_a_suspended_job_is_not_a_failure() {
        assert_eq!(FailKind::from_job(FailureKind::Interrupted), None);
        assert_eq!(FailKind::from_job(FailureKind::Suspended), None);
        assert_eq!(
            FailKind::from_job(FailureKind::ServerFailure),
            Some(FailKind::ServerFailure)
        );
    }
}
