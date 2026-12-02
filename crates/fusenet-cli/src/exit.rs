//! Exit codes (PLAN 7.7) and the machine-readable names of failures.

use fusenet::{JobError, JobReport, SubmitError};

pub const OK: u8 = 0;
pub const INTERNAL: u8 = 1;
pub const USAGE: u8 = 2;
pub const SERVER: u8 = 3;
pub const INCOMPLETE: u8 = 4;
pub const PASSWORD: u8 = 5;
pub const UNSUPPORTED: u8 = 6;
pub const IO: u8 = 7;
pub const INTERRUPTED: u8 = 130;

/// What a refused submit means for the exit code and the `error` field of the JSON event.
pub fn for_submit(error: &SubmitError) -> (u8, &'static str) {
    match error {
        SubmitError::InvalidNzb(_) => (USAGE, "invalid_nzb"),
        SubmitError::NothingToDownload => (USAGE, "nothing_to_download"),
        SubmitError::OutputExists { .. } => (USAGE, "output_exists"),
        SubmitError::WorkDirMismatch { .. } => (USAGE, "work_dir_mismatch"),
        SubmitError::WorkDirInUse { .. } => (USAGE, "work_dir_in_use"),
        SubmitError::Io { .. } => (IO, "io"),
        SubmitError::AlreadyRunning { .. } | SubmitError::EngineShutDown => (INTERNAL, "internal"),
        _ => (INTERNAL, "internal"),
    }
}

/// What a failed job means for the exit code and the `error` field.
pub fn for_job(error: &JobError) -> (u8, &'static str) {
    match error {
        JobError::Incomplete { .. } => (INCOMPLETE, "incomplete"),
        JobError::Damaged { .. } => (INCOMPLETE, "damaged"),
        JobError::Unrepairable { .. } => (INCOMPLETE, "unrepairable"),
        JobError::RepairFailed { .. } => (INCOMPLETE, "repair_failed"),
        JobError::ExtractFailed { .. } => (INCOMPLETE, "extract_failed"),
        JobError::PasswordRequired => (PASSWORD, "password_required"),
        JobError::WrongPassword => (PASSWORD, "wrong_password"),
        JobError::UnsupportedArchive { .. } => (UNSUPPORTED, "unsupported_archive"),
        JobError::AllServersFailed { .. } => (SERVER, "server_failure"),
        JobError::DiskFull { .. } => (IO, "disk_full"),
        JobError::Io { .. } => (IO, "io"),
        JobError::Interrupted { .. } | JobError::Cancelled => (INTERRUPTED, "interrupted"),
        JobError::Internal(_) => (INTERNAL, "internal"),
        _ => (INTERNAL, "internal"),
    }
}

/// A finished job still exits 4 when segments are missing: the files are not what the post
/// was, and a script must be able to tell. Nothing can repair them yet.
pub fn for_report(report: &JobReport) -> u8 {
    if report.missing_segments() > 0 {
        INCOMPLETE
    } else {
        OK
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fusenet::{ExtractFailure, RepairFailure, UnsupportedReason};

    #[test]
    fn every_post_processing_failure_has_the_exit_code_of_plan_7_7() {
        let cases = [
            (
                JobError::Unrepairable {
                    needed: 5,
                    available: 3,
                },
                4,
                "unrepairable",
            ),
            (
                JobError::Damaged {
                    files: 1,
                    blocks_needed: 2,
                    blocks_available: 9,
                },
                4,
                "damaged",
            ),
            (
                JobError::RepairFailed {
                    reason: RepairFailure::StillDamaged { files: 1 },
                },
                4,
                "repair_failed",
            ),
            (
                JobError::ExtractFailed {
                    archive: "a.rar".into(),
                    reason: ExtractFailure::Truncated,
                },
                4,
                "extract_failed",
            ),
            (JobError::PasswordRequired, 5, "password_required"),
            (JobError::WrongPassword, 5, "wrong_password"),
            (
                JobError::UnsupportedArchive {
                    reason: UnsupportedReason::SevenZip,
                },
                6,
                "unsupported_archive",
            ),
        ];
        for (error, code, kind) in cases {
            assert_eq!(for_job(&error), (code, kind), "{error}");
        }
    }
}
