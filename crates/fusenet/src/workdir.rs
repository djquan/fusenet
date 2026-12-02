//! A job's directory on disk.
//!
//! ```text
//! <work_dir>/<job-id>/
//!   job.nzb     the submitted NZB
//!   partial/    files that are still receiving articles
//!   files/      files whose articles have all arrived, under their final names
//!   extracted/  where post-processing unpacks archives; it makes this when it needs it
//! ```

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::error::SubmitError;
use crate::ids::JobId;

#[derive(Debug, Clone)]
pub(crate) struct WorkDir {
    pub(crate) root: PathBuf,
    pub(crate) partial: PathBuf,
    pub(crate) files: PathBuf,
}

impl WorkDir {
    /// Creates the directory for a new job. An earlier run's directory is not reused: nothing
    /// records which of its bytes are good, so the caller must delete it to start over.
    pub(crate) fn create(work_dir: &Path, id: JobId, nzb: &[u8]) -> Result<Self, SubmitError> {
        let root = work_dir.join(id.to_string());
        let io_error = |path: &Path| {
            let path = path.to_owned();
            move |source| SubmitError::Io { path, source }
        };
        fs::create_dir_all(work_dir).map_err(io_error(work_dir))?;
        match fs::create_dir(&root) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                return Err(SubmitError::WorkDirExists { path: root });
            }
            Err(error) => {
                return Err(SubmitError::Io {
                    path: root,
                    source: error,
                });
            }
        }
        let dir = Self {
            partial: root.join("partial"),
            files: root.join("files"),
            root,
        };
        let built = fs::create_dir(&dir.partial)
            .and_then(|()| fs::create_dir(&dir.files))
            .and_then(|()| fs::write(dir.root.join("job.nzb"), nzb));
        match built {
            Ok(()) => Ok(dir),
            Err(source) => {
                let _ = fs::remove_dir_all(&dir.root);
                Err(SubmitError::Io {
                    path: dir.root,
                    source,
                })
            }
        }
    }

    /// Deletes everything of the job.
    pub(crate) fn remove(&self) -> io::Result<()> {
        match fs::remove_dir_all(&self.root) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            other => other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("fusenet-workdir-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn a_new_job_gets_its_layout_and_a_copy_of_the_nzb() {
        let base = scratch("layout");
        let id = JobId::from_nzb_bytes(b"nzb");
        let dir = WorkDir::create(&base.join("deep/work"), id, b"nzb").unwrap();
        assert_eq!(dir.root, base.join("deep/work").join(id.to_string()));
        assert!(dir.partial.is_dir() && dir.files.is_dir());
        assert_eq!(fs::read(dir.root.join("job.nzb")).unwrap(), b"nzb");
        dir.remove().unwrap();
        assert!(!dir.root.exists());
        dir.remove().unwrap();
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn an_earlier_runs_directory_is_refused_and_left_untouched() {
        let base = scratch("again");
        let id = JobId::from_nzb_bytes(b"nzb");
        let first = WorkDir::create(&base, id, b"nzb").unwrap();
        fs::write(first.files.join("precious"), b"partial data").unwrap();
        let error = WorkDir::create(&base, id, b"nzb").unwrap_err();
        assert!(matches!(&error, SubmitError::WorkDirExists { path } if *path == first.root));
        assert_eq!(
            fs::read(first.files.join("precious")).unwrap(),
            b"partial data"
        );
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_work_dir_that_is_a_file_is_an_io_error_naming_it() {
        let base = scratch("blocked");
        fs::create_dir_all(&base).unwrap();
        let blocker = base.join("work");
        fs::write(&blocker, b"x").unwrap();
        let error = WorkDir::create(&blocker, JobId::from_nzb_bytes(b"n"), b"n").unwrap_err();
        assert!(matches!(&error, SubmitError::Io { path, .. } if *path == blocker));
        fs::remove_dir_all(&base).unwrap();
    }
}
