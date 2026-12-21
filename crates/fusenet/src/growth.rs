//! A file the download is writing, read while it is written.
//!
//! The writer of a file says how far from its start the file is written, each byte of that once,
//! and in the end whether the file is final with exactly those bytes. A reader reads up to there
//! and waits for more. The bytes it reads cannot change unless something writes them again or
//! the file ends at another length; the writer sees both, and then nothing read may stand.
//!
//! ```text
//!  writer thread                       Growth                     reader (the unpacker)
//!  opens the file it created ───▶ Growing { prefix: 0 }    ◀── waits while pos >= prefix
//!  writes 0..n, once each   ───▶ Growing { prefix: n }    ──▶ reads pos..n
//!  writes a byte again, or
//!  the file ends otherwise  ───▶ Spoiled                  ──▶ fails: what it read may differ
//!  finalizes, every byte once ─▶ Whole                    ──▶ reads to the end
//! ```
//!
//! A reader opens the file for itself, before the writer moves it, so a file that nobody reads
//! yet keeps no handle, growing or whole: a whole one is opened where the writer moved it.
//!
//! The writer never waits for a reader: it holds the lock only to store the prefix, and a reader
//! holds it only to look, never while it reads the file.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use crate::fsutil::read_exact_at;

#[derive(Debug, Default)]
pub(crate) struct Growth {
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Debug, Default)]
enum State {
    /// The writer has not opened the file yet.
    #[default]
    Unopened,
    /// The first `prefix` bytes of the file, which its first article said is `len` bytes long,
    /// are written, each once, and nothing writes them again unless it spoils the growth.
    Growing {
        path: PathBuf,
        len: u64,
        prefix: u64,
    },
    /// Every byte is written exactly once and the file is final at `len` bytes.
    Whole { len: u64 },
    /// What was written may change, or the rest of it may never come.
    Spoiled,
}

impl Growth {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// This run created the file at `path`, where it stays until it is whole or spoiled: its
    /// first article says it is `len` bytes long, and its first `prefix` bytes are written.
    pub(crate) fn opened(&self, path: PathBuf, len: u64, prefix: u64) {
        let mut state = self.lock();
        if matches!(*state, State::Unopened) {
            *state = State::Growing { path, len, prefix };
            self.changed.notify_all();
        }
    }

    /// The first `bytes` bytes are written, each once.
    pub(crate) fn grew(&self, bytes: u64) {
        if let State::Growing { prefix, .. } = &mut *self.lock() {
            *prefix = bytes.max(*prefix);
        }
        self.changed.notify_all();
    }

    /// Every byte of the file is written exactly once, and the file is final at the length its
    /// first article said.
    pub(crate) fn whole(&self) {
        let mut state = self.lock();
        if let State::Growing { len, .. } = std::mem::take(&mut *state) {
            *state = State::Whole { len };
        } else {
            *state = State::Spoiled;
        }
        self.changed.notify_all();
    }

    /// Nothing more may be read, and what was read may not stand, unless the file is whole.
    pub(crate) fn spoil(&self) {
        let mut state = self.lock();
        if !matches!(*state, State::Whole { .. }) {
            *state = State::Spoiled;
            self.changed.notify_all();
        }
    }

    pub(crate) fn is_whole(&self) -> bool {
        matches!(*self.lock(), State::Whole { .. })
    }

    /// Waits until the writer has opened the file. A handle of its own while the file grows, or
    /// `None` once it is whole. The lock is held meanwhile, so the writer cannot call the file
    /// whole, and then move it, before it is open.
    fn handle(&self) -> io::Result<Option<File>> {
        let mut state = self.lock();
        loop {
            match &*state {
                State::Growing { path, .. } => return File::open(path).map(Some),
                State::Whole { .. } => return Ok(None),
                State::Spoiled => return Err(spoiled()),
                State::Unopened => {}
            }
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Waits until byte `pos` may be read, or is past the end. Returns how far the file may be
    /// read from `pos`.
    fn readable(&self, pos: u64) -> io::Result<u64> {
        let mut state = self.lock();
        loop {
            match &*state {
                State::Growing { prefix, .. } if pos < *prefix => return Ok(*prefix),
                State::Growing { len, .. } if pos >= *len => return Ok(*len),
                State::Whole { len } => return Ok(*len),
                State::Spoiled => return Err(spoiled()),
                State::Unopened | State::Growing { .. } => {}
            }
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Waits until the length of the file is known.
    fn len(&self) -> io::Result<u64> {
        let mut state = self.lock();
        loop {
            match &*state {
                State::Growing { len, .. } | State::Whole { len } => return Ok(*len),
                State::Spoiled => return Err(spoiled()),
                State::Unopened => {}
            }
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

fn spoiled() -> io::Error {
    io::Error::other("the file being read was changed or will not be finished")
}

/// Reads a [`Growth`], waiting for bytes that are not written yet. Its end is the length the
/// file's first article said.
pub(crate) struct GrowingReader {
    growth: Arc<Growth>,
    file: File,
    pos: u64,
}

impl GrowingReader {
    /// Waits until the writer has opened the file, and opens it too.
    /// `None` when the file is whole already: it is read where the writer moved it.
    pub(crate) fn open(growth: Arc<Growth>) -> io::Result<Option<Self>> {
        Ok(growth.handle()?.map(|file| Self {
            growth,
            file,
            pos: 0,
        }))
    }
}

impl Read for GrowingReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        let end = self.growth.readable(self.pos)?;
        let Some(left) = end.checked_sub(self.pos).filter(|&left| left > 0) else {
            return Ok(0);
        };
        let n = usize::try_from(left).map_or(out.len(), |left| left.min(out.len()));
        read_exact_at(&self.file, &mut out[..n], self.pos)?;
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for GrowingReader {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let pos = match to {
            SeekFrom::Start(at) => Some(at),
            SeekFrom::End(by) => self.growth.len()?.checked_add_signed(by),
            SeekFrom::Current(by) => self.pos.checked_add_signed(by),
        };
        self.pos = pos.ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
        Ok(self.pos)
    }
}
