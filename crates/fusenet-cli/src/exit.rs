//! Exit codes (PLAN 7.7) and the machine-readable names of failures.

use fusenet::{JobError, JobReport, PostProcess, SubmitError};

use crate::json::Object;

pub const OK: u8 = 0;
pub const INTERNAL: u8 = 1;
pub const USAGE: u8 = 2;
pub const SERVER: u8 = 3;
pub const INCOMPLETE: u8 = 4;
pub const PASSWORD: u8 = 5;
pub const UNSUPPORTED: u8 = 6;
pub const IO: u8 = 7;
pub const INTERRUPTED: u8 = 130;

/// A failure as the user sees it: the exit code, the `error` field of the JSON event, the
/// message, and what to do about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub code: u8,
    pub kind: &'static str,
    pub message: String,
    pub hint: Option<String>,
}

impl Failure {
    pub fn new(code: u8, kind: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            kind,
            message: message.into(),
            hint: None,
        }
    }

    fn with_hint(mut self, hint: Option<impl Into<String>>) -> Self {
        self.hint = hint.map(Into::into);
        self
    }

    /// A refused submit.
    pub fn submit(error: &SubmitError) -> Self {
        let (code, kind) = match error {
            SubmitError::InvalidNzb(_) => (USAGE, "invalid_nzb"),
            SubmitError::NothingToDownload => (USAGE, "nothing_to_download"),
            SubmitError::OutputExists { .. } => (USAGE, "output_exists"),
            SubmitError::WorkDirMismatch { .. } => (USAGE, "work_dir_mismatch"),
            SubmitError::WorkDirInUse { .. } => (USAGE, "work_dir_in_use"),
            SubmitError::Io { .. } => (IO, "io"),
            SubmitError::AlreadyRunning { .. } | SubmitError::EngineShutDown => {
                (INTERNAL, "internal")
            }
            _ => (INTERNAL, "internal"),
        };
        Self::new(code, kind, error.to_string())
    }

    /// A failed job.
    pub fn job(error: &JobError) -> Self {
        let (code, kind) = match error {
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
        };
        Self::new(code, kind, error.to_string()).with_hint(job_hint(error))
    }

    /// The lines a person reads on stderr.
    pub fn text(&self) -> String {
        match &self.hint {
            Some(hint) => format!("fusenet: {}\n  {hint}", self.message),
            None => format!("fusenet: {}", self.message),
        }
    }

    /// The `failed` event.
    pub fn json(&self) -> String {
        let mut line = Object::new()
            .str("event", "failed")
            .str("error", self.kind)
            .str("message", &self.message);
        if let Some(hint) = &self.hint {
            line = line.str("hint", hint);
        }
        line.uint("exit_code", u64::from(self.code)).finish()
    }
}

/// A job that was asked to do more than download and did not fail has files that verify, so it
/// exits 0 whatever it had to repair. A job that only downloads cannot say, so it exits 4 when
/// segments are missing: the files are not what the post was, and a script must be able to tell.
pub fn for_report(report: &JobReport, post_process: PostProcess) -> u8 {
    if post_process == PostProcess::DownloadOnly && report.missing_segments() > 0 {
        INCOMPLETE
    } else {
        OK
    }
}

fn job_hint(error: &JobError) -> Option<&'static str> {
    match error {
        JobError::PasswordRequired => Some(
            "pass --password, put the password in the NZB's `password` meta, or put {{password}} in the NZB's file name",
        ),
        JobError::WrongPassword => Some(
            "pass the right one with --password, or put it in the NZB's file name as {{password}}",
        ),
        JobError::Incomplete { .. } | JobError::Unrepairable { .. } | JobError::Damaged { .. } => {
            Some(
                "the files that did arrive are kept in the work directory; a rerun asks the servers for the missing articles again",
            )
        }
        JobError::AllServersFailed { .. } => {
            Some("run `fusenet config check` to test each server in the config file")
        }
        JobError::DiskFull { .. } => {
            Some("free some space, then run the same command again to resume")
        }
        JobError::UnsupportedArchive { .. } => {
            Some("the files are kept in the work directory; unpack them with another tool")
        }
        _ => None,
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
            let failure = Failure::job(&error);
            assert_eq!((failure.code, failure.kind), (code, kind), "{error}");
        }
    }
}
