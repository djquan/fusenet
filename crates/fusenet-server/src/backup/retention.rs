//! Only a scheduled backup carries a marker bound to its original directory.
//! Protect manual and migration backups, incomplete sets and user additions.
use std::collections::BTreeMap;
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;
use std::{fs, path::Path};

use sha2::{Digest, Sha256};

use super::{BackupError, Timestamp, blocking, io_error, sync_dir, write_private};

const MARKER: &str = ".daily";

pub(super) fn mark(dir: &Path, now: Timestamp) -> Result<(), BackupError> {
    let stamp = inventory(dir, true)
        .and_then(|stamp| stamp.ok_or(io::ErrorKind::InvalidData.into()))
        .map_err(io_error("inspect", dir))?;
    let mut bytes = format!("fusenet-daily-v2 {}\n", now.secs()).into_bytes();
    bytes.extend(stamp);
    write_private(&dir.join(MARKER), &bytes)
}

// A change detector for rotation, independent of the checks of the contents
// during publication. Never read every historical database just to rotate it.
fn inventory(dir: &Path, publishing: bool) -> io::Result<Option<[u8; 32]>> {
    let meta = fs::symlink_metadata(dir)?;
    if !meta.is_dir() {
        return Ok(None);
    }
    let mut digest = Sha256::new();
    digest.update(dir.file_name().unwrap_or_default().as_encoded_bytes());
    digest.update(meta.ino().to_le_bytes());
    let mut files = BTreeMap::new();
    for item in fs::read_dir(dir)? {
        let item = item?;
        let kind = item.file_type()?;
        match item.file_name().to_str() {
            Some("unfinished") if publishing && kind.is_file() => {
                files.insert("config.toml".to_owned(), item.metadata()?);
            }
            Some("config.toml") if !publishing && kind.is_file() => {
                files.insert("config.toml".to_owned(), item.metadata()?);
            }
            Some(name @ ("fusenet.db" | "secrets.toml" | super::checksums::NAME))
                if kind.is_file() =>
            {
                files.insert(name.to_owned(), item.metadata()?);
            }
            Some(MARKER) if !publishing && kind.is_file() => {}
            Some("nzb") if kind.is_dir() => {
                files.insert("nzb".to_owned(), item.metadata()?);
                for input in fs::read_dir(item.path())? {
                    let input = input?;
                    let name = input.file_name();
                    let Some(name) = name.to_str() else {
                        return Ok(None);
                    };
                    if !input.file_type()?.is_file()
                        || name
                            .strip_suffix(".nzb")
                            .and_then(fusenet::JobId::from_hex)
                            .is_none()
                    {
                        return Ok(None);
                    }
                    files.insert(format!("nzb/{name}"), input.metadata()?);
                }
            }
            _ => return Ok(None),
        }
    }
    if !files.contains_key("config.toml") || !files.contains_key("fusenet.db") {
        return Ok(None);
    }
    for (name, meta) in files {
        digest.update(name.as_bytes());
        digest.update([0]);
        digest.update(meta.ino().to_le_bytes());
        digest.update(meta.len().to_le_bytes());
        digest.update(meta.mtime().to_le_bytes());
        digest.update(meta.mtime_nsec().to_le_bytes());
    }
    Ok(Some(digest.finalize().into()))
}

fn daily(dir: &Path) -> io::Result<Option<i64>> {
    use rustix::fs::{Mode, OFlags, open};
    if !fs::symlink_metadata(dir)?.is_dir()
        || !dir
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.starts_with("fusenet-"))
    {
        return Ok(None);
    }
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let file = match open(dir.join(MARKER), flags, Mode::empty()) {
        Ok(file) => fs::File::from(file),
        Err(rustix::io::Errno::NOENT | rustix::io::Errno::LOOP) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    if !file.metadata()?.is_file() {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    file.take(128).read_to_end(&mut bytes)?;
    let Some((header, expected)) = bytes.split_last_chunk::<32>() else {
        return Ok(None);
    };
    let Some(when) = std::str::from_utf8(header)
        .ok()
        .and_then(|s| s.strip_prefix("fusenet-daily-v2 "))
        .and_then(|s| s.strip_suffix('\n'))
        .and_then(|s| s.parse::<i64>().ok())
    else {
        return Ok(None);
    };
    Ok((inventory(dir, false)?.as_ref() == Some(expected)).then_some(when))
}

pub(crate) async fn prune(fresh: &Path, keep: u16) -> Result<(), BackupError> {
    let fresh = fresh.to_owned();
    blocking(move || {
        let Some(root) = fresh.parent() else {
            return Ok(());
        };
        let mut older = Vec::new();
        for item in fs::read_dir(root).map_err(io_error("read", root))? {
            let item = item.map_err(io_error("read", root))?;
            let dir = item.path();
            if dir != fresh
                && item
                    .file_type()
                    .map_err(io_error("inspect", &dir))?
                    .is_dir()
                && let Some(when) = daily(&dir).map_err(io_error("inspect", &dir))?
            {
                older.push((when, dir));
            }
        }
        older.sort_unstable();
        let remove = older
            .len()
            .saturating_sub(usize::from(keep.saturating_sub(1)));
        if remove > 0
            && daily(&fresh)
                .map_err(io_error("inspect", &fresh))?
                .is_none()
        {
            return Err(io_error("verify", &fresh)(
                io::ErrorKind::InvalidData.into(),
            ));
        }
        for (when, dir) in older.into_iter().take(remove) {
            if daily(&dir).map_err(io_error("inspect", &dir))? == Some(when) {
                fs::remove_dir_all(&dir).map_err(io_error("remove", &dir))?;
            }
        }
        if remove > 0 {
            sync_dir(root).map_err(io_error("sync", root))?;
        }
        Ok(())
    })
    .await
}
