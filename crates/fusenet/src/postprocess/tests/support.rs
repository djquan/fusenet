//! A scratch job directory, fixtures copied into it, and the checks tests share.

use std::collections::BTreeMap;
use std::fs;
use std::num::NonZeroU64;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use sha2::{Digest, Sha256};

use crate::buffers::Chunk;
use crate::error::JobError;
use crate::events::JobEvent;
use crate::hashing::Layout;
use crate::ids::{FileIndex, JobId, SegmentIndex};
use crate::journal::Moves;
use crate::messages::{Inbound, WriteJob, WriterCommand};
use crate::options::PostProcess;
use crate::postprocess::{
    AbsentFile, DirectArrival, DirectPermits, DirectPlan, DirectSettings, DirectUnpack,
    DownloadedFile, Finished, PostInput, PostOutcome, PostProcessor, ResultFile, Stage, Update,
    early_staging_of, read_index,
};
use crate::report::SkippedFile;
use crate::segments::SegRef;
use crate::space::{Reservation, Share, SpaceReservations, Writes};
use crate::workdir::WorkDir;
use crate::writer;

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
    absent: Vec<AbsentFile>,
    pub(super) skipped: Vec<SkippedFile>,
    /// Where each skipped volume would come from if it were fetched.
    sources: BTreeMap<FileIndex, (String, String)>,
    /// The archive passwords to try, in order. The early unpacker is given the first.
    pub(super) passwords: Vec<String>,
    pub(super) keep_intermediates: bool,
    pub(super) dictionary_cap: u64,
    /// What the job's unpacking has on the disk, as its promise of room counts it.
    pub(super) written: Arc<Writes>,
    /// The room the engine has promised to jobs, this one and others.
    reservations: Arc<SpaceReservations>,
    promises: Vec<Reservation>,
    job: JobId,
    next: u32,
    /// The byte ranges [`Self::drop_bytes`] zeroed, by file: what the download never wrote.
    dropped: BTreeMap<PathBuf, Vec<Range<usize>>>,
}

impl Rig {
    pub(super) fn new(name: &str) -> Self {
        let scratch = Scratch::new(name);
        let job = JobId::from_nzb_bytes(name.as_bytes());
        let work = WorkDir::open(&scratch.0.join("work"), job, b"nzb").unwrap();
        Self {
            _scratch: scratch,
            work,
            files: Vec::new(),
            absent: Vec::new(),
            skipped: Vec::new(),
            sources: BTreeMap::new(),
            dropped: BTreeMap::new(),
            passwords: Vec::new(),
            keep_intermediates: false,
            dictionary_cap: fusenet_rar::DEFAULT_DICTIONARY_CAP,
            written: Arc::default(),
            reservations: Arc::default(),
            promises: Vec::new(),
            job,
            next: 0,
        }
    }

    /// Has the engine promise another job `bytes` on the job directory's filesystem.
    pub(super) fn promise_to_another_job(&mut self, bytes: u64) {
        let other = JobId::from_nzb_bytes(format!("other {}", self.promises.len()).as_bytes());
        let promise = self.reservations.promise(other, &self.work.root, bytes);
        self.promises.push(promise);
    }

    /// Has the engine promise this job `bytes` on its directory's filesystem.
    pub(super) fn promise_to_this_job(&mut self, bytes: u64) {
        let promise = self.reservations.promise(self.job, &self.work.root, bytes);
        self.promises.push(promise);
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
            hashes: None,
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
        self.skip_counted(case, name, Some(blocks))
    }

    /// A skipped PAR2 volume whose NZB name does not say how many blocks it holds.
    pub(super) fn skip_uncounted(&mut self, case: &str, name: &str) -> FileIndex {
        self.skip_counted(case, name, None)
    }

    fn skip_counted(&mut self, case: &str, name: &str, blocks: Option<u32>) -> FileIndex {
        let file = self.index();
        let estimated_bytes = fs::metadata(fixture_dir(case).join(name)).unwrap().len();
        self.skipped.push(SkippedFile {
            file,
            name_guess: Some(name.to_owned()),
            recovery_blocks: blocks,
            estimated_bytes,
            size_guessed: false,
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
                    hashes: None,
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

    /// A file of `segments` articles the download got nothing of, which the NZB calls `name`
    /// and gives no size for.
    pub(super) fn lose(&mut self, name: &str, segments: u32) {
        self.absent.push(AbsentFile {
            name: Some(name.to_owned()),
            segments,
            bytes: None,
        });
    }

    /// A file of `segments` articles the download got nothing of, which the NZB calls `name`
    /// and lists at `bytes`.
    pub(super) fn lose_sized(&mut self, name: &str, segments: u32, bytes: u64) {
        self.absent.push(AbsentFile {
            name: Some(name.to_owned()),
            segments,
            bytes: Some(NonZeroU64::new(bytes).unwrap()),
        });
    }

    /// Zeroes a byte range of a file, as the assembler leaves a missing article, and counts one
    /// missing segment against it.
    pub(super) fn drop_bytes(&mut self, name: &str, range: Range<usize>) {
        let path = self.path(name);
        let mut bytes = fs::read(&path).unwrap();
        bytes[range.clone()].fill(0);
        fs::write(&path, bytes).unwrap();
        self.dropped.entry(path.clone()).or_default().push(range);
        self.files
            .iter_mut()
            .find(|file| file.path == path)
            .unwrap()
            .missing_segments += 1;
    }

    /// Writes every file the download got whole again the way the download writes one: through
    /// the writer, in articles of `PIECE` bytes that arrive last first, after the PAR2 index
    /// `index` was read. The files keep their bytes and take the slice hashes the writer made.
    /// The ranges [`Self::drop_bytes`] zeroed are never written, as the download never got them.
    /// Returns once the pool has made the hashes, as verification would wait for them.
    pub(super) fn written_by_the_download(&mut self, index: &str) {
        const PIECE: usize = 3000;
        let set = read_index(&self.path(index)).expect("a readable index");
        let layout = Arc::new(Layout::of(&set).expect("slices to hash"));
        let pool = Arc::new(
            rayon::ThreadPoolBuilder::new()
                .num_threads(2)
                .build()
                .unwrap(),
        );
        let (commands, receiver) = std::sync::mpsc::channel();
        commands.send(WriterCommand::Index(layout)).unwrap();
        let mut finalizing = 0;
        for file in &self.files {
            let bytes = fs::read(&file.path).unwrap();
            fs::remove_file(&file.path).unwrap();
            let size = bytes.len() as u64;
            let dropped = self.dropped.get(&file.path).map_or(&[][..], Vec::as_slice);
            let starts = (0..bytes.len()).step_by(PIECE);
            for (number, start) in starts.enumerate().rev() {
                let end = (start + PIECE).min(bytes.len());
                for kept in outside(start..end, dropped) {
                    let piece = &bytes[kept.clone()];
                    let offset = kept.start as u64;
                    let job = WriteJob {
                        segment: SegRef {
                            file: file.file,
                            segment: SegmentIndex::new(number as u32),
                        },
                        file_size: size,
                        offset,
                        len: piece.len(),
                        chunk: Chunk::holding(piece),
                        commits_from: Some(offset),
                    };
                    commands.send(WriterCommand::Write(job)).unwrap();
                }
            }
            let name = file
                .path
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned();
            commands
                .send(WriterCommand::Finalize {
                    file: file.file,
                    name,
                    size,
                })
                .unwrap();
            finalizing += 1;
        }
        drop(commands);
        let (partial, files) = (self.work.partial.clone(), self.work.files.clone());
        let finals = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(async move {
                let (reports, mut inbox) = tokio::sync::mpsc::channel(1024);
                let writer = writer::spawn(
                    receiver,
                    reports,
                    partial,
                    files,
                    pool,
                    Moves::unrecorded(),
                    Default::default(),
                );
                let mut finals = Vec::new();
                while finals.len() < finalizing {
                    match inbox.recv().await.unwrap() {
                        Inbound::Finalized(done) => finals.push(done),
                        Inbound::Written(done) => {
                            done.result.unwrap();
                        }
                        _ => {}
                    }
                }
                writer.await.unwrap();
                finals
            });
        for done in finals {
            let output = done.result.unwrap();
            let file = self
                .files
                .iter_mut()
                .find(|file| file.file == done.file)
                .unwrap();
            assert_eq!(output.path, file.path, "the writer put the file back");
            if let Some(written) = &output.hashes {
                written.hashes();
            }
            file.hashes = output.hashes;
        }
    }

    /// Whether the writer made slice hashes of the file.
    pub(super) fn hashed(&self, name: &str) -> bool {
        let path = self.path(name);
        self.files
            .iter()
            .any(|file| file.path == path && file.hashes.is_some())
    }

    /// Flips one byte of a file and puts its modification time back, so that nothing but its
    /// content tells it changed.
    pub(super) fn flip_byte_unseen(&self, name: &str, offset: usize) {
        let path = self.path(name);
        let modified = fs::metadata(&path).unwrap().modified().unwrap();
        self.flip_byte(name, offset);
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(modified)
            .unwrap();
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
            absent: self.absent.clone(),
            skipped: self.skipped.clone(),
            passwords: self.passwords.clone(),
            mode,
            keep_intermediates: self.keep_intermediates,
            dictionary_cap: self.dictionary_cap,
            total_segments: 100,
            direct: Vec::new(),
            space: Share::new(
                Arc::clone(&self.reservations),
                self.job,
                Arc::clone(&self.written),
            ),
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
            Vec::new(),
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

/// The parts of `range` that none of `holes` covers, in order.
fn outside(range: Range<usize>, holes: &[Range<usize>]) -> Vec<Range<usize>> {
    let mut parts = vec![range];
    for hole in holes {
        parts = parts
            .into_iter()
            .flat_map(|part| {
                [
                    part.start..part.end.min(hole.start),
                    part.start.max(hole.end)..part.end,
                ]
            })
            .filter(|part| part.start < part.end)
            .collect();
    }
    parts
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
