//! File moves and copies that never replace what is already there, and reads at an offset.

use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::Path;

use rustix::fs::{AtFlags, CWD, Dir, Mode, OFlags};
use rustix::io::Errno;

/// How much of a file is copied between looks at whether to go on.
const COPY_CHUNK: usize = 1 << 20;

/// Moves a file to a name nobody has, and fails with `AlreadyExists` instead of replacing one
/// that is taken. `rename` would replace it silently.
///
/// A hard link puts the file in place atomically, and the source name is then removed. Where
/// hard links do not work, as on vfat and exFAT, the file is renamed into place, so a move never
/// needs room for a second copy. Only between filesystems is it copied.
///
/// `taken` runs once `to` is held for the file, by a link to it or by an empty placeholder the
/// rename or copy will replace, and before `from` is gone. A record of the move made there may
/// be ahead of `to` holding the bytes, which is safe because resume prefers a partial file that
/// is still whole, and is never behind the loss of `from`.
pub(crate) fn move_file(from: &Path, to: &Path, taken: &dyn Fn()) -> io::Result<()> {
    match fs::hard_link(from, to) {
        Ok(()) => {
            taken();
            fs::remove_file(from)
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Err(error),
        Err(_) => rename_into_place(from, to, taken),
    }
}

/// Takes `to` with an empty file, which fails if the name is taken, and renames `from` over it.
/// Creating the file is atomic, so no one can take the name between the check and the rename.
fn rename_into_place(from: &Path, to: &Path, taken: &dyn Fn()) -> io::Result<()> {
    OpenOptions::new().write(true).create_new(true).open(to)?;
    taken();
    let renamed = fs::rename(from, to);
    let Err(error) = renamed else {
        return Ok(());
    };
    let _ = fs::remove_file(to);
    if error.kind() != io::ErrorKind::CrossesDevices {
        return Err(error);
    }
    let (Some(parent), Some(name)) = (to.parent(), to.file_name()) else {
        return Err(error);
    };
    let dir = rustix::fs::open(parent, PASSAGE, Mode::empty())?;
    copy_into_place(from, dir.as_fd(), name, &|| false)?;
    fs::remove_file(from)
}

/// How a folder is opened that is only passed through to what is in it, following a link at its
/// name. On Linux `O_PATH` needs only search permission on the folder, as reaching it by path
/// did, so a folder fusenet may write in but not list still takes the job; elsewhere it is opened
/// to be read.
pub(crate) const PASSAGE: OFlags = SEARCH.union(OFlags::DIRECTORY).union(OFlags::CLOEXEC);

#[cfg(target_os = "linux")]
const SEARCH: OFlags = OFlags::PATH;
#[cfg(not(target_os = "linux"))]
const SEARCH: OFlags = OFlags::RDONLY;

/// How a folder in a place others may write is opened: a folder, and never a link to one.
pub(crate) const FOLDER: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

/// Makes the folder `name` in `dir`, or finds it there, and opens it, never through a link: a
/// link or anything else at the name is refused as `AlreadyExists`, the error `mkdir` gave. Says
/// whether it made it.
pub(crate) fn make_dir_at(dir: BorrowedFd<'_>, name: &OsStr) -> io::Result<(OwnedFd, bool)> {
    let made = match rustix::fs::mkdirat(dir, name, Mode::from_raw_mode(0o777)) {
        Ok(()) => true,
        Err(Errno::EXIST) => false,
        Err(error) => return Err(error.into()),
    };
    match rustix::fs::openat(dir, name, FOLDER, Mode::empty()) {
        Ok(folder) => Ok((folder, made)),
        Err(Errno::LOOP | Errno::MLINK | Errno::NOTDIR) => Err(Errno::EXIST.into()),
        Err(error) => Err(error.into()),
    }
}

/// Whether the open folder `dir` has nothing in it.
pub(crate) fn is_empty(dir: BorrowedFd<'_>) -> io::Result<bool> {
    for entry in Dir::read_from(dir)? {
        let name = entry?.file_name().to_bytes().to_owned();
        if name != b"." && name != b".." {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Open the file itself before checking its type. A pipe substituted for it must not
/// block the job while it waits for a writer.
pub(crate) fn open_regular(dir: BorrowedFd<'_>, path: &Path) -> io::Result<(File, fs::Metadata)> {
    let file = File::from(rustix::fs::openat(
        dir,
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )?);
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok((file, metadata))
}

/// Puts the bytes of a file under a name nobody has and leaves the source where it is. Fails
/// with `AlreadyExists` instead of replacing a file that is taken.
///
/// A hard link does it in place and atomically, and the two names then share one file. Where
/// hard links do not work, across filesystems or on one without them, it copies. A copy can take
/// as long as the file is big, so it asks `cancelled` between chunks and, if told to stop,
/// removes what it copied and fails with `Interrupted`.
///
/// The new name is `name` in the open folder `dir`, so a folder on the way to it that is swapped
/// for a link meanwhile changes nothing.
pub(crate) fn link_or_copy_unless(
    from: &Path,
    dir: BorrowedFd<'_>,
    name: &OsStr,
    cancelled: &dyn Fn() -> bool,
) -> io::Result<()> {
    if !fs::symlink_metadata(from)?.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    match rustix::fs::linkat(CWD, from, dir, name, AtFlags::empty()) {
        Ok(()) => Ok(()),
        Err(Errno::EXIST) => Err(Errno::EXIST.into()),
        Err(_) => copy_into_place(from, dir, name, cancelled),
    }
}

/// The longest file name the common filesystems take, in bytes.
const MAX_NAME_BYTES: usize = 255;

/// The hidden name a copy to `name` is made under: as much of `name` as fits, so a name as long as
/// a filesystem allows still has one.
fn partial_name(name: &OsStr) -> OsString {
    const SUFFIX: &str = ".fusenet-partial";
    let room = MAX_NAME_BYTES - 1 - SUFFIX.len();
    let name = name.as_bytes();
    let mut partial = b".".to_vec();
    partial.extend_from_slice(&name[..name.len().min(room)]);
    partial.extend_from_slice(SUFFIX.as_bytes());
    OsString::from_vec(partial)
}

/// Copies to a temporary name beside `name` in `dir`, so a copy that is cut short never sits
/// under the final name, then puts it in place without replacing a file that took the name
/// meanwhile.
///
/// A file already at the temporary name is a copy that a run killed part way left: a folder is
/// one job's, which one process runs, and its copies are made one at a time. It is removed and the
/// copy starts again, or the file could never be placed.
pub(crate) fn copy_into_place(
    from: &Path,
    dir: BorrowedFd<'_>,
    name: &OsStr,
    cancelled: &dyn Fn() -> bool,
) -> io::Result<()> {
    let temp = partial_name(name);
    let create = || {
        rustix::fs::openat(
            dir,
            &temp,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_raw_mode(0o666),
        )
    };
    let (mut source, _) = open_regular(CWD, from)?;
    let target = match create() {
        Err(Errno::EXIST) => {
            rustix::fs::unlinkat(dir, &temp, AtFlags::empty())?;
            create()
        }
        made => made,
    };
    let mut target = File::from(target?);
    let copied = copy_chunks(&mut source, &mut target, cancelled).and_then(|()| target.sync_all());
    drop(target);
    let placed =
        copied.and_then(
            |()| match rustix::fs::linkat(dir, &temp, dir, name, AtFlags::empty()) {
                Ok(()) => Ok(()),
                Err(Errno::EXIST) => Err(Errno::EXIST.into()),
                Err(_) if rustix::fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW).is_ok() => {
                    Err(io::ErrorKind::AlreadyExists.into())
                }
                Err(_) => Ok(rustix::fs::renameat(dir, &temp, dir, name)?),
            },
        );
    let _ = rustix::fs::unlinkat(dir, &temp, AtFlags::empty());
    placed
}

fn copy_chunks(
    source: &mut fs::File,
    target: &mut fs::File,
    cancelled: &dyn Fn() -> bool,
) -> io::Result<()> {
    let mut chunk = vec![0u8; COPY_CHUNK];
    loop {
        if cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let read = source.read(&mut chunk)?;
        if read == 0 {
            return Ok(());
        }
        target.write_all(&chunk[..read])?;
    }
}

/// Whether both hold the same bytes, read a [`COPY_CHUNK`] at a time and asking `cancelled` between
/// two.
pub(crate) fn same_bytes(
    one: impl Read,
    other: impl Read,
    cancelled: &dyn Fn() -> bool,
) -> io::Result<bool> {
    let mut one = BufReader::with_capacity(COPY_CHUNK, one);
    let mut other = BufReader::with_capacity(COPY_CHUNK, other);
    loop {
        if cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let (left, right) = (one.fill_buf()?, other.fill_buf()?);
        let length = left.len().min(right.len());
        if length == 0 {
            return Ok(left.len() == right.len());
        }
        if left[..length] != right[..length] {
            return Ok(false);
        }
        one.consume(length);
        other.consume(length);
    }
}

/// Whether `dir`'s filesystem takes hard links. It links a file it makes in `dir` and removes
/// both, so `dir` must be one that only the caller writes.
pub(crate) fn hard_links_work(dir: &Path) -> bool {
    let (probe, link) = (dir.join("link-probe"), dir.join("link-probe.link"));
    let works = File::create(&probe)
        .and_then(|_| fs::hard_link(&probe, &link))
        .is_ok();
    let _ = fs::remove_file(&link);
    let _ = fs::remove_file(&probe);
    works
}

/// Reads exactly `buffer.len()` bytes of `file` at `offset`.
pub(crate) fn read_exact_at(file: &File, buffer: &mut [u8], offset: u64) -> io::Result<()> {
    std::os::unix::fs::FileExt::read_exact_at(file, buffer, offset)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(dir: &Path) -> OwnedFd {
        rustix::fs::open(dir, FOLDER, Mode::empty()).unwrap()
    }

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
        let seen = std::cell::RefCell::new(Vec::new());
        let taken = || {
            seen.borrow_mut()
                .push((dir.join("a").exists(), dir.join("b").exists()))
        };
        move_file(&dir.join("a"), &dir.join("b"), &taken).unwrap();
        assert_eq!(fs::read(dir.join("b")).unwrap(), b"data");
        assert!(!dir.join("a").exists());
        assert_eq!(
            *seen.borrow(),
            [(true, true)],
            "taken runs once, with both names there"
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_taken_name_is_refused_and_both_files_survive() {
        let dir = scratch("taken");
        fs::write(dir.join("a"), b"new").unwrap();
        fs::write(dir.join("b"), b"old").unwrap();
        let error = move_file(&dir.join("a"), &dir.join("b"), &|| panic!("not taken")).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(dir.join("a")).unwrap(), b"new");
        assert_eq!(fs::read(dir.join("b")).unwrap(), b"old");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_missing_source_is_an_error_and_creates_nothing() {
        let dir = scratch("missing");
        let error = move_file(&dir.join("nope"), &dir.join("b"), &|| {}).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert!(!dir.join("b").exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    /// Runs only with `FUSENET_TEST_NO_HARD_LINKS` naming a directory on a filesystem without
    /// hard links, such as a vfat mount; anywhere else it has nothing to prove and returns.
    #[test]
    fn a_move_on_a_filesystem_without_hard_links_needs_no_room_for_a_copy() {
        let Some(mount) = std::env::var_os("FUSENET_TEST_NO_HARD_LINKS") else {
            return;
        };
        let dir = Path::new(&mount).join(format!("fsutil-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("probe"), b"").unwrap();
        assert!(
            fs::hard_link(dir.join("probe"), dir.join("probe-link")).is_err(),
            "the directory takes hard links"
        );
        let size = fs4::available_space(&dir).unwrap() * 3 / 5;
        let mut big = File::create(dir.join("a")).unwrap();
        let chunk = vec![7u8; COPY_CHUNK];
        let mut left = size;
        while left > 0 {
            let now = left.min(COPY_CHUNK as u64);
            big.write_all(&chunk[..now as usize]).unwrap();
            left -= now;
        }
        drop(big);

        move_file(&dir.join("a"), &dir.join("b"), &|| {}).unwrap();
        assert_eq!(fs::metadata(dir.join("b")).unwrap().len(), size);
        assert!(!dir.join("a").exists());

        fs::write(dir.join("c"), b"new").unwrap();
        let error = move_file(&dir.join("c"), &dir.join("b"), &|| {}).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(dir.join("c")).unwrap(), b"new");
        assert_eq!(fs::metadata(dir.join("b")).unwrap().len(), size);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_rename_path_moves_to_a_free_name_and_refuses_a_taken_one() {
        let dir = scratch("rename");
        fs::write(dir.join("a"), b"data").unwrap();
        let seen = std::cell::RefCell::new(Vec::new());
        let taken = || {
            seen.borrow_mut()
                .push((dir.join("a").exists(), dir.join("b").exists()))
        };
        rename_into_place(&dir.join("a"), &dir.join("b"), &taken).unwrap();
        assert_eq!(fs::read(dir.join("b")).unwrap(), b"data");
        assert!(!dir.join("a").exists());
        assert_eq!(
            *seen.borrow(),
            [(true, true)],
            "taken runs once the name is held"
        );

        fs::write(dir.join("c"), b"new").unwrap();
        let error =
            rename_into_place(&dir.join("c"), &dir.join("b"), &|| panic!("not taken")).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(dir.join("b")).unwrap(), b"data");
        assert_eq!(fs::read(dir.join("c")).unwrap(), b"new");

        let error = rename_into_place(&dir.join("nope"), &dir.join("d"), &|| {}).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert!(!dir.join("d").exists(), "the name it took is given back");
        fs::remove_dir_all(&dir).unwrap();
    }

    /// Needs `/dev/shm` on another filesystem than the temporary directory, as on most Linux
    /// systems; elsewhere it returns.
    #[cfg(unix)]
    #[test]
    fn a_move_between_filesystems_copies_and_removes_the_source() {
        use std::os::unix::fs::MetadataExt;
        let shm = Path::new("/dev/shm");
        let dir = scratch("across");
        let device = |path: &Path| fs::metadata(path).map(|meta| meta.dev()).ok();
        if device(shm).is_none() || device(shm) == device(&dir) {
            fs::remove_dir_all(&dir).unwrap();
            return;
        }
        let from = shm.join(format!("fusenet-fsutil-{}-across", std::process::id()));
        fs::write(&from, b"data").unwrap();
        move_file(&from, &dir.join("b"), &|| {}).unwrap();
        assert_eq!(fs::read(dir.join("b")).unwrap(), b"data");
        assert!(!from.exists());
        let names: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["b"], "no temporary file is left behind");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_link_or_copy_leaves_the_source_and_refuses_a_taken_name() {
        let dir = scratch("place");
        fs::write(dir.join("a"), b"data").unwrap();
        link_or_copy_unless(&dir.join("a"), at(&dir).as_fd(), OsStr::new("b"), &|| false).unwrap();
        assert_eq!(fs::read(dir.join("a")).unwrap(), b"data");
        assert_eq!(fs::read(dir.join("b")).unwrap(), b"data");
        fs::write(dir.join("c"), b"new").unwrap();
        let error =
            link_or_copy_unless(&dir.join("c"), at(&dir).as_fd(), OsStr::new("b"), &|| false)
                .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(dir.join("b")).unwrap(), b"data");
        assert_eq!(fs::read(dir.join("c")).unwrap(), b"new");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_copy_that_is_told_to_stop_leaves_the_source_and_no_copy() {
        let dir = scratch("stop");
        fs::write(dir.join("a"), vec![1u8; 3 * COPY_CHUNK]).unwrap();
        let chunks = std::cell::Cell::new(0);
        let stop_after_two = || {
            chunks.set(chunks.get() + 1);
            chunks.get() > 2
        };
        let error = copy_into_place(
            &dir.join("a"),
            at(&dir).as_fd(),
            OsStr::new("b"),
            &stop_after_two,
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        assert_eq!(
            fs::metadata(dir.join("a")).unwrap().len(),
            3 * COPY_CHUNK as u64
        );
        let names: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["a"], "the half copy is removed");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_copy_path_keeps_the_source_and_also_refuses_a_taken_name() {
        let dir = scratch("copy");
        fs::write(dir.join("a"), b"data").unwrap();
        copy_into_place(&dir.join("a"), at(&dir).as_fd(), OsStr::new("b"), &|| false).unwrap();
        assert_eq!(fs::read(dir.join("b")).unwrap(), b"data");
        assert_eq!(fs::read(dir.join("a")).unwrap(), b"data");
        fs::remove_file(dir.join("a")).unwrap();
        fs::write(dir.join("c"), b"mine").unwrap();
        let error = copy_into_place(&dir.join("c"), at(&dir).as_fd(), OsStr::new("b"), &|| false)
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(dir.join("b")).unwrap(), b"data");
        assert_eq!(fs::read(dir.join("c")).unwrap(), b"mine");
        let mut names: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, ["b", "c"], "no temporary file is left behind");
        fs::remove_dir_all(&dir).unwrap();
    }

    /// The names of the files in `dir`, sorted.
    fn listed(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_copy_from_a_link_leaves_the_destination_alone() {
        let dir = scratch("copy-link");
        fs::write(dir.join("original"), b"other").unwrap();
        std::os::unix::fs::symlink(dir.join("original"), dir.join("a")).unwrap();
        assert!(
            copy_into_place(&dir.join("a"), at(&dir).as_fd(), OsStr::new("b"), &|| false).is_err()
        );
        assert_eq!(listed(&dir), ["a", "original"]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_copy_takes_the_longest_name_a_filesystem_allows() {
        let dir = scratch("long");
        fs::write(dir.join("a"), b"data").unwrap();
        let long = "x".repeat(255);
        copy_into_place(&dir.join("a"), at(&dir).as_fd(), OsStr::new(&long), &|| {
            false
        })
        .unwrap();
        assert_eq!(fs::read(dir.join(&long)).unwrap(), b"data");
        assert_eq!(listed(&dir), ["a".to_owned(), long]);
        fs::remove_dir_all(&dir).unwrap();
    }

    /// A run killed in the middle of a copy leaves its half copy.
    #[test]
    fn a_half_copy_that_a_killed_run_left_does_not_stop_the_next_copy_of_the_file() {
        let dir = scratch("killed");
        fs::write(dir.join("a"), vec![1u8; 3 * COPY_CHUNK]).unwrap();
        let chunks = std::cell::Cell::new(0);
        let killed_after_two = || {
            chunks.set(chunks.get() + 1);
            if chunks.get() > 2 {
                panic!("killed mid-copy");
            }
            false
        };
        let killed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            copy_into_place(
                &dir.join("a"),
                at(&dir).as_fd(),
                OsStr::new("b"),
                &killed_after_two,
            )
        }));
        assert!(killed.is_err());
        assert_eq!(listed(&dir).len(), 2, "the killed run left its half copy");

        copy_into_place(&dir.join("a"), at(&dir).as_fd(), OsStr::new("b"), &|| false).unwrap();
        assert_eq!(fs::read(dir.join("b")).unwrap(), vec![1u8; 3 * COPY_CHUNK]);
        assert_eq!(listed(&dir), ["a", "b"], "the half copy is gone");
        fs::remove_dir_all(&dir).unwrap();
    }
}
