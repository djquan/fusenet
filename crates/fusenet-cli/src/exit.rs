//! Exit codes (PLAN 7.7) and the machine-readable names of failures.

use fusenet::{JobError, JobReport, PostProcess, SubmitError};

pub const OK: u8 = 0;
pub const INTERNAL: u8 = 1;
pub const USAGE: u8 = 2;
pub const SERVER: u8 = 3;
pub const INCOMPLETE: u8 = 4;
pub const IO: u8 = 7;
pub const INTERRUPTED: u8 = 130;

/// What a refused submit means for the exit code and the `error` field of the JSON event.
pub fn for_submit(error: &SubmitError) -> (u8, &'static str) {
    match error {
        SubmitError::InvalidNzb(_) => (USAGE, "invalid_nzb"),
        SubmitError::NothingToDownload => (USAGE, "nothing_to_download"),
        SubmitError::OutputExists { .. } => (USAGE, "output_exists"),
        SubmitError::WorkDirExists { .. } => (USAGE, "work_dir_exists"),
        SubmitError::Io { .. } => (IO, "io"),
        SubmitError::AlreadyRunning { .. } | SubmitError::EngineShutDown => (INTERNAL, "internal"),
        _ => (INTERNAL, "internal"),
    }
}

/// What a failed job means for the exit code and the `error` field.
pub fn for_job(error: &JobError) -> (u8, &'static str) {
    match error {
        JobError::Incomplete { .. } => (INCOMPLETE, "incomplete"),
        JobError::AllServersFailed { .. } => (SERVER, "server_failure"),
        JobError::DiskFull { .. } => (IO, "disk_full"),
        JobError::Io { .. } => (IO, "io"),
        JobError::Interrupted { .. } | JobError::Cancelled => (INTERRUPTED, "interrupted"),
        JobError::Internal(_) => (INTERNAL, "internal"),
        _ => (INTERNAL, "internal"),
    }
}

/// A finished job still exits 4 when segments are missing and nothing can repair them: the
/// files are not what the post was. `DownloadOnly` asked for the files as they are.
pub fn for_report(report: &JobReport, post_process: PostProcess) -> u8 {
    if report.missing_segments() > 0 && post_process != PostProcess::DownloadOnly {
        INCOMPLETE
    } else {
        OK
    }
}
