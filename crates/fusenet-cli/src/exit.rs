//! Exit codes and the machine-readable names of failures.

use std::io;

use fusenet::nzb::ParseError;
use fusenet::{FailureKind, JobError, JobReport, PostProcess, SubmitError, SubmitKind};

use crate::json::Object;
use crate::text::clean;

pub const OK: u8 = 0;
pub const INTERNAL: u8 = 1;
pub const USAGE: u8 = 2;
pub const SERVER: u8 = 3;
pub const INCOMPLETE: u8 = 4;
pub const PASSWORD: u8 = 5;
pub const UNSUPPORTED: u8 = 6;
pub const IO: u8 = 7;
/// `fusenet serve` stopped because the SABnzbd API's `restart` or `restart_repair` asked for it,
/// and expects a supervisor to start it again. `EX_TEMPFAIL` of sysexits.h: a temporary failure,
/// try again. It is not a failure, but it is not 0, so that `Restart=on-failure` of systemd and
/// the `on-failure` policy of Docker start the process again, as `unless-stopped` and `always` do
/// for any code.
pub const RESTART: u8 = 75;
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

    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    /// A refused submit.
    pub fn submit(error: &SubmitError) -> Self {
        let kind = error.kind();
        let code = match kind {
            SubmitKind::InvalidNzb
            | SubmitKind::NothingToDownload
            | SubmitKind::OutputExists
            | SubmitKind::WorkDirMismatch
            | SubmitKind::WorkDirInUse => USAGE,
            SubmitKind::DiskFull | SubmitKind::Io => IO,
            _ => INTERNAL,
        };
        // A one-shot run owns its engine and its job, so these two are bugs, not conditions.
        let name = match kind {
            SubmitKind::AlreadyRunning | SubmitKind::EngineShutDown => "internal",
            kind => kind.as_str(),
        };
        Self {
            hint: submit_hint(error).map(str::to_owned),
            ..Self::new(code, name, error.to_string())
        }
    }

    /// A failed job.
    pub fn job(error: &JobError) -> Self {
        let kind = error.kind();
        let code = match kind {
            FailureKind::Incomplete
            | FailureKind::Damaged
            | FailureKind::Unrepairable
            | FailureKind::RepairFailed
            | FailureKind::ExtractFailed => INCOMPLETE,
            FailureKind::PasswordRequired | FailureKind::WrongPassword => PASSWORD,
            FailureKind::UnsupportedArchive => UNSUPPORTED,
            FailureKind::ServerFailure => SERVER,
            FailureKind::DiskFull | FailureKind::Io => IO,
            FailureKind::Cancelled | FailureKind::Interrupted => INTERRUPTED,
            _ => INTERNAL,
        };
        // Ctrl-C and a cancel are one thing to a person at a terminal.
        let name = match kind {
            FailureKind::Cancelled => FailureKind::Interrupted.as_str(),
            kind => kind.as_str(),
        };
        Self {
            hint: job_hint(error).map(str::to_owned),
            ..Self::new(code, name, error.to_string())
        }
    }

    /// A panic: fusenet hit a bug.
    pub fn panic() -> Self {
        Self::new(INTERNAL, "internal", "stopped on an internal error").with_hint(A_BUG)
    }

    /// The lines a person reads on stderr.
    pub fn text(&self) -> String {
        let message = clean(&self.message);
        match &self.hint {
            Some(hint) => format!("fusenet: {message}\n  {hint}"),
            None => format!("fusenet: {message}"),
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

const A_BUG: &str = "this is a bug in fusenet; please report it with the command you ran and what it prints with -vv";

fn submit_hint(error: &SubmitError) -> Option<&'static str> {
    match error {
        SubmitError::InvalidNzb(ParseError::Gzip) | SubmitError::WorkDirMismatch { .. } => None,
        SubmitError::InvalidNzb(ParseError::NoFiles) => Some(
            "no file in it has a segment fusenet can fetch; get the NZB from the indexer again",
        ),
        SubmitError::InvalidNzb(_) => {
            Some("the file is not an NZB, or it was cut short; get it from the indexer again")
        }
        SubmitError::NothingToDownload => Some("pass --download-only to fetch them as they are"),
        SubmitError::OutputExists { .. } => {
            Some("fusenet never overwrites; move it away, or pass another --output")
        }
        SubmitError::WorkDirInUse { .. } => {
            Some("wait for that run to finish, or stop it, then run this command again")
        }
        SubmitError::DiskFull { .. } => Some(
            "free some space, put work_dir in the config file on a bigger disk, or pass another --output",
        ),
        SubmitError::Io { source, .. } if source.kind() == io::ErrorKind::NotADirectory => Some(
            "a file stands where that path needs a directory; move the file, or choose another path",
        ),
        SubmitError::Io { .. } => {
            Some("check that the directories on that path exist and that you can write to them")
        }
        _ => Some(A_BUG),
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
        JobError::Incomplete { .. } | JobError::Unrepairable { .. } => Some(
            "the files that did arrive are kept in the work directory; a rerun asks the servers for the missing articles again, and another server in the config may have them",
        ),
        JobError::Damaged { .. } => Some(
            "the files are kept in the work directory; a job that repairs fixes them when the post offers enough recovery blocks",
        ),
        JobError::RepairFailed { .. } => Some(
            "the post's recovery data cannot fix this; the files are kept in the work directory, and another post of the same release may be whole",
        ),
        JobError::EmptyOutput | JobError::UnwantedFile { .. } => Some(
            "the files are kept in the work directory. Check the cleanup rules in [downloads] before retrying",
        ),
        JobError::ExtractFailed { .. } => Some(
            "the volumes are kept in the work directory; run the same command with --no-unpack to put them in the output as they are",
        ),
        JobError::UnsupportedArchive { .. } => Some(
            "run the same command with --no-unpack to put the archive in the output, then unpack it with another tool",
        ),
        JobError::AllServersFailed { .. } => {
            Some("run `fusenet config check` to test each server in the config file")
        }
        JobError::ServersFailed { .. } => Some(
            "the connections failed while fetching the lost articles; the files that did arrive are kept in the work directory, and a rerun asks the servers for those articles again",
        ),
        JobError::DiskFull { .. } => {
            Some("free some space, then run the same command again to resume")
        }
        JobError::Io { .. } => Some(
            "fix what the system reports, then run the same command again; it resumes from the work directory",
        ),
        JobError::Interrupted { .. } | JobError::Cancelled => None,
        _ => Some(A_BUG),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fusenet::{ExtractFailure, RarUnsupported, RepairFailure};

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
                    reason: RarUnsupported::Symlink,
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

    /// An archive entry's path is whatever the poster stored, and OSC 52 in it would write the
    /// clipboard of the person who reads the failure.
    #[test]
    fn no_escape_sequence_of_an_archive_entry_reaches_the_terminal() {
        let entry = || "a\u{1b}]52;c;ZXZpbA==\u{7}.mkv".to_owned();
        for reason in [
            ExtractFailure::ChecksumMismatch { file: entry() },
            ExtractFailure::PathConflict { path: entry() },
        ] {
            let text = Failure::job(&JobError::ExtractFailed {
                archive: "a.rar".into(),
                reason,
            })
            .text();
            assert!(
                text.contains("a\u{fffd}]52;c;ZXZpbA==\u{fffd}.mkv"),
                "{text:?}"
            );
            assert!(!text.contains(['\u{1b}', '\u{7}']), "{text:?}");
        }
    }

    #[test]
    fn the_other_failures_of_a_job_keep_their_codes_and_names() {
        let path = || std::path::PathBuf::from("/work/job");
        let cases = [
            (
                JobError::Incomplete {
                    missing_segments: 1,
                    total_segments: 2,
                    work_dir: path(),
                },
                INCOMPLETE,
                "incomplete",
            ),
            (
                JobError::AllServersFailed {
                    failures: Vec::new(),
                },
                SERVER,
                "server_failure",
            ),
            (
                JobError::ServersFailed {
                    lost_segments: 3,
                    failures: Vec::new(),
                    verdict: Box::new(JobError::Incomplete {
                        missing_segments: 3,
                        total_segments: 3,
                        work_dir: path(),
                    }),
                },
                SERVER,
                "server_failure",
            ),
            (
                JobError::DiskFull {
                    path: path(),
                    needed: None,
                },
                IO,
                "disk_full",
            ),
            (
                JobError::Io {
                    path: path(),
                    source: io::Error::other("boom"),
                },
                IO,
                "io",
            ),
            (
                JobError::Interrupted { work_dir: path() },
                INTERRUPTED,
                "interrupted",
            ),
            (JobError::Cancelled, INTERRUPTED, "interrupted"),
            (JobError::Internal("bug".into()), INTERNAL, "internal"),
        ];
        for (error, code, kind) in cases {
            let failure = Failure::job(&error);
            assert_eq!((failure.code, failure.kind), (code, kind), "{error}");
        }
    }

    #[test]
    fn every_refused_submit_keeps_its_code_and_name() {
        let path = || std::path::PathBuf::from("/out");
        let cases = [
            (
                SubmitError::InvalidNzb(ParseError::NoFiles),
                USAGE,
                "invalid_nzb",
            ),
            (SubmitError::NothingToDownload, USAGE, "nothing_to_download"),
            (
                SubmitError::OutputExists { path: path() },
                USAGE,
                "output_exists",
            ),
            (
                SubmitError::WorkDirMismatch {
                    path: path(),
                    reason: "another NZB".into(),
                },
                USAGE,
                "work_dir_mismatch",
            ),
            (
                SubmitError::WorkDirInUse { path: path() },
                USAGE,
                "work_dir_in_use",
            ),
            (
                SubmitError::DiskFull {
                    path: path(),
                    needed: 2,
                    promised: 0,
                    available: 1,
                },
                IO,
                "disk_full",
            ),
            (
                SubmitError::Io {
                    path: path(),
                    source: io::Error::other("boom"),
                },
                IO,
                "io",
            ),
            (
                SubmitError::AlreadyRunning {
                    job: fusenet::JobId::from_nzb_bytes(b"job"),
                },
                INTERNAL,
                "internal",
            ),
            (SubmitError::EngineShutDown, INTERNAL, "internal"),
        ];
        for (error, code, kind) in cases {
            let failure = Failure::submit(&error);
            assert_eq!((failure.code, failure.kind), (code, kind), "{error}");
        }
    }
}
