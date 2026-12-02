//! A job's directory on disk.
//!
//! ```text
//! <work_dir>/<job-id>/
//!   job.nzb     the submitted NZB
//!   journal     what the job has put in its files (see the `journal` module)
//!   partial/    files that are still receiving articles
//!   files/      files whose articles have all arrived, under their final names
//!   extracted/  where post-processing unpacks archives; it makes this when it needs it
//!   publishing  the output directory the job has begun to fill, once it has
//! ```

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::error::SubmitError;
use crate::ids::JobId;

const PUBLISHING: &str = "publishing";

/// The extension a job directory has while it is being deleted.
const CONDEMNED: &str = "removing";

fn condemned(root: &Path) -> PathBuf {
    root.with_extension(CONDEMNED)
}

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

    /// Says that the job is about to put its results in `target`, so that a run that finds the
    /// directory half full after a crash knows it is the job's own to finish.
    pub(crate) fn mark_publishing(&self, target: &Path) -> io::Result<()> {
        let marker = self.root.join(PUBLISHING);
        let partial = self.root.join("publishing.partial");
        fs::write(&partial, target.as_os_str().as_encoded_bytes())
            .and_then(|()| fs::rename(&partial, marker))
    }

    /// Whether the job whose directory is `root` has begun to fill `target`.
    pub(crate) fn was_publishing(root: &Path, target: &Path) -> bool {
        fs::read(root.join(PUBLISHING))
            .is_ok_and(|held| held == target.as_os_str().as_encoded_bytes())
    }

    /// Deletes everything of the job. The directory is renamed first, so a run that dies while
    /// the files go leaves no job directory for the next run to take for a job it can resume.
    pub(crate) fn remove(&self) -> io::Result<()> {
        let condemned = condemned(&self.root);
        let doomed = match fs::rename(&self.root, &condemned) {
            Ok(()) => &condemned,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(_) => &self.root,
        };
        match fs::remove_dir_all(doomed) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            other => other,
        }
    }

    /// Deletes what a run that died in [`remove`](Self::remove) left of other jobs. Best effort.
    pub(crate) fn sweep(work_dir: &Path) {
        let Ok(entries) = fs::read_dir(work_dir) else {
            return;
        };
        for entry in entries.filter_map(Result::ok) {
            if entry.path().extension().is_some_and(|ext| ext == CONDEMNED) {
                let _ = fs::remove_dir_all(entry.path());
            }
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

    #[test]
    fn a_removed_job_leaves_nothing_a_run_could_resume_and_a_sweep_clears_what_a_crash_left() {
        let base = scratch("removing");
        let id = JobId::from_nzb_bytes(b"nzb");
        let dir = WorkDir::open(&base, id, b"nzb").unwrap();
        fs::write(dir.files.join("big"), b"data").unwrap();
        dir.remove().unwrap();
        assert_eq!(fs::read_dir(&base).unwrap().count(), 0);

        let leftover = base.join(format!("{id}.removing"));
        fs::create_dir_all(leftover.join("files")).unwrap();
        fs::write(leftover.join("files/big"), b"data").unwrap();
        let other = WorkDir::open(&base, JobId::from_nzb_bytes(b"other"), b"other").unwrap();
        WorkDir::sweep(&base);
        assert!(!leftover.exists());
        assert!(
            other.root.exists(),
            "a job that is not condemned is left alone"
        );
        fs::remove_dir_all(&base).unwrap();
    }
}
