//! Files and folders in places that others may write to: each is reached by a descriptor of the
//! folder it is in, judged by its own descriptor and changed through it, and never through a
//! link, so an entry swapped for a link after it was judged is not followed.

use std::fs::File;
use std::io;
use std::os::fd::OwnedFd;
use std::path::Path;

use rustix::fs::{FileType, Mode, OFlags, Stat};

/// How a file is opened to be read: never through a link at its last name, and without waiting
/// for a writer when it is a FIFO, so that its kind is judged and not waited on.
pub(crate) const READ: OFlags = OFlags::RDONLY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK)
    .union(OFlags::NOCTTY)
    .union(OFlags::CLOEXEC);

/// How a folder is opened to be listed or changed: a folder, and never a link to one.
pub(crate) const FOLDER: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

/// How a folder is opened that is only passed through to what is in it: a folder, and never a
/// link to one.
pub(crate) const PASSAGE: OFlags = NAMED_PASSAGE.union(OFlags::NOFOLLOW);

/// [`PASSAGE`] for a folder the operator named, where a link at its name is theirs and is
/// followed.
pub(crate) const NAMED_PASSAGE: OFlags = SEARCH.union(OFlags::DIRECTORY).union(OFlags::CLOEXEC);

/// On Linux `O_PATH` needs only search permission on the folder, as reaching it by path did, so a
/// folder fusenet may write in or search but not list still works; elsewhere it is opened to be
/// read.
#[cfg(target_os = "linux")]
const SEARCH: OFlags = OFlags::PATH;
#[cfg(not(target_os = "linux"))]
const SEARCH: OFlags = OFlags::RDONLY;

/// Opens `path` for reading if it is a regular file and not a link to one, without waiting on a
/// FIFO.
pub fn open_regular(path: &Path) -> io::Result<File> {
    regular(rustix::fs::open(path, READ, Mode::empty())?)
}

/// The open `fd` as a file, if it is a regular one.
pub(crate) fn regular(fd: OwnedFd) -> io::Result<File> {
    if FileType::from_raw_mode(rustix::fs::fstat(&fd)?.st_mode) != FileType::RegularFile {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a regular file",
        ));
    }
    Ok(File::from(fd))
}

/// Whether only the owner of an entry, or root, may replace it in `folder`: the entry is the
/// folder owner's or root's, and no one else may rename in the folder (no write bit for group or
/// others, or the sticky bit). Whoever owns the folder could do worse than swap an entry of
/// theirs, and so could root; anyone else who may write the folder could swap it at any moment.
pub(crate) fn only_owners_replace(owner: u32, folder: &Stat) -> bool {
    owners_alone(owner, folder.st_uid, Mode::from_raw_mode(folder.st_mode))
}

fn owners_alone(owner: u32, folder_owner: u32, folder_mode: Mode) -> bool {
    let only_owners_rename =
        !folder_mode.intersects(Mode::WGRP | Mode::WOTH) || folder_mode.contains(Mode::SVTX);
    (owner == folder_owner || owner == 0) && only_owners_rename
}

#[cfg(test)]
mod tests {
    use std::io::Read;
    use std::os::unix::fs::symlink;
    use std::process::Command;

    use rustix::fs::RawMode;

    use super::*;
    use crate::store::testing::TempDir;

    #[test]
    fn a_link_is_refused_a_fifo_is_not_waited_on_and_a_passage_is_a_folder_and_no_link() {
        let dir = TempDir::new("unfollowed-flags");
        let file = dir.path().join("a.nzb");
        std::fs::write(&file, b"x").unwrap();
        let link = dir.path().join("link.nzb");
        symlink(&file, &link).unwrap();

        let error = open_regular(&link).unwrap_err();
        assert_eq!(
            error.raw_os_error(),
            Some(rustix::io::Errno::LOOP.raw_os_error()),
            "{error}"
        );

        let mut opened = open_regular(&file).unwrap();
        let mut bytes = Vec::new();
        opened.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, b"x");
        let flags = rustix::io::fcntl_getfd(&opened).unwrap();
        assert!(flags.contains(rustix::io::FdFlags::CLOEXEC), "{flags:?}");

        let fifo = dir.path().join("pipe");
        assert!(
            Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .unwrap()
                .success()
        );
        let refused = open_regular(&fifo).unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::InvalidInput, "{refused}");

        let folder = dir.path().join("folder");
        std::fs::create_dir(&folder).unwrap();
        let to_folder = dir.path().join("to-folder");
        symlink(&folder, &to_folder).unwrap();
        for flags in [FOLDER, PASSAGE] {
            assert!(rustix::fs::open(&folder, flags, Mode::empty()).is_ok());
            assert!(rustix::fs::open(&to_folder, flags, Mode::empty()).is_err());
            assert!(rustix::fs::open(&file, flags, Mode::empty()).is_err());
        }
        assert!(rustix::fs::open(&to_folder, NAMED_PASSAGE, Mode::empty()).is_ok());
    }

    fn alone(owner: u32, folder_owner: u32, mode: RawMode) -> bool {
        owners_alone(owner, folder_owner, Mode::from_raw_mode(mode))
    }

    /// The side a test that runs as one user cannot make: an entry that another user made, or
    /// could swap in, in a folder they may write.
    #[test]
    fn an_entry_is_the_owners_alone_only_when_the_folders_owner_or_root_made_it() {
        assert!(alone(1000, 1000, 0o755));
        assert!(alone(99, 99, 0o700));
        assert!(alone(0, 99, 0o755), "root's entry");
        assert!(alone(0, 0, 0o755));
        assert!(!alone(1001, 1000, 0o755), "another user's entry");
        assert!(!alone(1000, 0, 0o755), "a user's entry in root's folder");
        assert!(!alone(99, 1000, 0o700));
        assert!(
            !alone(1001, 1000, 0o1777),
            "the sticky bit does not make it the owner's"
        );
    }

    /// Where group or others may write and the sticky bit is not set, anyone who may write can
    /// rename the owner's entry away and put their own in its place.
    #[test]
    fn an_entry_is_the_owners_alone_only_when_no_one_else_may_replace_it() {
        for mode in [
            0o700, 0o755, 0o750, 0o705, 0o555, 0o1777, 0o1775, 0o1757, 0o41777,
        ] {
            assert!(alone(1000, 1000, mode), "{mode:o}");
            assert!(alone(0, 1000, mode), "root's entry, {mode:o}");
        }
        for mode in [0o775, 0o757, 0o777, 0o720, 0o702, 0o2775, 0o4777, 0o40777] {
            assert!(!alone(1000, 1000, mode), "{mode:o}");
            assert!(!alone(0, 1000, mode), "root's entry, {mode:o}");
        }
    }
}
