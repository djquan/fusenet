//! The NZB files. An add stages its bytes under `nzb/tmp/` and syncs them; the writer renames the
//! file to `nzb/<content>.nzb`, syncs `nzb/`, and only then commits the job's row.

use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;

use fusenet::JobId;

use super::files::{self, Layout};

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

/// Moves a staged NZB to its content-addressed name. Identical bytes share one file, so a content
/// that is published already costs the staged copy its removal and nothing else. The writer
/// thread is the only caller, so nothing races the existence check. Not synced: the writer syncs
/// `nzb/` once for a whole batch.
pub(super) fn publish(layout: &Layout, nzb: &mut StagedNzb) -> io::Result<()> {
    let Some(staged) = nzb.path.as_deref() else {
        return Ok(());
    };
    let target = layout.nzb_file(&nzb.content);
    if target.try_exists()? {
        fs::remove_file(staged)?;
    } else {
        fs::rename(staged, &target)?;
    }
    crash_point!("after_nzb_rename");
    nzb.path = None;
    Ok(())
}

/// Empties `nzb/tmp/`, creating `nzb/` and it if they are missing, and makes sure both are 0700.
/// What a crash left there is an NZB no client was told about. Returns how many entries it
/// removed. Runs before the first add can stage a file.
pub(super) fn sweep(layout: &Layout) -> io::Result<usize> {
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
    files::restrict(&layout.nzb_dir(), 0o700)?;
    files::restrict(&tmp, 0o700)?;
    files::sync_dir(&layout.nzb_dir())?;
    files::sync_dir(layout.data_dir())?;
    Ok(stale)
}
