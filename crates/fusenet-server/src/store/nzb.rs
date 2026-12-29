//! The NZB files. An add stages its bytes under `nzb/tmp/` and syncs them; the writer renames the
//! file to `nzb/<content>.nzb`, syncs `nzb/`, and only then commits the job's row.

use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use fusenet::JobId;

use super::files::{self, Layout};

/// Read the queue from the independent snapshot. The live queue can already have
/// moved on by the time VACUUM finishes. Visit one content id at a time.
pub(crate) fn backup_queue(
    database: &Path,
    visit: impl FnMut(JobId) -> io::Result<()>,
) -> Result<(), super::StoreError> {
    use rusqlite::{Connection, OpenFlags};
    let db = Connection::open_with_flags(
        database,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    inspect_queue(&db, visit)
}

/// Check the snapshot before trusting even its list of queued files.
pub(crate) fn inspect_queue(
    db: &rusqlite::Connection,
    mut visit: impl FnMut(JobId) -> io::Result<()>,
) -> Result<(), super::StoreError> {
    let check: String = db.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
    if check != "ok" || db.prepare("PRAGMA foreign_key_check")?.exists([])? {
        return Err(
            io::Error::new(io::ErrorKind::InvalidData, "backup integrity check failed").into(),
        );
    }
    let mut query = db.prepare(
        "SELECT DISTINCT CASE WHEN typeof(content) = 'blob' AND length(content) = 32
         THEN lower(hex(content)) ELSE '' END
         FROM job WHERE phase != 'finished' AND content IS NOT NULL",
    )?;
    let mut rows = query.query([])?;
    while let Some(row) = rows.next()? {
        let id = JobId::from_hex(&row.get::<_, String>(0)?)
            .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidData))?;
        visit(id)?;
    }
    Ok(())
}

/// An NZB written to `nzb/tmp/` and synced: the only thing [`Store::add_job`] takes as the job's
/// file. Its name is the hash of its bytes, so the file and its content id cannot disagree.
///
/// Dropping one that was never added removes its file, so a request that is cancelled after
/// staging leaves nothing behind.
///
/// [`Store::add_job`]: super::Store::add_job
#[derive(Debug)]
pub struct StagedNzb {
    path: Option<PathBuf>,
    content: JobId,
}

impl StagedNzb {
    /// The id of the job these bytes make: the SHA-256 of the NZB.
    pub fn content(&self) -> JobId {
        self.content
    }
}

impl Drop for StagedNzb {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            let _ = fs::remove_file(path);
        }
    }
}

fn random_name() -> io::Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(io::Error::other)?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Writes `bytes` to a new private file in `nzb/tmp/` and syncs it. Blocking.
pub(super) fn stage(layout: &Layout, bytes: &[u8]) -> io::Result<StagedNzb> {
    let path = layout.tmp_dir().join(random_name()?);
    let mut file = files::create_new_private(&path)?;
    let staged = StagedNzb {
        path: Some(path),
        content: JobId::from_nzb_bytes(bytes),
    };
    file.write_all(bytes)?;
    file.sync_all()?;
    crash_point!("after_tmp_write");
    Ok(staged)
}

/// Check the directory and file through the handles used to read the NZB.
fn open_nzb(path: &Path) -> io::Result<(fs::File, usize)> {
    use crate::add::NZB_CAP;
    use rustix::fs::{Mode, OFlags, open, openat};

    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
    // Checking the directory only on startup would follow a link swapped in
    // later. Open the leaf relative to the directory we actually checked.
    let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    let dir = open(parent, flags | OFlags::DIRECTORY, Mode::empty())?;
    let file = fs::File::from(openat(dir, name, flags, Mode::empty())?);
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() > NZB_CAP as u64 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok((file, meta.len() as usize))
}

/// Read a stored NZB without trusting the name or size of a file restored from disk.
/// Blocking. Only the bytes that produced the job's id may reach the engine.
pub(crate) fn read_nzb(path: &Path, content: JobId) -> io::Result<Vec<u8>> {
    use crate::add::NZB_CAP;
    let (file, size) = open_nzb(path)?;
    let mut bytes = Vec::with_capacity(size);
    file.take(NZB_CAP as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > NZB_CAP || JobId::from_nzb_bytes(&bytes) != content {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(bytes)
}

/// Copy into an unpublished backup or a sink. The destination must be
/// discarded on error, since only the final digest proves the content id.
pub(crate) fn stream_nzb(path: &Path, content: JobId, mut out: impl Write) -> io::Result<()> {
    use sha2::{Digest, Sha256};
    let (file, size) = open_nzb(path)?;
    let mut input = file.take(size as u64 + 1);
    let mut digest = Sha256::new();
    let mut buffer = [0; 32 * 1024];
    loop {
        let n = match input.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => n,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        digest.update(&buffer[..n]);
        out.write_all(&buffer[..n])?;
    }
    if input.limit() != 1 || digest.finalize()[..] != content.as_bytes()[..] {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(())
}

/// Replace even an existing file: it may be a damaged copy from a restore.
/// Identical uploads still share one name. The writer syncs `nzb/` once per batch.
pub(super) fn publish(layout: &Layout, nzb: &mut StagedNzb) -> io::Result<()> {
    let Some(staged) = nzb.path.as_deref() else {
        return Ok(());
    };
    let target = layout.nzb_file(&nzb.content);
    fs::rename(staged, &target)?;
    crash_point!("after_nzb_rename");
    nzb.path = None;
    Ok(())
}

/// Empties `nzb/tmp/`, creating `nzb/` and it if they are missing, and makes sure both are 0700.
/// What a crash left there is an NZB no client was told about. Returns how many entries it
/// removed. Runs before the first add can stage a file.
pub(super) fn sweep(layout: &Layout) -> io::Result<usize> {
    files::prepare_private_dir(&layout.nzb_dir())?;
    let tmp = layout.tmp_dir();
    let stale = match fs::read_dir(&tmp) {
        Ok(entries) => entries.count(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => 0,
        Err(error) => return Err(error),
    };
    match fs::remove_dir_all(&tmp) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    files::create_dir_private(&tmp)?;
    files::restrict(&tmp, 0o700)?;
    files::sync_dir(&layout.nzb_dir())?;
    files::sync_dir(layout.data_dir())?;
    Ok(stale)
}
