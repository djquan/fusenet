//! A job's directory on disk.
//!
//! ```text
//! <work_dir>/<job-id>/
//!   job.nzb     the submitted NZB
//!   journal     what the job has put in its files (see the `journal` module)
//!   partial/    files that are still receiving articles
//!   files/      files whose articles have all arrived, under their final names
//!   extracted/  where post-processing unpacks archives; it makes this when it needs it
//!   early-N/    where the Nth RAR set is unpacked while the download runs; a set that is used
//!               stays here until the job's results are published
//!   publishing  the output directory the job has begun to fill, once it has
//!   placed      the files a publish into that directory has put there, one by one
//!   published   the output directory and what the job put in it, once it is all there
//!
//! <work_dir>/<job-id>.removing/
//!   published   what is left of a job whose results are all in the output directory: the
//!               record that finds the job finished, until the caller clears it
//! ```

use std::collections::HashSet;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::error::{DiscardError, SubmitError};
use crate::fsutil::same_bytes;
use crate::ids::{FileIndex, JobId};

const JOURNAL: &str = "journal";

const PUBLISHING: &str = "publishing";

/// `entry = path-len u32 | path`, one per file, appended as each is placed.
const PLACED: &str = "placed";

const PUBLISHED: &str = "published";

const PUBLISHED_MAGIC: &[u8] = b"fusenet published 1\n";

/// A file record has a 2-byte length; result paths are a few names deep.
const MAX_RELATIVE: usize = 4096;

/// The extension a job directory has while it is being deleted.
const CONDEMNED: &str = "removing";

fn condemned(root: &Path) -> PathBuf {
    root.with_extension(CONDEMNED)
}

/// A file a finished job put in its output directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Published {
    /// The file's position in the NZB, `None` for one that post-processing made.
    pub(crate) file: Option<FileIndex>,
    /// Where it is under the output directory, as plain components.
    pub(crate) relative: PathBuf,
    pub(crate) size: u64,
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
        let held = fs::File::open(&job).and_then(|held| same_bytes(held, nzb, &|| false));
        let fresh = match held {
            Ok(true) => false,
            Ok(false) => {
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
            journal: root.join(JOURNAL),
            root,
            fresh,
        };
        for path in [&dir.partial, &dir.files] {
            fs::create_dir_all(path).map_err(failed(path))?;
        }
        Ok(dir)
    }

    /// Says that the job is about to put its results in `target`, so that a run that finds the
    /// directory half full after a crash knows it is the job's own to finish. What an earlier
    /// publish recorded as placed is forgotten first.
    pub(crate) fn mark_publishing(&self, target: &Path) -> io::Result<()> {
        match fs::remove_file(self.root.join(PLACED)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        let marker = self.root.join(PUBLISHING);
        let partial = self.root.join("publishing.partial");
        fs::write(&partial, target.as_os_str().as_encoded_bytes())
            .and_then(|()| fs::rename(&partial, marker))
    }

    /// Records that the publish put a file at `relative` under its target, so a later run that
    /// cancels knows the file is the job's to take back.
    pub(crate) fn record_placed(&self, relative: &Path) -> io::Result<()> {
        let path = relative.as_os_str().as_encoded_bytes();
        let length = u32::try_from(path.len()).map_err(io::Error::other)?;
        let mut entry = length.to_le_bytes().to_vec();
        entry.extend_from_slice(path);
        fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.root.join(PLACED))?
            .write_all(&entry)
    }

    /// The paths, as encoded bytes, that [`record_placed`](Self::record_placed) recorded since
    /// the job was marked as publishing. An entry a crash cut short is left out.
    pub(crate) fn placed(&self) -> HashSet<Vec<u8>> {
        let record = fs::read(self.root.join(PLACED)).unwrap_or_default();
        let mut placed = HashSet::new();
        let mut rest = &record[..];
        while let Some((length, tail)) = rest.split_first_chunk::<4>() {
            let Some((path, tail)) = tail.split_at_checked(u32::from_le_bytes(*length) as usize)
            else {
                break;
            };
            placed.insert(path.to_vec());
            rest = tail;
        }
        placed
    }

    /// Whether the job whose directory is `root` has begun to fill `target`.
    pub(crate) fn was_publishing(root: &Path, target: &Path) -> bool {
        fs::read(root.join(PUBLISHING))
            .is_ok_and(|held| held == target.as_os_str().as_encoded_bytes())
    }

    /// Records that every result is in `target`, as `files` says, so that a run that dies
    /// while the directory is deleted leaves a job the next run can recognise as finished.
    /// Returns `false`, writing nothing, when a path cannot be recorded.
    pub(crate) fn mark_published(&self, target: &Path, files: &[Published]) -> io::Result<bool> {
        let Some(record) = encode_published(target, files) else {
            return Ok(false);
        };
        let partial = self.root.join("published.partial");
        fs::write(&partial, record)
            .and_then(|()| fs::rename(&partial, self.root.join(PUBLISHED)))?;
        Ok(true)
    }

    /// What the job whose NZB has id `id` put in `target`, if an earlier run of it finished:
    /// its directory is gone, its record names `target`, and every file the record lists is in
    /// `target` with its size. A job whose directory is there is not finished, and nothing
    /// another job or the user made is ever taken for this job's output.
    pub(crate) fn finished(work_dir: &Path, id: JobId, target: &Path) -> Option<Vec<Published>> {
        let root = work_dir.join(id.to_string());
        if fs::symlink_metadata(&root).is_ok() {
            return None;
        }
        let record = fs::read(condemned(&root).join(PUBLISHED)).ok()?;
        let files = decode_published(&record, target)?;
        let whole = files.iter().all(|file| {
            fs::symlink_metadata(target.join(&file.relative))
                .is_ok_and(|meta| meta.is_file() && meta.len() == file.size)
        });
        whole.then_some(files)
    }

    /// Deletes everything of the job but the record of a finished publish. The directory is
    /// renamed first, so a run that dies while the files go leaves no job directory for the
    /// next run to take for a job it can resume. The record stays in the renamed directory, so
    /// that a rerun can tell the job finished until [`clear_finished`](Self::clear_finished).
    pub(crate) fn remove(&self) -> io::Result<()> {
        condemn(&self.root, None)
    }

    /// Deletes everything of the job in `work_dir` whose id is `id`, the record of a finished
    /// publish included, as a caller that gives the job up wants. A job another process holds
    /// is refused untouched: the journal's lock says whether one does. A job that is not there
    /// is success.
    pub(crate) fn discard(work_dir: &Path, id: JobId) -> Result<(), DiscardError> {
        let root = work_dir.join(id.to_string());
        let holding = hold_journal(&root)?;
        Self::clear_finished(work_dir, id).map_err(|source| DiscardError::Io {
            path: condemned(&root),
            source,
        })?;
        condemn(&root, holding).map_err(|source| DiscardError::Io { path: root, source })
    }

    /// Whether another run has the job in `work_dir` whose id is `id`.
    pub(crate) fn is_held(work_dir: &Path, id: JobId) -> bool {
        let journal = hold_journal(&work_dir.join(id.to_string()));
        matches!(journal, Err(DiscardError::InUse { .. }))
    }

    /// When the journal of the job in `work_dir` whose id is `id` was last written.
    pub(crate) fn last_written(work_dir: &Path, id: JobId) -> io::Result<SystemTime> {
        fs::metadata(work_dir.join(id.to_string()).join(JOURNAL))?.modified()
    }

    /// The jobs that have a directory in `work_dir`, in the order of their ids. A directory
    /// that a removal has condemned is not a job's, and neither is anything that is not named
    /// as a job id is.
    pub(crate) fn job_dirs(work_dir: &Path) -> io::Result<Vec<JobId>> {
        let entries = match fs::read_dir(work_dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let mut jobs: Vec<JobId> = entries
            .filter_map(Result::ok)
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .filter_map(|entry| JobId::from_hex(entry.file_name().to_str()?))
            .collect();
        jobs.sort();
        Ok(jobs)
    }

    /// Deletes what a run that died in [`remove`](Self::remove) left of other jobs. Best effort.
    /// The record of a finished publish stays, a few hundred bytes, until the caller clears it
    /// or the job runs again. Only a directory named by a job id is one: the user may keep other
    /// things here, finished downloads included.
    pub(crate) fn sweep(work_dir: &Path) {
        let Ok(entries) = fs::read_dir(work_dir) else {
            return;
        };
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            let of_a_job = path.extension().is_some_and(|ext| ext == CONDEMNED)
                && path
                    .file_stem()
                    .and_then(|stem| JobId::from_hex(stem.to_str()?))
                    .is_some()
                && entry.file_type().is_ok_and(|kind| kind.is_dir());
            if of_a_job {
                let _ = demolish(&path, true, None);
            }
        }
    }

    /// Deletes what is left of a finished job, its record last. Nothing left is success.
    pub(crate) fn clear_finished(work_dir: &Path, id: JobId) -> io::Result<()> {
        match demolish(&condemned(&work_dir.join(id.to_string())), false, None) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            other => other,
        }
    }
}

/// Renames the job directory `root` to its condemned name and deletes what is in it but the
/// record of a finished publish. A `root` that is not there is success. `journal` is the job's own
/// journal while the caller holds its lock. It is closed once the directory has its new name, where
/// no run looks for it: a file that is open as it is removed leaves another in the directory on a
/// FUSE filesystem, as Unraid's user shares, and the directory would not go. A directory that keeps
/// its name keeps the lock too, until nothing but the journal is left in it.
fn condemn(root: &Path, journal: Option<fs::File>) -> io::Result<()> {
    let condemned = condemned(root);
    let demolished = match fs::rename(root, &condemned) {
        Ok(()) => {
            drop(journal);
            demolish(&condemned, true, None)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        // With no renamed directory to leave it in, a record would make this one look like a
        // job to resume.
        Err(_) => demolish(root, false, journal),
    };
    match demolished {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// Takes the lock of the journal in `root`, which the run that has the job holds. `None` when
/// there is no journal to lock. The lock lasts as long as the file does.
fn hold_journal(root: &Path) -> Result<Option<fs::File>, DiscardError> {
    let path = root.join(JOURNAL);
    let file = match fs::OpenOptions::new().read(true).write(true).open(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(source) => return Err(DiscardError::Io { path, source }),
    };
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(fs::TryLockError::WouldBlock) => Err(DiscardError::InUse {
            path: root.to_owned(),
        }),
        Err(fs::TryLockError::Error(source)) => Err(DiscardError::Io { path, source }),
    }
}

/// Deletes `dir` and what is in it, the journal and the record of a finished publish last. With
/// `keep_record` a directory that holds one is left with only the record in it. What another deleter
/// has removed first is not an error. `held` is the journal while the caller holds its lock: the lock
/// goes with the journal, once the job has nothing else.
fn demolish(dir: &Path, keep_record: bool, held: Option<fs::File>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if [JOURNAL, PUBLISHED]
            .iter()
            .any(|last| entry.file_name() == *last)
        {
            continue;
        }
        let gone = match entry.file_type() {
            Ok(kind) if kind.is_dir() => fs::remove_dir_all(entry.path()),
            Ok(_) => fs::remove_file(entry.path()),
            Err(error) => Err(error),
        };
        match gone {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
    }
    match fs::remove_file(dir.join(JOURNAL)) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    drop(held);
    let record = dir.join(PUBLISHED);
    if keep_record && fs::symlink_metadata(&record).is_ok() {
        return Ok(());
    }
    match fs::remove_file(record) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    fs::remove_dir(dir)
}

/// ```text
/// record = magic | target-len u32 | target | count u32 | count * file
/// file   = file u32 (u32::MAX for none) | size u64 | path-len u16 | path (UTF-8)
/// ```
fn encode_published(target: &Path, files: &[Published]) -> Option<Vec<u8>> {
    let target = target.as_os_str().as_encoded_bytes();
    let mut out = PUBLISHED_MAGIC.to_vec();
    out.extend_from_slice(&u32::try_from(target.len()).ok()?.to_le_bytes());
    out.extend_from_slice(target);
    out.extend_from_slice(&u32::try_from(files.len()).ok()?.to_le_bytes());
    for file in files {
        let path = file.relative.to_str()?;
        let length = u16::try_from(path.len())
            .ok()
            .filter(|&n| usize::from(n) <= MAX_RELATIVE)?;
        out.extend_from_slice(&file.file.map_or(u32::MAX, FileIndex::get).to_le_bytes());
        out.extend_from_slice(&file.size.to_le_bytes());
        out.extend_from_slice(&length.to_le_bytes());
        out.extend_from_slice(path.as_bytes());
    }
    Some(out)
}

/// The files of a record that names `target`. `None` for a record of another directory, one
/// that is cut short or has bytes left over, and one with a path that is not plain components.
fn decode_published(record: &[u8], target: &Path) -> Option<Vec<Published>> {
    fn take<'a>(rest: &mut &'a [u8], count: usize) -> Option<&'a [u8]> {
        let (head, tail) = rest.split_at_checked(count)?;
        *rest = tail;
        Some(head)
    }
    fn number<const N: usize>(rest: &mut &[u8]) -> Option<[u8; N]> {
        take(rest, N)?.try_into().ok()
    }
    let mut rest = record.strip_prefix(PUBLISHED_MAGIC)?;
    let length = u32::from_le_bytes(number(&mut rest)?) as usize;
    if take(&mut rest, length)? != target.as_os_str().as_encoded_bytes() {
        return None;
    }
    let count = u32::from_le_bytes(number(&mut rest)?);
    let mut files = Vec::new();
    for _ in 0..count {
        let file = u32::from_le_bytes(number(&mut rest)?);
        let size = u64::from_le_bytes(number(&mut rest)?);
        let length = usize::from(u16::from_le_bytes(number(&mut rest)?));
        let path = std::str::from_utf8(take(&mut rest, length)?).ok()?;
        let relative = PathBuf::from(path);
        let plain = !path.is_empty()
            && relative
                .components()
                .all(|part| matches!(part, std::path::Component::Normal(_)));
        if !plain {
            return None;
        }
        files.push(Published {
            file: (file != u32::MAX).then_some(FileIndex::new(file)),
            relative,
            size,
        });
    }
    rest.is_empty().then_some(files)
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
    fn placed_files_are_recorded_until_the_job_marks_another_publish() {
        let base = scratch("placed");
        let dir = WorkDir::open(&base, JobId::from_nzb_bytes(b"nzb"), b"nzb").unwrap();
        assert!(dir.placed().is_empty());
        dir.mark_publishing(&base.join("out")).unwrap();
        for relative in ["a", "x/y/b", "line\nbreak"] {
            dir.record_placed(Path::new(relative)).unwrap();
        }
        let want: HashSet<Vec<u8>> = [&b"a"[..], b"x/y/b", b"line\nbreak"]
            .iter()
            .map(|path| path.to_vec())
            .collect();
        assert_eq!(dir.placed(), want);

        let mut record = fs::read(dir.root.join(PLACED)).unwrap();
        record.extend_from_slice(&9u32.to_le_bytes());
        record.extend_from_slice(b"cut");
        fs::write(dir.root.join(PLACED), &record).unwrap();
        assert_eq!(dir.placed(), want, "an entry a crash cut short is left out");

        dir.mark_publishing(&base.join("elsewhere")).unwrap();
        assert!(dir.placed().is_empty());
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

    fn published(files: &[(Option<u32>, &str, u64)]) -> Vec<Published> {
        files
            .iter()
            .map(|&(file, relative, size)| Published {
                file: file.map(FileIndex::new),
                relative: PathBuf::from(relative),
                size,
            })
            .collect()
    }

    /// A job whose run placed `files` in `target`, recorded them, and died while its directory
    /// was deleted, which a directory it cannot delete stands in for here.
    fn died_while_removing(base: &Path, target: &Path, files: &[Published]) -> JobId {
        let id = JobId::from_nzb_bytes(b"nzb");
        let dir = WorkDir::open(base, id, b"nzb").unwrap();
        for file in files {
            let path = target.join(&file.relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, vec![7; file.size as usize]).unwrap();
        }
        assert!(dir.mark_published(target, files).unwrap());
        fs::rename(&dir.root, condemned(&dir.root)).unwrap();
        fs::remove_dir_all(condemned(&dir.root).join("files")).unwrap();
        id
    }

    #[test]
    fn a_job_that_died_while_its_directory_went_is_finished_with_the_files_it_recorded() {
        let base = scratch("finished");
        let target = base.join("out/release");
        let files = published(&[(Some(0), "a.bin", 10), (None, "dir/unpacked", 3)]);
        let id = died_while_removing(&base.join("work"), &target, &files);
        assert_eq!(
            WorkDir::finished(&base.join("work"), id, &target),
            Some(files)
        );
        WorkDir::clear_finished(&base.join("work"), id).unwrap();
        assert_eq!(fs::read_dir(base.join("work")).unwrap().count(), 0);
        assert_eq!(WorkDir::finished(&base.join("work"), id, &target), None);
        WorkDir::clear_finished(&base.join("work"), id).unwrap();
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_finished_job_is_not_recognised_when_its_output_is_not_what_it_recorded() {
        type Change = fn(&Path, &Path);
        let changes: [(&str, Change); 5] = [
            ("a file is gone", |_, target| {
                fs::remove_file(target.join("a.bin")).unwrap();
            }),
            ("a file has another size", |_, target| {
                fs::write(target.join("dir/unpacked"), b"four").unwrap();
            }),
            ("a directory is where a file was", |_, target| {
                fs::remove_file(target.join("a.bin")).unwrap();
                fs::create_dir(target.join("a.bin")).unwrap();
            }),
            ("the job's directory is alive", |work, _| {
                let id = JobId::from_nzb_bytes(b"nzb");
                fs::create_dir(work.join(id.to_string())).unwrap();
            }),
            ("the record is cut short", |work, _| {
                let id = JobId::from_nzb_bytes(b"nzb");
                let record = condemned(&work.join(id.to_string())).join(PUBLISHED);
                let bytes = fs::read(&record).unwrap();
                fs::write(&record, &bytes[..bytes.len() - 1]).unwrap();
            }),
        ];
        for (what, change) in changes {
            let base = scratch("not-finished");
            let (work, target) = (base.join("work"), base.join("out/release"));
            let files = published(&[(Some(0), "a.bin", 10), (None, "dir/unpacked", 3)]);
            let id = died_while_removing(&work, &target, &files);
            change(&work, &target);
            assert_eq!(WorkDir::finished(&work, id, &target), None, "{what}");
            fs::remove_dir_all(&base).unwrap();
        }
    }

    #[test]
    fn a_record_names_one_output_directory_and_one_job() {
        let base = scratch("other-target");
        let (work, target) = (base.join("work"), base.join("out/release"));
        let files = published(&[(Some(0), "a.bin", 10)]);
        let id = died_while_removing(&work, &target, &files);
        for elsewhere in [
            base.join("out/other"),
            base.join("out"),
            target.join("a.bin"),
        ] {
            assert_eq!(
                WorkDir::finished(&work, id, &elsewhere),
                None,
                "{elsewhere:?}"
            );
        }
        assert_eq!(
            WorkDir::finished(&work, JobId::from_nzb_bytes(b"another"), &target),
            None
        );
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_record_with_a_path_that_leaves_the_output_directory_is_refused() {
        let target = Path::new("/out/release");
        for hostile in ["../escape", "/etc/passwd", "a/../../b", "", "."] {
            let mut record = encode_published(target, &published(&[(None, "ok", 1)])).unwrap();
            let end = record.len() - 2;
            record.truncate(end - 2);
            record.extend_from_slice(&(hostile.len() as u16).to_le_bytes());
            record.extend_from_slice(hostile.as_bytes());
            assert_eq!(decode_published(&record, target), None, "{hostile:?}");
        }
        let fine = encode_published(target, &published(&[(None, "ok", 1)])).unwrap();
        assert!(decode_published(&fine, target).is_some());
        let mut longer = fine.clone();
        longer.push(0);
        assert_eq!(decode_published(&longer, target), None);
        for cut in 0..fine.len() {
            assert_eq!(decode_published(&fine[..cut], target), None, "{cut}");
        }
    }

    #[test]
    fn removal_takes_the_record_last_and_a_sweep_leaves_only_the_record() {
        let base = scratch("record-last");
        let target = base.join("out");
        let files = published(&[(Some(0), "a.bin", 4)]);
        let id = died_while_removing(&base.join("work"), &target, &files);
        let leftover = condemned(&base.join("work").join(id.to_string()));
        fs::create_dir_all(leftover.join("partial")).unwrap();
        fs::write(leftover.join("journal"), b"records").unwrap();
        WorkDir::sweep(&base.join("work"));
        let left: Vec<_> = fs::read_dir(&leftover)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(left, [PUBLISHED]);
        assert_eq!(
            WorkDir::finished(&base.join("work"), id, &target),
            Some(files)
        );

        let dir = WorkDir::open(&base.join("job"), id, b"nzb").unwrap();
        fs::write(dir.files.join("big"), b"data").unwrap();
        assert!(dir.mark_published(&target, &[]).unwrap());
        dir.remove().unwrap();
        let left: Vec<_> = fs::read_dir(condemned(&dir.root))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(
            left,
            [PUBLISHED],
            "removing a job that published keeps the record until the caller clears it"
        );
        assert!(!dir.root.exists());
        WorkDir::clear_finished(&base.join("job"), id).unwrap();
        assert_eq!(fs::read_dir(base.join("job")).unwrap().count(), 0);
        fs::remove_dir_all(&base).unwrap();
    }

    /// A sweep that another job's submit starts and a clear that the caller asks for can run on
    /// the same condemned directory at once. The sweep keeps the record, so a clear that gives
    /// up when the sweep has taken a file first would answer success and leave it.
    #[test]
    fn a_clear_that_races_a_sweep_still_removes_the_record() {
        let base = scratch("clear-races-sweep");
        let target = base.join("out");
        let files = published(&[(Some(0), "a.bin", 4)]);
        let work = base.join("work");
        for round in 0..50 {
            let died = died_while_removing(&work, &target, &files);
            let leftover = condemned(&work.join(died.to_string()));
            fs::create_dir_all(leftover.join("partial")).unwrap();
            for file in 0..1_500 {
                fs::write(leftover.join(format!("partial/file-{file}")), b"x").unwrap();
            }
            let start = std::sync::Barrier::new(2);
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    start.wait();
                    WorkDir::sweep(&work);
                });
                scope.spawn(|| {
                    start.wait();
                    WorkDir::clear_finished(&work, died).unwrap();
                });
            });
            assert!(!leftover.exists(), "round {round}");
        }
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_path_that_is_not_text_is_not_recorded_and_nothing_is_written() {
        let base = scratch("not-text");
        let dir = WorkDir::open(&base, JobId::from_nzb_bytes(b"nzb"), b"nzb").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            let odd = Published {
                file: None,
                relative: PathBuf::from(std::ffi::OsStr::from_bytes(b"\xff.bin")),
                size: 1,
            };
            assert!(!dir.mark_published(&base.join("out"), &[odd]).unwrap());
            assert!(!dir.root.join(PUBLISHED).exists());
        }
        fs::remove_dir_all(&base).unwrap();
    }

    /// Where the rename is refused, as in a work directory nobody may write in or on a filesystem that
    /// joins disks, the job's directory keeps the name a run looks for until it is gone.
    #[test]
    fn a_job_that_keeps_its_name_while_it_is_deleted_keeps_its_lock_too() {
        use std::os::unix::fs::PermissionsExt;
        let base = scratch("discard-locked");
        let id = JobId::from_nzb_bytes(b"nzb");
        let dir = WorkDir::open(&base, id, b"nzb").unwrap();
        fs::write(&dir.journal, b"records").unwrap();
        let folders: Vec<_> = (0..16)
            .map(|n| dir.root.join(format!("more-{n}")))
            .collect();
        for folder in &folders {
            fs::create_dir(folder).unwrap();
            for n in 0..1_000 {
                fs::write(folder.join(format!("file-{n}")), b"").unwrap();
            }
        }
        let mode = |bits| fs::set_permissions(&base, fs::Permissions::from_mode(bits)).unwrap();
        mode(0o555);
        let deleting = std::thread::spawn({
            let base = base.clone();
            move || WorkDir::discard(&base, id).map_err(|error| error.to_string())
        });
        while folders.iter().all(|folder| folder.exists()) {}
        let found = hold_journal(&dir.root);
        let left = folders.iter().filter(|folder| folder.exists()).count();
        let _ = deleting.join().unwrap();
        mode(0o755);
        fs::remove_dir_all(&base).unwrap();
        assert!(
            left == 0 || matches!(found, Err(DiscardError::InUse { .. })),
            "a run could take the job with {left} of its folders left to delete"
        );
    }
}
