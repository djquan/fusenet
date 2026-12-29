//! Read-only folder inspections. The visitor sees relative names, never a path to reopen.

use std::ffi::OsStr;
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path};

use rustix::fs::{AtFlags, Dir, FileType, Mode, Stat, fstat, open, openat, statat};

use crate::unfollowed::{FOLDER, PASSAGE};

pub(crate) const ENTRIES: usize = 100_000;
const DEPTH: usize = super::files::MAX_DEPTH + 1;

pub(crate) fn directory(path: &Path) -> io::Result<OwnedFd> {
    if !path.is_absolute() || path.parent().is_none() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut folder = open("/", PASSAGE, Mode::empty())?;
    for component in path.components().skip(1) {
        let Component::Normal(name) = component else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        folder = openat(folder, name, PASSAGE, Mode::empty())?;
    }
    Ok(openat(folder, ".", FOLDER, Mode::empty())?)
}

/// False means the visitor saw only part of the tree. A visitor may skip a subtree by
/// returning false for its directory. A link is never a directory.
pub(crate) fn walk(
    root: &Path,
    left: &mut usize,
    mut visit: impl FnMut(&Path, &Stat) -> bool,
) -> io::Result<bool> {
    let opened = directory(root)?;
    let complete = descend(&opened, Path::new(""), DEPTH, left, &mut visit)?;
    let current = directory(root)?;
    if !same(&fstat(&opened)?, &fstat(&current)?) {
        return Err(io::ErrorKind::NotFound.into());
    }
    Ok(complete)
}

fn same(a: &Stat, b: &Stat) -> bool {
    a.st_dev == b.st_dev && a.st_ino == b.st_ino
}

fn descend(
    folder: &OwnedFd,
    parent: &Path,
    depth: usize,
    left: &mut usize,
    visit: &mut impl FnMut(&Path, &Stat) -> bool,
) -> io::Result<bool> {
    let before = fstat(folder)?;
    let mut complete = true;
    for entry in Dir::read_from(folder)? {
        let entry = entry?;
        let name = OsStr::from_bytes(entry.file_name().to_bytes());
        if name == "." || name == ".." {
            continue;
        }
        if *left == 0 {
            return Ok(false);
        }
        *left -= 1;
        let Ok(info) = statat(folder, name, AtFlags::SYMLINK_NOFOLLOW) else {
            complete = false;
            continue;
        };
        let path = parent.join(name);
        if visit(&path, &info) && FileType::from_raw_mode(info.st_mode) == FileType::Directory {
            if depth == 0 {
                complete = false;
                continue;
            }
            let Ok(child) = openat(folder, name, FOLDER, Mode::empty()) else {
                complete = false;
                continue;
            };
            complete &= same(&info, &fstat(&child)?)
                && descend(&child, &path, depth - 1, left, visit).unwrap_or(false);
        }
    }
    let after = fstat(folder)?;
    Ok(
        complete
            && before.st_ctime == after.st_ctime
            && before.st_ctime_nsec == after.st_ctime_nsec,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::testing::TempDir;
    use std::fs;
    use std::os::unix::fs::symlink;

    #[test]
    fn a_replaced_root_is_never_reported_as_the_folder_we_checked() {
        let dir = TempDir::new("inventory-moved");
        let root = dir.path().join("media");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("file"), b"mine").unwrap();
        let scan = walk(&root, &mut 10, |_, _| {
            fs::rename(&root, dir.path().join("old")).unwrap();
            fs::create_dir(&root).unwrap();
            true
        });
        assert!(scan.is_err());
    }

    #[test]
    fn links_cannot_redirect_a_walk_and_running_out_of_entries_is_visible() {
        let dir = TempDir::new("inventory");
        let inside = dir.path().join("inside");
        fs::create_dir(&inside).unwrap();
        fs::write(inside.join("video"), b"some data").unwrap();
        symlink(dir.path(), inside.join("back")).unwrap();
        let mut names = Vec::new();
        let mut left = 3;
        assert!(
            walk(dir.path(), &mut left, |path, _| {
                names.push(path.to_owned());
                true
            })
            .unwrap()
        );
        assert_eq!(names.len(), 3);
        assert_eq!(left, 0);
        assert!(!walk(dir.path(), &mut 2, |_, _| true).unwrap());
        assert!(walk(&inside.join("back/inside"), &mut 3, |_, _| true).is_err());
    }
}
