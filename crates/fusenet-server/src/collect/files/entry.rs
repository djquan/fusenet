//! A file name and its open parent, shared by Undo and manual import.

use std::ffi::OsStr;
use std::fs::{File, Metadata};
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path};

use rustix::fs::{
    AtFlags, Mode, RenameFlags, linkat, mkdirat, open, openat, renameat_with, unlinkat,
};
use rustix::io::Errno;

use crate::unfollowed::{FOLDER, READ, regular};

/// A rename changes ctime. Check it too except when identifying the same
/// file immediately after a move or resuming an interrupted move.
pub(crate) fn identity(info: &Metadata) -> String {
    format!(
        "{}:{}:{}:{}:{}/{}:{}",
        info.dev(),
        info.ino(),
        info.len(),
        info.mtime(),
        info.mtime_nsec(),
        info.ctime(),
        info.ctime_nsec(),
    )
}

pub(crate) fn same_after_move(before: &str, after: &str) -> bool {
    before
        .split_once('/')
        .zip(after.split_once('/'))
        .is_some_and(|(a, b)| a.0 == b.0)
}

/// Hold the parent descriptor through the move. A swapped season folder
/// or retention folder cannot redirect either end through a symlink.
pub(crate) struct Entry<'a> {
    pub(crate) folder: File,
    pub(crate) name: &'a OsStr,
}

impl<'a> Entry<'a> {
    pub(crate) fn below(root: &Path, path: &'a Path) -> io::Result<Self> {
        Self::at(open(root, FOLDER, Mode::empty())?, path, false)
    }

    pub(crate) fn file(&self) -> io::Result<File> {
        regular(openat(&self.folder, self.name, READ, Mode::empty())?)
    }

    pub(crate) fn info(&self) -> io::Result<Metadata> {
        self.file()?.metadata()
    }

    pub(crate) fn moved_here(&self, before: &str) -> bool {
        self.info()
            .is_ok_and(|info| same_after_move(before, &identity(&info)))
    }

    pub(crate) fn sync_folder(&self) -> io::Result<()> {
        match self.folder.sync_all() {
            Err(error) if crate::collect::files::has_no(&error) => Ok(()),
            other => other,
        }
    }

    pub(crate) fn publish(&self, to: &Entry<'_>) -> io::Result<()> {
        match renameat_with(
            &self.folder,
            self.name,
            &to.folder,
            to.name,
            RenameFlags::NOREPLACE,
        ) {
            Ok(()) => {}
            Err(Errno::INVAL | Errno::NOSYS | Errno::NOTSUP) => {
                linkat(
                    &self.folder,
                    self.name,
                    &to.folder,
                    to.name,
                    AtFlags::empty(),
                )?;
                unlinkat(&self.folder, self.name, AtFlags::empty())?;
            }
            Err(error) => return Err(error.into()),
        }
        Ok(())
    }

    /// Walk down from a checked, held library or incoming folder.
    /// Only the destination below the existing library root can be made.
    pub(crate) fn at(mut folder: OwnedFd, path: &'a Path, create: bool) -> io::Result<Self> {
        let invalid = io::ErrorKind::InvalidInput;
        for part in path.parent().ok_or(invalid)?.components() {
            let Component::Normal(name) = part else {
                return Err(invalid.into());
            };
            if create {
                match mkdirat(&folder, name, Mode::from_raw_mode(0o777)) {
                    Ok(()) | Err(Errno::EXIST) => {}
                    Err(error) => return Err(error.into()),
                }
            }
            folder = openat(&folder, name, FOLDER, Mode::empty())?;
        }
        Ok(Self {
            folder: File::from(folder),
            name: path.file_name().ok_or(invalid)?,
        })
    }
}

/// A filesystem without unnamed writable files cannot safely do this handoff.
#[cfg(target_os = "linux")]
pub(crate) fn stage(
    from: &Entry<'_>,
    to: &Entry<'_>,
    expected: &str,
    size: u64,
) -> io::Result<File> {
    use rustix::fs::{OFlags, fstatvfs};
    use std::io::Read;

    let mut source = from.file()?;
    if identity(&source.metadata()?) != expected {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let space = fstatvfs(&to.folder)?;
    if space.f_bavail.saturating_mul(space.f_frsize) < size {
        return Err(io::ErrorKind::StorageFull.into());
    }
    let mut file = File::from(openat(
        &to.folder,
        ".",
        OFlags::TMPFILE | OFlags::WRONLY | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o666),
    )?);
    let count = io::copy(&mut source.by_ref().take(size.saturating_add(1)), &mut file)?;
    if count != size || identity(&source.metadata()?) != expected {
        return Err(io::ErrorKind::InvalidData.into());
    }
    file.sync_all()?;
    Ok(file)
}

#[cfg(target_os = "linux")]
pub(crate) fn publish_copy(file: &File, to: &Entry<'_>) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    // Only follow our own held descriptor. linkat refuses an existing name.
    let name = format!("/proc/self/fd/{}", file.as_raw_fd());
    linkat(
        rustix::fs::CWD,
        name,
        &to.folder,
        to.name,
        AtFlags::SYMLINK_FOLLOW,
    )?;
    Ok(())
}
