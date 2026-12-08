//! Opens a Prowlarr backup: the `prowlarr_backup_*.zip` that Prowlarr's System, Backup makes, or
//! the folder one was unzipped into. It holds `prowlarr.db`, a SQLite database, and `config.xml`.
//!
//! The backup is hostile input. A name in a zip is never made into a path: the two files that are
//! wanted are found by their exact names and copied into a private folder under names this file
//! chooses. A zip with any other name that could leave a folder, one with too many entries, and one
//! with a member that claims or turns out to be larger than the limits are refused whole.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use crate::error::ImportError;

/// The start of the name of the private folder a backup's database is copied into while it is
/// read. A process that stops mid-read leaves it, for whoever owns the parent folder to sweep.
pub const COPY_DIR_PREFIX: &str = "fusenet-import-";

/// The most a database may hold. A Prowlarr database with years of history is tens of MB.
pub const MAX_DB_BYTES: u64 = 1024 * 1024 * 1024;
/// The most `config.xml` may hold. It is a few hundred bytes.
pub const MAX_XML_BYTES: u64 = 1024 * 1024;
/// The most entries a zip may have. A backup has three.
pub const MAX_ENTRIES: usize = 1000;

const DB: &str = "prowlarr.db";
const XML: &str = "config.xml";

/// How much of a backup is read, and where its copy is made. The defaults are the constants above
/// and the system's temporary folder.
#[derive(Debug, Clone)]
pub(crate) struct Limits {
    pub db: u64,
    pub xml: u64,
    pub entries: usize,
    pub temp: PathBuf,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            db: MAX_DB_BYTES,
            xml: MAX_XML_BYTES,
            entries: MAX_ENTRIES,
            temp: std::env::temp_dir(),
        }
    }
}

/// A backup, ready to read. Its private folder is removed when it is dropped.
#[derive(Debug)]
pub struct Backup {
    dir: PathBuf,
    /// Where the copy of the database is.
    pub db: PathBuf,
    /// The text of `config.xml`, if the backup has it.
    pub config_xml: Option<String>,
}

impl Drop for Backup {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn io(path: &Path) -> impl FnOnce(std::io::Error) -> ImportError {
    let path = path.display().to_string();
    move |source| ImportError::Io { path, source }
}

fn refuse(message: impl Into<String>) -> ImportError {
    ImportError::Source(message.into())
}

/// A folder only this user can use, with a name nobody can predict.
fn private_dir(root: &Path) -> Result<PathBuf, ImportError> {
    let mut random = [0u8; 8];
    getrandom::fill(&mut random).map_err(|error| refuse(format!("no random numbers: {error}")))?;
    let suffix: String = random.iter().map(|b| format!("{b:02x}")).collect();
    let dir = root.join(format!("{COPY_DIR_PREFIX}{suffix}"));
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&dir)
        .map_err(io(&dir))?;
    Ok(dir)
}

/// Copies at most `limit` bytes of `from` to a new file at `to`, and refuses a source with more.
fn copy_limited(
    from: &mut impl Read,
    to: &Path,
    limit: u64,
    what: &str,
) -> Result<(), ImportError> {
    let mut out = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(to)
        .map_err(io(to))?;
    let copied = std::io::copy(&mut from.take(limit + 1), &mut out).map_err(io(to))?;
    out.flush().map_err(io(to))?;
    if copied > limit {
        return Err(refuse(format!(
            "{what} is larger than {} MiB, which is more than a Prowlarr backup holds",
            limit / (1024 * 1024)
        )));
    }
    Ok(())
}

fn read_limited(from: &mut impl Read, limit: u64, what: &str) -> Result<String, ImportError> {
    let mut bytes = Vec::new();
    from.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| refuse(format!("cannot read {what}: {error}")))?;
    if bytes.len() as u64 > limit {
        return Err(refuse(format!("{what} is larger than {limit} bytes")));
    }
    String::from_utf8(bytes).map_err(|_| refuse(format!("{what} is not UTF-8 text")))
}

/// Opens the backup at `path`: a zip file, or a folder.
pub fn open(path: &Path) -> Result<Backup, ImportError> {
    open_with(path, &Limits::default())
}

pub(crate) fn open_with(path: &Path, limits: &Limits) -> Result<Backup, ImportError> {
    let meta = fs::metadata(path).map_err(io(path))?;
    let dir = private_dir(&limits.temp)?;
    let mut backup = Backup {
        db: dir.join(DB),
        dir,
        config_xml: None,
    };
    if meta.is_dir() {
        from_folder(path, &mut backup, limits)?;
    } else {
        from_zip(path, &mut backup, limits)?;
    }
    Ok(backup)
}

fn from_folder(folder: &Path, backup: &mut Backup, limits: &Limits) -> Result<(), ImportError> {
    let db = folder.join(DB);
    let meta = fs::symlink_metadata(&db).map_err(|_| {
        refuse(format!(
            "{} has no {DB}; it is not a Prowlarr backup",
            folder.display()
        ))
    })?;
    if !meta.file_type().is_file() {
        return Err(refuse(format!("{} is not a plain file", db.display())));
    }
    copy_limited(
        &mut File::open(&db).map_err(io(&db))?,
        &backup.db,
        limits.db,
        DB,
    )?;
    // A database that was copied while Prowlarr ran has what it wrote last in the log beside it.
    let wal = folder.join(format!("{DB}-wal"));
    if fs::symlink_metadata(&wal).is_ok_and(|meta| meta.file_type().is_file()) {
        copy_limited(
            &mut File::open(&wal).map_err(io(&wal))?,
            &backup.dir.join(format!("{DB}-wal")),
            limits.db,
            "prowlarr.db-wal",
        )?;
    }
    let xml = folder.join(XML);
    if fs::symlink_metadata(&xml).is_ok_and(|meta| meta.file_type().is_file()) {
        backup.config_xml = Some(read_limited(
            &mut File::open(&xml).map_err(io(&xml))?,
            limits.xml,
            XML,
        )?);
    }
    Ok(())
}

/// Whether a name could leave the folder it is written in: an absolute path, a `..` step, a
/// backslash (which another system reads as a separator), a drive letter, or a NUL.
fn unsafe_name(name: &str) -> bool {
    name.starts_with('/')
        || name.contains(['\\', '\0'])
        || name.split('/').any(|part| part == "..")
        || name.as_bytes().get(1) == Some(&b':')
}

fn from_zip(path: &Path, backup: &mut Backup, limits: &Limits) -> Result<(), ImportError> {
    let file = File::open(path).map_err(io(path))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|error| {
        refuse(format!(
            "{} is neither a folder nor a zip file ({error})",
            path.display()
        ))
    })?;
    if archive.len() > limits.entries {
        return Err(refuse(format!(
            "the zip has {} entries; a Prowlarr backup has 3",
            archive.len()
        )));
    }
    let mut db_at = None;
    let mut xml_at = None;
    for index in 0..archive.len() {
        let entry = archive.by_index_raw(index).map_err(|error| {
            refuse(format!(
                "entry {} of the zip cannot be read: {error}",
                index + 1
            ))
        })?;
        let name = entry
            .name()
            .map_err(|error| {
                refuse(format!(
                    "entry {} of the zip has a name that cannot be read: {error}",
                    index + 1
                ))
            })?
            .into_owned();
        if unsafe_name(&name) {
            return Err(refuse(format!(
                "the zip has an entry named {name:?}, which could be written outside a folder; refusing it"
            )));
        }
        let slot = match name.as_str() {
            DB => &mut db_at,
            XML => &mut xml_at,
            _ => continue,
        };
        *slot = Some(index);
        let (limit, what) = if name == DB {
            (limits.db, DB)
        } else {
            (limits.xml, XML)
        };
        if entry.size() > limit {
            return Err(refuse(format!(
                "{what} in the zip claims to be {} bytes, more than the {limit} a Prowlarr backup can hold",
                entry.size()
            )));
        }
    }
    let Some(db_at) = db_at else {
        return Err(refuse(format!(
            "{} has no {DB}; it is not a Prowlarr backup",
            path.display()
        )));
    };
    let mut entry = archive
        .by_index(db_at)
        .map_err(|error| refuse(format!("{DB} in the zip cannot be read: {error}")))?;
    copy_limited(&mut entry, &backup.db, limits.db, DB)?;
    drop(entry);
    if let Some(xml_at) = xml_at {
        let mut entry = archive
            .by_index(xml_at)
            .map_err(|error| refuse(format!("{XML} in the zip cannot be read: {error}")))?;
        backup.config_xml = Some(read_limited(&mut entry, limits.xml, XML)?);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
