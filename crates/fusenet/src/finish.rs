//! Putting a finished job's files where the user asked for them.

use std::ffi::OsStr;
use std::fs;
use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

use rustix::fs::{AtFlags, FileType, Mode, OFlags};

use crate::fsutil::{FOLDER, PASSAGE, is_empty, link_or_copy_unless, make_dir_at, same_bytes};
use crate::messages::WriteFailure;
use crate::postprocess::ResultFile;
use crate::workdir::{Published, WorkDir};

/// Why files did not reach the output directory.
#[derive(Debug)]
pub(crate) enum PublishError {
    Failed(WriteFailure),
    /// The caller cancelled. What had been placed is gone from the output directory again.
    Cancelled,
    /// No one waits for the engine to stop any more. What had been placed stays, as a run that is
    /// killed there leaves it, and the next run goes on from it.
    GivenUp,
}

/// Puts each result at its relative path under `target`, which is created if needed, and
/// removes the job's work directory. Returns where each file ended up and its size, in the
/// order given.
///
/// A result is linked or copied, not moved, so the work directory keeps every file its journal
/// accounts for until the directory itself goes. A run that stops part way, killed or failed,
/// leaves a job the next run resumes without fetching any of it again.
///
/// An existing `target` is accepted only if it is empty, and no file replaces another: the
/// engine never overwrites. A relative path that is not plain components is refused before
/// anything moves, so no result can leave `target`.
///
/// Once `target` is known to be this job's, made here or found empty, and before the first file
/// is placed, the work directory is marked as publishing into `target`, and each file placed is
/// recorded. A refused `target` is never marked. A run that dies half way leaves the marker, and
/// the next run of the same job finds `target` part full and carries on. An existing
/// result must contain the same bytes. A changed cleanup rule can give the original
/// name to another file of the same size, even when the name was recorded.
///
/// With `whole`, the results are the post as it was posted, and once they are all in place the
/// work directory records them before it goes, and the record stays: the next run of the job
/// recognises it as finished until the caller acknowledges it. Without, a rerun finds the
/// output occupied, so a damaged download is never reported as a success after the fact.
///
/// `cancelled` is asked before each file and, while a file is copied between filesystems or
/// read to compare, between chunks. When it says yes the job's files are deleted and `target` is
/// removed if this call made it, so a cancelled job leaves no half-filled output. The job's
/// files are the ones this call placed and the ones taken as placed by an earlier run. The work
/// directory is left for the caller, who is about to delete it.
///
/// `given_up` is asked where `cancelled` is, but not before a file that takes only a link. When it
/// says yes the publish ends as if the process had died there, but for the half copy, which goes:
/// the marker and the files that were placed stay for the next run.
///
/// `target` is opened once it is known to be a real directory, never through a link, and every
/// directory below it and every file is made and placed through descriptors from there: a
/// directory swapped for a link after it was checked, `target` included, passes nothing to where
/// the link points.
pub(crate) fn publish_results(
    work: &WorkDir,
    target: &Path,
    results: &[ResultFile],
    whole: bool,
    cancelled: &dyn Fn() -> bool,
    given_up: &dyn Fn() -> bool,
) -> Result<Vec<(PathBuf, u64)>, PublishError> {
    let cut = || cancelled() || given_up();
    let fail = |path: &Path| {
        let path = path.to_owned();
        move |source| PublishError::Failed(WriteFailure { path, source })
    };
    for result in results {
        let plain = !result.relative.as_os_str().is_empty()
            && result
                .relative
                .components()
                .all(|part| matches!(part, Component::Normal(_)));
        if !plain {
            return Err(fail(&result.relative)(io::Error::new(
                io::ErrorKind::InvalidInput,
                "a result's path is not inside the output directory",
            )));
        }
    }
    let (Some(parent), Some(name)) = (target.parent(), target.file_name()) else {
        return Err(fail(target)(io::ErrorKind::InvalidInput.into()));
    };
    fs::create_dir_all(parent).map_err(fail(parent))?;
    let parent = rustix::fs::open(parent, PASSAGE, Mode::empty())
        .map_err(|error| fail(parent)(error.into()))?;
    let continuing = WorkDir::was_publishing(&work.root, target);
    let (folder, made) = make_dir_at(parent.as_fd(), name).map_err(fail(target))?;
    let taken_back = Made {
        parent: parent.as_fd(),
        name,
        folder: folder.as_fd(),
        made,
    };
    if !made && !continuing && !is_empty(folder.as_fd()).map_err(fail(target))? {
        return Err(fail(target)(io::ErrorKind::AlreadyExists.into()));
    }
    if !continuing && let Err(error) = work.mark_publishing(target) {
        taken_back.take_back(&[]);
        return Err(fail(&work.root)(error));
    }
    let recorded = work.placed();
    if continuing && !recorded.is_empty() {
        // A new sorting or cleanup rule must not silently leave the first run's files behind.
        let planned: std::collections::HashSet<_> = results
            .iter()
            .map(|result| result.relative.as_os_str().as_encoded_bytes())
            .collect();
        if recorded
            .iter()
            .any(|path| !planned.contains(path.as_slice()))
            && !is_empty(folder.as_fd()).map_err(fail(target))?
        {
            return Err(fail(target)(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the output names changed during publication. Restore the previous output rules and retry",
            )));
        }
    }
    let mut placed: Vec<(PathBuf, u64)> = Vec::with_capacity(results.len());
    let mut ours: Vec<&Path> = Vec::with_capacity(results.len());
    for result in results {
        let to = target.join(&result.relative);
        let moved = if cancelled() {
            Err(io::ErrorKind::Interrupted.into())
        } else {
            let (dir, name) = make_dirs(folder.as_fd(), target, &result.relative)
                .map_err(|(dir, error)| fail(&dir)(error))?;
            let found = if continuing {
                already_placed(&result.path, dir.as_fd(), name, &cut)
            } else {
                Ok(false)
            };
            found.and_then(|found| {
                if !found {
                    link_or_copy_unless(&result.path, dir.as_fd(), name, &cut)?;
                    if let Err(error) = work.record_placed(&result.relative) {
                        tracing::warn!(dir = %work.root.display(), %error, "could not record a published file");
                    }
                    crash_point!("mid_publish");
                    crate::hold::at(&work.root, crate::hold::Point::Publishing, cancelled);
                }
                ours.push(&result.relative);
                size_of(dir.as_fd(), name)
            })
        };
        match moved {
            Ok(size) => placed.push((to, size)),
            Err(error) if error.kind() == io::ErrorKind::Interrupted && cancelled() => {
                taken_back.take_back(&ours);
                return Err(PublishError::Cancelled);
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted && given_up() => {
                return Err(PublishError::GivenUp);
            }
            Err(error) => return Err(fail(&to)(error)),
        }
    }
    if whole {
        let record: Vec<Published> = results
            .iter()
            .zip(&placed)
            .map(|(result, (_, size))| Published {
                file: result.file,
                relative: result.relative.clone(),
                size: *size,
            })
            .collect();
        if let Err(error) = work.mark_published(target, &record) {
            tracing::warn!(dir = %work.root.display(), %error, "could not record the finished job");
        }
    }
    if let Err(error) = work.remove() {
        tracing::warn!(dir = %work.root.display(), %error, "could not remove the work directory");
    }
    Ok(placed)
}

/// What the copies of the results that are not whole in `target` still take there. A copy that did not
/// come to its end is gone.
pub(crate) fn bytes_to_place(target: &Path, results: &[ResultFile]) -> u64 {
    let left = results.iter().filter_map(|result| {
        let size = fs::metadata(&result.path).ok()?.len();
        let placed = fs::symlink_metadata(target.join(&result.relative));
        let is_whole = placed.is_ok_and(|placed| placed.is_file() && placed.len() == size);
        (!is_whole).then_some(size)
    });
    left.fold(0, u64::saturating_add)
}

/// The size of the file `name` in `dir`, which is not a link.
fn size_of(dir: BorrowedFd<'_>, name: &OsStr) -> io::Result<u64> {
    let found = rustix::fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW)?;
    u64::try_from(found.st_size).map_err(io::Error::other)
}

/// Whether an earlier run of the job put the result `from` in place as `name` in `dir`: a file of
/// the same size with identical contents.
fn already_placed(
    from: &Path,
    dir: BorrowedFd<'_>,
    name: &OsStr,
    cancelled: &dyn Fn() -> bool,
) -> io::Result<bool> {
    let placed = rustix::fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW);
    match (fs::metadata(from), placed) {
        (Ok(source), Ok(placed))
            if FileType::from_raw_mode(placed.st_mode) == FileType::RegularFile
                && u64::try_from(placed.st_size).ok() == Some(source.len()) =>
        {
            let to = rustix::fs::openat(
                dir,
                name,
                OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )?;
            let to = fs::File::from(to);
            let placed = to.metadata()?;
            if placed.is_file() && source.dev() == placed.dev() && source.ino() == placed.ino() {
                return Ok(true);
            }
            same_bytes(fs::File::open(from)?, to, cancelled)
        }
        _ => Ok(false),
    }
}

/// The job's folder as a cancelled publish takes it back: `folder`, open, is `name` in `parent`,
/// and `made` says whether the publish made it.
struct Made<'a> {
    parent: BorrowedFd<'a>,
    name: &'a OsStr,
    folder: BorrowedFd<'a>,
    made: bool,
}

impl Made<'_> {
    /// Deletes what a cancelled publish put in the folder: the files at `placed`, relative to it,
    /// the directories they needed, and the folder itself if the publish made it. A directory goes
    /// only once it is empty, so what another job put there meanwhile stays.
    fn take_back(&self, placed: &[&Path]) {
        for relative in placed {
            if let Ok((dir, name)) = reach(self.folder, relative) {
                let _ = rustix::fs::unlinkat(&dir, name, AtFlags::empty());
            }
        }
        for relative in placed {
            for directory in relative.ancestors().skip(1) {
                if directory.as_os_str().is_empty() {
                    break;
                }
                let removed = reach(self.folder, directory).and_then(|(dir, name)| {
                    Ok(rustix::fs::unlinkat(&dir, name, AtFlags::REMOVEDIR)?)
                });
                if removed.is_err() {
                    break;
                }
            }
        }
        if self.made {
            let _ = rustix::fs::unlinkat(self.parent, self.name, AtFlags::REMOVEDIR);
        }
    }
}

/// The directory that holds `relative` under `folder`, opened one name at a time, none through
/// a link, and the last name of `relative`.
fn reach<'a>(folder: BorrowedFd<'_>, relative: &'a Path) -> io::Result<(OwnedFd, &'a OsStr)> {
    let name = relative
        .file_name()
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    let mut dir = rustix::io::dup(folder)?;
    for part in relative.parent().into_iter().flat_map(Path::iter) {
        dir = rustix::fs::openat(&dir, part, FOLDER, Mode::empty())?;
    }
    Ok((dir, name))
}

/// Makes the directories under the open `folder`, which is `target`, that the result at
/// `relative` goes in, one at a time, each in the one before it and none of them a link that
/// would place the result somewhere else. Gives the last, open, and the result's name. On
/// failure, names the directory.
fn make_dirs<'a>(
    folder: BorrowedFd<'_>,
    target: &Path,
    relative: &'a Path,
) -> Result<(OwnedFd, &'a OsStr), (PathBuf, io::Error)> {
    let name = relative
        .file_name()
        .ok_or_else(|| (target.join(relative), io::ErrorKind::InvalidInput.into()))?;
    let mut dir = rustix::io::dup(folder).map_err(|error| (target.to_owned(), error.into()))?;
    let mut shown = target.to_owned();
    for part in relative.parent().into_iter().flat_map(Path::iter) {
        shown.push(part);
        dir = match make_dir_at(dir.as_fd(), part) {
            Ok((next, _)) => next,
            Err(error) => return Err((shown, error)),
        };
    }
    Ok((dir, name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::JobId;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("fusenet-finish-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Publishes files under their own names.
    fn publish(
        work: &WorkDir,
        target: &Path,
        sources: &[PathBuf],
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Vec<PathBuf>, PublishError> {
        let results: Vec<ResultFile> = sources
            .iter()
            .map(|source| ResultFile {
                file: None,
                path: source.clone(),
                relative: PathBuf::from(source.file_name().unwrap()),
            })
            .collect();
        publish_results(work, target, &results, true, cancelled, &|| false)
            .map(|placed| placed.into_iter().map(|(path, _)| path).collect())
    }

    fn job(base: &Path, files: &[(&str, &[u8])]) -> (WorkDir, Vec<PathBuf>) {
        let work = WorkDir::open(&base.join("work"), JobId::from_nzb_bytes(b"x"), b"x").unwrap();
        let sources = files
            .iter()
            .map(|(name, data)| {
                let path = work.files.join(name);
                fs::write(&path, data).unwrap();
                path
            })
            .collect();
        (work, sources)
    }

    #[test]
    fn resuming_a_sorted_job_checks_the_source_even_when_names_and_sizes_match() {
        let base = scratch("sort-renumber");
        let (work, sources, target) =
            after_a_crash(&base, &[("sample.mkv", b"clip"), ("movie.mkv", b"film")]);
        let first = target.join("01.mkv");
        fs::hard_link(&sources[0], &first).unwrap();
        work.record_placed(Path::new("01.mkv")).unwrap();
        let sorted = |i: usize, name: &str| ResultFile {
            file: None,
            path: sources[i].clone(),
            relative: name.into(),
        };
        // Ignoring samples on restart leaves only the movie, now numbered 01.
        let changed = [sorted(1, "01.mkv")];
        let resume = |files: &[ResultFile]| {
            publish_results(&work, &target, files, true, &|| false, &|| false)
        };
        assert!(resume(&changed).is_err());
        assert_eq!(fs::read(&first).unwrap(), b"clip");
        assert_eq!(fs::read(&sources[1]).unwrap(), b"film");
        resume(&[sorted(0, "01.mkv"), sorted(1, "02.mkv")]).unwrap();
        assert_eq!(fs::read(target.join("02.mkv")).unwrap(), b"film");
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn a_changed_sort_rule_cannot_mix_two_layouts_after_a_crash() {
        let base = scratch("sort-restart");
        let (work, sources) = job(&base, &[("a", b"1"), ("b", b"2")]);
        let target = base.join("out/release");
        fs::create_dir_all(&target).unwrap();
        work.mark_publishing(&target).unwrap();
        fs::hard_link(&sources[0], target.join("a")).unwrap();
        work.record_placed(Path::new("a")).unwrap();
        let renamed = [ResultFile {
            file: None,
            path: sources[0].clone(),
            relative: "other/a".into(),
        }];
        assert!(publish_results(&work, &target, &renamed, true, &|| false, &|| false).is_err());
        assert!(!target.join("other").exists());
        assert_eq!(
            publish(&work, &target, &sources, &|| false).unwrap().len(),
            2
        );
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn files_move_into_a_new_directory_and_the_work_dir_goes() {
        let base = scratch("move");
        let (work, sources) = job(&base, &[("a", b"1"), ("b", b"2")]);
        let target = base.join("out/release");
        let placed = publish(&work, &target, &sources, &|| false).unwrap();
        assert_eq!(placed, [target.join("a"), target.join("b")]);
        assert_eq!(fs::read(target.join("b")).unwrap(), b"2");
        assert!(!work.root.exists());
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_target_that_links_to_an_empty_directory_is_refused_and_nothing_lands_there() {
        let base = scratch("linked");
        let (work, sources) = job(&base, &[("a", b"1")]);
        let elsewhere = base.join("elsewhere");
        fs::create_dir_all(&elsewhere).unwrap();
        fs::create_dir_all(base.join("out")).unwrap();
        let target = base.join("out/release");
        std::os::unix::fs::symlink(&elsewhere, &target).unwrap();
        let Err(PublishError::Failed(failure)) = publish(&work, &target, &sources, &|| false)
        else {
            panic!("the link was followed");
        };
        assert_eq!(failure.path, target);
        assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0);
        assert!(sources[0].exists());
        fs::remove_dir_all(&base).unwrap();
    }

    /// A subdirectory of the results is swapped for a link once the first file is placed.
    #[test]
    fn a_subdirectory_that_turns_into_a_link_is_refused_and_nothing_lands_there() {
        let base = scratch("linked-sub");
        let (work, sources) = job(&base, &[("a", b"1"), ("b", b"2")]);
        let elsewhere = base.join("elsewhere");
        fs::create_dir_all(&elsewhere).unwrap();
        let target = base.join("out/release");
        let results = [
            ResultFile {
                file: None,
                path: sources[0].clone(),
                relative: PathBuf::from("a"),
            },
            ResultFile {
                file: None,
                path: sources[1].clone(),
                relative: PathBuf::from("sub/deeper/b"),
            },
        ];
        let plant = || {
            if target.join("a").exists() && !target.join("sub").exists() {
                std::os::unix::fs::symlink(&elsewhere, target.join("sub")).unwrap();
            }
            false
        };
        let Err(PublishError::Failed(failure)) =
            publish_results(&work, &target, &results, true, &plant, &|| false)
        else {
            panic!("the link was followed");
        };
        assert_eq!(failure.path, target.join("sub"));
        assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0);
        fs::remove_dir_all(&base).unwrap();
    }

    /// The job's folder itself is moved away once the first file is placed, and a link to
    /// another folder put at its name. What follows goes on into the job's folder, wherever it
    /// went, and nothing lands where the link points.
    #[test]
    fn a_job_folder_swapped_for_a_link_mid_publish_passes_nothing_through_the_link() {
        let base = scratch("linked-target");
        let (work, sources) = job(&base, &[("a", b"1"), ("b", b"2"), ("c", b"3")]);
        let elsewhere = base.join("elsewhere");
        fs::create_dir_all(&elsewhere).unwrap();
        let target = base.join("out/release");
        let moved = base.join("out/moved");
        let results = [
            ResultFile {
                file: None,
                path: sources[0].clone(),
                relative: PathBuf::from("a"),
            },
            ResultFile {
                file: None,
                path: sources[1].clone(),
                relative: PathBuf::from("b"),
            },
            ResultFile {
                file: None,
                path: sources[2].clone(),
                relative: PathBuf::from("sub/c"),
            },
        ];
        let swap = || {
            if !moved.exists() && target.join("a").exists() {
                fs::rename(&target, &moved).unwrap();
                std::os::unix::fs::symlink(&elsewhere, &target).unwrap();
            }
            false
        };
        let outcome = publish_results(&work, &target, &results, true, &swap, &|| false);
        assert_eq!(
            fs::read_dir(&elsewhere).unwrap().count(),
            0,
            "the link was followed: {outcome:?}"
        );
        assert_eq!(fs::read(moved.join("b")).unwrap(), b"2", "{outcome:?}");
        assert_eq!(fs::read(moved.join("sub/c")).unwrap(), b"3", "{outcome:?}");
        fs::remove_dir_all(&base).unwrap();
    }

    /// A folder fusenet may write in and search but not list, such as a drop box, still takes
    /// the job's folder: it is only passed through.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_parent_that_may_be_searched_but_not_listed_takes_the_job() {
        use std::os::unix::fs::PermissionsExt;
        let base = scratch("search-only");
        let (work, sources) = job(&base, &[("a", b"1")]);
        let drop_box = base.join("out");
        fs::create_dir_all(&drop_box).unwrap();
        fs::set_permissions(&drop_box, fs::Permissions::from_mode(0o311)).unwrap();
        let listed = fs::read_dir(&drop_box).is_ok();
        let target = drop_box.join("release");
        let outcome = publish(&work, &target, &sources, &|| false);
        fs::set_permissions(&drop_box, fs::Permissions::from_mode(0o755)).unwrap();
        if listed {
            eprintln!("skipped: this user lists folders whatever their mode");
        } else {
            assert_eq!(outcome.unwrap(), [target.join("a")]);
            assert_eq!(fs::read(target.join("a")).unwrap(), b"1");
        }
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn an_empty_existing_target_is_filled() {
        let base = scratch("empty");
        let (work, sources) = job(&base, &[("a", b"1")]);
        let target = base.join("out");
        fs::create_dir_all(&target).unwrap();
        publish(&work, &target, &sources, &|| false).unwrap();
        assert_eq!(fs::read(target.join("a")).unwrap(), b"1");
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_target_with_something_in_it_is_refused_and_nothing_moves() {
        let base = scratch("full");
        let (work, sources) = job(&base, &[("a", b"1")]);
        let target = base.join("out");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("keep"), b"mine").unwrap();
        let Err(PublishError::Failed(failure)) = publish(&work, &target, &sources, &|| false)
        else {
            panic!("the target was not refused");
        };
        assert_eq!(failure.path, target);
        assert_eq!(failure.source.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(target.join("keep")).unwrap(), b"mine");
        assert!(sources[0].exists() && work.root.exists());
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_refused_target_is_not_marked_so_every_later_try_refuses_it_too() {
        let base = scratch("refused-twice");
        let (work, sources) = job(&base, &[("a", b"1"), ("b", b"2")]);
        let target = base.join("out");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("a"), b"U").unwrap();
        let asked = std::cell::Cell::new(0);
        let cancel_at_the_second = || {
            asked.set(asked.get() + 1);
            asked.get() >= 2
        };
        let tries: [&dyn Fn() -> bool; 3] = [&|| false, &|| false, &cancel_at_the_second];
        for (attempt, cancelled) in tries.into_iter().enumerate() {
            let Err(PublishError::Failed(failure)) = publish(&work, &target, &sources, cancelled)
            else {
                panic!("try {attempt} took a directory with the user's file in it");
            };
            assert_eq!(failure.path, target, "try {attempt}");
            assert_eq!(failure.source.kind(), io::ErrorKind::AlreadyExists);
            assert!(
                !WorkDir::was_publishing(&work.root, &target),
                "try {attempt} marked a directory it refused"
            );
        }
        assert_eq!(fs::read(target.join("a")).unwrap(), b"U");
        assert_eq!(fs::read_dir(&target).unwrap().count(), 1);
        assert!(sources.iter().all(|source| source.exists()));
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_cancel_before_the_first_file_moves_nothing_and_removes_the_directory_it_made() {
        let base = scratch("cancel-first");
        let (work, sources) = job(&base, &[("a", b"1"), ("b", b"2")]);
        let target = base.join("out/release");
        let outcome = publish(&work, &target, &sources, &|| true);
        assert!(matches!(outcome, Err(PublishError::Cancelled)));
        assert!(!target.exists());
        assert!(base.join("out").is_dir(), "the parent was there to keep");
        assert!(sources.iter().all(|source| source.exists()));
        assert!(work.root.exists());
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_cancel_in_the_middle_takes_back_the_files_already_moved_but_not_a_directory_it_found() {
        let base = scratch("cancel-middle");
        let (work, sources) = job(&base, &[("a", b"1"), ("b", b"2"), ("c", b"3")]);
        let target = base.join("out");
        fs::create_dir_all(&target).unwrap();
        let asked = std::cell::Cell::new(0);
        let stop_at_the_third = || {
            asked.set(asked.get() + 1);
            asked.get() >= 3
        };
        let outcome = publish(&work, &target, &sources, &stop_at_the_third);
        assert!(matches!(outcome, Err(PublishError::Cancelled)));
        assert!(target.is_dir(), "an empty directory that was there stays");
        assert_eq!(fs::read_dir(&target).unwrap().count(), 0);
        assert!(work.root.exists());
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_cancel_keeps_what_someone_else_put_in_the_directory_it_made() {
        let base = scratch("cancel-shared");
        let (work, sources) = job(&base, &[("a", b"1"), ("b", b"2")]);
        let results: Vec<ResultFile> = ["x/a", "b"]
            .iter()
            .zip(&sources)
            .map(|(relative, path)| ResultFile {
                file: None,
                path: path.clone(),
                relative: PathBuf::from(relative),
            })
            .collect();
        let target = base.join("fresh");
        let asked = std::cell::Cell::new(0);
        let another_job_arrives = || {
            asked.set(asked.get() + 1);
            if asked.get() == 2 {
                fs::write(target.join("other-job.mkv"), b"theirs").unwrap();
            }
            asked.get() >= 2
        };
        let outcome = publish_results(
            &work,
            &target,
            &results,
            true,
            &another_job_arrives,
            &|| false,
        );
        assert!(matches!(outcome, Err(PublishError::Cancelled)));
        assert_eq!(fs::read(target.join("other-job.mkv")).unwrap(), b"theirs");
        let left: Vec<_> = fs::read_dir(&target)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(
            left,
            ["other-job.mkv"],
            "the job's file and directory are gone"
        );
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn nested_results_make_their_directories_and_move_in_the_order_given() {
        let base = scratch("nested");
        let (work, sources) = job(&base, &[("a", b"1"), ("b", b"2"), ("c", b"3")]);
        let results: Vec<ResultFile> = ["x/y/a", "b", "x/c"]
            .iter()
            .zip(&sources)
            .map(|(relative, path)| ResultFile {
                file: None,
                path: path.clone(),
                relative: PathBuf::from(relative),
            })
            .collect();
        let target = base.join("out/release");
        let placed = publish_results(&work, &target, &results, true, &|| false, &|| false).unwrap();
        assert_eq!(
            placed,
            [
                (target.join("x/y/a"), 1),
                (target.join("b"), 1),
                (target.join("x/c"), 1)
            ]
        );
        assert_eq!(fs::read(target.join("x/y/a")).unwrap(), b"1");
        assert_eq!(fs::read(target.join("x/c")).unwrap(), b"3");
        assert!(!work.root.exists());
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_result_that_would_leave_the_output_directory_is_refused_before_anything_moves() {
        for hostile in ["../escape", "/etc/escape", "a/../../escape", "", "."] {
            let base = scratch("hostile");
            let (work, sources) = job(&base, &[("a", b"1"), ("b", b"2")]);
            let results = vec![
                ResultFile {
                    file: None,
                    path: sources[0].clone(),
                    relative: PathBuf::from("fine"),
                },
                ResultFile {
                    file: None,
                    path: sources[1].clone(),
                    relative: PathBuf::from(hostile),
                },
            ];
            let target = base.join("out");
            let Err(PublishError::Failed(failure)) =
                publish_results(&work, &target, &results, true, &|| false, &|| false)
            else {
                panic!("{hostile:?} was not refused");
            };
            assert_eq!(
                failure.source.kind(),
                io::ErrorKind::InvalidInput,
                "{hostile:?}"
            );
            assert!(sources[0].exists() && sources[1].exists(), "{hostile:?}");
            assert!(!target.exists(), "{hostile:?}");
            assert!(!base.join("escape").exists());
            fs::remove_dir_all(&base).unwrap();
        }
    }

    #[test]
    fn two_results_for_one_path_do_not_overwrite_each_other() {
        let base = scratch("twice");
        let (work, sources) = job(&base, &[("a", b"first"), ("b", b"second")]);
        let results: Vec<ResultFile> = sources
            .iter()
            .map(|path| ResultFile {
                file: None,
                path: path.clone(),
                relative: PathBuf::from("same"),
            })
            .collect();
        let target = base.join("out");
        let Err(PublishError::Failed(failure)) =
            publish_results(&work, &target, &results, true, &|| false, &|| false)
        else {
            panic!("the second result was not refused");
        };
        assert_eq!(failure.source.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(target.join("same")).unwrap(), b"first");
        assert_eq!(fs::read(&sources[1]).unwrap(), b"second");
        fs::remove_dir_all(&base).unwrap();
    }

    /// What a run that died once it began to publish leaves: the marker, the target, and a work
    /// directory that still has the sources.
    fn after_a_crash(base: &Path, sources: &[(&str, &[u8])]) -> (WorkDir, Vec<PathBuf>, PathBuf) {
        let (work, paths) = job(base, sources);
        let target = base.join("out/release");
        fs::create_dir_all(&target).unwrap();
        work.mark_publishing(&target).unwrap();
        (work, paths, target)
    }

    #[test]
    fn a_fresh_publish_refuses_a_source_replaced_by_a_link() {
        let base = scratch("source-link");
        let (work, sources) = job(&base, &[("a", b"ours")]);
        let target = base.join("out/release");
        let other = base.join("other");
        fs::write(&other, b"other").unwrap();
        fs::remove_file(&sources[0]).unwrap();
        std::os::unix::fs::symlink(&other, &sources[0]).unwrap();
        assert!(publish(&work, &target, &sources, &|| false).is_err());
        assert!(fs::symlink_metadata(target.join("a")).is_err());
        assert_eq!(fs::read(other).unwrap(), b"other");
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_rerun_does_not_vouch_for_a_file_through_a_link_in_the_work_folder() {
        let base = scratch("crashed-source-link");
        let (work, sources, target) = after_a_crash(&base, &[("a", b"ours")]);
        let other = target.join("a");
        fs::write(&other, b"other").unwrap();
        fs::remove_file(&sources[0]).unwrap();
        std::os::unix::fs::symlink(&other, &sources[0]).unwrap();
        assert!(publish(&work, &target, &sources, &|| false).is_err());
        assert_eq!(fs::read(other).unwrap(), b"other");
        assert!(work.root.is_dir());
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_run_that_died_half_way_is_finished_by_the_next_without_overwriting() {
        let base = scratch("crashed");
        let (work, sources, target) =
            after_a_crash(&base, &[("a", b"1"), ("b", b"2"), ("c", b"3"), ("d", b"4")]);
        fs::hard_link(&sources[0], target.join("a")).unwrap();
        work.record_placed(Path::new("a")).unwrap();
        fs::hard_link(&sources[1], target.join("b")).unwrap();
        fs::write(target.join("c"), b"3").unwrap();
        let placed = publish(&work, &target, &sources, &|| false).unwrap();
        assert_eq!(
            placed,
            [
                target.join("a"),
                target.join("b"),
                target.join("c"),
                target.join("d")
            ],
            "a file it recorded, a link and a copy it died before recording, and one it never placed"
        );
        assert_eq!(fs::read(target.join("d")).unwrap(), b"4");
        assert!(!work.root.exists());
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_rerun_refuses_a_file_of_the_right_size_that_the_job_never_placed() {
        let base = scratch("same-size");
        let (work, sources) = job(&base, &[("a", b"1"), ("b", b"2"), ("c", b"3")]);
        let target = base.join("out");
        let asked = std::cell::Cell::new(0);
        let someone_writes_b = || {
            asked.set(asked.get() + 1);
            if asked.get() == 2 {
                fs::write(target.join("b"), b"U").unwrap();
            }
            false
        };
        assert!(publish(&work, &target, &sources, &someone_writes_b).is_err());
        for attempt in 0..2 {
            let Err(PublishError::Failed(failure)) = publish(&work, &target, &sources, &|| false)
            else {
                panic!("rerun {attempt} took the user's file for the job's");
            };
            assert_eq!(failure.path, target.join("b"), "rerun {attempt}");
            assert_eq!(failure.source.kind(), io::ErrorKind::AlreadyExists);
        }
        assert_eq!(fs::read(target.join("b")).unwrap(), b"U");
        assert_eq!(fs::read(target.join("a")).unwrap(), b"1");
        assert!(!target.join("c").exists());
        assert!(work.root.exists(), "nothing is recorded as finished");
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_file_that_differs_from_the_result_only_in_its_last_byte_is_refused() {
        let base = scratch("last-byte");
        let big = vec![7u8; (3 << 20) + 5];
        let (work, sources, target) = after_a_crash(&base, &[("a", &big), ("e", b"")]);
        let mut theirs = big.clone();
        *theirs.last_mut().unwrap() = 8;
        fs::write(target.join("a"), &theirs).unwrap();
        fs::write(target.join("e"), b"").unwrap();
        let Err(PublishError::Failed(failure)) = publish(&work, &target, &sources, &|| false)
        else {
            panic!("a file of other bytes was taken for the job's");
        };
        assert_eq!(failure.path, target.join("a"));
        assert_eq!(failure.source.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(target.join("a")).unwrap(), theirs);
        fs::remove_file(target.join("a")).unwrap();
        let placed = publish(&work, &target, &sources, &|| false).unwrap();
        assert_eq!(
            placed,
            [target.join("a"), target.join("e")],
            "an empty file holds the empty result's bytes"
        );
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_cancel_while_a_rerun_reads_a_file_nothing_vouches_for_stops_it() {
        let base = scratch("cancel-reading");
        let big = vec![7u8; 5 << 20];
        let (work, sources, target) = after_a_crash(&base, &[("a", &big)]);
        fs::write(target.join("a"), &big).unwrap();
        let asked = std::cell::Cell::new(0);
        let stop_once_it_reads = || {
            asked.set(asked.get() + 1);
            asked.get() >= 2
        };
        let outcome = publish(&work, &target, &sources, &stop_once_it_reads);
        assert!(matches!(outcome, Err(PublishError::Cancelled)));
        assert_eq!(
            fs::read(target.join("a")).unwrap().len(),
            big.len(),
            "a file not yet known to be the job's is not the job's to delete"
        );
        assert!(sources[0].exists() && work.root.exists());
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_cancelled_rerun_takes_back_what_the_job_placed_but_not_a_file_someone_put_in_its_way() {
        let base = scratch("in-the-way");
        let (work, sources) = job(&base, &[("a", b"1"), ("b", b"2"), ("c", b"3")]);
        let target = base.join("out");
        let asked = std::cell::Cell::new(0);
        let someone_writes_b = || {
            asked.set(asked.get() + 1);
            if asked.get() == 2 {
                fs::write(target.join("b"), b"U").unwrap();
            }
            false
        };
        let Err(PublishError::Failed(failure)) =
            publish(&work, &target, &sources, &someone_writes_b)
        else {
            panic!("the user's file was replaced");
        };
        assert_eq!(failure.path, target.join("b"));
        assert_eq!(failure.source.kind(), io::ErrorKind::AlreadyExists);
        assert!(WorkDir::was_publishing(&work.root, &target));

        asked.set(0);
        let stop_at_the_second = || {
            asked.set(asked.get() + 1);
            asked.get() >= 2
        };
        let outcome = publish(&work, &target, &sources, &stop_at_the_second);
        assert!(matches!(outcome, Err(PublishError::Cancelled)));
        assert!(
            !target.join("a").exists(),
            "the job's own file is taken back"
        );
        assert_eq!(
            fs::read(target.join("b")).unwrap(),
            b"U",
            "a file the job never placed is not the job's to delete"
        );
        assert!(!target.join("c").exists());
        assert!(sources.iter().all(|source| source.exists()));
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_half_full_target_is_the_jobs_only_if_the_job_marked_it() {
        let base = scratch("unmarked");
        let (work, sources) = job(&base, &[("a", b"1")]);
        let target = base.join("out/release");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("a"), b"1").unwrap();
        let Err(PublishError::Failed(failure)) = publish(&work, &target, &sources, &|| false)
        else {
            panic!("a directory nobody marked was adopted");
        };
        assert_eq!(failure.source.kind(), io::ErrorKind::AlreadyExists);
        assert!(work.root.exists());
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_marked_target_still_refuses_a_file_that_is_not_the_one_the_job_made() {
        let base = scratch("different");
        let (work, sources, target) = after_a_crash(&base, &[("a", b"1")]);
        fs::write(target.join("a"), b"someone else's").unwrap();
        let Err(PublishError::Failed(failure)) = publish(&work, &target, &sources, &|| false)
        else {
            panic!("a file of another size was taken for the job's");
        };
        assert_eq!(failure.source.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(target.join("a")).unwrap(), b"someone else's");
        assert_eq!(fs::read(&sources[0]).unwrap(), b"1");
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_publish_that_stops_part_way_leaves_every_source_in_the_work_directory() {
        let base = scratch("part-way");
        let (work, sources, target) = after_a_crash(&base, &[("a", b"1"), ("b", b"2")]);
        fs::write(target.join("b"), b"someone else's").unwrap();
        let Err(PublishError::Failed(failure)) = publish(&work, &target, &sources, &|| false)
        else {
            panic!("the file in the way was not refused");
        };
        assert_eq!(failure.source.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(target.join("a")).unwrap(), b"1");
        assert_eq!(
            fs::read(&sources[0]).unwrap(),
            b"1",
            "a placed file left the job"
        );
        assert_eq!(fs::read(&sources[1]).unwrap(), b"2");
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_marker_names_one_directory_and_no_other() {
        let base = scratch("marker");
        let (work, _) = job(&base, &[]);
        assert!(!WorkDir::was_publishing(&work.root, &base.join("out")));
        work.mark_publishing(&base.join("out")).unwrap();
        assert!(WorkDir::was_publishing(&work.root, &base.join("out")));
        assert!(!WorkDir::was_publishing(
            &work.root,
            &base.join("elsewhere")
        ));
        assert!(!WorkDir::was_publishing(
            &work.root,
            &base.join("out/inside")
        ));
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn what_is_left_to_copy_is_what_is_not_whole_in_the_output() {
        let base = std::env::temp_dir().join(format!("fusenet-left-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let target = base.join("out");
        fs::create_dir_all(target.join("sub")).unwrap();
        let results: Vec<ResultFile> = [("a", 5usize), ("sub/b", 70), ("c", 900)]
            .into_iter()
            .map(|(relative, size)| {
                let path = base.join(relative.replace('/', "-"));
                fs::write(&path, vec![1; size]).unwrap();
                ResultFile {
                    file: None,
                    path,
                    relative: relative.into(),
                }
            })
            .collect();
        assert_eq!(bytes_to_place(&target, &results), 975);
        fs::copy(&results[1].path, target.join("sub/b")).unwrap();
        fs::write(target.join("c"), b"another").unwrap();
        assert_eq!(bytes_to_place(&target, &results), 905);
        fs::remove_dir_all(&base).unwrap();
    }
}
