//! Replacing a file without losing what someone else wrote, or leaving a half-written one.
//!
//! The order is the plan's (HP22): resolve symlinks, write a temp file beside the real file,
//! fsync it, check the real file is still what was read, rename over it, fsync the directory.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::error::WriteError;
use crate::sys;

/// Maximum size of each settings file, including the local secrets file.
pub const MAX_SETTINGS_BYTES: u64 = 16 * 1024 * 1024;

/// A file's identity when it was read: `(inode, size, mtime_ns, SHA-256)`. A write is built on
/// a read, and is refused if the file is no longer the one that was read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Stamp {
    inode: u64,
    size: u64,
    mtime_ns: i128,
    sha256: [u8; 32],
}

impl Stamp {
    fn of(meta: &fs::Metadata, bytes: &[u8]) -> Self {
        Self {
            inode: sys::inode(meta),
            size: meta.len(),
            mtime_ns: sys::mtime_ns(meta),
            sha256: Sha256::digest(bytes).into(),
        }
    }
}

/// A file as it was read. Its `Debug` leaves the text out, which may hold secrets.
#[derive(Clone)]
pub(crate) struct Disk {
    pub text: String,
    pub stamp: Stamp,
}

impl std::fmt::Debug for Disk {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Disk")
            .field("bytes", &self.text.len())
            .field("stamp", &self.stamp)
            .finish()
    }
}

/// Reads `path` whole, with the stamp of what was read. `Ok(None)` if it does not exist and
/// `missing_ok`.
pub(crate) fn read(path: &Path, missing_ok: bool) -> io::Result<Option<Disk>> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(error) if missing_ok && error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let meta = file.metadata()?;
    let mut bytes = Vec::new();
    (&mut file)
        .take(MAX_SETTINGS_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_SETTINGS_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "the file is larger than 16 MiB",
        ));
    }
    let stamp = Stamp::of(&meta, &bytes);
    let text = String::from_utf8(bytes)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "the file is not UTF-8 text"))?;
    Ok(Some(Disk { text, stamp }))
}

/// `path` with every symlink in its last component followed, so a symlinked `config.toml` is
/// replaced where it really is. A link that points nowhere is followed to where the file would be.
fn real_path(path: &Path) -> io::Result<PathBuf> {
    let mut current = path.to_owned();
    for _ in 0..40 {
        match fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() => {
                let target = fs::read_link(&current)?;
                current = match current.parent() {
                    Some(parent) => parent.join(target),
                    None => target,
                };
            }
            Ok(_) => break,
            Err(error) if error.kind() == io::ErrorKind::NotFound => break,
            Err(error) => return Err(error),
        }
    }
    let name = current
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "the path names no file"))?
        .to_owned();
    let dir = match current.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };
    match fs::canonicalize(dir) {
        Ok(dir) => Ok(dir.join(name)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(current),
        Err(error) => Err(error),
    }
}

fn io_error(action: &'static str, path: &Path) -> impl FnOnce(io::Error) -> WriteError {
    let path = path.to_owned();
    move |source| WriteError::Io {
        action,
        path,
        source,
    }
}

/// Whether `error` means this process may not create files where it tried.
fn is_denied(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem
    )
}

/// What a failed `rename` over `path` says about it.
fn rename_failure(path: &Path, dir: &Path, error: io::Error) -> WriteError {
    if error.raw_os_error() == Some(sys::EBUSY) {
        WriteError::MountPoint {
            path: path.to_owned(),
        }
    } else if is_denied(&error) {
        WriteError::DirNotWritable {
            path: path.to_owned(),
            dir: dir.to_owned(),
            reason: error,
        }
    } else {
        WriteError::Io {
            action: "rename over",
            path: path.to_owned(),
            source: error,
        }
    }
}

/// A temp file that goes away unless it was renamed into place.
struct Temp(Option<PathBuf>);

impl Temp {
    fn keep(&mut self) {
        self.0 = None;
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        if let Some(path) = &self.0 {
            let _ = fs::remove_file(path);
        }
    }
}

fn unique_name(file: &str) -> Result<String, WriteError> {
    let mut random = [0u8; 8];
    getrandom::fill(&mut random).map_err(|error| WriteError::Random(error.to_string()))?;
    let suffix: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(format!(".{file}.{suffix}.tmp"))
}

/// The stamp of the file at `real` now, or `None` if there is none.
fn current(real: &Path) -> io::Result<Option<Stamp>> {
    Ok(read(real, true)?.map(|disk| disk.stamp))
}

/// Refuses with [`WriteError::Changed`] unless the file at `path` is `expected` now (`None`: it
/// does not exist).
pub(crate) fn check_unchanged(path: &Path, expected: Option<&Stamp>) -> Result<(), WriteError> {
    let real = real_path(path).map_err(io_error("resolve", path))?;
    if current(&real).map_err(io_error("read", &real))?.as_ref() == expected {
        Ok(())
    } else {
        Err(WriteError::Changed { path: real })
    }
}

/// Writes `bytes` to `path`, a file that was last read as `expected` (`None`: it did not
/// exist). Refuses with [`WriteError::Changed`] if it is not that now. Returns the stamp of the
/// file as written.
pub(crate) fn replace(
    path: &Path,
    bytes: &[u8],
    expected: Option<&Stamp>,
) -> Result<Stamp, WriteError> {
    let real = real_path(path).map_err(io_error("resolve", path))?;
    let changed = || WriteError::Changed { path: real.clone() };
    let dir = real
        .parent()
        .ok_or_else(|| {
            io_error("find the directory of", &real)(io::ErrorKind::InvalidInput.into())
        })?
        .to_owned();
    let file_name = real
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let denied = |reason: io::Error| WriteError::DirNotWritable {
        path: real.clone(),
        dir: dir.clone(),
        reason,
    };

    let created_dirs = !dir.exists();
    if created_dirs {
        if expected.is_some() {
            return Err(changed());
        }
        sys::create_private_dirs(&dir).map_err(|error| {
            if is_denied(&error) {
                denied(error)
            } else {
                io_error("create the directory", &dir)(error)
            }
        })?;
    }
    if current(&real).map_err(io_error("read", &real))?.as_ref() != expected {
        return Err(changed());
    }

    let original = fs::metadata(&real).ok();
    let mode = original
        .as_ref()
        .map_or(0o600, |meta| sys::permission_bits(meta) & 0o600);
    let temp_path = dir.join(unique_name(&file_name)?);
    let mut file = sys::create_new(&temp_path, mode).map_err(|error| {
        if is_denied(&error) {
            denied(error)
        } else {
            io_error("create", &temp_path)(error)
        }
    })?;
    let mut temp = Temp(Some(temp_path.clone()));
    sys::set_permission_bits(&file, mode).map_err(io_error("set the mode of", &temp_path))?;
    if let Some(owner) = original.as_ref().and_then(sys::owner) {
        let own = file.metadata().ok().and_then(|meta| sys::owner(&meta));
        if let Err(reason) = sys::set_owner(&file, owner)
            && own.map(|(uid, _)| uid) != Some(owner.0)
        {
            return Err(WriteError::Owner { path: real, reason });
        }
    }
    file.write_all(bytes)
        .map_err(io_error("write", &temp_path))?;
    file.sync_all().map_err(io_error("sync", &temp_path))?;
    let stamp = Stamp::of(
        &file.metadata().map_err(io_error("stat", &temp_path))?,
        bytes,
    );

    if current(&real).map_err(io_error("read", &real))?.as_ref() != expected {
        return Err(changed());
    }
    fs::rename(&temp_path, &real).map_err(|error| rename_failure(&real, &dir, error))?;
    temp.keep();
    sync_dir(&dir)?;
    if created_dirs && let Some(parent) = dir.parent() {
        sync_dir(parent)?;
    }
    Ok(stamp)
}

fn sync_dir(dir: &Path) -> Result<(), WriteError> {
    File::open(dir)
        .and_then(|dir| dir.sync_all())
        .map_err(io_error("sync the directory", dir))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rename_that_answers_busy_says_the_file_is_a_mount_point() {
        let error = io::Error::from_raw_os_error(sys::EBUSY);
        let failure = rename_failure(
            Path::new("/config/config.toml"),
            Path::new("/config"),
            error,
        );
        assert!(
            matches!(failure, WriteError::MountPoint { .. }),
            "{failure}"
        );
        let text = failure.to_string();
        assert!(
            text.contains("/config/config.toml") && text.contains("mount point"),
            "{text}"
        );
    }

    #[test]
    fn a_rename_that_is_denied_says_the_directory_is_not_writable() {
        let error = io::Error::from(io::ErrorKind::PermissionDenied);
        let failure = rename_failure(
            Path::new("/config/config.toml"),
            Path::new("/config"),
            error,
        );
        assert!(
            matches!(failure, WriteError::DirNotWritable { .. }),
            "{failure}"
        );
    }
}
