//! File moves that never replace what is already there.

use std::fs::{self, OpenOptions};
use std::io;
use std::path::Path;

/// Moves a file to a name nobody has, and fails with `AlreadyExists` instead of replacing one
/// that is taken. `rename` would replace it silently.
///
/// A hard link then an unlink does it in place and atomically. Where hard links do not work,
/// across filesystems or on one without them, it copies and then removes the source.
pub(crate) fn move_file(from: &Path, to: &Path) -> io::Result<()> {
    match fs::hard_link(from, to) {
        Ok(()) => fs::remove_file(from),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Err(error),
        Err(_) => copy_then_remove(from, to),
    }
}

fn copy_then_remove(from: &Path, to: &Path) -> io::Result<()> {
    let mut source = fs::File::open(from)?;
    let mut target = OpenOptions::new().write(true).create_new(true).open(to)?;
    if let Err(error) = io::copy(&mut source, &mut target) {
        drop(target);
        let _ = fs::remove_file(to);
        return Err(error);
    }
    drop(target);
    fs::remove_file(from)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("fusenet-fsutil-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_free_name_gets_the_file_and_the_source_is_gone() {
        let dir = scratch("free");
        fs::write(dir.join("a"), b"data").unwrap();
        move_file(&dir.join("a"), &dir.join("b")).unwrap();
        assert_eq!(fs::read(dir.join("b")).unwrap(), b"data");
        assert!(!dir.join("a").exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_taken_name_is_refused_and_both_files_survive() {
        let dir = scratch("taken");
        fs::write(dir.join("a"), b"new").unwrap();
        fs::write(dir.join("b"), b"old").unwrap();
        let error = move_file(&dir.join("a"), &dir.join("b")).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(dir.join("a")).unwrap(), b"new");
        assert_eq!(fs::read(dir.join("b")).unwrap(), b"old");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_missing_source_is_an_error_and_creates_nothing() {
        let dir = scratch("missing");
        let error = move_file(&dir.join("nope"), &dir.join("b")).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert!(!dir.join("b").exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_copy_path_moves_the_file_and_also_refuses_a_taken_name() {
        let dir = scratch("copy");
        fs::write(dir.join("a"), b"data").unwrap();
        copy_then_remove(&dir.join("a"), &dir.join("b")).unwrap();
        assert_eq!(fs::read(dir.join("b")).unwrap(), b"data");
        assert!(!dir.join("a").exists());
        fs::write(dir.join("c"), b"mine").unwrap();
        let error = copy_then_remove(&dir.join("c"), &dir.join("b")).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(dir.join("b")).unwrap(), b"data");
        assert_eq!(fs::read(dir.join("c")).unwrap(), b"mine");
        fs::remove_dir_all(&dir).unwrap();
    }
}
