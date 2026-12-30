//! Offline inspection of a finished scheduled or manual backup. Do not open
//! the store, migrate the database, resolve secrets or read a configured path.

use std::fs;
use std::io::{self, Read};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use fusenet_config::{ConfigFile, MAX_SETTINGS_BYTES, SecretSource};
use rusqlite::{Connection, OpenFlags, config::DbConfig};

use super::checksums;
use crate::store::{SCHEMA_VERSION, inspect_queue, matches_schema, stream_nzb};

/// What was present in the checked copy. No settings or identifiers leave the check.
#[derive(Debug)]
pub struct Verified {
    pub schema: u32,
    pub queued_nzbs: u64,
    pub secrets: bool,
    pub(super) password_source: bool,
    pub checksums: bool,
}

/// Never include raw TOML, database rows or a provider's secrets in a diagnostic.
#[derive(Debug, Clone, Copy, thiserror::Error)]
pub enum VerifyError {
    #[error("the backup is incomplete or has SQLite side files")]
    Incomplete,
    #[error("the saved configuration or secrets file is unreadable or invalid")]
    Settings,
    #[error("the backup database could not be read or failed its integrity checks")]
    Database,
    #[error("the database schema is newer than this version of fusenet")]
    Newer,
    #[error("a queued NZB is missing, unreadable or has different contents")]
    Queue,
    #[error("the backup checksums are unreadable or do not match the saved files")]
    Checksum,
}

pub(super) fn present(path: &Path) -> Result<bool, VerifyError> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(VerifyError::Incomplete),
    }
}

// Read only the files in the copy, even if it came from another machine.
pub(super) fn read_text(path: &Path, limit: u64) -> io::Result<String> {
    let file = super::regular_file(path)?;
    let meta = file.metadata()?;
    if meta.len() > limit {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut text = String::new();
    file.take(meta.len() + 1).read_to_string(&mut text)?;
    if text.len() as u64 != meta.len() {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(text)
}

/// A read-only open can still create a WAL index. Immutable mode forbids
/// side files. Quote every non-path byte so filenames cannot add URI options.
pub(super) fn database(path: &Path) -> rusqlite::Result<Connection> {
    use std::fmt::Write;
    let mut uri = String::from("file:");
    for &b in path.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.') {
            uri.push(char::from(b));
        } else {
            let _ = write!(uri, "%{b:02X}");
        }
    }
    uri.push_str("?immutable=1");
    let db = Connection::open_with_flags(
        uri,
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_NOFOLLOW
            | OpenFlags::SQLITE_OPEN_URI,
    )?;
    db.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)?;
    db.set_db_config(DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false)?;
    db.execute_batch("PRAGMA cell_size_check = ON; PRAGMA query_only = ON;")?;
    Ok(db)
}

/// Verify a stationary backup directory before restoring it. The check covers
/// the files in a directory backup, not media, external secrets or work files.
pub fn verify(dir: &Path) -> Result<Verified, VerifyError> {
    checked(dir, |_| {}).map(|(summary, _)| summary)
}

pub(super) fn checked(
    dir: &Path,
    mut visit: impl FnMut(fusenet::JobId),
) -> Result<(Verified, Option<checksums::Manifest>), VerifyError> {
    use VerifyError::{Database, Incomplete, Queue, Settings};
    if !dir.symlink_metadata().is_ok_and(|meta| meta.is_dir()) {
        return Err(Incomplete);
    }
    let dir = dir.canonicalize().map_err(|_| Incomplete)?;
    for file in [
        "unfinished",
        "fusenet.db-wal",
        "fusenet.db-shm",
        "fusenet.db-journal",
    ] {
        if present(&dir.join(file))? {
            return Err(Incomplete);
        }
    }
    let config = dir.join("config.toml");
    if !present(&config)? {
        return Err(Incomplete);
    }
    let secrets = dir.join("secrets.toml");
    let config = read_text(&config, MAX_SETTINGS_BYTES).map_err(|_| Settings)?;
    let secrets = present(&secrets)?
        .then(|| read_text(&secrets, MAX_SETTINGS_BYTES))
        .transpose()
        .map_err(|_| Settings)?;
    let password_source = match ConfigFile::backup_password_source(&config, secrets.as_deref())
        .map_err(|_| Settings)?
    {
        Some(SecretSource::Inline(hash)) => crate::http::auth::password::usable_hash(hash.expose()),
        Some(_) => true,
        None => false,
    };

    let path = dir.join("fusenet.db");
    if !path.symlink_metadata().is_ok_and(|meta| meta.is_file()) {
        return Err(Database);
    }
    let db = database(&path).map_err(|_| Database)?;
    let schema: u32 = db
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .map_err(|_| Database)?;
    if schema as usize > SCHEMA_VERSION {
        return Err(VerifyError::Newer);
    }
    if !matches_schema(&db, schema as usize).map_err(|_| Database)? {
        return Err(Database);
    }
    let nzbs = dir.join("nzb");
    match nzbs.symlink_metadata() {
        Ok(meta) if meta.is_dir() => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        _ => return Err(Queue),
    }
    let mut queued_nzbs = 0;
    let mut failure = Database;
    inspect_queue(&db, |content| {
        stream_nzb(&nzbs.join(format!("{content}.nzb")), content, io::sink())
            .inspect_err(|_| failure = Queue)?;
        visit(content);
        queued_nzbs += 1;
        Ok(())
    })
    .map_err(|_| failure)?;
    let manifest = dir.join(checksums::NAME);
    let manifest = if present(&manifest)? {
        let saved = read_text(&manifest, 256).map_err(|_| VerifyError::Checksum)?;
        let expected =
            checksums::render(&path, &config, secrets.as_deref()).map_err(|_| Database)?;
        if saved != expected.text {
            return Err(VerifyError::Checksum);
        }
        Some(expected)
    } else {
        None
    };
    Ok((
        Verified {
            checksums: manifest.is_some(),
            schema,
            queued_nzbs,
            secrets: secrets.is_some(),
            password_source,
        },
        manifest,
    ))
}
