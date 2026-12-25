//! Unpacking RAR sets into a staging directory, one verified file at a time.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use fusenet_rar::{
    Archive, Entry, EntryKind, EntryPath, Format, LabelReader, OpenOptions, RarError, VolumeSource,
    group_volume_names, volume_order,
};

use super::classify::Signature;
use super::meter::Meter;
use super::{Held, Observe, ResultFile};
use crate::error::{ExtractFailure, JobError};
use crate::fsutil::move_file;
use crate::names::numbered;
use crate::report::{ArchiveFormat, PackedArchive};
use crate::space::Writes;

/// Where entries are written under a temporary name until their checksum has passed. It is
/// inside the staging directory, so a rename out of it never crosses a filesystem, and no
/// entry can be given its name.
const SCRATCH: &str = ".partial";

/// The volumes of one archive, as positions in the job's files, in volume order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RarSet {
    /// The first volume's name, which is how failures name the archive.
    pub(super) name: String,
    pub(super) volumes: Vec<usize>,
}

/// What unpacking produced.
#[derive(Debug, Default)]
pub(super) struct Unpacked {
    pub(super) results: Vec<ResultFile>,
    pub(super) files: u32,
    pub(super) bytes: u64,
}

/// The archives among the job's files.
#[derive(Debug, Default)]
pub(super) struct Archives {
    /// The RAR sets, which are unpacked.
    pub(super) sets: Vec<RarSet>,
    /// The 7z and zip archives, left packed by default, as positions in the job's files.
    pub(super) packed: Vec<(usize, ArchiveFormat)>,
}

impl Archives {
    pub(super) fn left_packed(&self, held: &[Held]) -> Vec<PackedArchive> {
        self.packed
            .iter()
            .map(|&(position, format)| PackedArchive {
                name: held[position].name(),
                format,
            })
            .collect()
    }
}

/// Finds the archives among the job's files by their first bytes, and by their names only where
/// [`Signature`] says a name decides.
///
/// # Errors
///
/// [`JobError::Io`] if a file cannot be read.
pub(super) fn find_archives(held: &[Held]) -> Result<Archives, JobError> {
    let mut rars = Vec::new();
    let mut packed = Vec::new();
    for (position, file) in held.iter().enumerate().filter(|(_, file)| !file.par2) {
        let signature = Signature::of(&file.path, &file.name)
            .map_err(|source| JobError::from_io(&file.path, source))?;
        match signature {
            Signature::Rar => rars.push(position),
            Signature::Packed(format) => packed.push((position, format)),
            Signature::Par2 | Signature::Other => {}
        }
    }
    Ok(Archives {
        sets: group(held, &rars)?,
        packed,
    })
}

/// Only a single RAR 4 volume that needs a password uses the optional decoder.
/// Damaged headers and all other unsupported features stay with the native reader.
pub(super) fn encrypted_rar4(path: &Path) -> bool {
    let source = Volumes {
        paths: vec![path.to_owned()],
        open: None,
    };
    match Archive::open(source, &OpenOptions::default()) {
        Ok(mut archive) => {
            archive.format() == Format::Rar4
                && archive.list_all().is_ok()
                && archive.entries().iter().any(|entry| entry.encrypted)
        }
        Err(RarError::UnsupportedArchive {
            reason: fusenet_rar::Unsupported::Rar4Encryption,
        }) => true,
        _ => false,
    }
}

/// Splits RAR volumes into sets by their names. Volumes whose names follow no scheme, which is
/// what obfuscation without PAR2 leaves, are split by what their headers say: an archive of one
/// volume is a set of its own. The headers of the others cannot tell the volumes of one set from
/// those of another, so they are taken to be one set.
fn group(held: &[Held], rars: &[usize]) -> Result<Vec<RarSet>, JobError> {
    let names: Vec<String> = rars.iter().map(|&position| held[position].name()).collect();
    let by_name: HashMap<&str, usize> = names
        .iter()
        .map(String::as_str)
        .zip(rars.iter().copied())
        .collect();
    let mut placed = HashSet::new();
    let mut sets = Vec::new();
    for group in group_volume_names(names.iter().map(String::as_str)) {
        let volumes: Vec<usize> = group
            .iter()
            .filter_map(|name| by_name.get(name).copied())
            .collect();
        placed.extend(volumes.iter().copied());
        if let (Some(first), false) = (group.first(), volumes.is_empty()) {
            sets.push(RarSet {
                name: (*first).to_owned(),
                volumes,
            });
        }
    }
    let mut loose = Vec::new();
    for &position in rars.iter().filter(|position| !placed.contains(position)) {
        if is_single_volume(&held[position].path)? {
            sets.push(RarSet {
                name: held[position].name(),
                volumes: vec![position],
            });
        } else {
            loose.push(position);
        }
    }
    if let Some(&first) = loose.first() {
        sets.push(RarSet {
            name: held[first].name(),
            volumes: loose,
        });
    }
    Ok(sets)
}

/// Whether the headers of the RAR file at `path` say it is a whole archive: volume 0, with no
/// volume after it. Headers that cannot be read without a password, or at all, say nothing.
fn is_single_volume(path: &Path) -> Result<bool, JobError> {
    let mut reader = File::open(path)
        .map(BufReader::new)
        .map_err(|source| JobError::from_io(path, source))?;
    match LabelReader::new(None).read(&mut reader) {
        Ok(label) => Ok(label.number == Some(0) && !label.has_next),
        Err(RarError::Io(source)) => Err(JobError::from_io(path, source)),
        Err(_) => Ok(false),
    }
}

pub(super) fn failed(archive: &str, reason: ExtractFailure) -> JobError {
    JobError::ExtractFailed {
        archive: archive.to_owned(),
        reason,
    }
}

fn rar_error(error: RarError, archive: &str, path: &Path, entries: &[Entry]) -> JobError {
    match error {
        RarError::NotRar => JobError::Internal(format!(
            "{archive} has a RAR signature but is not a RAR archive"
        )),
        RarError::Truncated { .. } => failed(archive, ExtractFailure::Truncated),
        RarError::Corrupt { reason, .. } => failed(archive, ExtractFailure::Corrupt(reason)),
        RarError::MissingVolume { index } => {
            failed(archive, ExtractFailure::MissingVolume { volume: index })
        }
        RarError::PasswordRequired => JobError::PasswordRequired,
        RarError::WrongPassword => JobError::WrongPassword,
        RarError::UnsupportedArchive { reason } => JobError::UnsupportedArchive { reason },
        RarError::PathTraversal { name } => failed(archive, ExtractFailure::UnsafeName { name }),
        RarError::ChecksumMismatch { entry } => failed(
            archive,
            ExtractFailure::ChecksumMismatch {
                file: entries
                    .get(entry)
                    .map_or_else(|| format!("entry {entry}"), |entry| entry.path.to_string()),
            },
        ),
        RarError::NoSuchEntry { index } => {
            JobError::Internal(format!("{archive} has no entry {index}"))
        }
        RarError::ChainOutgrown { entry } => JobError::Internal(format!(
            "{archive} was extracted at entry {entry} before it was listed whole"
        )),
        RarError::Io(source) => JobError::from_io(path, source),
    }
}

/// Hands out the paths unpacked files take, so no file replaces another. A path that is taken
/// gets a number before its extension, and a path that would need a file to be a directory is
/// refused.
#[derive(Debug, Default, Clone)]
pub(super) struct Claims {
    /// Each directory handed out, by its parent and its name in lower case, so a path costs
    /// what its names do however deep it is. The staging directory is [`ROOT`].
    dirs: HashMap<(Dir, String), Dir>,
    /// Each file handed out, by its directory and its name in lower case.
    files: HashSet<(Dir, String)>,
    /// For each path asked for more than once, the number to try first when it is asked for again.
    /// Every lower one was taken when it was counted, and nothing is ever given back.
    next: HashMap<(Dir, String), u32>,
}

/// A directory of [`Claims`]: [`ROOT`], or one more than the directories made before it.
type Dir = usize;

const ROOT: Dir = 0;

/// The directories a path runs through: the deepest one that exists, and the names of the ones
/// below it that do not yet, in lower case.
struct Parents {
    deepest: Dir,
    missing: Vec<String>,
}

impl Claims {
    /// Claims with the names the results will have, which unpacked files must keep off, and the
    /// scratch directory's.
    pub(super) fn reserving(reserved: &[String]) -> Self {
        let mut claims = Self::default();
        claims.reserve(SCRATCH);
        for name in reserved {
            claims.reserve(name);
        }
        claims
    }

    /// A name that results will have, to keep unpacked files off it.
    fn reserve(&mut self, name: &str) {
        self.files.insert((ROOT, name.to_lowercase()));
    }

    /// The directories above a path's last name, or `None` when one of them is a file.
    fn parents(&self, parents: &[&str]) -> Option<Parents> {
        let mut deepest = ROOT;
        let mut missing = Vec::new();
        for part in parents {
            let key = (deepest, part.to_lowercase());
            if !missing.is_empty() {
                missing.push(key.1);
            } else if self.files.contains(&key) {
                return None;
            } else if let Some(&dir) = self.dirs.get(&key) {
                deepest = dir;
            } else {
                missing.push(key.1);
            }
        }
        Some(Parents { deepest, missing })
    }

    /// Whether a file or a directory has `name` in the directory `parents` lead to.
    fn taken(&self, parents: &Parents, name: &str) -> bool {
        if !parents.missing.is_empty() {
            return false;
        }
        let key = (parents.deepest, name.to_lowercase());
        self.files.contains(&key) || self.dirs.contains_key(&key)
    }

    /// Makes the directories `parents` lack and gives `name` in the last of them to a file.
    /// Returns that directory.
    fn take(&mut self, parents: Parents, name: &str) -> Dir {
        let mut dir = parents.deepest;
        for part in parents.missing {
            let made = self.dirs.len() + 1;
            self.dirs.insert((dir, part), made);
            dir = made;
        }
        self.files.insert((dir, name.to_lowercase()));
        dir
    }

    /// The path under the staging directory for `entry`. The comparison ignores case, as a
    /// case-insensitive filesystem does.
    pub(super) fn claim(&mut self, entry: &EntryPath) -> Result<PathBuf, String> {
        let parts: Vec<&str> = entry.as_components().collect();
        let Some((last, above)) = parts.split_last() else {
            return Err(entry.to_string());
        };
        let parents = self.parents(above).ok_or_else(|| entry.to_string())?;
        let asked = last.to_lowercase();
        let mut number = if parents.missing.is_empty() {
            let key = (parents.deepest, asked.clone());
            self.next.get(&key).copied().unwrap_or(0)
        } else {
            0
        };
        loop {
            let name = match number {
                0 => (*last).to_owned(),
                _ => numbered(last, number),
            };
            number += 1;
            if !self.taken(&parents, &name) {
                let dir = self.take(parents, &name);
                if number > 1 {
                    self.next.insert((dir, asked), number);
                }
                return Ok(above
                    .iter()
                    .fold(PathBuf::new(), |path, part| path.join(part))
                    .join(name));
            }
        }
    }

    /// The bytes of the names the claims keep.
    #[cfg(test)]
    fn held_bytes(&self) -> usize {
        self.files
            .iter()
            .chain(self.dirs.keys())
            .chain(self.next.keys())
            .map(|(_, name)| name.len())
            .sum()
    }

    /// Gives `relative`, a path that an unpacking made under another directory, to the file that
    /// made it, if it is still free. Claiming it would have numbered it otherwise, and a path
    /// that is taken must not move: nothing is claimed then.
    pub(super) fn claim_exact(&mut self, relative: &Path) -> bool {
        let parts: Vec<String> = relative
            .iter()
            .map(|part| part.to_string_lossy().into_owned())
            .collect();
        let Some((last, above)) = parts.split_last() else {
            return false;
        };
        let above: Vec<&str> = above.iter().map(String::as_str).collect();
        let Some(parents) = self.parents(&above) else {
            return false;
        };
        if self.taken(&parents, last) {
            return false;
        }
        self.take(parents, last);
        true
    }
}

/// Told the size of every write an entry makes. An error stops the entry.
pub(super) type Written<'a> = dyn Fn(u64) -> io::Result<()> + 'a;

/// A writer that refuses bytes past the size its entry declared, so an archive cannot make the
/// engine write more than it promised however it lies about its compressed data.
struct Budget<'a, W> {
    inner: W,
    remaining: u64,
    written: &'a Written<'a>,
}

impl<W: Write> Write for Budget<'_, W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.len() as u64 > self.remaining {
            return Err(io::Error::new(
                io::ErrorKind::FileTooLarge,
                "an entry holds more bytes than it declared",
            ));
        }
        let written = self.inner.write(buf)?;
        self.remaining -= written as u64;
        (self.written)(written as u64)?;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// Empties the staging directory of what an earlier run left in it, and makes its scratch
/// directory.
pub(super) fn prepare(staging: &Path) -> Result<(), JobError> {
    match fs::remove_dir_all(staging) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => {
            return Err(JobError::from_io(staging, error));
        }
        _ => {}
    }
    let scratch = staging.join(SCRATCH);
    fs::create_dir_all(&scratch).map_err(|source| JobError::from_io(&scratch, source))
}

/// One unpacking run, from entry to entry: the paths it has given out and what it has made.
pub(super) struct Extraction<'a> {
    staging: &'a Path,
    scratch: PathBuf,
    claims: Claims,
    counter: u32,
    unpacked: Unpacked,
    written: &'a Written<'a>,
}

impl<'a> Extraction<'a> {
    /// `claims` are the paths that other files of the result already have.
    pub(super) fn new(staging: &'a Path, claims: Claims, written: &'a Written<'a>) -> Self {
        Self {
            staging,
            scratch: staging.join(SCRATCH),
            claims,
            counter: 0,
            unpacked: Unpacked::default(),
            written,
        }
    }

    /// Unpacks entry `index` of `archive`, which must be listed and be a file, under a temporary
    /// name until its checksum has passed. `set` names the archive in failures.
    pub(super) fn entry<S: VolumeSource>(
        &mut self,
        set: &str,
        archive: &mut Archive<S>,
        index: usize,
    ) -> Result<(), JobError> {
        let Some(entry) = archive.entries().get(index).cloned() else {
            return Err(JobError::Internal(format!("{set} has no entry {index}")));
        };
        let relative = self
            .claims
            .claim(&entry.path)
            .map_err(|path| failed(set, ExtractFailure::PathConflict { path }))?;
        let temporary = self.scratch.join(self.counter.to_string());
        self.counter += 1;
        let file =
            File::create_new(&temporary).map_err(|source| JobError::from_io(&temporary, source))?;
        let mut out = Budget {
            inner: BufWriter::with_capacity(256 * 1024, file),
            remaining: entry.unpacked_size,
            written: self.written,
        };
        let extracted = archive
            .extract(index, &mut out)
            .and_then(|()| out.flush().map_err(RarError::Io));
        drop(out);
        extracted.map_err(|error| rar_error(error, set, &temporary, archive.entries()))?;
        let path = self.staging.join(&relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|source| JobError::from_io(parent, source))?;
        }
        move_file(&temporary, &path, &|| {}).map_err(|source| JobError::from_io(&path, source))?;
        self.unpacked.files += 1;
        self.unpacked.bytes += entry.unpacked_size;
        self.unpacked.results.push(ResultFile {
            file: None,
            path,
            relative,
        });
        Ok(())
    }

    pub(super) fn finish(self) -> Unpacked {
        self.unpacked
    }
}

/// What to unpack and where it goes.
pub(super) struct Unpack<'a> {
    pub(super) held: &'a [Held],
    pub(super) sets: &'a [RarSet],
    pub(super) password: Option<&'a str>,
    pub(super) dictionary_cap: u64,
    pub(super) staging: &'a Path,
    /// The paths that other files of the result have, which unpacked files must not take.
    pub(super) claims: &'a Claims,
    pub(super) observe: &'a Observe<'a>,
    /// Counts what is unpacked while it is on the disk: a run that fails takes back its count
    /// with its files.
    pub(super) written: &'a Writes,
}

impl Unpack<'_> {
    /// Unpacks every set into the staging directory, each file under a temporary name until its
    /// checksum has passed. Everything of this run is removed again if any part fails.
    ///
    /// # Errors
    ///
    /// The archive's own failures as [`JobError`]: a password that is missing or wrong, an
    /// unsupported feature, damage, and a full or failing disk.
    pub(super) fn run(&self) -> Result<Unpacked, JobError> {
        let made = AtomicU64::new(0);
        let outcome = self.unpack_all(&made);
        if outcome.is_err() {
            let _ = fs::remove_dir_all(self.staging);
            self.written.removed(made.load(Ordering::Relaxed));
        }
        outcome
    }

    /// The paths of `set`'s volumes, in the order their headers give them, and the reader of
    /// their labels, which the archives of the set are opened through so that they go on with
    /// the keys it derived.
    fn order(&self, set: &RarSet) -> Result<(Vec<PathBuf>, LabelReader), JobError> {
        let mut labels = LabelReader::new(self.password);
        let mut read = Vec::with_capacity(set.volumes.len());
        for &position in &set.volumes {
            let path = &self.held[position].path;
            let mut reader = File::open(path)
                .map(BufReader::new)
                .map_err(|source| JobError::from_io(path, source))?;
            let label = labels
                .read(&mut reader)
                .map_err(|error| rar_error(error, &set.name, path, &[]))?;
            read.push(label);
        }
        let first = &self.held[set.volumes[0]].path;
        let order = volume_order(&read).map_err(|error| rar_error(error, &set.name, first, &[]))?;
        let paths = order
            .into_iter()
            .map(|index| self.held[set.volumes[index]].path.clone())
            .collect();
        Ok((paths, labels))
    }

    /// Opens `set`, whose volumes are `paths` in volume order, and lists every entry.
    fn open(
        &self,
        set: &RarSet,
        paths: Vec<PathBuf>,
        labels: &LabelReader,
    ) -> Result<Archive<Volumes>, JobError> {
        let options = OpenOptions {
            password: self.password.map(str::to_owned),
            dictionary_cap: self.dictionary_cap,
        };
        let first = &self.held[set.volumes[0]].path;
        labels
            .open(Volumes { paths, open: None }, &options)
            .and_then(|mut archive| {
                archive.list_all()?;
                Ok(archive)
            })
            .map_err(|error| rar_error(error, &set.name, first, &[]))
    }

    /// Refuses to unpack `total` bytes when the staging directory's filesystem does not have them
    /// free. Each entry writes at most what it declares, so `total` is all the run can write.
    /// What other jobs are promised is not set against it: the job downloading beside this one
    /// holds on its own full disk and goes on once this one has published. A filesystem whose
    /// free space is unknown is not refused.
    fn check_room(&self, total: u64) -> Result<(), JobError> {
        match fs4::available_space(self.staging) {
            Ok(free) if free < total => Err(JobError::DiskFull {
                path: self.staging.to_owned(),
                needed: Some(total),
            }),
            _ => Ok(()),
        }
    }

    /// Lists every set before it writes a file, so that a set that cannot be unpacked fails the
    /// run first, and closes each set again before it opens the next.
    ///
    /// A disk that is full at any time after needs room for all of it: what is unpacked goes when
    /// one part fails.
    fn unpack_all(&self, made: &AtomicU64) -> Result<Unpacked, JobError> {
        let mut ordered = Vec::with_capacity(self.sets.len());
        let mut total = 0u64;
        for set in self.sets {
            let (paths, labels) = self.order(set)?;
            let archive = self.open(set, paths.clone(), &labels)?;
            for entry in archive
                .entries()
                .iter()
                .filter(|e| e.kind == EntryKind::File)
            {
                // RAR 4 encryption is not unpacked at all, so a password would not help: let
                // unpacking say so.
                if entry.encrypted && archive.format() == Format::Rar5 && self.password.is_none() {
                    return Err(JobError::PasswordRequired);
                }
                total = total.saturating_add(entry.unpacked_size);
            }
            ordered.push((paths, labels));
        }
        self.unpack_ordered(ordered, total, made)
            .map_err(|error| error.needing(total))
    }

    fn unpack_ordered(
        &self,
        ordered: Vec<(Vec<PathBuf>, LabelReader)>,
        total: u64,
        made: &AtomicU64,
    ) -> Result<Unpacked, JobError> {
        prepare(self.staging)?;
        self.check_room(total)?;
        let meter = Meter::new(self.observe, total);
        let written = |bytes| {
            made.fetch_add(bytes, Ordering::Relaxed);
            self.written.unpacked(bytes);
            meter.add(bytes)
        };
        let mut extraction = Extraction::new(self.staging, self.claims.clone(), &written);
        for (set, (paths, labels)) in self.sets.iter().zip(ordered) {
            let mut archive = self.open(set, paths, &labels)?;
            for index in 0..archive.entries().len() {
                if archive.entries()[index].kind == EntryKind::File {
                    extraction.entry(&set.name, &mut archive, index)?;
                }
            }
        }
        meter.finish();
        Ok(extraction.finish())
    }
}

/// The volumes of a set, in volume order, each opened when the archive reaches it. Only one is
/// open at a time, so a set of any number of volumes needs one file handle.
struct Volumes {
    paths: Vec<PathBuf>,
    open: Option<(u32, BufReader<File>)>,
}

impl VolumeSource for Volumes {
    type Reader = BufReader<File>;

    fn volume(&mut self, number: u32) -> io::Result<Option<&mut Self::Reader>> {
        let Some(path) = self.paths.get(number as usize) else {
            return Ok(None);
        };
        if self.open.as_ref().is_none_or(|(open, _)| *open != number) {
            // Closed before the next is opened, not after.
            self.open = None;
            self.open = Some((number, BufReader::new(File::open(path)?)));
        }
        Ok(self.open.as_mut().map(|(_, reader)| reader))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(name: &str) -> EntryPath {
        EntryPath::new(name).unwrap()
    }

    #[test]
    fn a_taken_path_gets_a_number_before_its_extension_and_each_path_is_given_once() {
        let mut claims = Claims::default();
        assert_eq!(
            claims.claim(&path("a.bin")).unwrap(),
            PathBuf::from("a.bin")
        );
        assert_eq!(
            claims.claim(&path("a.bin")).unwrap(),
            PathBuf::from("a.1.bin")
        );
        assert_eq!(
            claims.claim(&path("a.bin")).unwrap(),
            PathBuf::from("a.2.bin")
        );
        assert_eq!(
            claims.claim(&path("dir/sub/x.txt")).unwrap(),
            PathBuf::from("dir/sub/x.txt")
        );
        assert_eq!(
            claims.claim(&path("dir/sub/x.txt")).unwrap(),
            PathBuf::from("dir/sub/x.1.txt")
        );
        assert_eq!(
            claims.claim(&path("dir/y.txt")).unwrap(),
            PathBuf::from("dir/y.txt")
        );
    }

    #[test]
    fn paths_that_differ_only_in_case_collide_as_they_do_on_a_case_insensitive_disk() {
        let mut claims = Claims::default();
        assert_eq!(
            claims.claim(&path("Movie.MKV")).unwrap(),
            PathBuf::from("Movie.MKV")
        );
        assert_eq!(
            claims.claim(&path("movie.mkv")).unwrap(),
            PathBuf::from("movie.1.mkv")
        );
        assert_eq!(
            claims.claim(&path("DIR/a")).unwrap(),
            PathBuf::from("DIR/a")
        );
        assert_eq!(
            claims.claim(&path("dir/A")).unwrap(),
            PathBuf::from("dir/A.1")
        );
    }

    #[test]
    fn no_entry_can_take_the_name_of_the_scratch_directory() {
        let mut claims = Claims::default();
        claims.reserve(SCRATCH);
        assert_eq!(
            claims.claim(&path(".partial")).unwrap(),
            PathBuf::from(".partial.1")
        );
        assert!(claims.claim(&path(".PARTIAL/0")).is_err());
    }

    #[test]
    fn reserved_names_are_kept_off() {
        let mut claims = Claims::default();
        claims.reserve("Readme.TXT");
        assert_eq!(
            claims.claim(&path("readme.txt")).unwrap(),
            PathBuf::from("readme.1.txt")
        );
    }

    #[test]
    fn a_file_cannot_also_be_a_directory() {
        let mut claims = Claims::default();
        claims.claim(&path("a")).unwrap();
        assert_eq!(claims.claim(&path("a/b")).unwrap_err(), "a/b");
        claims.claim(&path("d/e")).unwrap();
        assert_eq!(claims.claim(&path("d")).unwrap(), PathBuf::from("d.1"));
        let mut claims = Claims::default();
        claims.reserve("movie.mkv");
        assert!(claims.claim(&path("movie.mkv/part")).is_err());
    }

    #[test]
    fn claims_keep_the_name_of_a_file_once() {
        let mut claims = Claims::default();
        for i in 0..100 {
            claims.claim(&path(&format!("file{i:02}"))).unwrap();
        }
        assert_eq!(claims.held_bytes(), 100 * "file00".len());
    }

    #[test]
    fn claims_keep_memory_linear_in_the_bytes_of_the_paths_they_were_given() {
        let mut claims = Claims::default();
        let mut given = 0;
        for i in 0..64 {
            let name = format!("e{i}/{}f", "a/".repeat(200));
            given += name.len();
            claims.claim(&path(&name)).unwrap();
        }
        let held = claims.held_bytes();
        assert!(
            held <= given,
            "{held} bytes held for {given} bytes of paths"
        );
    }

    #[test]
    fn a_path_another_unpacking_made_is_claimed_as_it_is_or_not_at_all() {
        let exact = |claims: &mut Claims, name: &str| claims.claim_exact(Path::new(name));
        let mut claims = Claims::reserving(&["Readme.TXT".to_owned()]);
        assert!(exact(&mut claims, "movie.mkv"));
        assert!(
            !exact(&mut claims, "MOVIE.mkv"),
            "a taken path, whatever its case"
        );
        assert!(
            exact(&mut claims, "movie.1.mkv"),
            "a numbered path is free until it is taken"
        );
        assert!(!exact(&mut claims, "readme.txt"), "a reserved name");
        assert!(
            !exact(&mut claims, "readme.txt/part"),
            "a file is no directory"
        );
        assert!(exact(&mut claims, "dir/sub/x.txt"));
        assert!(exact(&mut claims, "DIR/y.txt"), "a directory is shared");
        assert!(!exact(&mut claims, "dir"), "a directory is no file");
        assert!(
            !exact(&mut claims, ".partial"),
            "the scratch directory is never given"
        );
        assert!(!exact(&mut claims, ""));

        // What a later claim numbers is the same as if the paths had been claimed one by one.
        assert_eq!(
            claims.claim(&path("movie.mkv")).unwrap(),
            PathBuf::from("movie.2.mkv")
        );
    }

    #[test]
    fn the_budget_lets_an_entry_write_its_declared_size_and_not_a_byte_more() {
        let counted = std::cell::Cell::new(0u64);
        let written = |bytes| {
            counted.set(counted.get() + bytes);
            Ok(())
        };
        let mut out = Budget {
            inner: Vec::new(),
            remaining: 4,
            written: &written,
        };
        out.write_all(b"ab").unwrap();
        out.write_all(b"cd").unwrap();
        let error = out.write_all(b"e").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::FileTooLarge);
        assert_eq!(out.inner, b"abcd");
        assert_eq!(counted.get(), 4);

        let mut out = Budget {
            inner: Vec::new(),
            remaining: 3,
            written: &written,
        };
        let error = out.write(b"abcd").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::FileTooLarge);
        assert!(
            out.inner.is_empty(),
            "a write that would overrun writes nothing"
        );
    }

    #[test]
    fn a_write_the_run_refuses_stops_the_entry() {
        let stop = |_| Err(io::Error::other("stop"));
        let mut out = Budget {
            inner: Vec::new(),
            remaining: 9,
            written: &stop,
        };
        assert!(out.write_all(b"ab").is_err());
    }

    fn held(names: &[&str]) -> Vec<Held> {
        names
            .iter()
            .map(|name| Held::new(None, PathBuf::from("/files").join(name), 0, false))
            .collect()
    }

    fn names(held: &[Held], sets: &[RarSet]) -> Vec<Vec<String>> {
        sets.iter()
            .map(|set| set.volumes.iter().map(|&p| held[p].name()).collect())
            .collect()
    }

    #[test]
    fn volumes_group_by_naming_scheme_and_come_out_in_volume_order() {
        let files = held(&[
            "b.rar",
            "a.part2.rar",
            "b.r00",
            "a.part1.rar",
            "c.r01",
            "b.r01",
        ]);
        let rars: Vec<usize> = (0..files.len()).collect();
        let sets = group(&files, &rars).unwrap();
        assert_eq!(
            names(&files, &sets),
            [
                vec!["a.part1.rar", "a.part2.rar"],
                vec!["b.rar", "b.r00", "b.r01"],
                vec!["c.r01"],
            ]
        );
        assert_eq!(sets[0].name, "a.part1.rar");
    }
}
