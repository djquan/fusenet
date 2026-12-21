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
//! side several times faster than one at a time; the rest go when the file is finished. The
//! writer never waits for a batch: verification puts a file's hashes together when it first
//! asks for them.
//!
//! The slices no write made whole are hashed when the file is finished, from the finished file:
//! the short last slice, and any slice with a hole a lost article left. A hole reads as zeros
//! then and to verification alike, so these hashes are of the very bytes verification would
//! read, and a file with articles missing is not read again either.
//!
//! ```text
//!   slices:   |    0    |    1    |    2    |    3    |  4  |
//!   written:  [=========================)   [=======)        merged ranges this run wrote
//!   hashed:        0         1                                slices wholly inside a range
//!   finished:                          2         3       4   the rest, once the file is done
//! ```
//!
//! The hashes stand for a file only when they are the hashes of its final bytes: this run
//! created the file, wrote no byte of it twice and none past its final length, knew the slice
//! size, and hashed every slice without an error. A slice hashed as it was written is final
//! because no later write may touch it, and one hashed when the file is finished is final
//! because none comes after. Anything else drops them and the file is verified by reading it, as
//! before: a file an earlier run left bytes in, a file with articles that overlap, a file
//! finished before the PAR2 index was read, a final size other than its first article declared.
//! Once the file is in place its length and modification time are kept with the hashes, and
//! verification uses them only while the file still has both.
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
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError, channel};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use fusenet_par2::{FileHashes, RecoverySet, SliceBatch, SliceChecksum};

use crate::fsutil::read_exact_at;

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
            left.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1))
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
    pub(crate) fn start(&self, declared: u64) -> Option<Hashing> {
        if let Some(layout) = &self.layout
            && !layout.claim(declared)
        {
            return None;
        }
        Some(Hashing::new(declared))
    }
}

/// The slices of a batch, and their checksums in the same order.
type Hashed = (Vec<u64>, io::Result<Vec<SliceChecksum>>);

/// One file's slices being hashed as its bytes are written. The writer keeps the ranges written
/// ([`Ranges`]), says what each write made of them, and lends the file's handle, which only the
/// batches sent to the pool keep.
pub(crate) struct Hashing {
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
    fn new(length: u64) -> Self {
        let (sender, results) = channel();
        Self {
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
        file: &Arc<File>,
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
            self.hash(file, first..last + 1, hasher);
        }
        true
    }

    /// The layout has just become known: claims a file of the set and hashes the slices
    /// already whole of what is `written`. Returns false when there is no file to claim, or the
    /// file already reaches past it.
    pub(crate) fn catch_up(&mut self, file: &Arc<File>, written: &Ranges, hasher: &Hasher) -> bool {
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
            self.hash(file, slices, hasher);
        }
        true
    }

    /// The file is finished at `size` bytes, of which this run wrote the `written` ranges: its
    /// hashes, if `size` is the length it claimed. The slices the writes did not make whole, the
    /// short last one and any with a hole, are hashed now from the finished file, holes reading
    /// as zeros as they will to verification. Sends the last slices to the pool and returns
    /// without waiting for it, so the writer goes on with other files' writes while the batches
    /// finish.
    pub(crate) fn finish(
        mut self,
        file: &Arc<File>,
        size: u64,
        written: &Ranges,
        hasher: &Hasher,
    ) -> Option<Finished> {
        let layout = hasher.layout.as_ref().filter(|_| size == self.length)?;
        let slice_size = layout.slice_size;
        let mut next = 0;
        for (&low, &high) in &written.0 {
            self.hash(file, next..low.div_ceil(slice_size), hasher);
            next = next.max(high / slice_size);
        }
        self.hash(file, next..size.div_ceil(slice_size), hasher);
        self.send(file, hasher);
        Some(Finished::Making {
            slice_size: layout.slice_size,
            length: size,
            batches: self.pending,
            results: self.results,
        })
    }

    /// Queues the `slices`, and sends each batch they fill to the pool.
    fn hash(&mut self, file: &Arc<File>, slices: Range<u64>, hasher: &Hasher) {
        for slice in slices {
            self.waiting.push(slice);
            if self.waiting.len() == SliceBatch::lanes() {
                self.send(file, hasher);
            }
        }
    }

    /// Sends the slices waiting to the pool as one batch.
    fn send(&mut self, file: &Arc<File>, hasher: &Hasher) {
        let Some(layout) = &hasher.layout else {
            return;
        };
        if self.waiting.is_empty() {
            return;
        }
        let slices = std::mem::take(&mut self.waiting);
        let (file, sender) = (Arc::clone(file), self.sender.clone());
        let (size, length) = (layout.slice_size, self.length);
        self.pending += 1;
        hasher.pool.spawn(move || {
            let sums = SliceBatch::read(&slices, size, length, |buf, at| {
                read_exact_at(&file, buf, at)
            });
            let _ = sender.send((slices, sums));
        });
    }
}

/// A finished file's slice hashes: made, or batches the pool may still be hashing.
#[derive(Debug)]
pub(crate) enum Finished {
    Made(FileHashes),
    Making {
        slice_size: u64,
        length: u64,
        /// Batches sent to the pool, each of which sends one result.
        batches: u64,
        results: Receiver<Hashed>,
    },
}

impl From<FileHashes> for Finished {
    fn from(hashes: FileHashes) -> Self {
        Self::Made(hashes)
    }
}

impl Finished {
    fn length(&self) -> u64 {
        match self {
            Self::Made(hashes) => hashes.length,
            Self::Making { length, .. } => *length,
        }
    }

    /// The hashes, once every batch is back; `None` if one failed.
    fn wait(self) -> Option<FileHashes> {
        let (slice_size, length, batches, results) = match self {
            Self::Made(hashes) => return Some(hashes),
            Self::Making {
                slice_size,
                length,
                batches,
                results,
            } => (slice_size, length, batches, results),
        };
        let mut slices = vec![None; usize::try_from(length.div_ceil(slice_size)).ok()?];
        for _ in 0..batches {
            let (batch, sums) = receive(&results)?;
            for (slice, sum) in batch.into_iter().zip(sums.ok()?) {
                *slices.get_mut(usize::try_from(slice).ok()?)? = Some(sum);
            }
        }
        Some(FileHashes {
            slice_size,
            length,
            slices: slices.into_iter().collect::<Option<_>>()?,
        })
    }
}

/// The next batch back from the pool. Waiting on one of the pool's own threads runs the pool's
/// other jobs meanwhile, so a batch queued behind the waiting threads is never waited for
/// forever, however few threads the pool has.
fn receive(results: &Receiver<Hashed>) -> Option<Hashed> {
    loop {
        match results.try_recv() {
            Ok(hashed) => return Some(hashed),
            Err(TryRecvError::Disconnected) => return None,
            Err(TryRecvError::Empty) => {}
        }
        if rayon::yield_now() != Some(rayon::Yield::Executed) {
            match results.recv_timeout(Duration::from_millis(1)) {
                Ok(hashed) => return Some(hashed),
                Err(RecvTimeoutError::Disconnected) => return None,
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }
}

/// The slice hashes of a finished file, with the length and modification time the file had
/// when it was put in place. They are put together the first time they are asked for.
#[derive(Debug)]
pub(crate) struct WrittenHashes {
    finished: Mutex<Option<Finished>>,
    hashes: OnceLock<Option<FileHashes>>,
    length: u64,
    len: u64,
    modified: SystemTime,
}

impl WrittenHashes {
    /// The hashes `finished` is making of the file now at `path`.
    pub(crate) fn of(finished: impl Into<Finished>, path: &Path) -> Option<Self> {
        let finished = finished.into();
        let metadata = std::fs::metadata(path).ok()?;
        Some(Self {
            length: finished.length(),
            finished: Mutex::new(Some(finished)),
            hashes: OnceLock::new(),
            len: metadata.len(),
            modified: metadata.modified().ok()?,
        })
    }

    /// The hashes, waiting for the pool to finish them; `None` if a batch failed.
    pub(crate) fn hashes(&self) -> Option<&FileHashes> {
        self.hashes
            .get_or_init(|| {
                let finished = self.finished.lock().ok()?.take()?;
                finished.wait()
            })
            .as_ref()
    }

    /// Whether a file with `metadata` is still the file the hashes were made of.
    pub(crate) fn still_describe(&self, metadata: &Metadata) -> bool {
        metadata.len() == self.len
            && self.len == self.length
            && metadata
                .modified()
                .is_ok_and(|modified| modified == self.modified)
    }
}

/// Byte ranges of a file, merged where they touch or overlap: start to end.
#[derive(Debug, Default)]
pub(crate) struct Ranges(BTreeMap<u64, u64>);

impl Ranges {
    /// Adds `start..end` and returns the merged range that now holds it, and whether some of
    /// its bytes were in a range already.
    pub(crate) fn add(&mut self, start: u64, end: u64) -> ((u64, u64), bool) {
        let touching: Vec<(u64, u64)> = self
            .0
            .range(..=end)
            .rev()
            .take_while(|&(_, &high)| high >= start)
            .map(|(&low, &high)| (low, high))
            .collect();
        let (mut low, mut high, mut overlapped) = (start, end, false);
        for (from, to) in touching {
            overlapped |= from < end && start < to;
            self.0.remove(&from);
            low = low.min(from);
            high = high.max(to);
        }
        self.0.insert(low, high);
        ((low, high), overlapped)
    }

    /// Takes `start..end` out of the ranges, splitting any that reach past either end.
    pub(crate) fn remove(&mut self, start: u64, end: u64) {
        let cut: Vec<(u64, u64)> = self
            .0
            .range(..end)
            .rev()
            .take_while(|&(_, &high)| high > start)
            .map(|(&low, &high)| (low, high))
            .collect();
        for (low, high) in cut {
            self.0.remove(&low);
            if low < start {
                self.0.insert(low, start);
            }
            if high > end {
                self.0.insert(end, high);
            }
        }
    }

    /// The parts of `start..end` that no range holds, in order.
    pub(crate) fn gaps(&self, start: u64, end: u64) -> Vec<(u64, u64)> {
        if start >= end {
            return Vec::new();
        }
        let first = self
            .0
            .range(..=start)
            .next_back()
            .filter(|&(_, &high)| high > start);
        let rest = self.0.range(start.saturating_add(1)..end);
        let mut found = Vec::new();
        let mut at = start;
        for (&low, &high) in first.into_iter().chain(rest) {
            if low > at {
                found.push((at, low));
            }
            at = at.max(high);
        }
        if at < end {
            found.push((at, end));
        }
        found
    }

    /// Whether any byte of `start..end` is in a range.
    pub(crate) fn overlaps(&self, start: u64, end: u64) -> bool {
        self.0
            .range(..end)
            .next_back()
            .is_some_and(|(_, &high)| high > start)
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

#[cfg(test)]
mod tests {
    use fusenet_par2::SliceHasher;

    use super::*;

    fn ranges(of: &[(u64, u64)]) -> Ranges {
        let mut ranges = Ranges::default();
        for &(start, end) in of {
            ranges.add(start, end);
        }
        ranges
    }

    #[test]
    fn ranges_merge_where_they_touch_or_overlap_and_say_which() {
        let mut held = ranges(&[(10, 20), (30, 40)]);
        assert_eq!(held.add(20, 30), ((10, 40), false), "touching both");
        assert_eq!(held.add(50, 60), ((50, 60), false));
        assert_eq!(held.add(0, 5), ((0, 5), false));
        assert_eq!(
            held.add(35, 55),
            ((10, 60), true),
            "over the end of one and into the next"
        );
        assert_eq!(held.add(12, 13), ((10, 60), true), "inside one");
        assert_eq!(held.add(5, 10), ((0, 60), false), "filling the gap exactly");
        assert_eq!(held.0.len(), 1);
        assert!(held.is_exactly(60));
    }

    #[test]
    fn the_gaps_of_a_span_are_the_bytes_no_range_holds() {
        let held = ranges(&[(10, 20), (30, 40)]);
        assert_eq!(held.gaps(0, 50), [(0, 10), (20, 30), (40, 50)]);
        assert_eq!(held.gaps(10, 40), [(20, 30)]);
        assert_eq!(held.gaps(15, 35), [(20, 30)]);
        assert_eq!(held.gaps(12, 18), []);
        assert_eq!(held.gaps(20, 30), [(20, 30)]);
        assert_eq!(held.gaps(5, 10), [(5, 10)]);
        assert_eq!(Ranges::default().gaps(3, 9), [(3, 9)]);
        assert_eq!(held.gaps(7, 7), []);
    }

    #[test]
    fn removing_a_span_leaves_the_bytes_on_either_side_of_it() {
        let mut held = ranges(&[(10, 20), (30, 40), (50, 60)]);
        held.remove(15, 35);
        assert_eq!(held.gaps(0, 70), [(0, 10), (15, 35), (40, 50), (60, 70)]);
        held.remove(42, 48);
        assert_eq!(
            held.gaps(0, 70),
            [(0, 10), (15, 35), (40, 50), (60, 70)],
            "nothing there"
        );
        held.remove(52, 55);
        assert_eq!(held.gaps(50, 60), [(52, 55)], "inside one");
        held.remove(0, 70);
        assert_eq!(held.gaps(0, 70), [(0, 70)]);
        let mut held = ranges(&[(10, 20)]);
        held.remove(10, 20);
        held.remove(5, 5);
        assert!(held.is_exactly(0), "exactly one, and an empty span");
        let mut held = ranges(&[(0, 100)]);
        held.remove(0, 40);
        assert_eq!((held.prefix(), held.gaps(0, 100)), (0, vec![(0, 40)]));
    }

    #[test]
    fn hashes_asked_for_on_the_pools_only_thread_are_made_by_it_not_waited_for_forever() {
        const SLICE: u64 = 4096;
        let bytes: Vec<u8> = (0..100 * SLICE + 7)
            .map(|i| (i * 31 + i / 997) as u8)
            .collect();
        let length = bytes.len() as u64;
        let path = std::env::temp_dir().join(format!("fusenet-hashing-{}", std::process::id()));
        std::fs::write(&path, &bytes).unwrap();
        let pool = Arc::new(
            rayon::ThreadPoolBuilder::new()
                .num_threads(1)
                .build()
                .unwrap(),
        );
        let mut hasher = Hasher::new(Arc::clone(&pool));
        hasher.learn(Arc::new(Layout::new(SLICE, [length]).unwrap()));
        let file = Arc::new(File::open(&path).unwrap());
        // Everything runs on the pool's one thread, so every batch is still queued behind it
        // when the hashes are asked for.
        let made = pool.install(|| {
            let mut hashing = hasher.start(length).unwrap();
            let mut written = Ranges::default();
            let (merged, _) = written.add(0, length);
            assert!(hashing.wrote(&file, 0, length, merged, &hasher));
            let finished = hashing.finish(&file, length, &written, &hasher).unwrap();
            WrittenHashes::of(finished, &path)
                .unwrap()
                .hashes()
                .cloned()
        });
        let read: Vec<SliceChecksum> = bytes
            .chunks(SLICE as usize)
            .map(|slice| {
                let mut one = SliceHasher::default();
                one.update(slice);
                one.finish(SLICE)
            })
            .collect();
        assert_eq!(made.map(|hashes| hashes.slices), Some(read));
        std::fs::remove_file(&path).unwrap();
    }
}
