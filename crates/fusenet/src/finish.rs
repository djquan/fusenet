//! Putting a finished job's files where the user asked for them.

use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use crate::fsutil::move_file_unless;
use crate::messages::WriteFailure;
use crate::postprocess::ResultFile;
use crate::workdir::WorkDir;

/// Why files did not reach the output directory.
#[derive(Debug)]
pub(crate) enum PublishError {
    Failed(WriteFailure),
    /// The caller cancelled. What had been moved is gone from the output directory again.
    Cancelled,
}

/// Moves `sources` into `target`, which is created if needed, and removes the job's work
/// directory. Returns where each file ended up, in the order given. See [`publish_results`].
pub(crate) fn publish(
    work: &WorkDir,
    target: &Path,
    sources: &[PathBuf],
    cancelled: &dyn Fn() -> bool,
) -> Result<Vec<PathBuf>, PublishError> {
    let results = sources
        .iter()
        .map(|source| {
            let name = source.file_name().ok_or_else(|| {
                PublishError::Failed(WriteFailure {
                    path: source.clone(),
                    source: io::Error::new(io::ErrorKind::InvalidInput, "a file has no name"),
                })
            })?;
            Ok(ResultFile {
                path: source.clone(),
                relative: PathBuf::from(name),
            })
        })
        .collect::<Result<Vec<_>, PublishError>>()?;
    publish_results(work, target, &results, cancelled)
}

/// Moves each result to its relative path under `target`, which is created if needed, and
/// removes the job's work directory. Returns where each file ended up, in the order given.
///
/// An existing `target` is accepted only if it is empty, and no file replaces another: the
/// engine never overwrites. A relative path that is not plain components is refused before
/// anything moves, so no result can leave `target`.
///
/// `cancelled` is asked before each file and, while a file is copied between filesystems,
/// between chunks. When it says yes the files already moved are deleted and `target` is removed
/// if this call made it, so a cancelled job leaves no half-filled output. The work directory is
/// left for the caller, who is about to delete it.
pub(crate) fn publish_results(
    work: &WorkDir,
    target: &Path,
    results: &[ResultFile],
    cancelled: &dyn Fn() -> bool,
) -> Result<Vec<PathBuf>, PublishError> {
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
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(fail(parent))?;
    }
    let made = match fs::create_dir(target) {
        Ok(()) => true,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            let empty = fs::read_dir(target).map_err(fail(target))?.next().is_none();
            if !empty {
                return Err(fail(target)(error));
            }
            false
        }
        Err(error) => return Err(fail(target)(error)),
    };
    let mut placed: Vec<PathBuf> = Vec::with_capacity(results.len());
    for result in results {
        let to = target.join(&result.relative);
        let moved = if cancelled() {
            Err(io::ErrorKind::Interrupted.into())
        } else {
            match to.parent() {
                Some(parent) => fs::create_dir_all(parent),
                None => Ok(()),
            }
            .and_then(|()| move_file_unless(&result.path, &to, cancelled))
        };
        match moved {
            Ok(()) => placed.push(to),
            Err(error) if error.kind() == io::ErrorKind::Interrupted && cancelled() => {
                take_back(target, &placed, made);
                return Err(PublishError::Cancelled);
            }
            Err(error) => return Err(fail(&to)(error)),
        }
    }
    if let Err(error) = work.remove() {
        tracing::warn!(dir = %work.root.display(), %error, "could not remove the work directory");
    }
    Ok(placed)
}

/// Deletes what a cancelled publish put in `target`: the files, the directories they needed,
/// and `target` itself if the publish made it.
fn take_back(target: &Path, placed: &[PathBuf], made: bool) {
    for path in placed {
        let _ = fs::remove_file(path);
    }
    if made {
        let _ = fs::remove_dir_all(target);
        return;
    }
    for path in placed {
        for directory in path.ancestors().skip(1) {
            if directory == target || fs::remove_dir(directory).is_err() {
                break;
            }
        }
    }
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
    fn nested_results_make_their_directories_and_move_in_the_order_given() {
        let base = scratch("nested");
        let (work, sources) = job(&base, &[("a", b"1"), ("b", b"2"), ("c", b"3")]);
        let results: Vec<ResultFile> = ["x/y/a", "b", "x/c"]
            .iter()
            .zip(&sources)
            .map(|(relative, path)| ResultFile {
                path: path.clone(),
                relative: PathBuf::from(relative),
            })
            .collect();
        let target = base.join("out/release");
        let placed = publish_results(&work, &target, &results, &|| false).unwrap();
        assert_eq!(
            placed,
            [target.join("x/y/a"), target.join("b"), target.join("x/c")]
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
                    path: sources[0].clone(),
                    relative: PathBuf::from("fine"),
                },
                ResultFile {
                    path: sources[1].clone(),
                    relative: PathBuf::from(hostile),
                },
            ];
            let target = base.join("out");
            let Err(PublishError::Failed(failure)) =
                publish_results(&work, &target, &results, &|| false)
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
                path: path.clone(),
                relative: PathBuf::from("same"),
            })
            .collect();
        let target = base.join("out");
        let Err(PublishError::Failed(failure)) =
            publish_results(&work, &target, &results, &|| false)
        else {
            panic!("the second result was not refused");
        };
        assert_eq!(failure.source.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(target.join("same")).unwrap(), b"first");
        assert_eq!(fs::read(&sources[1]).unwrap(), b"second");
        fs::remove_dir_all(&base).unwrap();
    }
}
