//! A filesystem's free space, taken by one test at a time.
//!
//! A test that needs a job the disk "cannot hold" has to change the free space, and free space
//! belongs to the whole filesystem: every other test and process on the machine reads and writes
//! it too. [`DiskFiller`] takes a lock on the filesystem first, so that at most one filler exists
//! at any moment, and then fills a measured part of what is free. The size a job must list to
//! need more than is free, and to need less once the filler is gone, is read after the filling,
//! so it holds however much the other tests had used before.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// The most a filler holds. A quarter of the free space is the other bound, so a small
/// filesystem keeps room for the rest of the tests.
pub const MOST_FILLED: u64 = 768 << 20;

const LOCK_NAME: &str = "fusenet-disk-filler.lock";

/// A file that holds space on a filesystem, and the lock that keeps any other [`DiskFiller`]
/// off that filesystem until it is dropped. The file is removed when it is dropped, or at
/// [`release`](DiskFiller::release).
#[derive(Debug)]
pub struct DiskFiller {
    file: PathBuf,
    before: u64,
    filled: u64,
    claim: u64,
    _lock: File,
}

impl DiskFiller {
    /// Waits for the lock in `shared`, a directory on the filesystem that every test of the
    /// machine uses (`/dev/shm` for the tests that use it), then writes `filler.bin` in `dir`,
    /// on the same filesystem, with the smaller of [`MOST_FILLED`] and a quarter of what is free.
    /// Blocks while another filler exists, so call it from `spawn_blocking` in async code.
    pub fn fill(shared: &Path, dir: &Path) -> io::Result<Self> {
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(shared.join(LOCK_NAME))?;
        lock.lock()?;
        let before = fs4::available_space(dir)?;
        let filled = MOST_FILLED.min(before / 4);
        let file = dir.join("filler.bin");
        let mut out = File::create(&file)?;
        let block = vec![1u8; 1 << 20];
        let mut left = filled;
        while left > 0 {
            let now = left.min(block.len() as u64);
            out.write_all(&block[..usize::try_from(now).unwrap_or(block.len())])?;
            left -= now;
        }
        out.sync_all()?;
        let claim = fs4::available_space(dir)? + filled / 2;
        Ok(Self {
            file,
            before,
            filled,
            claim,
            _lock: lock,
        })
    }

    /// The bytes a job must need to be too big while the filler exists, and to fit when it is
    /// gone: what was free with the filler, plus half of the filler. Other tests and processes
    /// may use or free up to half the filler's size meanwhile, in either direction.
    pub fn claim(&self) -> u64 {
        self.claim
    }

    /// Free bytes sampled under the lock when sizing this filler.
    pub fn available_before(&self) -> u64 {
        self.before
    }

    /// The bytes the filler holds.
    pub fn filled(&self) -> u64 {
        self.filled
    }

    /// Gives the space back. The lock stays until the filler is dropped.
    pub fn release(&self) -> io::Result<()> {
        match fs::remove_file(&self.file) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }
}

impl Drop for DiskFiller {
    fn drop(&mut self) {
        let _ = self.release();
    }
}
