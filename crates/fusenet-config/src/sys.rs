//! What differs between Unix and the rest: file identity, modes and owners.
//!
//! The writer's safety rests on Unix (`fchown`, modes, inodes). Elsewhere it still reads and
//! writes the file, but it cannot keep an owner or a mode, and an inode is always 0.

use std::fs::{File, Metadata, OpenOptions};
use std::io;
use std::path::Path;

/// `rename` answers this when the target is a mount point.
pub(crate) const EBUSY: i32 = 16;

#[cfg(unix)]
mod imp {
    use super::*;
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};

    pub fn inode(meta: &Metadata) -> u64 {
        meta.ino()
    }

    pub fn mtime_ns(meta: &Metadata) -> i128 {
        i128::from(meta.mtime()) * 1_000_000_000 + i128::from(meta.mtime_nsec())
    }

    pub fn permission_bits(meta: &Metadata) -> u32 {
        meta.mode() & 0o777
    }

    pub fn owner(meta: &Metadata) -> Option<(u32, u32)> {
        Some((meta.uid(), meta.gid()))
    }

    pub fn create_new(path: &Path, mode: u32) -> io::Result<File> {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(path)
    }

    pub fn set_permission_bits(file: &File, mode: u32) -> io::Result<()> {
        file.set_permissions(std::fs::Permissions::from_mode(mode))
    }

    pub fn set_owner(file: &File, (uid, gid): (u32, u32)) -> io::Result<()> {
        std::os::unix::fs::fchown(file, Some(uid), Some(gid))
    }

    pub fn create_private_dirs(path: &Path) -> io::Result<()> {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(path)
    }

    pub fn readable_by_others(meta: &Metadata) -> bool {
        meta.mode() & 0o044 != 0
    }
}

#[cfg(not(unix))]
mod imp {
    use super::*;

    pub fn inode(_: &Metadata) -> u64 {
        0
    }

    pub fn mtime_ns(meta: &Metadata) -> i128 {
        meta.modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |since| since.as_nanos() as i128)
    }

    pub fn permission_bits(_: &Metadata) -> u32 {
        0o600
    }

    pub fn owner(_: &Metadata) -> Option<(u32, u32)> {
        None
    }

    pub fn create_new(path: &Path, _: u32) -> io::Result<File> {
        OpenOptions::new().write(true).create_new(true).open(path)
    }

    pub fn set_permission_bits(_: &File, _: u32) -> io::Result<()> {
        Ok(())
    }

    pub fn set_owner(_: &File, _: (u32, u32)) -> io::Result<()> {
        Ok(())
    }

    pub fn create_private_dirs(path: &Path) -> io::Result<()> {
        std::fs::create_dir_all(path)
    }

    pub fn readable_by_others(_: &Metadata) -> bool {
        false
    }
}

pub(crate) use imp::*;
