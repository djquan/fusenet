//! `addlocalfile`: a path the caller chose, opened only when it is a regular file under one of
//! the `[downloads] local_roots` (plan HP12, S-B15).
//!
//! The path is hostile. It is turned into a real path first, so that a link or a `..` is judged
//! by where it ends. That judgement and the open are two steps, and a directory on the way can be
//! swapped between them, so the open file is judged again by what it is:
//!
//! ```text
//!   requested ─► absolute? ─► canonicalize ─► under a root? ─► open, no link, no wait on a FIFO
//!                                                                       │
//!   regular file? ◄─ under a root? ◄─ real path of the open descriptor ◄┘  (/proc/self/fd/<n>)
//! ```
//!
//! Every step that says no says the same [`Refused`], which carries nothing: not the step, not
//! the error of the system, not the path.

use std::fs::{File, OpenOptions};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf};

/// A path that may not be read. It says nothing of why, and nothing of the path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the file may not be read")]
pub struct Refused;

/// A regular file under a root, open for reading.
#[derive(Debug)]
pub struct LocalNzb {
    file: File,
    shown: PathBuf,
}

impl LocalNzb {
    /// The open file and the real path it was found at.
    pub fn into_parts(self) -> (File, PathBuf) {
        (self.file, self.shown)
    }
}

/// `O_NOFOLLOW`, `O_NONBLOCK` and `O_PATH`, which `std` has no names for and the workspace has no
/// `libc` to take them from. The first refuses a last component that is a link. The second lets
/// the open of a FIFO that nobody writes to return, so that its type is judged and not waited on.
/// The third opens a descriptor that only names the file, so one that its mode lets nobody read
/// is opened too. `std` adds `O_CLOEXEC` itself. Where there is no `/proc/self/fd`, every path is
/// refused, so the flags do not matter.
#[cfg(all(
    target_os = "linux",
    any(
        target_arch = "arm",
        target_arch = "aarch64",
        target_arch = "powerpc",
        target_arch = "powerpc64"
    )
))]
const O_NOFOLLOW: i32 = 0o100_000;
#[cfg(all(
    target_os = "linux",
    not(any(
        target_arch = "arm",
        target_arch = "aarch64",
        target_arch = "powerpc",
        target_arch = "powerpc64"
    ))
))]
const O_NOFOLLOW: i32 = 0o400_000;
#[cfg(target_os = "linux")]
const O_NONBLOCK: i32 = 0o4_000;
#[cfg(target_os = "linux")]
const O_PATH: i32 = 0o10_000_000;
#[cfg(not(target_os = "linux"))]
const O_NOFOLLOW: i32 = 0;
#[cfg(not(target_os = "linux"))]
const O_NONBLOCK: i32 = 0;
#[cfg(not(target_os = "linux"))]
const O_PATH: i32 = 0;

const OPEN_FLAGS: i32 = O_NOFOLLOW | O_NONBLOCK;

/// Opens `path` for reading with [`OPEN_FLAGS`]: a last component that is a link is refused, and
/// a FIFO opens at once. What it opened is for the caller to judge by the descriptor.
pub fn open_unfollowed(path: &Path) -> std::io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(OPEN_FLAGS)
        .open(path)
}

/// Opens a descriptor that only names `path`, with `O_PATH | O_NOFOLLOW`: a link is itself, not
/// what it names, and the mode of what it opens does not matter. It can be judged by its
/// metadata, and changed or listed through [`through`].
pub fn open_unfollowed_path(path: &Path) -> std::io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(O_PATH | O_NOFOLLOW)
        .open(path)
}

/// Opens `path` for reading if it is a regular file and not a link to one, without waiting on a
/// FIFO.
pub fn open_regular(path: &Path) -> std::io::Result<File> {
    let file = open_unfollowed(path)?;
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "not a regular file",
        ));
    }
    Ok(file)
}

/// A path that names what `file` is open on, whatever has been renamed or swapped on the way to
/// it since: `/proc/self/fd/<n>`. A path below it, when `file` is a folder, is below that folder.
pub fn through(file: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()))
}

/// Whether `path` is a root or lies below one. Only a real path can say it: a `..` below a root
/// might leave it, so no path that has one is under it.
pub fn is_under(path: &Path, roots: &[PathBuf]) -> bool {
    roots.iter().any(|root| {
        path.strip_prefix(root).is_ok_and(|rest| {
            rest.components()
                .all(|component| matches!(component, Component::Normal(_)))
        })
    })
}

/// The roots that exist, as real paths.
fn real_roots(roots: &[PathBuf]) -> Vec<PathBuf> {
    roots
        .iter()
        .filter(|root| root.is_absolute())
        .filter_map(|root| root.canonicalize().ok())
        .collect()
}

/// Opens `requested` if it is a regular file under one of `roots`.
pub fn open(roots: &[PathBuf], requested: &Path) -> Result<LocalNzb, Refused> {
    let roots = real_roots(roots);
    if roots.is_empty() || !requested.is_absolute() {
        return Err(Refused);
    }
    let real = requested.canonicalize().map_err(|_| Refused)?;
    if !is_under(&real, &roots) {
        return Err(Refused);
    }
    let file = open_unfollowed(&real).map_err(|_| Refused)?;
    let file = check(file, &roots)?;
    Ok(LocalNzb { file, shown: real })
}

/// Whether the open `file` is a regular file whose real path is under one of `roots`, which must
/// be real paths themselves. The file is the caller's again if it is.
///
/// The kernel's answer for the descriptor is the one that counts: a directory on the way to the
/// path may have been swapped for a link since the path was judged, and the descriptor then names
/// the file it really is.
pub fn check(file: File, roots: &[PathBuf]) -> Result<File, Refused> {
    let real = std::fs::read_link(through(&file)).map_err(|_| Refused)?;
    if !is_under(&real, roots) || !file.metadata().map_err(|_| Refused)?.is_file() {
        return Err(Refused);
    }
    Ok(file)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use std::io::Read;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::process::Command;

    use super::*;
    use crate::store::testing::TempDir;

    fn open_with_the_flags(path: &Path) -> std::io::Result<File> {
        OpenOptions::new()
            .read(true)
            .custom_flags(OPEN_FLAGS)
            .open(path)
    }

    /// The flags are numbers for the architecture the code is built for, so each is held to what
    /// its name says on it.
    #[test]
    fn the_flags_refuse_a_link_and_do_not_wait_for_a_fifo_and_the_file_closes_on_exec() {
        let dir = TempDir::new("local-flags");
        let file = dir.path().join("a.nzb");
        std::fs::write(&file, b"x").unwrap();
        let link = dir.path().join("link.nzb");
        symlink(&file, &link).unwrap();

        let error = open_with_the_flags(&link).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(40), "ELOOP: {error}");

        let mut opened = open_with_the_flags(&file).unwrap();
        let mut bytes = Vec::new();
        opened.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, b"x");
        let info =
            std::fs::read_to_string(format!("/proc/self/fdinfo/{}", opened.as_raw_fd())).unwrap();
        let flags = info
            .lines()
            .find_map(|line| line.strip_prefix("flags:"))
            .unwrap()
            .trim();
        let flags = u32::from_str_radix(flags, 8).unwrap();
        assert_eq!(flags & 0o4_000, 0o4_000, "O_NONBLOCK: {flags:o}");
        assert_eq!(flags & 0o2_000_000, 0o2_000_000, "O_CLOEXEC: {flags:o}");

        let fifo = dir.path().join("pipe");
        assert!(
            Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .unwrap()
                .success()
        );
        assert!(
            open_with_the_flags(&fifo).is_ok(),
            "a FIFO with no writer must not block"
        );
    }

    #[test]
    fn a_path_descriptor_is_the_link_itself_and_opens_what_nobody_may_read() {
        let dir = TempDir::new("local-path-flags");
        let file = dir.path().join("closed");
        std::fs::write(&file, b"x").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
        let link = dir.path().join("link");
        symlink(&file, &link).unwrap();

        let named = open_unfollowed_path(&link).unwrap();
        assert!(named.metadata().unwrap().file_type().is_symlink());

        let named = open_unfollowed_path(&file).unwrap();
        assert!(named.metadata().unwrap().is_file());
        std::fs::set_permissions(through(&named), std::fs::Permissions::from_mode(0o640)).unwrap();
        let mode = std::fs::symlink_metadata(&file)
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o7777, 0o640);
    }
}
