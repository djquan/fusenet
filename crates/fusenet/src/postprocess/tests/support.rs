//! A scratch job directory, fixtures copied into it, and the checks tests share.

use std::collections::BTreeMap;
use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};

use sha2::{Digest, Sha256};

use crate::error::JobError;
use crate::events::JobEvent;
use crate::ids::{FileIndex, JobId};
use crate::options::PostProcess;
use crate::postprocess::{
    DirectArrival, DirectPermits, DirectPlan, DirectSettings, DirectUnpack, DownloadedFile,
    Finished, PostInput, PostOutcome, PostProcessor, ResultFile, Stage, Update, early_staging_of,
};
use crate::report::SkippedFile;
use crate::workdir::WorkDir;

static COUNTER: AtomicU32 = AtomicU32::new(0);

pub(super) fn fixture_dir(case: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures")
        .join(case)
}

/// A directory that goes away with the test.
pub(super) struct Scratch(pub(super) PathBuf);

impl Scratch {
    pub(super) fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "fusenet-post-{}-{}-{name}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(super) fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// `expected.sha256` of a fixture case: the hash of every result file, by path.
pub(super) fn expected(case: &str) -> BTreeMap<String, String> {
    let text = fs::read_to_string(fixture_dir(case).join("expected.sha256")).unwrap();
    text.lines()
        .map(|line| {
            let (hash, path) = line.split_once("  ").unwrap();
            (path.to_owned(), hash.to_owned())
        })
        .collect()
}

/// The hash of every result file, by path under the output directory.
pub(super) fn hashes(results: &[ResultFile]) -> BTreeMap<String, String> {
    results
        .iter()
        .map(|result| {
            let relative = result
                .relative
                .components()
                .map(|part| part.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            (relative, sha256_hex(&fs::read(&result.path).unwrap()))
        })
        .collect()
}

pub(super) fn names(results: &[ResultFile]) -> Vec<String> {
    let mut names: Vec<String> = results
        .iter()
        .map(|result| result.relative.to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// What a processor reported while it ran.
#[derive(Default)]
pub(super) struct Recorder {
    updates: Mutex<Vec<Update>>,
}

impl Recorder {
    pub(super) fn observer(&self) -> impl Fn(Update) -> bool + Sync + '_ {
        |update| {
            self.updates.lock().unwrap().push(update);
            true
        }
    }

    pub(super) fn updates(&self) -> Vec<Update> {
        self.updates.lock().unwrap().clone()
    }

    pub(super) fn stages(&self) -> Vec<Stage> {
        self.updates()
            .into_iter()
            .filter_map(|update| match update {
                Update::Stage(stage) => Some(stage),
                _ => None,
            })
            .collect()
    }

    pub(super) fn events(&self) -> Vec<JobEvent> {
        self.updates()
            .into_iter()
            .filter_map(|update| match update {
                Update::Event(event) => Some(event),
                _ => None,
            })
            .collect()
    }

    /// The fractions reported in each stage, in order, with the stage that started them.
    pub(super) fn fractions(&self) -> Vec<(Stage, Vec<f32>)> {
        let mut stages: Vec<(Stage, Vec<f32>)> = Vec::new();
        for update in self.updates() {
            match update {
                Update::Stage(stage) => stages.push((stage, Vec::new())),
                Update::Fraction(fraction) => {
                    if let Some((_, fractions)) = stages.last_mut() {
                        fractions.push(fraction);
                    }
                }
                Update::Event(_) => {}
            }
        }
        stages
    }
}

/// A job directory with files in it, and the knobs of a job's options.
pub(super) struct Rig {
    _scratch: Scratch,
    pub(super) work: WorkDir,
    pub(super) files: Vec<DownloadedFile>,
    pub(super) skipped: Vec<SkippedFile>,
    /// Where each skipped volume would come from if it were fetched.
    sources: BTreeMap<FileIndex, (String, String)>,
    /// The archive passwords to try, in order. The early unpacker is given the first.
    pub(super) passwords: Vec<String>,
    pub(super) keep_intermediates: bool,
    pub(super) dictionary_cap: u64,
    next: u32,
}

impl Rig {
    pub(super) fn new(name: &str) -> Self {
        let scratch = Scratch::new(name);
        let work = WorkDir::open(
            &scratch.0.join("work"),
            JobId::from_nzb_bytes(name.as_bytes()),
            b"nzb",
        )
        .unwrap();
        Self {
            _scratch: scratch,
            work,
            files: Vec::new(),
            skipped: Vec::new(),
            sources: BTreeMap::new(),
            passwords: Vec::new(),
            keep_intermediates: false,
            dictionary_cap: fusenet_rar::DEFAULT_DICTIONARY_CAP,
            next: 0,
        }
    }

    /// A path under the rig's scratch directory, outside the job.
    pub(super) fn scratch_path(&self, name: &str) -> PathBuf {
        self._scratch.0.join(name)
    }

    pub(super) fn path(&self, name: &str) -> PathBuf {
        self.work.files.join(name)
    }

    fn index(&mut self) -> FileIndex {
        self.next += 1;
        FileIndex::new(self.next - 1)
    }

    /// Puts `bytes` in the job's files, as a download would have.
    pub(super) fn add_bytes(&mut self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.path(name);
        fs::write(&path, bytes).unwrap();
        let file = self.index();
        self.files.push(DownloadedFile {
            file,
            path: path.clone(),
            missing_segments: 0,
        });
        path
    }

    /// Copies a fixture file in under its own name.
    pub(super) fn add(&mut self, case: &str, name: &str) -> PathBuf {
        self.add_as(case, name, name)
    }

    /// Copies a fixture file in under another name.
    pub(super) fn add_as(&mut self, case: &str, name: &str, as_name: &str) -> PathBuf {
        let bytes = fs::read(fixture_dir(case).join(name)).unwrap();
        self.add_bytes(as_name, &bytes)
    }

    /// Copies every file of a fixture case that is not a side file.
    pub(super) fn add_case(&mut self, case: &str) {
        self.add_case_except(case, &[]);
    }

    pub(super) fn add_case_except(&mut self, case: &str, leave_out: &[&str]) {
        let mut names: Vec<String> = fs::read_dir(fixture_dir(case))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| {
                !matches!(
                    name.as_str(),
                    "expected.sha256" | "password.txt" | "mapping.txt"
                )
            })
            .filter(|name| !leave_out.contains(&name.as_str()))
            .collect();
        names.sort();
        for name in names {
            self.add(case, &name);
        }
    }

    /// A PAR2 volume the download did not fetch, which repair may ask for.
    pub(super) fn skip(&mut self, case: &str, name: &str, blocks: u32) -> FileIndex {
        let file = self.index();
        self.skipped.push(SkippedFile {
            file,
            name_guess: Some(name.to_owned()),
            recovery_blocks: blocks,
        });
        self.sources
            .insert(file, (case.to_owned(), name.to_owned()));
        file
    }

    /// The skipped volumes as the download would deliver them.
    pub(super) fn deliver(&mut self, volumes: &[FileIndex]) -> Vec<DownloadedFile> {
        volumes
            .iter()
            .map(|file| {
                let (case, name) = self.sources[file].clone();
                let path = self.path(&name);
                fs::copy(fixture_dir(&case).join(&name), &path).unwrap();
                DownloadedFile {
                    file: *file,
                    path,
                    missing_segments: 0,
                }
            })
            .collect()
    }

    /// Which skipped volume is which, by name.
    pub(super) fn skipped_named(&self, name: &str) -> FileIndex {
        *self
            .sources
            .iter()
            .find(|(_, (_, source))| source == name)
            .map(|(file, _)| file)
            .unwrap()
    }

    /// Zeroes a byte range of a file, as the assembler leaves a missing article, and counts one
    /// missing segment against it.
    pub(super) fn drop_bytes(&mut self, name: &str, range: Range<usize>) {
        let path = self.path(name);
        let mut bytes = fs::read(&path).unwrap();
        bytes[range].fill(0);
        fs::write(&path, bytes).unwrap();
        self.files
            .iter_mut()
            .find(|file| file.path == path)
            .unwrap()
            .missing_segments += 1;
    }

    /// Flips one byte of a file, with no word to the processor.
    pub(super) fn flip_byte(&self, name: &str, offset: usize) {
        let path = self.path(name);
        let mut bytes = fs::read(&path).unwrap();
        bytes[offset] ^= 0x5a;
        fs::write(&path, bytes).unwrap();
    }

    pub(super) fn input(&self, mode: PostProcess) -> PostInput {
        PostInput {
            work: self.work.clone(),
            files: self.files.clone(),
            absent: Vec::new(),
            skipped: self.skipped.clone(),
            passwords: self.passwords.clone(),
            mode,
            keep_intermediates: self.keep_intermediates,
            dictionary_cap: self.dictionary_cap,
            total_segments: 100,
            direct: Vec::new(),
        }
    }

    pub(super) fn processor(&self, mode: PostProcess) -> PostProcessor {
        PostProcessor::new(self.input(mode))
    }

    /// Runs a fresh processor once.
    pub(super) fn run(&self, mode: PostProcess) -> (Result<PostOutcome, JobError>, Recorder) {
        let recorder = Recorder::default();
        let outcome = self.processor(mode).run(&recorder.observer());
        (outcome, recorder)
    }

    /// Unpacks the set whose volumes are `volumes`, as the download would have while it ran, with
    /// every volume whole at once, into the directory of set `set`, and waits until that has
    /// ended.
    pub(super) fn unpack_early(&self, set: usize, volumes: &[&str]) -> DirectUnpack {
        let names: Vec<(FileIndex, String)> = self
            .files
            .iter()
            .map(|file| {
                let name = file.path.file_name().unwrap().to_string_lossy();
                (file.file, name.into_owned())
            })
            .collect();
        // Planned from every file, as the download plans: a set of one volume is planned only
        // beside another set.
        let plan = DirectPlan::named(names.iter().map(|(file, name)| (*file, name.as_str())));
        let names: Vec<&(FileIndex, String)> = names
            .iter()
            .filter(|(_, name)| volumes.contains(&name.as_str()))
            .collect();
        let arrived = self
            .files
            .iter()
            .filter(|file| names.iter().any(|(given, _)| *given == file.file))
            .filter_map(|file| {
                Some(DirectArrival {
                    number: plan.place(file.file)?.number,
                    file: file.file,
                    path: file.path.clone(),
                })
            })
            .collect();
        let settings = DirectSettings {
            staging: early_staging_of(&self.work, set),
            password: self.passwords.first().cloned(),
            dictionary_cap: self.dictionary_cap,
            remaining: 0,
        };
        let (events, _) = tokio::sync::broadcast::channel(16);
        let name = names
            .iter()
            .map(|(_, name)| name.as_str())
            .min_by_key(|name| name.to_lowercase())
            .unwrap()
            .to_owned();
        let direct = DirectUnpack::start(
            name,
            volumes.len(),
            settings,
            arrived,
            events,
            DirectPermits::new(),
        )
        .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !direct.ended() {
            assert!(
                std::time::Instant::now() < deadline,
                "the unpack never ended"
            );
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        direct
    }

    /// Runs a fresh processor once, which is handed the unpacks that were started early.
    pub(super) fn run_after(
        &self,
        mode: PostProcess,
        direct: Vec<DirectUnpack>,
    ) -> (Result<PostOutcome, JobError>, Recorder) {
        let recorder = Recorder::default();
        let mut input = self.input(mode);
        input.direct = direct;
        let outcome = PostProcessor::new(input).run(&recorder.observer());
        (outcome, recorder)
    }

    /// The files under the job's files directory that `done` does not drop as intermediates,
    /// by name. What the job's caller publishes from there, besides what was unpacked.
    pub(super) fn left_in_files(&self, done: &Finished) -> Vec<String> {
        let dropped: Vec<String> = done
            .removed
            .iter()
            .filter_map(|(path, _)| path.file_name())
            .map(|name| name.to_string_lossy().into_owned())
            .collect();
        self.listing()
            .into_iter()
            .filter(|name| !dropped.contains(name))
            .collect()
    }

    /// Every file under the job's files directory, by name.
    pub(super) fn listing(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(&self.work.files)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }
}

pub(super) fn finished(outcome: Result<PostOutcome, JobError>) -> Finished {
    match outcome.unwrap() {
        PostOutcome::Finished(finished) => finished,
        other => panic!("expected a finished job, got {other:?}"),
    }
}

pub(super) fn failure(outcome: Result<PostOutcome, JobError>) -> JobError {
    match outcome {
        Err(error) => error,
        Ok(other) => panic!("expected a failure, got {other:?}"),
    }
}

/// The slices of a file of `length` bytes that a set of missing articles of `part` bytes touch,
/// computed from the geometry alone: a slice is bad when any dropped article overlaps it.
pub(super) fn bad_slices(
    length: usize,
    slice: usize,
    part: usize,
    dropped: &[usize],
) -> Vec<usize> {
    let mut bad = std::collections::BTreeSet::new();
    for &number in dropped {
        let start = (number - 1) * part;
        let end = (number * part).min(length);
        for position in (start / slice)..=((end - 1) / slice) {
            bad.insert(position);
        }
    }
    bad.into_iter().collect()
}
