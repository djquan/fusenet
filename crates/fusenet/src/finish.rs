//! Putting a finished job's files where the user asked for them.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::fsutil::move_file;
use crate::messages::WriteFailure;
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
    let fail = |path: &Path| {
        let path = path.to_owned();
        move |source| WriteFailure { path, source }
    };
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
    let mut placed = Vec::with_capacity(sources.len());
    for source in sources {
        let name = source.file_name().ok_or_else(|| {
            fail(source)(io::Error::new(
                io::ErrorKind::InvalidInput,
                "a file has no name",
            ))
        })?;
        let to = target.join(name);
        move_file(source, &to).map_err(fail(&to))?;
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
    fn a_name_that_appears_in_the_target_is_never_replaced() {
        let base = scratch("clash");
        let (work, sources) = job(&base, &[("a", b"new")]);
        let target = base.join("out");
        fs::create_dir_all(&target).unwrap();
        // The target was empty when publish looked; a file arrives before the move.
        let clash = target.join("a");
        let first = publish_with_racer(&work, &target, &sources, &clash);
        assert_eq!(
            first.unwrap_err().source.kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read(&clash).unwrap(), b"racer");
        assert_eq!(fs::read(&sources[0]).unwrap(), b"new");
        fs::remove_dir_all(&base).unwrap();
    }

    /// Calls `move_file` the way `publish` does, after another writer took the name.
    fn publish_with_racer(
        _work: &WorkDir,
        target: &Path,
        sources: &[PathBuf],
        clash: &Path,
    ) -> Result<(), WriteFailure> {
        fs::write(clash, b"racer").unwrap();
        move_file(&sources[0], &target.join("a")).map_err(|source| WriteFailure {
            path: target.join("a"),
            source,
        })
    }
}
