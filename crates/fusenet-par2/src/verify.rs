use std::io::{self, Read};

use crc32fast::Hasher as Crc32;
use md5::{Digest, Md5};
use rayon::prelude::*;

use crate::error::Par2Error;
use crate::ids::FileId;
use crate::set::{FileDescription, RecoverySet};

/// Bytes read at a time. Slices are hashed as they stream past, so memory does not depend on
/// the slice size.
const CHUNK: usize = 1 << 20;
static ZEROS: [u8; 64 * 1024] = [0; 64 * 1024];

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
    /// Distinct recovery blocks the scans found.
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
    /// The reader is consumed through its end of the expected length, plus one read to find
    /// out whether anything follows. It is never held in memory beyond a 1 MiB buffer.
    ///
    /// # Errors
    ///
    /// [`Par2Error::UnknownFile`] if `id` is not in the set, [`Par2Error::Io`] if reading fails.
    pub fn verify_file<R: Read>(&self, id: FileId, reader: R) -> Result<FileStatus, Par2Error> {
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
    pub fn verify<R: Read + Send>(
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
    /// it, so a set of thousands of files never holds thousands of descriptors at once.
    ///
    /// `open` returns `Ok(None)` for a file that does not exist; any `Err` fails the whole
    /// verification.
    ///
    /// # Errors
    ///
    /// [`Par2Error::Io`] if `open` or reading any file fails (the first failing file in Main
    /// order).
    pub fn verify_with<R, F>(&self, open: F) -> Result<DamageReport, Par2Error>
    where
        R: Read,
        F: Fn(&FileDescription) -> io::Result<Option<R>> + Sync,
    {
        let slice_size = self.slice_size;
        let states = self
            .files
            .par_iter()
            .map(|file| match open(file)? {
                None => Ok(FileState::Missing),
                Some(reader) => check_file(slice_size, file, reader).map(FileState::from),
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

fn check_file<R: Read>(
    slice_size: u64,
    file: &FileDescription,
    mut reader: R,
) -> io::Result<FileStatus> {
    let capacity = file.length.clamp(1, CHUNK as u64);
    let mut buf = vec![0u8; usize::try_from(capacity).unwrap_or(CHUNK)];
    let (mut pos, mut filled, mut eof) = (0, 0, false);
    let mut remaining = file.length;
    let mut bad = Vec::new();
    let mut truncated = false;

    for (index, expected) in file.slices.iter().enumerate() {
        let real = remaining.min(slice_size);
        remaining -= real;
        let mut crc = Crc32::new();
        let mut md5 = Md5::new();
        let mut need = real;
        while need > 0 {
            if pos == filled {
                if eof {
                    break;
                }
                filled = fill(&mut reader, &mut buf)?;
                pos = 0;
                eof = filled < buf.len();
                if filled == 0 {
                    break;
                }
            }
            let take = usize::try_from(need).map_or(filled - pos, |n| n.min(filled - pos));
            let part = &buf[pos..pos + take];
            crc.update(part);
            md5.update(part);
            pos += take;
            need -= take as u64;
        }
        if need > 0 {
            truncated = true;
            bad.extend((index..file.slices.len()).map(slice_index));
            break;
        }
        let mut pad = slice_size - real;
        while pad > 0 {
            let n = usize::try_from(pad).map_or(ZEROS.len(), |p| p.min(ZEROS.len()));
            crc.update(&ZEROS[..n]);
            md5.update(&ZEROS[..n]);
            pad -= n as u64;
        }
        if crc.finalize() != expected.crc32 || md5.finalize().as_slice() != expected.md5 {
            bad.push(slice_index(index));
        }
    }

    let oversize = !truncated && has_more(&mut reader, &mut buf, pos < filled, eof)?;
    if bad.is_empty() && !oversize {
        Ok(FileStatus::Complete)
    } else {
        Ok(FileStatus::Damaged {
            bad_slices: bad,
            oversize,
        })
    }
}

fn slice_index(index: usize) -> u32 {
    u32::try_from(index).unwrap_or(u32::MAX)
}

fn has_more<R: Read>(
    reader: &mut R,
    buf: &mut [u8],
    buffered: bool,
    eof: bool,
) -> io::Result<bool> {
    if buffered {
        return Ok(true);
    }
    if eof {
        return Ok(false);
    }
    Ok(fill(reader, buf)? > 0)
}

/// Reads until `buf` is full or the reader ends.
fn fill<R: Read>(reader: &mut R, buf: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match reader.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(filled)
}
