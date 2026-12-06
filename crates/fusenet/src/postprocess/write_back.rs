//! Putting unpacked files on the disk while they are being written, so that a caller that syncs
//! the results when the job ends finds them written already.
//!
//! ```text
//!   unpacking thread ── Paced::write ── every EVERY bytes and at the end ──▶ try_send(clone)
//!                                                                              │ queue of QUEUE
//!   write-back thread ◀── sync_data, one file at a time ◀──────────────────────┘
//! ```
//!
//! The unpacking thread never waits: a file handed over while the queue is full is dropped, and
//! a later sync of the same file, or the caller's own, writes what it has. `sync_data` writes
//! every dirty page of a file, so a sync that comes late covers the hand-overs it missed.

use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::thread::{self, JoinHandle};

use crate::error::JobError;

/// A file is handed over each time this many more bytes of it have been written.
pub(super) const EVERY: u64 = 64 << 20;

/// Files handed over that the thread has not reached yet.
const QUEUE: usize = 4;

type Failure = (PathBuf, io::Error);

/// A thread that syncs the files handed to it, in the order they come.
pub(super) struct WriteBack {
    queue: SyncSender<(PathBuf, File)>,
    thread: JoinHandle<Result<(), Failure>>,
}

impl WriteBack {
    pub(super) fn start() -> io::Result<Self> {
        let (queue, files) = mpsc::sync_channel(QUEUE);
        let thread = thread::Builder::new()
            .name("fusenet-write-back".into())
            .spawn(move || sync_each(&files))?;
        Ok(Self { queue, thread })
    }

    /// Hands `file`, which will be at `path`, to the thread, unless the queue is full.
    fn hand_over(&self, path: &Path, file: &File) {
        if let Ok(clone) = file.try_clone() {
            let _ = self.queue.try_send((path.to_owned(), clone));
        }
    }

    /// Waits for the thread to sync the files in its queue.
    ///
    /// # Errors
    ///
    /// The first sync that failed. Linux reports a failed write-back once, to the first sync that
    /// asks, so a caller that syncs the file again would be told it is fine.
    pub(super) fn finish(self) -> Result<(), JobError> {
        drop(self.queue);
        match self.thread.join() {
            Ok(Ok(())) => Ok(()),
            Ok(Err((path, source))) => Err(JobError::from_io(path, source)),
            Err(_) => Err(JobError::Internal("the write-back thread panicked".into())),
        }
    }
}

fn sync_each(files: &Receiver<(PathBuf, File)>) -> Result<(), Failure> {
    for (path, file) in files {
        file.sync_data().map_err(|source| (path, source))?;
    }
    Ok(())
}

/// A file being written, handed to a [`WriteBack`], if there is one, each time [`EVERY`] more
/// bytes of it have been written and once more at its [`end`](Self::end).
pub(super) struct Paced<'a> {
    file: File,
    path: &'a Path,
    write_back: Option<&'a WriteBack>,
    unsynced: u64,
}

impl<'a> Paced<'a> {
    /// `path` is where the file will be, for an error to name.
    pub(super) fn new(file: File, path: &'a Path, write_back: Option<&'a WriteBack>) -> Self {
        Self {
            file,
            path,
            write_back,
            unsynced: 0,
        }
    }

    /// The file is complete: hands over what has not been.
    pub(super) fn end(&mut self) {
        if let Some(write_back) = self.write_back
            && self.unsynced > 0
        {
            write_back.hand_over(self.path, &self.file);
            self.unsynced = 0;
        }
    }
}

impl Write for Paced<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let written = self.file.write(buf)?;
        if let Some(write_back) = self.write_back {
            self.unsynced += written as u64;
            if self.unsynced >= EVERY {
                write_back.hand_over(self.path, &self.file);
                self.unsynced = 0;
            }
        }
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}
