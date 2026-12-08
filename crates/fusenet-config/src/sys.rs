//! File identity, modes and owners, which the writer's safety rests on (`fchown`, modes, inodes).

use std::fs::{File, Metadata, OpenOptions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;

/// `rename` answers this when the target is a mount point.
pub(crate) const EBUSY: i32 = 16;

pub(crate) fn inode(meta: &Metadata) -> u64 {
    meta.ino()
}

pub(crate) fn mtime_ns(meta: &Metadata) -> i128 {
    i128::from(meta.mtime()) * 1_000_000_000 + i128::from(meta.mtime_nsec())
}

pub(crate) fn permission_bits(meta: &Metadata) -> u32 {
    meta.mode() & 0o777
}

pub(crate) fn owner(meta: &Metadata) -> Option<(u32, u32)> {
    Some((meta.uid(), meta.gid()))
}

pub(crate) fn create_new(path: &Path, mode: u32) -> io::Result<File> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(path)
}

pub(crate) fn set_permission_bits(file: &File, mode: u32) -> io::Result<()> {
    file.set_permissions(std::fs::Permissions::from_mode(mode))
}

pub(crate) fn set_owner(file: &File, (uid, gid): (u32, u32)) -> io::Result<()> {
    std::os::unix::fs::fchown(file, Some(uid), Some(gid))
}

pub(crate) fn create_private_dirs(path: &Path) -> io::Result<()> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
}

pub(crate) fn readable_by_others(meta: &Metadata) -> bool {
    meta.mode() & 0o044 != 0
}
