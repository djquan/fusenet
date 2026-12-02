//! A job's directory on disk.
//!
//! ```text
//! <work_dir>/<job-id>/
//!   job.nzb     the submitted NZB
//!   journal     what the job has put in its files (see the `journal` module)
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
    pub(crate) journal: PathBuf,
    /// This call made the directory: there is no earlier run to resume.
    pub(crate) fresh: bool,
}

impl WorkDir {
    /// Opens the directory of the job whose NZB is `nzb`, making whatever is missing. A
    /// directory that an earlier run left holds that run's progress, which the caller replays.
    ///
    /// A directory whose `job.nzb` differs from `nzb` is not this job's and is refused untouched.
    /// Each step leaves a directory the next call can finish, so a process that dies half way
    /// through is not an obstacle: `job.nzb` appears whole or not at all.
    pub(crate) fn open(work_dir: &Path, id: JobId, nzb: &[u8]) -> Result<Self, SubmitError> {
        let root = work_dir.join(id.to_string());
        let failed = |path: &Path| {
            let path = path.to_owned();
            move |source| SubmitError::Io { path, source }
        };
        fs::create_dir_all(&root).map_err(failed(&root))?;
        let job = root.join("job.nzb");
        let fresh = match fs::read(&job) {
            Ok(held) if held == nzb => false,
            Ok(_) => {
                return Err(SubmitError::WorkDirMismatch {
                    path: root,
                    reason: "it holds a different NZB".into(),
                });
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let partial = root.join("job.nzb.partial");
                fs::write(&partial, nzb)
                    .and_then(|()| fs::rename(&partial, &job))
                    .map_err(failed(&job))?;
                true
            }
            Err(error) => return Err(failed(&job)(error)),
        };
        let dir = Self {
            partial: root.join("partial"),
            files: root.join("files"),
            journal: root.join("journal"),
            root,
            fresh,
        };
        for path in [&dir.partial, &dir.files] {
            fs::create_dir_all(path).map_err(failed(path))?;
        }
        Ok(dir)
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
        let dir = WorkDir::open(&base.join("deep/work"), id, b"nzb").unwrap();
        assert!(dir.fresh);
        assert_eq!(dir.root, base.join("deep/work").join(id.to_string()));
        assert!(dir.partial.is_dir() && dir.files.is_dir());
        assert_eq!(fs::read(dir.root.join("job.nzb")).unwrap(), b"nzb");
        assert_eq!(dir.journal, dir.root.join("journal"));
        dir.remove().unwrap();
        assert!(!dir.root.exists());
        dir.remove().unwrap();
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn an_earlier_runs_directory_is_reopened_with_everything_in_it() {
        let base = scratch("again");
        let id = JobId::from_nzb_bytes(b"nzb");
        let first = WorkDir::open(&base, id, b"nzb").unwrap();
        fs::write(first.partial.join("file-0"), b"partial data").unwrap();
        fs::write(&first.journal, b"records").unwrap();
        let second = WorkDir::open(&base, id, b"nzb").unwrap();
        assert!(!second.fresh);
        assert_eq!(second.root, first.root);
        assert_eq!(
            fs::read(second.partial.join("file-0")).unwrap(),
            b"partial data"
        );
        assert_eq!(fs::read(&second.journal).unwrap(), b"records");
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_directory_with_another_nzb_in_it_is_refused_and_left_untouched() {
        let base = scratch("foreign");
        let id = JobId::from_nzb_bytes(b"nzb");
        let first = WorkDir::open(&base, id, b"nzb").unwrap();
        fs::write(first.files.join("precious"), b"data").unwrap();
        let error = WorkDir::open(&base, id, b"a different nzb").unwrap_err();
        assert!(matches!(&error, SubmitError::WorkDirMismatch { path, .. } if *path == first.root));
        assert_eq!(fs::read(first.files.join("precious")).unwrap(), b"data");
        assert_eq!(fs::read(first.root.join("job.nzb")).unwrap(), b"nzb");
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_directory_that_a_run_died_in_the_middle_of_making_is_finished_not_refused() {
        let base = scratch("died");
        let id = JobId::from_nzb_bytes(b"nzb");
        let root = base.join(id.to_string());
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("job.nzb.partial"), b"half of the nz").unwrap();
        let dir = WorkDir::open(&base, id, b"nzb").unwrap();
        assert!(dir.fresh);
        assert_eq!(fs::read(root.join("job.nzb")).unwrap(), b"nzb");
        assert!(!root.join("job.nzb.partial").exists());
        assert!(dir.partial.is_dir() && dir.files.is_dir());
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_work_dir_that_is_a_file_is_an_io_error_naming_it() {
        let base = scratch("blocked");
        fs::create_dir_all(&base).unwrap();
        let blocker = base.join("work");
        fs::write(&blocker, b"x").unwrap();
        let error = WorkDir::open(&blocker, JobId::from_nzb_bytes(b"n"), b"n").unwrap_err();
        assert!(matches!(&error, SubmitError::Io { path, .. } if path.starts_with(&blocker)));
        fs::remove_dir_all(&base).unwrap();
    }
}
