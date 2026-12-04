//! Hashing a file's PAR2 slices while the download writes it, so that verification does not
//! read the file again.
//!
//! Verification needs one MD5 and one CRC32 per slice, not a hash of the whole file, and a slice
//! can be hashed as soon as every byte of it is written. Articles land at their offsets in any
//! order, so the writer keeps the ranges it has written, and the slices that a write makes whole
//! are read back, from the page cache since they were just written, and hashed on the engine's
//! pool. The writer thread only keeps the books; the hashing runs on whatever cores are free,
//! and holds no buffer of the download's. Whole slices wait until there are
//! [`SliceBatch::lanes`] of them and go to the pool together, since a batch hashes them side by
//! side several times faster than one at a time; the rest go when the file is finished.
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
//!
//! No file shorter than one slice is hashed: verification checks it by its bytes alone, while
//! its slice's hashes would cost a slice of padding, up to 256 MiB for a few bytes.

use std::collections::{BTreeMap, HashMap};
use std::fs::{File, Metadata};
use std::io;
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::SystemTime;

use fusenet_par2::{FileHashes, RecoverySet, SliceBatch, SliceChecksum};

use crate::fsutil::read_exact_at;

/// Bytes a batch reads back at a time, shared by its slices.
const READ: u64 = 1024 * 1024;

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

    /// The layout of a set of files of `lengths`, in slices of `slice_size` bytes. Files that
    /// hashes cannot stand for are left out, so no file claims one.
    pub(crate) fn new(slice_size: u64, lengths: impl IntoIterator<Item = u64>) -> Option<Self> {
        if slice_size == 0 {
            return None;
        }
        let mut counts: HashMap<u64, u64> = HashMap::new();
        for length in lengths
            .into_iter()
            .filter(|&length| FileHashes::can_stand_for(slice_size, length))
        {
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

/// The slices of a batch, and their checksums in the same order.
type Hashed = (Vec<u64>, io::Result<Vec<SliceChecksum>>);

/// One file's slices being hashed as its bytes are written. The writer keeps the ranges written
/// ([`Ranges`]) and says what each write made of them.
pub(crate) struct Hashing {
    file: Arc<File>,
    /// The size the file's first article declared. Once the layout is known, the file has
    /// claimed a file of the set this long.
    length: u64,
    /// Whole slices not yet sent to the pool: fewer than a batch.
    waiting: Vec<u64>,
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
            waiting: Vec::new(),
            pending: 0,
            sender,
            results,
        }
    }

    /// The bytes `start..end` were written, which made the written range `low..high`: hashes
    /// the slices they make whole. Returns false when the hashes can no longer stand for the
    /// file: the bytes reach past the length it claimed.
    pub(crate) fn wrote(
        &mut self,
        start: u64,
        end: u64,
        (low, high): (u64, u64),
        hasher: &Hasher,
    ) -> bool {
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
            self.hash(first..last + 1, hasher);
        }
        true
    }

    /// The layout has just become known: claims a file of the set and hashes the slices
    /// already whole of what is `written`. Returns false when there is no file to claim, or the
    /// file already reaches past it.
    pub(crate) fn catch_up(&mut self, written: &Ranges, hasher: &Hasher) -> bool {
        let Some(layout) = &hasher.layout else {
            return true;
        };
        if written.end() > self.length || !layout.claim(self.length) {
            return false;
        }
        let size = layout.slice_size;
        let whole: Vec<Range<u64>> = written
            .0
            .iter()
            .map(|(&low, &high)| low.div_ceil(size)..high / size)
            .collect();
        for slices in whole {
            self.hash(slices, hasher);
        }
        true
    }

    /// The file is finished at `size` bytes, of which this run wrote each `exactly` once and
    /// nothing else: its hashes, if they are the hashes of exactly those bytes and `size` is the
    /// length it claimed. Waits for the slices still on the pool, so no read of the file
    /// outlives the call.
    pub(crate) fn finish(
        mut self,
        size: u64,
        exactly: bool,
        hasher: &Hasher,
    ) -> Option<FileHashes> {
        let wanted = hasher
            .layout
            .as_ref()
            .filter(|_| size == self.length && exactly);
        if let Some(layout) = wanted {
            if !size.is_multiple_of(layout.slice_size) {
                let tail = size / layout.slice_size;
                self.hash(tail..tail + 1, hasher);
            }
            self.send(hasher);
        }
        let mut hashed = Vec::new();
        let mut failed = false;
        for _ in 0..self.pending {
            match self.results.recv() {
                Ok((slices, Ok(sums))) => hashed.extend(slices.into_iter().zip(sums)),
                _ => failed = true,
            }
        }
        let layout = wanted.filter(|_| !failed)?;
        let mut slices = vec![None; usize::try_from(size.div_ceil(layout.slice_size)).ok()?];
        for (slice, sum) in hashed {
            *slices.get_mut(usize::try_from(slice).ok()?)? = Some(sum);
        }
        Some(FileHashes {
            slice_size: layout.slice_size,
            length: size,
            slices: slices.into_iter().collect::<Option<_>>()?,
        })
    }

    /// Queues the `slices`, and sends each batch they fill to the pool.
    fn hash(&mut self, slices: Range<u64>, hasher: &Hasher) {
        for slice in slices {
            self.waiting.push(slice);
            if self.waiting.len() == SliceBatch::lanes() {
                self.send(hasher);
            }
        }
    }

    /// Sends the slices waiting to the pool as one batch.
    fn send(&mut self, hasher: &Hasher) {
        let Some(layout) = &hasher.layout else {
            return;
        };
        if self.waiting.is_empty() {
            return;
        }
        let slices = std::mem::take(&mut self.waiting);
        let (file, sender) = (Arc::clone(&self.file), self.sender.clone());
        let (size, length) = (layout.slice_size, self.length);
        self.pending += 1;
        hasher.pool.spawn(move || {
            let sums = hash_slices(&file, &slices, size, length);
            let _ = sender.send((slices, sums));
        });
    }
}

/// The checksums of the `slices` of `file`, which is `length` bytes long. Each slice is hashed
/// as if padded with zeros to `slice_size`, as the bytes past the end of the file read here.
fn hash_slices(
    file: &File,
    slices: &[u64],
    slice_size: u64,
    length: u64,
) -> io::Result<Vec<SliceChecksum>> {
    let share = (READ / slices.len().max(1) as u64 / 64 * 64).max(64);
    let width = usize::try_from(slice_size.min(share)).unwrap_or(0);
    let mut buffer = vec![0; slices.len() * width];
    let mut batch = SliceBatch::new(slices.len());
    let mut done = 0;
    while done < slice_size {
        let n = usize::try_from(slice_size - done).map_or(width, |left| left.min(width));
        let lanes = &mut buffer[..slices.len() * n];
        for (lane, &slice) in lanes.chunks_exact_mut(n).zip(slices) {
            let at = slice * slice_size + done;
            let here = usize::try_from(length.saturating_sub(at)).map_or(n, |left| left.min(n));
            read_exact_at(file, &mut lane[..here], at)?;
            lane[here..].fill(0);
        }
        let chunks: Vec<&[u8]> = lanes.chunks_exact(n).collect();
        batch.update(&chunks);
        done += n as u64;
    }
    Ok(batch.finish(slice_size))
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

/// The byte ranges of a file that this run wrote, merged where they touch: start to end.
#[derive(Debug, Default)]
pub(crate) struct Ranges(BTreeMap<u64, u64>);

impl Ranges {
    /// Adds `start..end` and returns the merged range that holds it, or `None`, adding nothing,
    /// when it overlaps a range already there.
    pub(crate) fn add(&mut self, start: u64, end: u64) -> Option<(u64, u64)> {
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

    /// How many bytes from the start are written.
    pub(crate) fn prefix(&self) -> u64 {
        self.0.get(&0).copied().unwrap_or(0)
    }

    /// Whether the ranges are exactly `0..end`.
    pub(crate) fn is_exactly(&self, end: u64) -> bool {
        if end == 0 {
            return self.0.is_empty();
        }
        self.0.len() == 1 && self.0.get(&0) == Some(&end)
    }
}
