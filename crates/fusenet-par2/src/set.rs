use std::borrow::Borrow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read;

use md5::{Digest, Md5};

use crate::error::{Inconsistency, Par2Error};
use crate::gf::MAX_INPUT_SLICES;
use crate::ids::{FileId, SetId};
use crate::scan::{Checksums, Description, Main, Scan};

const FIRST_16K: u64 = 16 * 1024;

/// Largest slice size accepted. Verification hashes a file's short last slice as if padded with
/// zeros to the slice size, so the cap bounds that padding; it never exceeds the slice before
/// it, and a file shorter than one slice is checked without it.
pub const MAX_SLICE_SIZE: u64 = 256 * 1024 * 1024;

/// The format has `2^n` with `n` below this for recovery exponents: `2^65535` is `2^0` again.
const EXPONENT_LIMIT: u32 = 65535;

/// MD5 and CRC32 of one slice. The last slice of a file is hashed as if padded with zero bytes
/// to the slice size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SliceChecksum {
    /// MD5 of the (padded) slice.
    pub md5: [u8; 16],
    /// CRC32 of the (padded) slice.
    pub crc32: u32,
}

/// One input file of the recovery set, from its File Description and checksum packets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDescription {
    /// The file id the Main packet lists.
    pub id: FileId,
    /// The name the packet carries. Untrusted data from the network: it may hold `/`, `..`,
    /// absolute paths or control characters, and is never a path until the caller has checked it.
    pub name: String,
    /// Length of the file in bytes.
    pub length: u64,
    /// MD5 of the first 16 KiB of the file (the whole file when it is shorter).
    pub hash_16k: [u8; 16],
    /// MD5 of the whole file.
    pub hash: [u8; 16],
    /// One checksum per slice, `ceil(length / slice_size)` of them.
    pub slices: Vec<SliceChecksum>,
}

/// Where the data of one recovery slice sits. Its length is [`RecoverySet::slice_size`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecoveryBlock {
    /// The exponent the slice was generated with.
    pub exponent: u32,
    /// Index of the scan the packet came from, in the order the scans were passed in.
    pub source: usize,
    /// Byte offset of the slice data (just after the exponent) in that scan's file.
    pub offset: u64,
}

/// The recovery set described by one or more PAR2 files.
#[derive(Debug, Clone)]
pub struct RecoverySet {
    /// The set id every packet of the set carries.
    pub id: SetId,
    /// Bytes per slice; a multiple of 4, at most [`MAX_SLICE_SIZE`].
    pub slice_size: u64,
    /// The recoverable files, in the order the Main packet lists them (the order that assigns
    /// recovery constants to slices).
    pub files: Vec<FileDescription>,
    /// One block per distinct exponent found below 65535, sorted by exponent.
    pub recovery_blocks: Vec<RecoveryBlock>,
    /// Text from the first Creator packet, cut to 1 KiB.
    pub creator: Option<String>,
    pub(crate) by_id: HashMap<FileId, usize>,
    by_identity: HashMap<([u8; 16], u64), Vec<usize>>,
}

impl RecoverySet {
    /// Merges the scans of all PAR2 files of a post into one recovery set.
    ///
    /// Packets that repeat across scans are merged. Packets of sets without a Main packet are
    /// ignored. Recovery packets whose data length is not the slice size, or whose exponent is
    /// 65535 or more, which the format does not allow, are ignored.
    ///
    /// # Errors
    ///
    /// [`Par2Error::NoMainPacket`] when no scan holds a Main packet,
    /// [`Par2Error::MultipleRecoverySets`] when they hold Main packets of several sets, and
    /// [`Par2Error::Inconsistent`] when the chosen set contradicts itself, has a file with no
    /// description or checksums, or has more than 32768 slices.
    pub fn from_scans(
        scans: impl IntoIterator<Item = impl Borrow<Scan>>,
    ) -> Result<Self, Par2Error> {
        let scans: Vec<_> = scans.into_iter().collect();
        let mut ids: Vec<SetId> = scans.iter().flat_map(|s| s.borrow().set_ids()).collect();
        ids.sort_unstable();
        ids.dedup();
        match ids.as_slice() {
            [] => Err(Par2Error::NoMainPacket),
            [id] => Self::build(*id, &scans),
            _ => Err(Par2Error::MultipleRecoverySets(ids)),
        }
    }

    /// Like [`from_scans`](Self::from_scans) for the set `id`, ignoring every other set.
    ///
    /// # Errors
    ///
    /// As [`from_scans`](Self::from_scans); [`Par2Error::NoMainPacket`] when no scan holds the
    /// Main packet of `id`.
    pub fn from_scans_for(
        id: SetId,
        scans: impl IntoIterator<Item = impl Borrow<Scan>>,
    ) -> Result<Self, Par2Error> {
        Self::build(id, &scans.into_iter().collect::<Vec<_>>())
    }

    /// Builds the set `id`, copying only its own packets out of `scans`.
    fn build(id: SetId, scans: &[impl Borrow<Scan>]) -> Result<Self, Par2Error> {
        let main = pick_main(id, scans)?.clone();
        let slice_size = main.slice_size;
        if slice_size == 0 || !slice_size.is_multiple_of(4) || slice_size > MAX_SLICE_SIZE {
            return Err(inconsistent(Inconsistency::SliceSize(slice_size)));
        }
        let mut wanted = HashSet::with_capacity(main.recoverable.len());
        for fid in &main.recoverable {
            if !wanted.insert(*fid) {
                return Err(inconsistent(Inconsistency::DuplicateFileId(*fid)));
            }
        }

        let mut descriptions: HashMap<FileId, Description> = HashMap::new();
        let mut checksums: HashMap<FileId, Checksums> = HashMap::new();
        let mut recovery: BTreeMap<u32, (usize, u64)> = BTreeMap::new();
        let mut creator = None;
        for (source, scan) in scans.iter().enumerate() {
            let scan = scan.borrow();
            for d in &scan.descriptions {
                if d.set != id || !wanted.contains(&d.id) {
                    continue;
                }
                match descriptions.get(&d.id) {
                    Some(prev) if prev != d => {
                        return Err(inconsistent(Inconsistency::ConflictingDescription(d.id)));
                    }
                    Some(_) => {}
                    None => {
                        descriptions.insert(d.id, d.clone());
                    }
                }
            }
            for c in &scan.checksums {
                if c.set != id || !wanted.contains(&c.id) {
                    continue;
                }
                match checksums.get(&c.id) {
                    Some(prev) if prev != c => {
                        return Err(inconsistent(Inconsistency::ConflictingChecksums(c.id)));
                    }
                    Some(_) => {}
                    None => {
                        checksums.insert(c.id, c.clone());
                    }
                }
            }
            for r in &scan.recovery {
                if r.set == id && r.data_len == slice_size && r.exponent < EXPONENT_LIMIT {
                    recovery.entry(r.exponent).or_insert((source, r.offset));
                }
            }
            if creator.is_none() {
                creator = scan
                    .creators
                    .iter()
                    .find(|(s, _)| *s == id)
                    .map(|(_, t)| t.clone());
            }
        }

        let mut files = Vec::with_capacity(main.recoverable.len());
        let mut total_slices = 0u64;
        for fid in &main.recoverable {
            let d = descriptions
                .remove(fid)
                .ok_or_else(|| inconsistent(Inconsistency::MissingDescription(*fid)))?;
            let expected = d.length.div_ceil(slice_size);
            let slices = match checksums.remove(fid) {
                Some(c) => c.slices,
                None if d.length == 0 => Vec::new(),
                None => return Err(inconsistent(Inconsistency::MissingChecksums(*fid))),
            };
            if slices.len() as u64 != expected {
                return Err(inconsistent(Inconsistency::SliceCountMismatch {
                    file: *fid,
                    expected,
                    found: slices.len() as u64,
                }));
            }
            total_slices += expected;
            if total_slices > MAX_INPUT_SLICES as u64 {
                return Err(inconsistent(Inconsistency::TooManySlices));
            }
            files.push(FileDescription {
                id: *fid,
                name: d.name,
                length: d.length,
                hash_16k: d.hash_16k,
                hash: d.hash,
                slices,
            });
        }

        let by_id = files.iter().enumerate().map(|(i, f)| (f.id, i)).collect();
        let mut by_identity: HashMap<([u8; 16], u64), Vec<usize>> = HashMap::new();
        for (i, f) in files.iter().enumerate() {
            by_identity
                .entry((f.hash_16k, f.length))
                .or_default()
                .push(i);
        }
        let recovery_blocks = recovery
            .into_iter()
            .map(|(exponent, (source, offset))| RecoveryBlock {
                exponent,
                source,
                offset,
            })
            .collect();
        Ok(Self {
            id,
            slice_size,
            files,
            recovery_blocks,
            creator,
            by_id,
            by_identity,
        })
    }

    /// The description of file `id`.
    #[must_use]
    pub fn file(&self, id: FileId) -> Option<&FileDescription> {
        self.by_id.get(&id).map(|&i| &self.files[i])
    }

    /// Slices over all files: the number of recovery blocks that would repair a set in which
    /// every file is missing.
    #[must_use]
    pub fn total_slices(&self) -> u32 {
        let total: usize = self.files.iter().map(|f| f.slices.len()).sum();
        u32::try_from(total).unwrap_or(u32::MAX)
    }

    /// Rename by hash: the one described file whose first 16 KiB hash to `first_16k_md5` and
    /// whose length is `length`. `None` when no file matches, or when several do (identical
    /// files under different names); [`candidates`](Self::candidates) lists those.
    ///
    /// A file shorter than 16 KiB hashes whole, so pass the MD5 of the file itself. See
    /// [`first_16k_md5`](crate::first_16k_md5).
    #[must_use]
    pub fn identify(&self, first_16k_md5: [u8; 16], length: u64) -> Option<FileId> {
        match self.candidate_indices(first_16k_md5, length) {
            [only] => Some(self.files[*only].id),
            _ => None,
        }
    }

    /// Every described file matching the 16 KiB hash and length, in Main order.
    pub fn candidates(
        &self,
        first_16k_md5: [u8; 16],
        length: u64,
    ) -> impl Iterator<Item = FileId> + '_ {
        self.candidate_indices(first_16k_md5, length)
            .iter()
            .map(|&i| self.files[i].id)
    }

    fn candidate_indices(&self, first_16k_md5: [u8; 16], length: u64) -> &[usize] {
        self.by_identity
            .get(&(first_16k_md5, length))
            .map_or(&[], Vec::as_slice)
    }
}

fn inconsistent(reason: Inconsistency) -> Par2Error {
    Par2Error::Inconsistent { reason }
}

fn pick_main(id: SetId, scans: &[impl Borrow<Scan>]) -> Result<&Main, Par2Error> {
    let mut mains = scans
        .iter()
        .flat_map(|s| &s.borrow().mains)
        .filter(|m| m.set == id);
    let first = mains.next().ok_or(Par2Error::NoMainPacket)?;
    if mains.any(|m| m != first) {
        return Err(inconsistent(Inconsistency::ConflictingMain));
    }
    Ok(first)
}

/// MD5 of the first 16 KiB of `reader`, or of all of it when it is shorter: the hash a File
/// Description packet stores, and the key for [`RecoverySet::identify`].
///
/// # Errors
///
/// [`Par2Error::Io`] if reading fails.
pub fn first_16k_md5<R: Read>(reader: R) -> Result<[u8; 16], Par2Error> {
    let mut head = Vec::new();
    reader.take(FIRST_16K).read_to_end(&mut head)?;
    Ok(Md5::digest(&head).into())
}
