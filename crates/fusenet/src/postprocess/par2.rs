//! The PAR2 half of post-processing: find the recovery set, match files to it, rename the ones
//! a poster obfuscated, verify, and repair.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use fusenet_par2::{
    DamageReport, FileDescription, FileHashes, FileId, FileState, FileStatus, Kept, Par2Error,
    ReadAt, RecoverySet, RepairError, RepairOptions, RepairPlan, RepairStats, RepairStorage, Scan,
    SliceHasher, Source, first_16k_md5, scan_keeping,
};
use md5::{Digest, Md5};
use rayon::prelude::*;

use super::classify::Signature;
use super::meter::{Counted, Meter};
use super::volumes::cheapest_cover;
use super::{Held, Observe, Update};
use crate::error::{JobError, RepairFailure};
use crate::events::JobEvent;
use crate::ids::FileIndex;
use crate::names::{NameRegistry, article_file_name, generated_file_name, numbered};
use crate::readahead::{Announced, SideBySide, at_once};
use crate::report::SkippedFile;

/// A PAR2 file and what its packets held.
pub(super) struct Scanned {
    /// The file's position in the job's files.
    pub(super) held: usize,
    pub(super) scan: Scan,
}

/// The recovery set of the post, which of the job's files belong to it, and what verification
/// found.
pub(super) struct Recovery {
    pub(super) set: RecoverySet,
    /// The job's file that stands for each file of the set.
    pub(super) members: HashMap<FileId, usize>,
    pub(super) report: DamageReport,
}

impl Recovery {
    /// Slices to rebuild.
    pub(super) fn blocks_needed(&self) -> u32 {
        self.report.blocks_needed
    }

    /// Whether anything about the files differs from what the set describes.
    pub(super) fn is_damaged(&self) -> bool {
        self.report
            .files
            .iter()
            .any(|(_, state)| *state != FileState::Complete)
    }

    pub(super) fn damaged_files(&self) -> u32 {
        let damaged = self
            .report
            .files
            .iter()
            .filter(|(_, state)| *state != FileState::Complete)
            .count();
        u32::try_from(damaged).unwrap_or(u32::MAX)
    }

    /// Recovery blocks in the volumes read so far.
    pub(super) fn blocks_found(&self) -> u32 {
        u32::try_from(self.set.recovery_blocks.len()).unwrap_or(u32::MAX)
    }

    fn mark_clean(&mut self) {
        for (_, state) in &mut self.report.files {
            *state = FileState::Complete;
        }
        self.report.blocks_needed = 0;
    }
}

fn internal(what: &str, error: impl std::fmt::Display) -> JobError {
    JobError::Internal(format!("{what}: {error}"))
}

fn par2_error(path: &Path, what: &str, error: Par2Error) -> JobError {
    match error {
        Par2Error::Io(source) => JobError::from_io(path, source),
        other => internal(what, other),
    }
}

/// `error`, with the path it happened on in its message, so a failure inside a parallel
/// verification can still say which file.
fn at(path: &Path, error: io::Error) -> io::Error {
    io::Error::new(error.kind(), format!("{}: {error}", path.display()))
}

/// Reads the packets of one of the job's PAR2 files. `kept` is shared by all of them.
pub(super) fn scan_file(path: &Path, kept: &Kept) -> Result<Scan, JobError> {
    let file = File::open(path).map_err(|error| JobError::from_io(path, error))?;
    let mut file = SideBySide::new(file);
    scan_keeping(&mut file, kept).map_err(|error| par2_error(path, "scanning a PAR2 file", error))
}

/// What the scans say of the post's recovery set.
pub(super) enum Described {
    Set(RecoverySet),
    /// No usable set yet: no Main packet, or a file with no description or checksums. Another
    /// volume may hold the packets these lack.
    Incomplete,
    /// A set of more slices than the format numbers. Every volume repeats the packets that fix
    /// the count, so none can make it usable.
    Unusable,
}

/// The recovery set the scans describe. When it is not one the engine can use, the post is
/// judged on its articles alone.
///
/// # Errors
///
/// A set the engine cannot trust: several sets in one post, or packets that contradict each
/// other.
pub(super) fn build_set(scans: &[Scanned]) -> Result<Described, JobError> {
    use fusenet_par2::Inconsistency as Gap;
    match RecoverySet::from_scans(scans.iter().map(|scanned| &scanned.scan)) {
        Ok(set) => Ok(Described::Set(set)),
        Err(
            Par2Error::NoMainPacket
            | Par2Error::Inconsistent {
                reason: Gap::MissingDescription(_) | Gap::MissingChecksums(_),
            },
        ) => Ok(Described::Incomplete),
        Err(Par2Error::Inconsistent {
            reason: Gap::TooManySlices,
        }) => Ok(Described::Unusable),
        Err(Par2Error::MultipleRecoverySets(ids)) => Err(JobError::RepairFailed {
            reason: RepairFailure::MultipleRecoverySets {
                sets: u32::try_from(ids.len()).unwrap_or(u32::MAX),
            },
        }),
        Err(Par2Error::Inconsistent { .. }) => Err(JobError::RepairFailed {
            reason: RepairFailure::InconsistentRecoveryData,
        }),
        Err(other) => Err(internal("building the recovery set", other)),
    }
}

/// What a PAR2 index says before any recovery block is at hand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct IndexFacts {
    /// Bytes per slice.
    pub(crate) slice_size: u64,
    /// File length by safe on-disk name. A collision after normalisation has no
    /// unambiguous length, so it cannot support a verdict before verification.
    pub(crate) files: HashMap<String, Option<u64>>,
}

/// The recovery set a PAR2 file describes, if it is one that holds one. A file is not scanned
/// unless its first bytes say it is PAR2, since this is asked of files that may be gigabytes of
/// something else.
pub(crate) fn read_index(path: &Path) -> Option<RecoverySet> {
    let name = path.file_name()?.to_string_lossy();
    if Signature::of(path, &name).ok()? != Signature::Par2 {
        return None;
    }
    RecoverySet::from_scans([scan_file(path, &Kept::default()).ok()?]).ok()
}

impl IndexFacts {
    pub(crate) fn of(set: &RecoverySet) -> Self {
        let mut files = HashMap::with_capacity(set.files.len());
        for file in &set.files {
            if let Some(name) = par2_file_name(&file.name) {
                files
                    .entry(name)
                    .and_modify(|length| *length = None)
                    .or_insert(Some(file.length));
            }
        }
        Self {
            slice_size: set.slice_size,
            files,
        }
    }
}

/// The name a set's file gets on disk: its last path component, if that is one safe name.
pub(super) fn par2_file_name(name: &str) -> Option<String> {
    let last = name.rsplit(['/', '\\']).next().unwrap_or(name);
    article_file_name(last.as_bytes())
}

fn full_md5(path: &Path) -> io::Result<[u8; 16]> {
    let mut file = File::open(path)?;
    let mut hasher = Md5::new();
    let mut buffer = vec![0u8; 1 << 20];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            return Ok(hasher.finalize().into());
        }
        hasher.update(&buffer[..read]);
    }
}

/// A file's length and the MD5 of its first 16 KiB, which is how the set identifies it.
fn identity(path: &Path) -> Result<(u64, [u8; 16]), JobError> {
    let io_error = |source| JobError::from_io(path, source);
    let length = fs::metadata(path).map_err(io_error)?.len();
    let file = File::open(path).map_err(io_error)?;
    let head =
        first_16k_md5(file).map_err(|error| par2_error(path, "reading a file head", error))?;
    Ok((length, head))
}

/// Several files of the set look alike (same length, same first 16 KiB). The one `file` is
/// the one with its name, or else the one with its whole-file hash.
fn among_lookalikes(
    set: &RecoverySet,
    lookalikes: &[FileId],
    file: &Held,
) -> Result<FileId, JobError> {
    let described = |id: &FileId| set.file(*id);
    if let Some(id) = lookalikes.iter().find(|id| {
        described(id).is_some_and(|d| par2_file_name(&d.name).as_ref() == Some(&file.name))
    }) {
        return Ok(*id);
    }
    let hash = full_md5(&file.path).map_err(|source| JobError::from_io(&file.path, source))?;
    let by_hash = lookalikes
        .iter()
        .find(|id| described(id).is_some_and(|d| d.hash == hash));
    Ok(*by_hash.unwrap_or(&lookalikes[0]))
}

/// Which of the job's files stand for which files of the set.
///
/// A file is matched by what it is: its length and first 16 KiB. Failing that, by its name; and
/// failing that, a file the download knows is damaged is matched by its length when it is the
/// only one of that length on either side, else by a slice it holds that only one file of the
/// set of its length has. Two matches that disagree only cost repair some extra slices, since
/// repair rebuilds whatever verification finds wrong; none of them can pass as good bytes.
pub(super) fn pair(set: &RecoverySet, held: &[Held]) -> Result<HashMap<FileId, usize>, JobError> {
    let mut members: HashMap<FileId, usize> = HashMap::new();
    let mut unmatched: Vec<usize> = Vec::new();
    for (position, file) in held.iter().enumerate().filter(|(_, file)| !file.par2) {
        let (length, head) = identity(&file.path)?;
        let lookalikes: Vec<FileId> = set
            .candidates(head, length)
            .filter(|id| !members.contains_key(id))
            .collect();
        match lookalikes.as_slice() {
            [] => unmatched.push(position),
            [only] => {
                members.insert(*only, position);
            }
            several => {
                members.insert(among_lookalikes(set, several, file)?, position);
            }
        }
    }

    let mut by_name: HashMap<String, Vec<FileId>> = HashMap::new();
    if !unmatched.is_empty() {
        for file in &set.files {
            if let Some(name) = par2_file_name(&file.name) {
                by_name.entry(name).or_default().push(file.id);
            }
        }
    }
    let mut still_unmatched = Vec::new();
    for position in unmatched {
        let named = by_name
            .get(&held[position].name)
            .and_then(|ids| ids.iter().find(|id| !members.contains_key(id)));
        match named {
            Some(id) => {
                members.insert(*id, position);
            }
            None => still_unmatched.push(position),
        }
    }

    let mut damaged: Vec<(usize, u64)> = Vec::new();
    for position in still_unmatched {
        if held[position].missing_segments > 0 {
            let length = fs::metadata(&held[position].path)
                .map_err(|source| JobError::from_io(&held[position].path, source))?
                .len();
            damaged.push((position, length));
        }
    }
    for &(position, length) in &damaged {
        let rivals = damaged
            .iter()
            .filter(|&&(_, other)| other == length)
            .count();
        let open: Vec<&FileDescription> = set
            .files
            .iter()
            .filter(|file| file.length == length && !members.contains_key(&file.id))
            .collect();
        let path = &held[position].path;
        let found = match open.as_slice() {
            [] => None,
            [only] if rivals == 1 => Some(only.id),
            _ => by_content(&open, set.slice_size, path)
                .map_err(|source| JobError::from_io(path, source))?,
        };
        if let Some(id) = found {
            members.insert(id, position);
        }
    }
    Ok(members)
}

/// The one file of `open`, files of the set as long as the file at `path`, that the file shares
/// a slice with: the first slice of the file that exactly one of them has at that place decides.
/// A slice of zeros decides nothing, since that is what a lost article leaves. The file is read
/// only up to the slice that decides, for a file that lost its first article one of its first
/// few. A file shorter than one slice is not read: its checksum pads it to a whole slice, which
/// a hostile set makes far more than its bytes.
fn by_content(
    open: &[&FileDescription],
    slice_size: u64,
    path: &Path,
) -> io::Result<Option<FileId>> {
    let Some(first) = open.first() else {
        return Ok(None);
    };
    if !FileHashes::can_stand_for(slice_size, first.length) {
        return Ok(None);
    }
    let mut file = File::open(path)?;
    let mut buffer = vec![0u8; usize::try_from(slice_size.min(1 << 20)).unwrap_or(1 << 20)];
    for index in 0..first.slices.len() {
        let mut slice = (&mut file).take(slice_size);
        let mut hasher = SliceHasher::default();
        let mut zeros = true;
        loop {
            let read = slice.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            zeros &= buffer[..read].iter().all(|&byte| byte == 0);
            hasher.update(&buffer[..read]);
        }
        if zeros {
            continue;
        }
        let sum = hasher.finish(slice_size);
        let mut holders = open
            .iter()
            .filter(|candidate| candidate.slices.get(index) == Some(&sum));
        if let (Some(only), None) = (holders.next(), holders.next()) {
            return Ok(Some(only.id));
        }
    }
    Ok(None)
}

/// What each matched file should be called, for the files that are called something else.
pub(super) fn wanted_names(
    set: &RecoverySet,
    members: &HashMap<FileId, usize>,
    held: &[Held],
) -> Vec<(usize, String)> {
    set.files
        .iter()
        .filter_map(|file| {
            let position = *members.get(&file.id)?;
            let wanted = par2_file_name(&file.name)?;
            (wanted != held[position].name()).then_some((position, wanted))
        })
        .collect()
}

/// Gives each file its new name, never giving two files one name: a file whose wanted name is
/// taken gets a numbered one. The files stay where they are on disk, so a name is only what the
/// file is called in the output, and files that swap names need no care.
pub(super) fn rename(held: &mut [Held], wanted: &[(usize, String)], observe: &Observe<'_>) {
    let moving: HashSet<usize> = wanted.iter().map(|(position, _)| *position).collect();
    let mut names = NameRegistry::default();
    for (position, file) in held.iter().enumerate() {
        if !moving.contains(&position) {
            names.claim(&file.name());
        }
    }
    for (position, name) in wanted {
        let name = names.claim(name);
        let from = std::mem::replace(&mut held[*position].name, name.clone());
        if let Some(file) = held[*position].file {
            observe(Update::Event(JobEvent::FileRenamed {
                file,
                from,
                to: name,
            }));
        }
    }
}

/// How to check the file that stands for `file` in a set of `slice_size`: by the slice hashes
/// the download made, while the file is still the one they were made of and they fit the set,
/// else by reading it. Either way the meter counts the file once.
fn open_member<'m, 'h>(
    members: &HashMap<FileId, &'h Held>,
    file: &FileDescription,
    slice_size: u64,
    meter: &'m Meter<'m>,
) -> io::Result<Source<'h, Counted<'m, SideBySide>>> {
    let Some(&held) = members.get(&file.id) else {
        return Ok(Source::Missing);
    };
    let handle = match File::open(&held.path) {
        Ok(handle) => handle,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Source::Missing),
        Err(error) => return Err(at(&held.path, error)),
    };
    let hashes = match held.hashes.as_deref() {
        Some(written) => {
            let metadata = handle.metadata().map_err(|error| at(&held.path, error))?;
            written
                .still_describe(&metadata)
                .then(|| written.hashes())
                .flatten()
                .filter(|hashes| hashes.fit(slice_size, file))
        }
        None => None,
    };
    let reader = Counted::new(SideBySide::new(handle), meter);
    match hashes {
        Some(hashes) => {
            meter.add(file.length)?;
            Ok(Source::Hashed(hashes, reader))
        }
        None => Ok(Source::Read(reader)),
    }
}

/// Checks every file of the set, in parallel.
pub(super) fn verify(
    set: &RecoverySet,
    members: &HashMap<FileId, usize>,
    held: &[Held],
    files_dir: &Path,
    observe: &Observe<'_>,
) -> Result<DamageReport, JobError> {
    let members: HashMap<FileId, &Held> = members
        .iter()
        .map(|(id, position)| (*id, &held[*position]))
        .collect();
    let total = set
        .files
        .iter()
        .fold(0u64, |sum, file| sum.saturating_add(file.length));
    let meter = Meter::new(observe, total);
    let report = set
        .verify_with(|file| open_member(&members, file, set.slice_size, &meter))
        .map_err(|error| par2_error(files_dir, "verifying", error))?;
    meter.finish();
    Ok(report)
}

/// What to do about damage.
pub(super) enum Plan {
    /// The recovery blocks at hand rebuild every lost slice.
    Ready(RepairPlan),
    /// They do not, but skipped recovery volumes would. Fetch these, add them, and plan again.
    Fetch {
        volumes: Vec<FileIndex>,
        shortfall: u32,
    },
}

/// The bytes a recovery block takes in a volume beside its slice: a 64-byte packet header and
/// the block's 4-byte exponent.
const BLOCK_FRAMING: u64 = 68;

/// The most recovery blocks a PAR2 volume of `bytes` can hold in a set of `slice_size`.
pub(crate) fn blocks_at_most(bytes: u64, slice_size: u64) -> u32 {
    u32::try_from(bytes / slice_size.saturating_add(BLOCK_FRAMING)).unwrap_or(u32::MAX)
}

/// The blocks a skipped volume offers: what its name says, else as many as its size in the NZB
/// allows, a guess when the NZB guessed at that size.
fn offered(file: &SkippedFile, slice_size: u64) -> u32 {
    file.recovery_blocks
        .unwrap_or_else(|| blocks_at_most(file.estimated_bytes, slice_size))
}

pub(super) fn skipped_blocks(skipped: &[SkippedFile], slice_size: u64) -> u32 {
    skipped.iter().fold(0u32, |sum, file| {
        sum.saturating_add(offered(file, slice_size))
    })
}

/// Takes the cheapest skipped volumes that add `shortfall` blocks out of `skipped`. A volume
/// whose name does not say its count may hold fewer than its size allows; once it is read, the
/// next round asks for what is still short. One whose size the NZB guessed at may hold any
/// number, so it is taken last, but taken before the post is called unrepairable. Of volumes
/// that offer as many blocks, the one the NZB lists at fewer bytes is taken.
fn take_volumes(
    skipped: &mut Vec<SkippedFile>,
    shortfall: u32,
    slice_size: u64,
) -> Option<Vec<FileIndex>> {
    let mut by_size: Vec<usize> = (0..skipped.len()).collect();
    by_size.sort_by_key(|&position| skipped[position].estimated_bytes);
    let offered: Vec<u32> = by_size
        .iter()
        .map(|&position| {
            let file = &skipped[position];
            match file.recovery_blocks {
                None if file.size_guessed => u32::MAX,
                _ => offered(file, slice_size),
            }
        })
        .collect();
    let mut chosen: Vec<usize> = cheapest_cover(&offered, shortfall)?
        .into_iter()
        .map(|at| by_size[at])
        .collect();
    chosen.sort_unstable();
    let files = chosen
        .iter()
        .map(|&position| skipped[position].file)
        .collect();
    for position in chosen.into_iter().rev() {
        skipped.remove(position);
    }
    Some(files)
}

/// Takes the smallest skipped volume out of `skipped`, to stand in for an index that never
/// came: every volume describes the set.
pub(super) fn take_smallest(skipped: &mut Vec<SkippedFile>) -> Option<FileIndex> {
    let position = skipped
        .iter()
        .enumerate()
        .min_by_key(|(position, file)| (file.estimated_bytes, *position))?
        .0;
    Some(skipped.remove(position).file)
}

/// Chooses the recovery blocks for the damage, or the skipped volumes to fetch to have enough.
///
/// # Errors
///
/// [`JobError::Unrepairable`] when the downloaded blocks and every skipped volume together fall
/// short, and [`JobError::RepairFailed`] when no more blocks are on offer and the ones at hand
/// cannot be combined, or the set is beyond what repair can solve.
pub(super) fn plan(recovery: &Recovery, skipped: &mut Vec<SkippedFile>) -> Result<Plan, JobError> {
    let slice_size = recovery.set.slice_size;
    match recovery.set.plan_repair(&recovery.report) {
        Ok(plan) => Ok(Plan::Ready(plan)),
        Err(RepairError::Unrepairable { needed, available }) => {
            let shortfall = needed.saturating_sub(available);
            match take_volumes(skipped, shortfall, slice_size) {
                Some(volumes) => Ok(Plan::Fetch { volumes, shortfall }),
                None => Err(JobError::Unrepairable {
                    needed,
                    available: available.saturating_add(skipped_blocks(skipped, slice_size)),
                }),
            }
        }
        Err(RepairError::Singular { needed, rank }) => {
            if skipped.is_empty() {
                return Err(JobError::RepairFailed {
                    reason: RepairFailure::Singular {
                        needed,
                        determined: rank,
                    },
                });
            }
            // Blocks held beyond the need were fetched because the others did not suffice, and
            // did not suffice either. As many again, so that a post of blocks that add nothing
            // is planned for a few times and not once for each of its volumes.
            let spare = recovery.blocks_found().saturating_sub(needed);
            let shortfall = needed.saturating_sub(rank).max(spare).max(1);
            let volumes = take_volumes(skipped, shortfall, slice_size)
                .unwrap_or_else(|| skipped.drain(..).map(|file| file.file).collect());
            Ok(Plan::Fetch { volumes, shortfall })
        }
        Err(other) => Err(repair_failure(other, None, &HashMap::new(), &recovery.set)),
    }
}

/// Maps what repair reports to what the job reports.
fn repair_failure(
    error: RepairError,
    touched: Option<PathBuf>,
    paths: &HashMap<FileId, PathBuf>,
    set: &RecoverySet,
) -> JobError {
    let name_of = |id: FileId| {
        set.file(id)
            .map_or_else(|| id.to_string(), |file| file.name.clone())
    };
    match error {
        RepairError::Unrepairable { needed, available } => {
            JobError::Unrepairable { needed, available }
        }
        RepairError::Singular { needed, rank } => JobError::RepairFailed {
            reason: RepairFailure::Singular {
                needed,
                determined: rank,
            },
        },
        RepairError::TooManySlices { slices } => JobError::RepairFailed {
            reason: RepairFailure::TooManySlices { slices },
        },
        RepairError::TooManyLost { lost, max } => JobError::RepairFailed {
            reason: RepairFailure::TooManyLost { lost, max },
        },
        RepairError::ChecksumMismatch { file, .. } => JobError::RepairFailed {
            reason: RepairFailure::BadRecoveryData {
                file: name_of(file),
            },
        },
        RepairError::InputMissing(file) => JobError::from_io(
            paths
                .get(&file)
                .cloned()
                .unwrap_or_else(|| PathBuf::from(name_of(file))),
            io::Error::from(io::ErrorKind::NotFound),
        ),
        RepairError::Io(source) => JobError::from_io(touched.unwrap_or_default(), source),
        error @ (RepairError::ReportMismatch { .. } | RepairError::PlanMismatch { .. }) => {
            internal("repairing", error)
        }
    }
}

/// Repair over the job's files: the set's files where they are, new files beside them, recovery
/// volumes where they were downloaded.
struct Storage<'a> {
    files_dir: &'a Path,
    set: &'a RecoverySet,
    paths: HashMap<FileId, PathBuf>,
    recovery: Vec<PathBuf>,
    names: NameRegistry,
    created: Vec<(FileId, PathBuf, String)>,
    touched: Option<PathBuf>,
    /// The first file a read failed in: repair reads several at once on the pool, so the file
    /// opened last is not always the one that failed.
    failed: &'a Mutex<Option<PathBuf>>,
    meter: &'a Meter<'a>,
}

/// A file repair reads, which records its path in `failed` when a read fails.
struct Input<'a> {
    file: Counted<'a, Announced>,
    path: PathBuf,
    failed: &'a Mutex<Option<PathBuf>>,
}

impl ReadAt for Input<'_> {
    fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()> {
        self.file.read_exact_at(buf, offset).inspect_err(|_| {
            self.failed
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get_or_insert_with(|| self.path.clone());
        })
    }

    fn will_read(&self, offset: u64, len: u64) {
        self.file.will_read(offset, len);
    }

    fn has_read(&self, offset: u64, len: u64) {
        self.file.has_read(offset, len);
    }
}

impl<'a> Storage<'a> {
    fn input(&self, file: File, path: &Path) -> Input<'a> {
        Input {
            file: Counted::new(Announced(file), self.meter),
            path: path.to_path_buf(),
            failed: self.failed,
        }
    }

    /// Where a file of the set lives, made on first use for a file the post never delivered.
    fn path_of(&mut self, file: &FileDescription) -> PathBuf {
        if let Some(path) = self.paths.get(&file.id) {
            return path.clone();
        }
        let index = self.set.files.iter().position(|other| other.id == file.id);
        let wanted = par2_file_name(&file.name)
            .unwrap_or_else(|| generated_file_name(index.unwrap_or_default()));
        let name = self.names.claim(&wanted);
        let path = (0u32..)
            .map(|number| {
                self.files_dir.join(if number == 0 {
                    name.clone()
                } else {
                    numbered(&name, number)
                })
            })
            .find(|candidate| !candidate.exists())
            .unwrap_or_else(|| self.files_dir.join(&name));
        self.paths.insert(file.id, path.clone());
        self.created.push((file.id, path.clone(), name));
        path
    }
}

impl<'a> RepairStorage for Storage<'a> {
    type Reader = Input<'a>;
    type Writer = File;

    fn open_input(&mut self, file: &FileDescription) -> io::Result<Option<Self::Reader>> {
        let Some(path) = self.paths.get(&file.id) else {
            return Ok(None);
        };
        self.touched = Some(path.clone());
        match File::open(path) {
            Ok(handle) => Ok(Some(self.input(handle, path))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn open_output(&mut self, file: &FileDescription) -> io::Result<Self::Writer> {
        let path = self.path_of(file);
        self.touched = Some(path.clone());
        let handle = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)?;
        handle.set_len(file.length)?;
        Ok(handle)
    }

    fn open_recovery(&mut self, source: usize) -> io::Result<Self::Reader> {
        let path = self.recovery.get(source).ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "a recovery volume has no file")
        })?;
        self.touched = Some(path.clone());
        Ok(self.input(File::open(path)?, path))
    }
}

/// What the damaged and the missing files of the set have still to take of the disk to be whole.
fn bytes_to_write(recovery: &Recovery, held: &[Held]) -> u64 {
    let files = recovery.report.files.iter().filter_map(|(id, state)| {
        if *state == FileState::Complete {
            return None;
        }
        let there = recovery.members.get(id).and_then(|&at| held.get(at));
        let taken = there
            .and_then(|file| fs::metadata(&file.path).ok())
            .map_or(0, |meta| meta.blocks().saturating_mul(512));
        Some(recovery.set.file(*id)?.length.saturating_sub(taken))
    });
    files.fold(0, u64::saturating_add)
}

/// What a repair by `plan` reads: every good slice of the set, whichever file it is in, the
/// recovery blocks it uses, and then the damaged files once more, to check them.
fn bytes_to_read(recovery: &Recovery, plan: &RepairPlan) -> u64 {
    let slice_size = recovery.set.slice_size;
    let files = recovery.report.files.iter().filter_map(|(id, state)| {
        let length = recovery.set.file(*id)?.length;
        Some(match state {
            FileState::Complete | FileState::Missing => length,
            FileState::Damaged { bad_slices, .. } => {
                let lost = bad_slices.iter().fold(0u64, |sum, &slice| {
                    let start = u64::from(slice).saturating_mul(slice_size);
                    sum.saturating_add(length.saturating_sub(start).min(slice_size))
                });
                length.saturating_sub(lost).saturating_add(length)
            }
        })
    });
    let blocks = (plan.blocks_used().len() as u64).saturating_mul(slice_size);
    files.fold(blocks, u64::saturating_add)
}

/// Rebuilds what the plan says is lost, from the recovery blocks of `scans`, then checks the
/// files that were damaged again.
///
/// # Errors
///
/// [`JobError::RepairFailed`] when repair fails or the repaired files still do not verify, and
/// [`JobError::Io`] or [`JobError::DiskFull`] when a file cannot be read or written.
pub(super) fn repair(
    recovery: &mut Recovery,
    scans: &[Scanned],
    plan: &RepairPlan,
    held: &mut Vec<Held>,
    files_dir: &Path,
    observe: &Observe<'_>,
) -> Result<RepairStats, JobError> {
    let set = &recovery.set;
    let paths: HashMap<FileId, PathBuf> = recovery
        .members
        .iter()
        .map(|(id, position)| (*id, held[*position].path.clone()))
        .collect();
    let mut names = NameRegistry::default();
    for file in held.iter() {
        names.claim(&file.name());
    }
    let to_read = bytes_to_read(recovery, plan);
    let meter = Meter::new(observe, to_read);
    let failed = Mutex::new(None);
    let mut storage = Storage {
        files_dir,
        set,
        paths: paths.clone(),
        recovery: scans
            .iter()
            .map(|scanned| held[scanned.held].path.clone())
            .collect(),
        names,
        created: Vec::new(),
        touched: None,
        failed: &failed,
        meter: &meter,
    };
    let options = RepairOptions {
        read_ahead: at_once(to_read),
        ..RepairOptions::default()
    };
    let stats = set.repair(plan, &mut storage, &options).map_err(|error| {
        let failed = failed.lock().unwrap_or_else(PoisonError::into_inner).take();
        repair_failure(error, failed.or(storage.touched.take()), &paths, set)
    });
    let created = std::mem::take(&mut storage.created);
    drop(storage);
    for (id, path, name) in created {
        let mut made = Held::new(None, path, 0, false);
        made.name = name;
        held.push(made);
        recovery.members.insert(id, held.len() - 1);
    }
    let stats = stats.map_err(|error| error.needing(bytes_to_write(recovery, held)))?;

    // The damaged files are checked again in parallel: a repair often touches every volume of a
    // set, and checking them one after another left every thread but one idle.
    let damaged: Vec<(FileId, Option<&PathBuf>)> = recovery
        .report
        .files
        .iter()
        .filter(|(_, state)| *state != FileState::Complete)
        .map(|(id, _)| (*id, recovery.members.get(id).map(|&p| &held[p].path)))
        .collect();
    let checks: Vec<Result<bool, JobError>> = damaged
        .par_iter()
        .map(|&(id, path)| {
            let Some(path) = path else {
                return Ok(false);
            };
            let file = File::open(path).map_err(|source| JobError::from_io(path, source))?;
            let file = Counted::new(SideBySide::new(file), &meter);
            match recovery.set.verify_file(id, file) {
                Ok(FileStatus::Complete) => Ok(true),
                Ok(FileStatus::Damaged { .. }) => Ok(false),
                Err(error) => Err(par2_error(path, "verifying a repaired file", error)),
            }
        })
        .collect();
    let mut still_damaged = 0u32;
    for check in checks {
        if !check? {
            still_damaged += 1;
        }
    }
    if still_damaged > 0 {
        return Err(JobError::RepairFailed {
            reason: RepairFailure::StillDamaged {
                files: still_damaged,
            },
        });
    }
    meter.finish();
    recovery.mark_clean();
    Ok(stats)
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use fusenet_par2::FileHashes;

    use super::*;
    use crate::hashing::WrittenHashes;

    #[test]
    fn verify_counts_a_file_once_whether_its_hashes_fit_the_set_or_it_is_read() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/e2e/dod2-repair");
        let set = read_index(&dir.join("post.par2")).unwrap();
        let file = set.files.iter().min_by_key(|file| file.length).unwrap();
        let path = dir.join(&file.name);
        let total = set.files.iter().map(|file| file.length).sum::<u64>();
        assert!(2 * file.length < total, "a file counted twice would show");
        let once = (file.length * 1000 / total) as f32 / 1000.0;
        for slice_size in [set.slice_size, set.slice_size * 2] {
            let mut held = Held::new(None, path.clone(), 0, false);
            let hashes = FileHashes {
                slice_size,
                length: file.length,
                slices: file.slices.clone(),
            };
            held.hashes = WrittenHashes::of(hashes, &path).map(Arc::new);
            let fractions = Mutex::new(Vec::new());
            let observe = |update| {
                if let Update::Fraction(fraction) = update {
                    fractions.lock().unwrap().push(fraction);
                }
                true
            };
            let members = HashMap::from([(file.id, 0)]);
            let report = verify(&set, &members, &[held], &dir, &observe).unwrap();
            assert!(
                report.files.contains(&(file.id, FileState::Complete)),
                "{slice_size}"
            );
            let fractions = fractions.into_inner().unwrap();
            assert_eq!(
                fractions[fractions.len() - 2..],
                [once, 1.0],
                "slices of {slice_size}: the file counted once, then the stage ends"
            );
        }
    }

    #[test]
    fn a_failed_repair_read_names_its_own_file_not_the_one_opened_last() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/e2e/dod2-repair");
        let observe = |_| true;
        let meter = Meter::new(&observe, 1);
        let failed = Mutex::new(None);
        let open = |name: &str| {
            let path = dir.join(name);
            Input {
                file: Counted::new(Announced(File::open(&path).unwrap()), &meter),
                path,
                failed: &failed,
            }
        };
        let (alpha, beta) = (open("alpha.bin"), open("beta.bin"));
        let past_the_end = fs::metadata(dir.join("alpha.bin")).unwrap().len();
        let mut buf = [0u8; 16];
        beta.read_exact_at(&mut buf, 0).unwrap();
        assert_eq!(
            *failed.lock().unwrap(),
            None,
            "a read that works names nothing"
        );
        alpha.read_exact_at(&mut buf, past_the_end).unwrap_err();
        beta.read_exact_at(&mut buf, u64::MAX / 2).unwrap_err();
        assert_eq!(
            *failed.lock().unwrap(),
            Some(dir.join("alpha.bin")),
            "the first failure"
        );
    }

    #[test]
    fn a_name_from_the_set_becomes_one_safe_file_name_or_nothing() {
        let cases = [
            ("alpha.bin", Some("alpha.bin")),
            ("docs/delta.bin", Some("delta.bin")),
            ("docs\\delta.bin", Some("delta.bin")),
            ("../../escape", Some("escape")),
            ("/etc/passwd", Some("passwd")),
            ("a/b/c.txt", Some("c.txt")),
            ("..", None),
            (".", None),
            ("a/..", None),
            ("dir/", None),
            ("", None),
            ("nul\0byte", None),
            ("tab\tname", None),
            ("   ", None),
        ];
        for (name, want) in cases {
            assert_eq!(par2_file_name(name).as_deref(), want, "{name:?}");
        }
        assert_eq!(par2_file_name(&"x".repeat(256)), None);
        assert!(par2_file_name(&"x".repeat(255)).is_some());
    }

    #[test]
    fn an_error_with_its_path_keeps_its_kind_so_a_full_disk_is_still_recognised() {
        let error = at(
            Path::new("/work/files/a.bin"),
            io::Error::from(io::ErrorKind::StorageFull),
        );
        assert_eq!(error.kind(), io::ErrorKind::StorageFull);
        assert!(error.to_string().starts_with("/work/files/a.bin: "));
        assert!(matches!(
            JobError::from_io("/work/files", error),
            JobError::DiskFull { .. }
        ));
    }
}
