use std::io::{self, Read, Seek, SeekFrom};
use std::sync::Mutex;

use crc32fast::Hasher as Crc32;
use md5::{Digest, Md5};
use rayon::prelude::*;

use crate::error::Par2Error;
use crate::ids::FileId;
use crate::md5_lanes::{self, Md5Lanes};
use crate::set::{FileDescription, RecoverySet, SliceChecksum};

/// Bytes read at a time by a file hashed as one stream.
const CHUNK: usize = 120 * 1024;

/// Bytes of each slice that [`SliceBatch::read`] reads at a time into a kept buffer. Each read
/// is a system call, and at a few KiB a call the calls alone cost a tenth of a 10 GB download's
/// CPU.
const LANE_READ: usize = 8 * 1024;

/// Read buffers of [`LANE_READ`] bytes a lane kept at most. A buffer of 128 KiB or more is
/// mapped on its own, and glibc raises its mmap threshold when one is freed, after which every
/// thread's arena keeps the buffers it frees; so these are made once and never freed, and a
/// batch that finds them all in use reads through a buffer of less than 128 KiB. Two cover
/// what a download hashes at once nearly always; one more for every batch that ever ran at
/// the same time cost 1.5 MB of the clean post's peak.
const KEPT: usize = 2;

/// The kept read buffers: how many were made, and those no batch is using.
static KEPT_BUFFERS: Mutex<(usize, Vec<Vec<u8>>)> = Mutex::new((0, Vec::new()));

/// A buffer a batch reads into: a kept one, given back when dropped, or a small one.
struct ReadBuffer {
    bytes: Vec<u8>,
    kept: bool,
}

impl ReadBuffer {
    fn take() -> Self {
        let kept = KEPT_BUFFERS.lock().ok().and_then(|mut kept| {
            let (made, free) = &mut *kept;
            free.pop().or_else(|| {
                (*made < KEPT).then(|| {
                    *made += 1;
                    vec![0; md5_lanes::lanes() * LANE_READ]
                })
            })
        });
        match kept {
            Some(bytes) => Self { bytes, kept: true },
            None => Self {
                bytes: vec![0; CHUNK],
                kept: false,
            },
        }
    }
}

impl Drop for ReadBuffer {
    fn drop(&mut self) {
        if self.kept
            && let Ok(mut kept) = KEPT_BUFFERS.lock()
        {
            kept.1.push(std::mem::take(&mut self.bytes));
        }
    }
}
static ZEROS: [u8; 64 * 1024] = [0; 64 * 1024];

/// Hashes one slice as its bytes go by, the way a set's checksums are made: the slice's bytes,
/// then zeros up to the slice size.
#[derive(Debug, Clone, Default)]
pub struct SliceHasher {
    crc: Crc32,
    md5: Md5,
    len: u64,
}

impl SliceHasher {
    /// Adds the next bytes of the slice.
    pub fn update(&mut self, bytes: &[u8]) {
        self.crc.update(bytes);
        self.md5.update(bytes);
        self.len += bytes.len() as u64;
    }

    /// The checksum of the bytes added, padded with zeros to `slice_size`. The padding is hashed
    /// like the bytes, so this costs `slice_size` bytes of hashing however few were added.
    #[must_use]
    pub fn finish(mut self, slice_size: u64) -> SliceChecksum {
        let mut pad = slice_size.saturating_sub(self.len);
        while pad > 0 {
            let n = usize::try_from(pad).map_or(ZEROS.len(), |p| p.min(ZEROS.len()));
            self.crc.update(&ZEROS[..n]);
            self.md5.update(&ZEROS[..n]);
            pad -= n as u64;
        }
        SliceChecksum {
            md5: self.md5.finalize().into(),
            crc32: self.crc.finalize(),
        }
    }

    /// Whether the bytes added are a file shorter than one slice as its set describes it: they
    /// have the MD5 `hash` the set gives the whole file and, padded to `slice_size`, the CRC32
    /// of its one slice. Neither hashes the padding.
    fn matches_short_file(self, slice_size: u64, hash: &[u8; 16], slice: &SliceChecksum) -> bool {
        let pad = slice_size - self.len;
        <[u8; 16]>::from(self.md5.finalize()) == *hash
            && crc_with_zeros(self.crc, pad) == slice.crc32
    }
}

/// Hashes up to [`SliceBatch::lanes`] slices at once, each the way [`SliceHasher`] hashes one,
/// in a fraction of the time per byte: their MD5s, which cost the most, run side by side (see
/// [`crate::md5_lanes`]).
#[derive(Debug, Clone)]
pub struct SliceBatch {
    md5: Md5Lanes,
    crcs: Vec<Crc32>,
    len: u64,
}

impl SliceBatch {
    /// Slices one batch hashes at most on this machine: 8, or more with wider vectors.
    #[must_use]
    pub fn lanes() -> usize {
        md5_lanes::lanes()
    }

    /// For `slices` slices, at most [`Self::lanes`].
    #[must_use]
    pub fn new(slices: usize) -> Self {
        let slices = slices.min(Self::lanes());
        Self {
            md5: Md5Lanes::new(slices),
            crcs: vec![Crc32::new(); slices],
            len: 0,
        }
    }

    /// Adds the next bytes of every slice: one chunk per slice in order, all of one length.
    pub fn update(&mut self, chunks: &[&[u8]]) {
        self.md5.update(chunks);
        for (crc, chunk) in self.crcs.iter_mut().zip(chunks) {
            crc.update(chunk);
        }
        self.len += chunks.first().map_or(0, |chunk| chunk.len() as u64);
    }

    /// The checksum of each of the `slices` of a file `length` bytes long, at most
    /// [`Self::lanes`] of them, its bytes past `length` zeros as a short slice's padding is.
    /// `read_exact_at(buf, offset)` fills `buf` with the file's bytes at `offset`. The slices are
    /// read side by side, each its share of the read buffer at a time.
    ///
    /// # Errors
    ///
    /// The first error of `read_exact_at`.
    pub fn read(
        slices: &[u64],
        slice_size: u64,
        length: u64,
        read_exact_at: impl FnMut(&mut [u8], u64) -> io::Result<()>,
    ) -> io::Result<Vec<SliceChecksum>> {
        let mut buffer = ReadBuffer::take();
        Self::read_through(&mut buffer.bytes, slices, slice_size, length, read_exact_at)
    }

    /// [`Self::read`] through `buffer`, which holds at least 64 bytes of each slice.
    fn read_through(
        buffer: &mut [u8],
        slices: &[u64],
        slice_size: u64,
        length: u64,
        mut read_exact_at: impl FnMut(&mut [u8], u64) -> io::Result<()>,
    ) -> io::Result<Vec<SliceChecksum>> {
        let slices = &slices[..slices.len().min(Self::lanes())];
        let share = (buffer.len() / slices.len().max(1) / 64 * 64).max(64);
        let width = usize::try_from(slice_size).map_or(share, |size| size.min(share));
        let mut batch = Self::new(slices.len());
        let mut done = 0;
        while done < slice_size {
            let n = usize::try_from(slice_size - done).map_or(width, |left| left.min(width));
            let lanes = &mut buffer[..slices.len() * n];
            for (lane, &slice) in lanes.chunks_exact_mut(n).zip(slices) {
                let at = slice * slice_size + done;
                let here = usize::try_from(length.saturating_sub(at)).map_or(n, |left| left.min(n));
                read_exact_at(&mut lane[..here], at)?;
                lane[here..].fill(0);
            }
            let chunks: Vec<&[u8]> = lanes.chunks_exact(n).collect();
            batch.update(&chunks);
            done += n as u64;
        }
        Ok(batch.finish(slice_size))
    }

    /// The checksum of each slice, its bytes padded with zeros to `slice_size`.
    #[must_use]
    pub fn finish(mut self, slice_size: u64) -> Vec<SliceChecksum> {
        let pad = slice_size.saturating_sub(self.len);
        let mut left = pad;
        while left > 0 {
            let n = usize::try_from(left).map_or(ZEROS.len(), |p| p.min(ZEROS.len()));
            self.md5.update(&vec![&ZEROS[..n]; self.crcs.len()]);
            left -= n as u64;
        }
        self.md5
            .finish()
            .into_iter()
            .zip(self.crcs)
            .map(|(md5, crc)| SliceChecksum {
                md5,
                crc32: crc_with_zeros(crc, pad),
            })
            .collect()
    }
}

/// The CRC32 of the bytes `crc` has seen followed by `zeros` zero bytes, in time logarithmic in
/// `zeros`: runs of zeros twice as long as the last are appended by combining CRCs.
fn crc_with_zeros(mut crc: Crc32, zeros: u64) -> u32 {
    let mut run = Crc32::new();
    run.update(&ZEROS);
    let mut runs = zeros / ZEROS.len() as u64;
    while runs > 0 {
        if runs & 1 == 1 {
            crc.combine(&run);
        }
        let same = run.clone();
        run.combine(&same);
        runs >>= 1;
    }
    let rest = usize::try_from(zeros % ZEROS.len() as u64).unwrap_or(0);
    crc.update(&ZEROS[..rest]);
    crc.finalize()
}

/// The checksum of every slice of a file, made while the file was written, so that verifying it
/// needs no second read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileHashes {
    /// The slice size the file was cut into.
    pub slice_size: u64,
    /// The file's length.
    pub length: u64,
    /// One per slice in order, each made by a [`SliceHasher`].
    pub slices: Vec<SliceChecksum>,
}

impl FileHashes {
    /// Whether slice hashes can stand for a file of `length` bytes in a set of `slice_size`. A
    /// file shorter than one slice is checked by hashes of its bytes alone, not its padded
    /// slice, so slice hashes never stand for it.
    #[must_use]
    pub fn can_stand_for(slice_size: u64, length: u64) -> bool {
        length >= slice_size
    }

    /// Whether the hashes were made with the layout `file` has in a set of `slice_size`, so that
    /// [`RecoverySet::verify_with`] checks the file by them without reading it.
    #[must_use]
    pub fn fit(&self, slice_size: u64, file: &FileDescription) -> bool {
        Self::can_stand_for(slice_size, file.length)
            && self.slice_size == slice_size
            && self.length == file.length
            && self.slices.len() == file.slices.len()
    }

    /// What reading the file these hashes were made from would find, if they were made with the
    /// layout `file` has in a set of `slice_size`; `None` if they were not.
    fn status(&self, slice_size: u64, file: &FileDescription) -> Option<FileStatus> {
        if !self.fit(slice_size, file) {
            return None;
        }
        let bad_slices: Vec<u32> = self
            .slices
            .iter()
            .zip(&file.slices)
            .enumerate()
            .filter(|(_, (made, expected))| made != expected)
            .map(|(index, _)| slice_index(index))
            .collect();
        Some(if bad_slices.is_empty() {
            FileStatus::Complete
        } else {
            FileStatus::Damaged {
                bad_slices,
                oversize: false,
            }
        })
    }
}

/// What [`RecoverySet::verify_with`] checks a file of the set by.
#[derive(Debug)]
pub enum Source<'h, R> {
    /// The file does not exist: every slice of it is lost.
    Missing,
    /// The file's content.
    Read(R),
    /// Hashes made of the file's content, and the content, which is read only if the hashes were
    /// made with another length or slice size than the set's. The caller vouches that the file
    /// has not changed since the hashes were made.
    Hashed(&'h FileHashes, R),
}

/// The result of checking one file that exists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileStatus {
    /// Every slice matches and the file has the expected length.
    Complete,
    /// Some slices do not match, or the file is the wrong length.
    Damaged {
        /// Indexes of the bad slices, ascending. A slice is bad when its hashes differ or when
        /// the file ends before all of its bytes. Empty only when `oversize` is set.
        bad_slices: Vec<u32>,
        /// The file holds bytes past its expected length. Every slice may still match; the
        /// excess has to be cut off.
        oversize: bool,
    },
}

/// The state of one file of the set in a [`DamageReport`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileState {
    /// Every slice matches and the file has the expected length.
    Complete,
    /// Some slices do not match, or the file is the wrong length. See [`FileStatus::Damaged`].
    Damaged {
        /// Indexes of the bad slices, ascending.
        bad_slices: Vec<u32>,
        /// The file holds bytes past its expected length.
        oversize: bool,
    },
    /// No reader was supplied: every slice of the file is lost.
    Missing,
}

impl From<FileStatus> for FileState {
    fn from(status: FileStatus) -> Self {
        match status {
            FileStatus::Complete => Self::Complete,
            FileStatus::Damaged {
                bad_slices,
                oversize,
            } => Self::Damaged {
                bad_slices,
                oversize,
            },
        }
    }
}

/// What verification found, for every file of the set in Main-packet order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DamageReport {
    /// One entry per recoverable file.
    pub files: Vec<(FileId, FileState)>,
    /// Slices to rebuild: bad slices of damaged files plus every slice of missing files.
    pub blocks_needed: u32,
    /// Distinct recovery blocks the scans found that repair can use.
    pub blocks_available: u32,
}

impl DamageReport {
    /// Whether the recovery blocks found are enough to rebuild every lost slice.
    #[must_use]
    pub fn repairable(&self) -> bool {
        self.blocks_available >= self.blocks_needed
    }
}

impl RecoverySet {
    /// Checks one file slice by slice against the CRC32 and MD5 of each slice. A short last
    /// slice is zero-padded to the slice size first, as the spec defines its checksum. The
    /// alignment is fixed: slices are compared at their expected offsets only.
    ///
    /// A file shorter than one slice is checked by the MD5 its description gives the whole file
    /// and the CRC32 of its padded slice instead, so that a set of large slices and tiny files
    /// costs the files' bytes, not a slice of padding each. The padding of any other file is
    /// at most the slice it has already read.
    ///
    /// The reader's end is found by seeking, and each slice it holds whole is read at its offset,
    /// [`SliceBatch::lanes`] slices side by side through one buffer of less than 128 KiB.
    ///
    /// # Errors
    ///
    /// [`Par2Error::UnknownFile`] if `id` is not in the set, [`Par2Error::Io`] if reading fails.
    pub fn verify_file<R: Read + Seek>(
        &self,
        id: FileId,
        reader: R,
    ) -> Result<FileStatus, Par2Error> {
        let index = *self.by_id.get(&id).ok_or(Par2Error::UnknownFile(id))?;
        Ok(check_file(self.slice_size, &self.files[index], reader)?)
    }

    /// Checks the whole set, files in parallel on the rayon pool.
    ///
    /// `files` pairs file ids with readers over the file's current content, `None` for a file
    /// that does not exist. Files of the set that `files` does not mention count as missing.
    /// The report lists every file of the set in Main-packet order.
    ///
    /// # Errors
    ///
    /// [`Par2Error::UnknownFile`] or [`Par2Error::DuplicateFile`] for a bad `files` list;
    /// [`Par2Error::Io`] if reading any file fails (the first failing file in Main order).
    pub fn verify<R: Read + Seek + Send>(
        &self,
        files: Vec<(FileId, Option<R>)>,
    ) -> Result<DamageReport, Par2Error> {
        let mut slots: Vec<Option<R>> = std::iter::repeat_with(|| None)
            .take(self.files.len())
            .collect();
        let mut seen = vec![false; self.files.len()];
        for (id, reader) in files {
            let index = *self.by_id.get(&id).ok_or(Par2Error::UnknownFile(id))?;
            if std::mem::replace(&mut seen[index], true) {
                return Err(Par2Error::DuplicateFile(id));
            }
            slots[index] = reader;
        }

        let slice_size = self.slice_size;
        let states = slots
            .into_par_iter()
            .zip(self.files.par_iter())
            .map(|(reader, file)| match reader {
                None => Ok(FileState::Missing),
                Some(reader) => check_file(slice_size, file, reader).map(FileState::from),
            })
            .collect();
        self.assemble(states)
    }

    /// Like [`verify`](Self::verify), but each file is opened by `open` on the thread that checks
    /// it, so a set of thousands of files never holds thousands of descriptors at once, and a
    /// file whose slices were hashed as it was written is not read at all.
    ///
    /// Any `Err` from `open` fails the whole verification.
    ///
    /// # Errors
    ///
    /// [`Par2Error::Io`] if `open` or reading any file fails (the first failing file in Main
    /// order).
    pub fn verify_with<'h, R, F>(&self, open: F) -> Result<DamageReport, Par2Error>
    where
        R: Read + Seek,
        F: Fn(&FileDescription) -> io::Result<Source<'h, R>> + Sync,
    {
        let slice_size = self.slice_size;
        let states = self
            .files
            .par_iter()
            .map(|file| match open(file)? {
                Source::Missing => Ok(FileState::Missing),
                Source::Read(reader) => check_file(slice_size, file, reader).map(FileState::from),
                Source::Hashed(hashes, reader) => match hashes.status(slice_size, file) {
                    Some(status) => Ok(status.into()),
                    None => check_file(slice_size, file, reader).map(FileState::from),
                },
            })
            .collect();
        self.assemble(states)
    }

    fn assemble(&self, states: Vec<io::Result<FileState>>) -> Result<DamageReport, Par2Error> {
        let mut needed = 0u64;
        let mut report = Vec::with_capacity(states.len());
        for (file, state) in self.files.iter().zip(states) {
            let state = state?;
            needed += match &state {
                FileState::Complete => 0,
                FileState::Damaged { bad_slices, .. } => bad_slices.len() as u64,
                FileState::Missing => file.slices.len() as u64,
            };
            report.push((file.id, state));
        }
        Ok(DamageReport {
            files: report,
            blocks_needed: u32::try_from(needed).unwrap_or(u32::MAX),
            blocks_available: u32::try_from(self.recovery_blocks.len()).unwrap_or(u32::MAX),
        })
    }
}

fn check_file<R: Read + Seek>(
    slice_size: u64,
    file: &FileDescription,
    mut reader: R,
) -> io::Result<FileStatus> {
    let actual = reader.seek(SeekFrom::End(0))?;
    let count = file.slices.len();
    // Slices whose bytes all exist. A file that ends early loses the slice it ends in and every
    // slice after it, however their hashes would come out.
    let present = if actual >= file.length {
        count
    } else {
        usize::try_from(actual / slice_size).map_or(count, |whole| whole.min(count))
    };
    let mut bad = Vec::new();
    if file.length < slice_size {
        if present == 1 && !short_file_matches(slice_size, file, &mut reader)? {
            bad.push(0);
        }
    } else {
        let indexes: Vec<u64> = (0..present as u64).collect();
        for slices in indexes.chunks(SliceBatch::lanes()) {
            let sums = SliceBatch::read(slices, slice_size, file.length, |buf, at| {
                reader.seek(SeekFrom::Start(at))?;
                reader.read_exact(buf)
            })?;
            for (&slice, sum) in slices.iter().zip(sums) {
                let index = usize::try_from(slice).unwrap_or(usize::MAX);
                if file.slices.get(index) != Some(&sum) {
                    bad.push(slice_index(index));
                }
            }
        }
    }
    bad.extend((present..count).map(slice_index));
    let oversize = actual > file.length;
    if bad.is_empty() && !oversize {
        Ok(FileStatus::Complete)
    } else {
        Ok(FileStatus::Damaged {
            bad_slices: bad,
            oversize,
        })
    }
}

/// Whether the first `file.length` bytes of `reader`, all there, are the file shorter than one
/// slice that `file` describes.
fn short_file_matches<R: Read + Seek>(
    slice_size: u64,
    file: &FileDescription,
    reader: &mut R,
) -> io::Result<bool> {
    reader.seek(SeekFrom::Start(0))?;
    let mut buf = vec![0u8; usize::try_from(file.length).map_or(CHUNK, |len| len.min(CHUNK))];
    let mut hasher = SliceHasher::default();
    let mut left = file.length;
    while left > 0 {
        let n = usize::try_from(left).map_or(buf.len(), |left| left.min(buf.len()));
        reader.read_exact(&mut buf[..n])?;
        hasher.update(&buf[..n]);
        left -= n as u64;
    }
    Ok(file
        .slices
        .first()
        .is_some_and(|slice| hasher.matches_short_file(slice_size, &file.hash, slice)))
}

fn slice_index(index: usize) -> u32 {
    u32::try_from(index).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_batch_hashes_the_same_through_a_kept_buffer_a_small_one_and_one_slice_at_a_time() {
        let data: Vec<u8> = (0..300_000u32).map(|i| (i * 7 + i / 251) as u8).collect();
        let length = data.len() as u64;
        let read = |buf: &mut [u8], at: u64| {
            let at = usize::try_from(at).unwrap();
            if !buf.is_empty() {
                buf.copy_from_slice(&data[at..at + buf.len()]);
            }
            Ok(())
        };
        for slice_size in [4u64, 1000, 8192, 8196, 70_004] {
            let count = length
                .div_ceil(slice_size)
                .min(SliceBatch::lanes() as u64 + 3);
            let all: Vec<u64> = (0..count).collect();
            for slices in all.chunks(SliceBatch::lanes()) {
                let want: Vec<SliceChecksum> = slices
                    .iter()
                    .map(|&slice| {
                        let start = usize::try_from(slice * slice_size).unwrap();
                        let end = (start + usize::try_from(slice_size).unwrap()).min(data.len());
                        let mut hasher = SliceHasher::default();
                        hasher.update(&data[start..end]);
                        hasher.finish(slice_size)
                    })
                    .collect();
                for buffer in [SliceBatch::lanes() * LANE_READ, CHUNK, 64 * slices.len()] {
                    let mut buffer = vec![0; buffer];
                    let got =
                        SliceBatch::read_through(&mut buffer, slices, slice_size, length, read)
                            .unwrap();
                    assert_eq!(
                        got,
                        want,
                        "slices {slices:?} of {slice_size}, {} buffer",
                        buffer.len()
                    );
                }
            }
        }
    }

    #[test]
    fn zeros_appended_by_combining_give_the_crc_of_hashing_them() {
        let run = ZEROS.len();
        for zeros in [
            0,
            1,
            3,
            run - 1,
            run,
            run + 1,
            2 * run,
            5 * run + 17,
            8 * run - 4,
        ] {
            let mut crc = Crc32::new();
            crc.update(b"abcd");
            let mut padded = b"abcd".to_vec();
            padded.resize(4 + zeros, 0);
            assert_eq!(
                crc_with_zeros(crc, zeros as u64),
                crc32fast::hash(&padded),
                "{zeros} zeros"
            );
        }
    }
}
