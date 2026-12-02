//! Unpacking RAR sets into a staging directory, one verified file at a time.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};

use fusenet_rar::{
    Archive, Entry, EntryKind, EntryPath, Format, OpenOptions, RarError, VolumeSet,
    group_volume_names,
};

use super::classify::Signature;
use super::meter::Meter;
use super::{Held, Observe, ResultFile};
use crate::error::{ExtractFailure, JobError};
use crate::fsutil::move_file;
use crate::names::numbered;
use crate::report::{ArchiveFormat, PackedArchive};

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
    /// The 7z and zip archives, which stay as they are, as positions in the job's files.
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

/// Finds the archives among the job's files by reading their first bytes, never their names.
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
        sets: group(held, &rars),
        packed,
    })
}

/// Splits RAR volumes into sets by their names. Volumes whose names follow no scheme, which is
/// what obfuscation without PAR2 leaves, are taken to be one set.
fn group(held: &[Held], rars: &[usize]) -> Vec<RarSet> {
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
    let loose: Vec<usize> = rars
        .iter()
        .copied()
        .filter(|position| !placed.contains(position))
        .collect();
    if let Some(&first) = loose.first() {
        sets.push(RarSet {
            name: held[first].name(),
            volumes: loose,
        });
    }
    sets
}

fn failed(archive: &str, reason: ExtractFailure) -> JobError {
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
        RarError::Io(source) => JobError::from_io(path, source),
    }
}

/// Hands out the paths unpacked files take, so no file replaces another. A path that is taken
/// gets a number before its extension, and a path that would need a file to be a directory is
/// refused.
#[derive(Debug, Default)]
struct Claims {
    files: HashSet<String>,
    dirs: HashSet<String>,
}

impl Claims {
    /// A name that results will have, to keep unpacked files off it.
    fn reserve(&mut self, name: &str) {
        self.files.insert(name.to_lowercase());
    }

    /// The path under the staging directory for `entry`. The comparison ignores case, as a
    /// case-insensitive filesystem does.
    fn claim(&mut self, entry: &EntryPath) -> Result<PathBuf, String> {
        let parts: Vec<&str> = entry.as_components().collect();
        let Some((last, parents)) = parts.split_last() else {
            return Err(entry.to_string());
        };
        let mut prefix = String::new();
        let mut directories = Vec::with_capacity(parents.len());
        for part in parents {
            if !prefix.is_empty() {
                prefix.push('/');
            }
            prefix.push_str(&part.to_lowercase());
            if self.files.contains(&prefix) {
                return Err(entry.to_string());
            }
            directories.push(prefix.clone());
        }
        let key = |name: &str| {
            if prefix.is_empty() {
                name.to_lowercase()
            } else {
                format!("{prefix}/{}", name.to_lowercase())
            }
        };
        let mut name = (*last).to_owned();
        let mut number = 0;
        while self.files.contains(&key(&name)) || self.dirs.contains(&key(&name)) {
            number += 1;
            name = numbered(last, number);
        }
        self.dirs.extend(directories);
        self.files.insert(key(&name));
        Ok(parents
            .iter()
            .fold(PathBuf::new(), |path, part| path.join(part))
            .join(name))
    }
}

/// A writer that refuses bytes past the size its entry declared, so an archive cannot make the
/// engine write more than it promised however it lies about its compressed data.
struct Budget<'a, W> {
    inner: W,
    remaining: u64,
    meter: &'a Meter<'a>,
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
        self.meter.add(written as u64)?;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// What to unpack and where it goes.
pub(super) struct Unpack<'a> {
    pub(super) held: &'a [Held],
    pub(super) sets: &'a [RarSet],
    pub(super) password: Option<&'a str>,
    pub(super) dictionary_cap: u64,
    pub(super) staging: &'a Path,
    /// Names at the top of the result that unpacked files must not take.
    pub(super) reserved: &'a [String],
    pub(super) observe: &'a Observe<'a>,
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
        let outcome = self.unpack_all();
        if outcome.is_err() {
            let _ = fs::remove_dir_all(self.staging);
        }
        outcome
    }

    fn open(&self, set: &RarSet) -> Result<Archive<VolumeSet<BufReader<File>>>, JobError> {
        let first = &self.held[set.volumes[0]].path;
        let volumes = set
            .volumes
            .iter()
            .map(|&position| {
                let path = &self.held[position].path;
                File::open(path)
                    .map(BufReader::new)
                    .map_err(|source| JobError::from_io(path, source))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let options = OpenOptions {
            password: self.password.map(str::to_owned),
            dictionary_cap: self.dictionary_cap,
        };
        let listed = VolumeSet::new(volumes, self.password).and_then(|volumes| {
            let mut archive = Archive::open(volumes, &options)?;
            archive.list_all()?;
            Ok(archive)
        });
        listed.map_err(|error| rar_error(error, &set.name, first, &[]))
    }

    fn unpack_all(&self) -> Result<Unpacked, JobError> {
        match fs::remove_dir_all(self.staging) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                return Err(JobError::from_io(self.staging, error));
            }
            _ => {}
        }
        let scratch = self.staging.join(SCRATCH);
        fs::create_dir_all(&scratch).map_err(|source| JobError::from_io(&scratch, source))?;

        let mut archives = Vec::with_capacity(self.sets.len());
        for set in self.sets {
            archives.push(self.open(set)?);
        }
        let mut total = 0u64;
        for archive in &archives {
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
        }

        let meter = Meter::new(self.observe, total);
        let mut claims = Claims::default();
        claims.reserve(SCRATCH);
        for name in self.reserved {
            claims.reserve(name);
        }
        let mut unpacked = Unpacked::default();
        let mut counter = 0u32;
        for (set, mut archive) in self.sets.iter().zip(archives) {
            let entries: Vec<Entry> = archive.entries().to_vec();
            for (index, entry) in entries.iter().enumerate() {
                if entry.kind != EntryKind::File {
                    continue;
                }
                let relative = claims
                    .claim(&entry.path)
                    .map_err(|path| failed(&set.name, ExtractFailure::PathConflict { path }))?;
                let temporary = scratch.join(counter.to_string());
                counter += 1;
                let file = File::create_new(&temporary)
                    .map_err(|source| JobError::from_io(&temporary, source))?;
                let mut out = Budget {
                    inner: BufWriter::with_capacity(256 * 1024, file),
                    remaining: entry.unpacked_size,
                    meter: &meter,
                };
                let extracted = archive
                    .extract(index, &mut out)
                    .and_then(|()| out.flush().map_err(RarError::Io));
                drop(out);
                extracted.map_err(|error| rar_error(error, &set.name, &temporary, &entries))?;
                let path = self.staging.join(&relative);
                if let Some(parent) = path.parent() {
                    fs::create_dir_all(parent)
                        .map_err(|source| JobError::from_io(parent, source))?;
                }
                move_file(&temporary, &path).map_err(|source| JobError::from_io(&path, source))?;
                unpacked.files += 1;
                unpacked.bytes += entry.unpacked_size;
                unpacked.results.push(ResultFile {
                    file: None,
                    path,
                    relative,
                });
            }
        }
        meter.finish();
        Ok(unpacked)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::postprocess::Update;

    fn path(name: &str) -> EntryPath {
        EntryPath::new(name).unwrap()
    }

    fn quiet(_: Update) -> bool {
        true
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
    fn the_budget_lets_an_entry_write_its_declared_size_and_not_a_byte_more() {
        let meter = Meter::new(&quiet, 4);
        let mut out = Budget {
            inner: Vec::new(),
            remaining: 4,
            meter: &meter,
        };
        out.write_all(b"ab").unwrap();
        out.write_all(b"cd").unwrap();
        let error = out.write_all(b"e").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::FileTooLarge);
        assert_eq!(out.inner, b"abcd");

        let mut out = Budget {
            inner: Vec::new(),
            remaining: 3,
            meter: &meter,
        };
        let error = out.write(b"abcd").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::FileTooLarge);
        assert!(
            out.inner.is_empty(),
            "a write that would overrun writes nothing"
        );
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
        let sets = group(&files, &rars);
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

    #[test]
    fn volumes_with_no_naming_scheme_form_one_set() {
        let files = held(&["3f9a", "0c11", "7777", "x.part1.rar"]);
        let rars: Vec<usize> = (0..files.len()).collect();
        let sets = group(&files, &rars);
        assert_eq!(
            names(&files, &sets),
            [vec!["x.part1.rar"], vec!["3f9a", "0c11", "7777"]]
        );
        assert_eq!(sets[1].name, "3f9a");
    }
}
