//! Putting a finished job's files where the user asked for them.

use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use crate::fsutil::move_file;
use crate::messages::WriteFailure;
use crate::postprocess::ResultFile;
use crate::workdir::WorkDir;

/// Moves `sources` into `target`, which is created if needed, and removes the job's work
/// directory. Returns where each file ended up, in the order given.
///
/// An existing `target` is accepted only if it is empty, and no file replaces another: the
/// engine never overwrites.
pub(crate) fn publish(
    work: &WorkDir,
    target: &Path,
    sources: &[PathBuf],
) -> Result<Vec<PathBuf>, WriteFailure> {
    let results = sources
        .iter()
        .map(|source| {
            let name = source.file_name().ok_or_else(|| WriteFailure {
                path: source.clone(),
                source: io::Error::new(io::ErrorKind::InvalidInput, "a file has no name"),
            })?;
            Ok(ResultFile {
                path: source.clone(),
                relative: PathBuf::from(name),
            })
        })
        .collect::<Result<Vec<_>, WriteFailure>>()?;
    publish_results(work, target, &results)
}

/// Moves each result to its relative path under `target`, which is created if needed, and
/// removes the job's work directory. Returns where each file ended up, in the order given.
///
/// An existing `target` is accepted only if it is empty, and no file replaces another: the
/// engine never overwrites. A relative path that is not plain components is refused before
/// anything moves, so no result can leave `target`.
pub(crate) fn publish_results(
    work: &WorkDir,
    target: &Path,
    results: &[ResultFile],
) -> Result<Vec<PathBuf>, WriteFailure> {
    let fail = |path: &Path| {
        let path = path.to_owned();
        move |source| WriteFailure { path, source }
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
    match fs::create_dir(target) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            let empty = fs::read_dir(target).map_err(fail(target))?.next().is_none();
            if !empty {
                return Err(fail(target)(error));
            }
        }
        Err(error) => return Err(fail(target)(error)),
    }
    let mut placed = Vec::with_capacity(results.len());
    for result in results {
        let to = target.join(&result.relative);
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent).map_err(fail(parent))?;
        }
        move_file(&result.path, &to).map_err(fail(&to))?;
        placed.push(to);
    }
    if let Err(error) = work.remove() {
        tracing::warn!(dir = %work.root.display(), %error, "could not remove the work directory");
    }
    Ok(placed)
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
        let work = WorkDir::create(&base.join("work"), JobId::from_nzb_bytes(b"x"), b"x").unwrap();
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
        let placed = publish(&work, &target, &sources).unwrap();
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
        publish(&work, &target, &sources).unwrap();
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
        let failure = publish(&work, &target, &sources).unwrap_err();
        assert_eq!(failure.path, target);
        assert_eq!(failure.source.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(target.join("keep")).unwrap(), b"mine");
        assert!(sources[0].exists() && work.root.exists());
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
        let placed = publish_results(&work, &target, &results).unwrap();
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
            let failure = publish_results(&work, &target, &results).unwrap_err();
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
        let failure = publish_results(&work, &target, &results).unwrap_err();
        assert_eq!(failure.source.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(target.join("same")).unwrap(), b"first");
        assert_eq!(fs::read(&sources[1]).unwrap(), b"second");
        fs::remove_dir_all(&base).unwrap();
    }
}
