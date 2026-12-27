//! Only a scheduled backup carries a marker bound to its original directory.
//! Protect manual and migration backups, incomplete sets and user additions.
use std::{fs, io, path::Path};

use super::{BackupError, Timestamp, blocking, io_error, sync_dir, write_private};

const MARKER: &str = ".daily";

pub(super) fn mark(dir: &Path, now: Timestamp) -> Result<(), BackupError> {
    let name = dir.file_name().unwrap_or_default().to_string_lossy();
    let marker = format!("fusenet-daily-v1 {}\n{name}", now.secs());
    write_private(&dir.join(MARKER), marker.as_bytes())
}

fn daily(dir: &Path) -> io::Result<Option<i64>> {
    let Some(name) = dir
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| s.starts_with("fusenet-"))
    else {
        return Ok(None);
    };
    let marker = dir.join(MARKER);
    match fs::symlink_metadata(&marker) {
        Ok(m) if m.is_file() && m.len() <= 256 => {}
        Ok(_) => return Ok(None),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    }
    let bytes = fs::read(marker)?;
    let Some(when) = std::str::from_utf8(&bytes)
        .ok()
        .and_then(|s| s.strip_prefix("fusenet-daily-v1 "))
        .and_then(|s| s.split_once('\n'))
        .filter(|(_, original)| *original == name)
        .and_then(|(seconds, _)| seconds.parse::<i64>().ok())
    else {
        return Ok(None);
    };
    let mut config = false;
    let mut db = false;
    for item in fs::read_dir(dir)? {
        let item = item?;
        let kind = item.file_type()?;
        match item.file_name().to_str() {
            Some("config.toml") if kind.is_file() => config = true,
            Some("fusenet.db") if kind.is_file() => db = true,
            Some(MARKER | "secrets.toml") if kind.is_file() => {}
            Some("nzb") if kind.is_dir() => {
                for input in fs::read_dir(item.path())? {
                    let input = input?;
                    if !input.file_type()?.is_file()
                        || input
                            .file_name()
                            .to_str()
                            .and_then(|s| s.strip_suffix(".nzb"))
                            .and_then(fusenet::JobId::from_hex)
                            .is_none()
                    {
                        return Ok(None);
                    }
                }
            }
            _ => return Ok(None),
        }
    }
    Ok((config && db).then_some(when))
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
        for (_, dir) in older.into_iter().take(remove) {
            fs::remove_dir_all(&dir).map_err(io_error("remove", &dir))?;
        }
        if remove > 0 {
            sync_dir(root).map_err(io_error("sync", root))?;
        }
        Ok(())
    })
    .await
}
