//! Hashing a file's PAR2 slices while the download writes it, so that verification does not
//! read the file again.
//!
//! Verification needs one MD5 and one CRC32 per slice, not a hash of the whole file, and a slice
//! can be hashed as soon as every byte of it is written. Articles land at their offsets in any
//! order, so the writer keeps the ranges it has written, and the slices that a write makes whole
//! are read back, from the page cache since they were just written, and hashed on the engine's
//! pool. The writer thread only keeps the books; the hashing runs on whatever cores are free,
//! and holds no buffer of the download's.
//!
//! ```text
//!   slices:   |    0    |    1    |    2    |    3    |  4  |
//!   written:  [=========================)   [=======)        merged ranges this run wrote
//!   hashed:        0         1                                slices wholly inside a range
//! ```
//!
//! The hashes stand for a file only when they are the hashes of its final bytes: this run
//! created the file, wrote every byte of its final length exactly once, knew the slice size, and
//! hashed every slice without an error. Anything else drops them and the file is verified by
//! reading it, as before: a file an earlier run left bytes in, a file with a hole or with
//! articles that overlap, a file finished before the PAR2 index was read, a final size that
//! cuts into what was written. Once the file is in place its length and modification time are
//! kept with the hashes, and verification uses them only while the file still has both.
//!
//! The index bounds the work. Each file the set describes can stand behind one file being
//! hashed: a file is hashed only if the size its first article declared is the length of a file
//! of the set that no other file of the job has claimed, no further than that length, and its
//! hashes are kept only if it ends at that length. A claim is never given back, so the slices
//! the job hashes, and the hashes it holds, never outgrow the slices of the set, however many
//! files of the post share a length. A file that cannot claim one is verified by reading it.

use std::collections::{BTreeMap, HashMap};
use std::fs::{File, Metadata};
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::SystemTime;

use fusenet_par2::{FileHashes, RecoverySet, SliceChecksum, SliceHasher};

/// Bytes read back at a time.
const CHUNK: u64 = 256 * 1024;

/// Bytes of whole slices one job on the pool hashes at most, unless one slice is larger.
const RUN: u64 = 1024 * 1024;

/// What the PAR2 index says the files of the set are, shared by the job's writers.
#[derive(Debug)]
pub(crate) struct Layout {
    slice_size: u64,
    /// For each length a file of the set has, how many files of that length no file being
    /// hashed has claimed.
    unclaimed: HashMap<u64, AtomicU64>,
}

impl Layout {
    /// The layout of `set`, or `None` when it has no slices to hash.
    pub(crate) fn of(set: &RecoverySet) -> Option<Self> {
        Self::new(set.slice_size, set.files.iter().map(|file| file.length))
    }

    /// The layout of a set of files of `lengths`, in slices of `slice_size` bytes.
    pub(crate) fn new(slice_size: u64, lengths: impl IntoIterator<Item = u64>) -> Option<Self> {
        if slice_size == 0 {
            return None;
        }
        let mut counts: HashMap<u64, u64> = HashMap::new();
        for length in lengths {
            *counts.entry(length).or_default() += 1;
        }
        Some(Self {
            slice_size,
            unclaimed: counts
                .into_iter()
                .map(|(length, count)| (length, AtomicU64::new(count)))
                .collect(),
        })
    }

    /// Claims a file of the set that is `length` bytes long, if one is left.
    fn claim(&self, length: u64) -> bool {
        self.unclaimed.get(&length).is_some_and(|left| {
            left.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1))
                .is_ok()
        })
    }
}

/// What the writer hashes with: the engine's pool, and the layout once the PAR2 index has said
/// it.
pub(crate) struct Hasher {
    pool: Arc<rayon::ThreadPool>,
    layout: Option<Arc<Layout>>,
}

impl Hasher {
    pub(crate) fn new(pool: Arc<rayon::ThreadPool>) -> Self {
        Self { pool, layout: None }
    }

    /// The PAR2 index has been read. Returns whether that is news: the first layout stays.
    pub(crate) fn learn(&mut self, layout: Arc<Layout>) -> bool {
        if self.layout.is_some() {
            return false;
        }
        self.layout = Some(layout);
        true
    }

    /// Starts hashing a file this run creates, whose first article declared it `declared`
    /// bytes long, or `None` when the set already says it cannot claim a file of that length.
    pub(crate) fn start(&self, file: Arc<File>, declared: u64) -> Option<Hashing> {
        if let Some(layout) = &self.layout
            && !layout.claim(declared)
        {
            return None;
        }
        Some(Hashing::new(file, declared))
    }
}

type Hashed = (u64, io::Result<Vec<SliceChecksum>>);

/// One file's slices being hashed as its bytes are written.
pub(crate) struct Hashing {
    file: Arc<File>,
    /// The size the file's first article declared. Once the layout is known, the file has
    /// claimed a file of the set this long.
    length: u64,
    written: Ranges,
    /// Jobs sent to the pool whose result has not been taken.
    pending: u64,
    sender: Sender<Hashed>,
    results: Receiver<Hashed>,
}

impl Hashing {
    fn new(file: Arc<File>, length: u64) -> Self {
        let (sender, results) = channel();
        Self {
            file,
            length,
            written: Ranges::default(),
            pending: 0,
            sender,
            results,
        }
    }

    /// `len` bytes were written at `start`: hashes the slices they make whole. Returns false
    /// when the hashes can no longer stand for the file: the bytes overlap bytes written before,
    /// or reach past the length it claimed.
    pub(crate) fn wrote(&mut self, start: u64, len: u64, hasher: &Hasher) -> bool {
        if len == 0 {
            return true;
        }
        let end = start.saturating_add(len);
        let Some((low, high)) = self.written.add(start, end) else {
            return false;
        };
        let Some(layout) = &hasher.layout else {
            return true;
        };
        if end > self.length {
            return false;
        }
        let size = layout.slice_size;
        let first = start / size;
        let first = if first * size >= low {
            first
        } else {
            first + 1
        };
        let last = (end - 1) / size;
        let last = if (last + 1) * size <= high {
            Some(last)
        } else {
            last.checked_sub(1)
        };
        if let Some(last) = last.filter(|&last| last >= first) {
            self.hash(first * size, (last + 1) * size, hasher);
        }
        true
    }

    /// The layout has just become known: claims a file of the set and hashes the slices
    /// already whole. Returns false when there is no file to claim, or the file already reaches
    /// past it.
    pub(crate) fn catch_up(&mut self, hasher: &Hasher) -> bool {
        let Some(layout) = &hasher.layout else {
            return true;
        };
        if self.written.end() > self.length || !layout.claim(self.length) {
            return false;
        }
        let size = layout.slice_size;
        let whole: Vec<(u64, u64)> = self
            .written
            .0
            .iter()
            .map(|(&low, &high)| (low.div_ceil(size) * size, high / size * size))
            .filter(|(from, to)| from < to)
            .collect();
        for (from, to) in whole {
            self.hash(from, to, hasher);
        }
        true
    }

    /// The file is finished at `size` bytes: its hashes, if they are the hashes of exactly those
    /// bytes and `size` is the length it claimed. Waits for the slices still on the pool, so no
    /// read of the file outlives the call.
    pub(crate) fn finish(mut self, size: u64, hasher: &Hasher) -> Option<FileHashes> {
        let wanted = hasher
            .layout
            .as_ref()
            .filter(|_| size == self.length && self.written.is_exactly(size));
        if let Some(layout) = wanted
            && !size.is_multiple_of(layout.slice_size)
        {
            self.hash(size / layout.slice_size * layout.slice_size, size, hasher);
        }
        let mut runs = BTreeMap::new();
        let mut failed = false;
        for _ in 0..self.pending {
            match self.results.recv() {
                Ok((first, Ok(sums))) => {
                    runs.insert(first, sums);
                }
                _ => failed = true,
            }
        }
        let layout = wanted.filter(|_| !failed)?;
        let mut slices = Vec::new();
        for (first, sums) in runs {
            if first != slices.len() as u64 {
                return None;
            }
            slices.extend(sums);
        }
        (slices.len() as u64 == size.div_ceil(layout.slice_size)).then_some(FileHashes {
            slice_size: layout.slice_size,
            length: size,
            slices,
        })
    }

    /// Sends the slices of the bytes `from..to` to the pool, a run at a time. `from` is the
    /// start of a slice, and so is `to` unless it is the end of the file.
    fn hash(&mut self, from: u64, to: u64, hasher: &Hasher) {
        let Some(layout) = &hasher.layout else {
            return;
        };
        let size = layout.slice_size;
        let run = (RUN / size).max(1) * size;
        let mut start = from;
        while start < to {
            let stop = start.saturating_add(run).min(to);
            let file = Arc::clone(&self.file);
            let sender = self.sender.clone();
            self.pending += 1;
            hasher.pool.spawn(move || {
                let _ = sender.send((start / size, hash_slices(&file, start, stop, size)));
            });
            start = stop;
        }
    }
}

/// The checksums of the slices of the bytes `start..stop` of `file`. `start` is the start of a
/// slice; the last slice may be short, and is hashed as if padded.
fn hash_slices(
    file: &File,
    start: u64,
    stop: u64,
    slice_size: u64,
) -> io::Result<Vec<SliceChecksum>> {
    let mut buffer = vec![0; usize::try_from((stop - start).min(CHUNK)).unwrap_or(0)];
    let mut sums = Vec::new();
    let mut hasher = SliceHasher::default();
    let mut at = start;
    while at < stop {
        let take = usize::try_from(stop - at).map_or(buffer.len(), |left| left.min(buffer.len()));
        read_exact_at(file, &mut buffer[..take], at)?;
        let mut chunk = &buffer[..take];
        while !chunk.is_empty() {
            let to_boundary = slice_size - at % slice_size;
            let n = usize::try_from(to_boundary).map_or(chunk.len(), |n| n.min(chunk.len()));
            hasher.update(&chunk[..n]);
            chunk = &chunk[n..];
            at += n as u64;
            if at.is_multiple_of(slice_size) {
                sums.push(std::mem::take(&mut hasher).finish(slice_size));
            }
        }
    }
    if !stop.is_multiple_of(slice_size) {
        sums.push(hasher.finish(slice_size));
    }
    Ok(sums)
}

/// The slice hashes of a finished file, with the length and modification time the file had
/// when they were made.
#[derive(Debug)]
pub(crate) struct WrittenHashes {
    pub(crate) hashes: FileHashes,
    len: u64,
    modified: SystemTime,
}

impl WrittenHashes {
    /// `hashes` of the file now at `path`.
    pub(crate) fn of(hashes: FileHashes, path: &Path) -> Option<Self> {
        let metadata = std::fs::metadata(path).ok()?;
        Some(Self {
            len: metadata.len(),
            modified: metadata.modified().ok()?,
            hashes,
        })
    }

    /// Whether a file with `metadata` is still the file the hashes were made of.
    pub(crate) fn still_describe(&self, metadata: &Metadata) -> bool {
        metadata.len() == self.len
            && self.len == self.hashes.length
            && metadata
                .modified()
                .is_ok_and(|modified| modified == self.modified)
    }
}

/// Byte ranges, merged where they touch: start to end.
#[derive(Debug, Default)]
struct Ranges(BTreeMap<u64, u64>);

impl Ranges {
    /// Adds `start..end` and returns the merged range that holds it, or `None`, adding nothing,
    /// when it overlaps a range already there.
    fn add(&mut self, start: u64, end: u64) -> Option<(u64, u64)> {
        let before = self.0.range(..=start).next_back().map(|(&s, &e)| (s, e));
        let after = self.0.range(start..).next().map(|(&s, &e)| (s, e));
        if before.is_some_and(|(_, e)| e > start) || after.is_some_and(|(s, _)| s < end) {
            return None;
        }
        let (mut low, mut high) = (start, end);
        if let Some((s, _)) = before.filter(|&(_, e)| e == start) {
            self.0.remove(&s);
            low = s;
        }
        if let Some((s, e)) = after.filter(|&(s, _)| s == end) {
            self.0.remove(&s);
            high = e;
        }
        self.0.insert(low, high);
        Some((low, high))
    }

    /// Where the last range ends.
    fn end(&self) -> u64 {
        self.0.values().next_back().copied().unwrap_or(0)
    }

    /// Whether the ranges are exactly `0..end`.
    fn is_exactly(&self, end: u64) -> bool {
        if end == 0 {
            return self.0.is_empty();
        }
        self.0.len() == 1 && self.0.get(&0) == Some(&end)
    }
}

#[cfg(unix)]
fn read_exact_at(file: &File, buffer: &mut [u8], offset: u64) -> io::Result<()> {
    std::os::unix::fs::FileExt::read_exact_at(file, buffer, offset)
}

#[cfg(windows)]
fn read_exact_at(file: &File, mut buffer: &mut [u8], mut offset: u64) -> io::Result<()> {
    use std::os::windows::fs::FileExt;
    while !buffer.is_empty() {
        match file.seek_read(buffer, offset) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(read) => {
                buffer = &mut buffer[read..];
                offset += read as u64;
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}
