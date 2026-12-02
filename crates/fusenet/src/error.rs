//! The errors of submitting a job and of running one.

use std::io;
use std::path::PathBuf;

use fusenet_nzb::ParseError;

use crate::events::ServerFailure;
use crate::ids::{JobId, ServerId};

/// Why [`Engine::submit`](crate::Engine::submit) refused an NZB. Nothing was downloaded.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum SubmitError {
    /// The bytes are not an NZB the engine can read.
    #[error("the NZB is invalid: {0}")]
    InvalidNzb(#[from] ParseError),
    /// Every file in the NZB is one the job would skip.
    #[error("the NZB lists nothing to download")]
    NothingToDownload,
    /// The job's output directory exists and holds something. fusenet never overwrites.
    #[error("the output directory {} already exists and is not empty", path.display())]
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
    /// This engine is already running a job for the same NZB.
    #[error("job {job} is already running")]
    AlreadyRunning {
        /// The job.
        job: JobId,
    },
    /// The engine was shut down.
    #[error("the engine has shut down")]
    EngineShutDown,
    /// Preparing the work directory failed.
    #[error("cannot prepare {}: {source}", path.display())]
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
    /// Articles are missing and the post has no PAR2 data to repair them from. The partial
    /// files stay in the work directory.
    #[error(
        "{missing_segments} of {total_segments} segments are missing and the post has no PAR2 \
         data to repair them; the partial files are in {}",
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
    fn server_failures_are_listed_by_server() {
        let error = JobError::AllServersFailed {
            failures: vec![(
                ServerId::new(0),
                ServerFailure::AuthFailed("481 nope".into()),
            )],
        };
        assert_eq!(
            error.to_string(),
            "no server could be used; server 0: authentication failed: 481 nope"
        );
    }
}
