//! Post-processing of a finished download: classify files by content, rename obfuscated ones by
//! hash, verify against PAR2, repair, unpack, and clean up.
//!
//! The scheduler owns a [`PostProcessor`] and drives it, because one stage can hand control back,
//! returning [`PostOutcome::NeedRecoveryVolumes`] naming skipped PAR2 volumes. It does so when
//! verification finds more damage than the downloaded recovery blocks repair, and when no PAR2
//! file the download brought describes a recovery set: the index never came, or the NZB has
//! none. Every volume carries the packets that describe the set, so the smallest stands in for
//! the index. The scheduler fetches the volumes, passes them to
//! [`PostProcessor::volumes_arrived`], and calls `run` again. The processor keeps what it learned
//! (the recovery set, which file is which, the damage report), so nothing is verified twice.
//!
//! ```text
//! run -> Verifying -> no set? -> a volume skipped? -> NeedRecoveryVolumes ... volumes_arrived ... run
//!                  |                               \-> the articles alone vouch for the files
//!                  \-> clean? -----------------------------------------> Extracting -> Finished
//!                  \-> damaged -> blocks enough? -> Repairing -> verify again -/
//!                              \-> NeedRecoveryVolumes ... volumes_arrived ... run
//!                              \-> Unrepairable
//! ```
//!
//! The caller turns each [`Update`] into the job's own signals: a [`Stage`] is a state change
//! (`Stage::state`), a fraction is `Progress::stage_fraction`, and an event goes to the job's
//! observers. Verifying and repairing both read every file, so a caller that runs this in a rayon
//! pool gets PAR2's parallelism.
//!
//! Everything here is blocking disk and CPU work. Call it from a dedicated thread, inside the
//! rayon pool that PAR2 verification and repair should use, and never from a tokio worker. The
//! module knows nothing of tokio.
//!
//! RAR sets may already have been unpacked while the download ran ([`DirectUnpack`]). Each
//! result is used only when the download and verification leave no doubt that it is what
//! unpacking that set after the download would make, and every set before it is used; otherwise
//! it is discarded and that set is unpacked as if it had never been tried, beside the sets that
//! were used. The job's result is the one unpacking every set after the download gives.
//!
//! Nothing here deletes a file the download made: a job that fails keeps every file it was given,
//! and the unpacking directory is the only thing removed. The intermediates a finished job leaves
//! out of its results go when the caller deletes the job's directory, after it has published the
//! results, so a run that dies in between can be run again from the same files.

mod absent;
mod classify;
mod cleanup;
mod direct;
mod extended;
mod extract;
mod meter;
mod par2;
mod volumes;

use std::cell::Cell;
use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use fusenet_par2::{Kept, RepairStats};
use rayon::prelude::*;

pub(crate) use self::absent::{AbsentFile, NameSays};
use self::classify::Signature;
pub(crate) use self::direct::{
    Arrival as DirectArrival, Bound, DirectPlan, DirectUnpack, Permits as DirectPermits,
    Place as DirectPlace, Settings as DirectSettings,
};
use self::extract::Claims;
pub(crate) use self::par2::{IndexFacts, blocks_at_most, read_index};
use self::par2::{Plan, Recovery, Scanned};
use crate::error::JobError;
use crate::events::{DirectUnpackDiscard, JobEvent, JobWarning};
use crate::hashing::WrittenHashes;
use crate::ids::FileIndex;
use crate::options::PostProcess;
use crate::report::{PackedArchive, SkippedFile, UncoveredMissing};
use crate::space::Writes;
use crate::state::JobState;
use crate::workdir::WorkDir;

/// Where the processor sends what happens while it runs. It is called from several threads.
///
/// It answers whether to go on. A stage that has bytes to read or write asks again every tenth
/// of a percent, and when the answer is no it stops with an error at the next read or write,
/// leaving what it did as a later run can finish it.
pub(crate) type Observe<'a> = dyn Fn(Update) -> bool + Sync + 'a;

/// A part of post-processing that is a [`JobState`] of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stage {
    /// Matching files to PAR2 data and checking them.
    Verify,
    /// Rebuilding damaged files.
    Repair,
    /// Unpacking archives.
    Extract,
}

impl Stage {
    /// The state the job is in while the stage runs.
    pub(crate) fn state(self) -> JobState {
        match self {
            Self::Verify => JobState::Verifying,
            Self::Repair => JobState::Repairing,
            Self::Extract => JobState::Extracting,
        }
    }

    /// Where a test can hold the job as the stage starts.
    pub(crate) fn hold_point(self) -> crate::hold::Point {
        match self {
            Self::Verify => crate::hold::Point::Verifying,
            Self::Repair => crate::hold::Point::Repairing,
            Self::Extract => crate::hold::Point::Extracting,
        }
    }
}

/// Something that happened while [`PostProcessor::run`] ran.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Update {
    /// A stage began. The job enters its state.
    Stage(Stage),
    /// How far the current stage has come, from 0 to 1.
    Fraction(f32),
    /// An event for the job's observers.
    Event(JobEvent),
}

/// A file the download finished, under the name it has now.
#[derive(Debug, Clone)]
pub(crate) struct DownloadedFile {
    /// The file's position in the NZB.
    pub(crate) file: FileIndex,
    /// Where it is, inside the job's files directory.
    pub(crate) path: PathBuf,
    /// Segments of this file that are not in it, listed or not.
    pub(crate) missing_segments: u32,
    /// Its PAR2 slice hashes, if the download made them as it wrote the file.
    pub(crate) hashes: Option<Arc<WrittenHashes>>,
}

/// What post-processing works on.
#[derive(Debug)]
pub(crate) struct PostInput {
    pub(crate) job_name: String,
    /// The job's directory. Files are read from [`WorkDir::files`] and archives are unpacked into
    /// `extracted/` beside it.
    pub(crate) work: WorkDir,
    /// The files the download finished.
    pub(crate) files: Vec<DownloadedFile>,
    /// The files the download got no byte of. PAR2 may rebuild them.
    pub(crate) absent: Vec<AbsentFile>,
    /// PAR2 recovery volumes the download left out, which repair may ask for.
    pub(crate) skipped: Vec<SkippedFile>,
    /// The archive passwords to try, in the order of the job's precedence.
    pub(crate) passwords: Vec<String>,
    /// How far to go.
    pub(crate) mode: PostProcess,
    /// Keep PAR2 files and unpacked archives' volumes among the results.
    pub(crate) keep_intermediates: bool,
    pub(crate) output_policy: crate::OutputPolicy,
    /// The largest RAR dictionary to allocate.
    pub(crate) dictionary_cap: u64,
    /// Segments the job needed, for the message of an incomplete job.
    pub(crate) total_segments: u32,
    /// The sets that are being unpacked while the download runs, or have been.
    pub(crate) direct: Vec<DirectUnpack>,
    /// Counts what unpacking writes, which takes the room the job was promised for it.
    pub(crate) written: Arc<Writes>,
}

/// Where unpacked files are made before they are published.
pub(crate) fn staging_of(work: &WorkDir) -> PathBuf {
    work.root.join("extracted")
}

/// Where the unpacking of set `set` of the early plan makes its files.
pub(crate) fn early_staging_of(work: &WorkDir, set: usize) -> PathBuf {
    work.root.join(format!("early-{set}"))
}

/// A file for the output directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ResultFile {
    /// The file's position in the NZB. `None` for an unpacked file, and for one repair made.
    pub(crate) file: Option<FileIndex>,
    /// Where the file is now.
    pub(crate) path: PathBuf,
    /// Where it goes under the job's output directory. Never absolute, never leaves it.
    pub(crate) relative: PathBuf,
}

/// What post-processing did, for the job's report.
#[derive(Debug, Clone, Default)]
pub(crate) struct PostReport {
    /// Files of the PAR2 set that did not verify after the download.
    pub(crate) damaged_files: u32,
    /// What repair rebuilt, if it ran.
    pub(crate) repaired: Option<RepairStats>,
    /// Archives the engine leaves packed by default, which are results as they are.
    pub(crate) left_packed: Vec<PackedArchive>,
    /// Absent files whose names give no clue, which were likely PAR2 files.
    pub(crate) uncovered_missing: Option<UncoveredMissing>,
    /// The files of at least one set are those that were made while the download ran.
    pub(crate) direct_unpack: bool,
    /// Files unpacked from archives.
    pub(crate) extracted_files: u32,
    /// Their size.
    pub(crate) extracted_bytes: u64,
    /// Time in verification, with matching and renaming.
    pub(crate) verify: Duration,
    /// Time in repair.
    pub(crate) repair: Duration,
    /// Time unpacking.
    pub(crate) extract: Duration,
}

/// A finished job's files.
#[derive(Debug)]
pub(crate) struct Finished {
    /// What goes to the output directory: files as downloaded and repaired, then unpacked files.
    pub(crate) results: Vec<ResultFile>,
    /// Intermediates left out of `results`, which are still where they were, with the names
    /// they would have had in the output.
    pub(crate) removed: Vec<(PathBuf, String)>,
    pub(crate) report: PostReport,
}

/// Where [`PostProcessor::run`] stopped.
#[derive(Debug)]
pub(crate) enum PostOutcome {
    /// The downloaded recovery blocks do not cover the damage, or no downloaded PAR2 file
    /// describes the set. Fetch these skipped volumes, call [`PostProcessor::volumes_arrived`]
    /// with whatever came, and run again.
    NeedRecoveryVolumes {
        /// The volumes, the fewest blocks that make up the shortfall.
        volumes: Vec<FileIndex>,
        /// Blocks short of repairing the damage: 1 when the volume stands in for the index, as
        /// it is not known yet what repair needs.
        shortfall: u32,
    },
    /// Done.
    Finished(Finished),
}

/// A file the processor holds.
#[derive(Debug, Clone)]
struct Held {
    /// Its position in the NZB. `None` for a file repair made.
    file: Option<FileIndex>,
    /// Where it is on disk. Nothing here ever moves or renames a downloaded file, so a run that
    /// dies finds the job's directory as the download left it.
    path: PathBuf,
    /// What it is called: the name it takes in the output, and the name archive volumes are
    /// grouped by. It starts as the file's own name and changes when PAR2 says what the file is.
    name: String,
    missing_segments: u32,
    par2: bool,
    /// The PAR2 slice hashes the download made of it.
    hashes: Option<Arc<WrittenHashes>>,
}

impl Held {
    fn new(file: Option<FileIndex>, path: PathBuf, missing_segments: u32, par2: bool) -> Self {
        let name = path
            .file_name()
            .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
        Self {
            file,
            path,
            name,
            missing_segments,
            par2,
            hashes: None,
        }
    }

    fn name(&self) -> String {
        self.name.clone()
    }
}

/// The files that an unpacker was told were whole volumes.
fn delivered(direct: &DirectUnpack) -> Vec<FileIndex> {
    direct.members().iter().flatten().copied().collect()
}

/// The most of the stage that waiting for an early unpack counts for. Whether its files are used is
/// known only at its end, and if they are not the rest is where they are made again.
const WAITED_AT_MOST: f32 = 0.99;

/// What part `done` is of `total`, from 0 to 1.
fn share(done: u64, total: u64) -> f32 {
    if total == 0 {
        return 0.0;
    }
    (done as f64 / total as f64).min(1.0) as f32
}

/// What is known about the post's PAR2 data.
enum Par2State {
    /// Not looked at yet.
    Unloaded,
    /// There is no usable recovery set.
    Absent,
    Loaded(Box<Recovery>),
}

/// One job's post-processing, run in as many calls as it takes.
pub(crate) struct PostProcessor {
    job_name: String,
    work: WorkDir,
    mode: PostProcess,
    passwords: Vec<String>,
    keep_intermediates: bool,
    output_policy: crate::OutputPolicy,
    dictionary_cap: u64,
    total_segments: u32,
    held: Vec<Held>,
    pending: Vec<DownloadedFile>,
    absent: Vec<AbsentFile>,
    skipped: Vec<SkippedFile>,
    /// Every PAR2 file held, read once when it arrived.
    /// [`RecoveryBlock::source`](fusenet_par2::RecoveryBlock) is a position in this list.
    scans: Vec<Scanned>,
    /// What those scans keep between them.
    kept: Kept,
    par2: Par2State,
    /// Where files in the PAR2 set were found damaged by the first verification.
    damaged: HashSet<usize>,
    direct: Vec<DirectUnpack>,
    written: Arc<Writes>,
    announced: bool,
    /// The archive volumes that were unpacked, which are intermediates.
    unpacked_volumes: HashSet<usize>,
    report: PostReport,
}

impl PostProcessor {
    pub(crate) fn new(input: PostInput) -> Self {
        Self {
            work: input.work,
            mode: input.mode,
            passwords: input.passwords,
            keep_intermediates: input.keep_intermediates,
            output_policy: input.output_policy,
            job_name: input.job_name,
            dictionary_cap: input.dictionary_cap,
            total_segments: input.total_segments,
            held: Vec::new(),
            pending: input.files,
            absent: input.absent,
            skipped: input.skipped,
            scans: Vec::new(),
            kept: Kept::default(),
            par2: Par2State::Unloaded,
            damaged: HashSet::new(),
            direct: input.direct,
            written: input.written,
            announced: false,
            unpacked_volumes: HashSet::new(),
            report: PostReport::default(),
        }
    }

    /// Takes the volumes the scheduler fetched after a [`PostOutcome::NeedRecoveryVolumes`], and
    /// the job's segment total, which now counts them. A volume that did not come, or came with
    /// articles missing, is simply short of blocks: the next [`run`](Self::run) asks for more
    /// from what is left.
    pub(crate) fn volumes_arrived(&mut self, files: Vec<DownloadedFile>, total_segments: u32) {
        self.pending.extend(files);
        self.total_segments = total_segments;
    }

    /// Runs until the job is done or needs recovery volumes. After a
    /// [`PostOutcome::Finished`] or an error the processor is spent.
    ///
    /// # Errors
    ///
    /// The job's failure: damage that cannot be repaired, a failed repair, a password that is
    /// missing or wrong, an archive that cannot be unpacked, files the download left incomplete
    /// that nothing can vouch for, or a disk that fails.
    pub(crate) fn run(&mut self, observe: &Observe<'_>) -> Result<PostOutcome, JobError> {
        if self.mode == PostProcess::DownloadOnly {
            self.absorb(false)?;
            return Ok(PostOutcome::Finished(
                self.finish(extract::Unpacked::default()),
            ));
        }
        let started = Instant::now();
        observe(Update::Stage(Stage::Verify));
        crash_point!("verifying");
        self.absorb(true)?;
        if matches!(self.par2, Par2State::Unloaded) {
            if let Some(outcome) = self.load(observe)? {
                self.report.verify += started.elapsed();
                return Ok(outcome);
            }
            self.stop_direct_if_a_volume_is_damaged();
        }
        self.report.verify += started.elapsed();

        if let Some(outcome) = self.repair_damage(observe)? {
            return Ok(outcome);
        }
        self.check_every_file_is_vouched_for(observe)?;
        crash_point!("mid_post");

        let unpacked = if self.mode == PostProcess::Unpack {
            self.unpack(observe)?
        } else {
            extract::Unpacked::default()
        };
        let mut done = self.finish(unpacked);
        if self.mode == PostProcess::Unpack {
            cleanup::apply(&self.output_policy, &mut done)?;
            cleanup::sort(&self.output_policy, &self.job_name, &mut done)?;
        }
        Ok(PostOutcome::Finished(done))
    }

    /// Takes the files that arrived since the last call into the processor: judges what they
    /// are, reads the PAR2 ones, and adds recovery volumes to a loaded recovery set.
    fn absorb(&mut self, classify: bool) -> Result<(), JobError> {
        let mut par2_added = false;
        let first = self.held.len();
        for file in std::mem::take(&mut self.pending) {
            let par2 = classify && {
                let name = file
                    .path
                    .file_name()
                    .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
                Signature::of(&file.path, &name)
                    .map_err(|source| JobError::from_io(&file.path, source))?
                    == Signature::Par2
            };
            let mut held = Held::new(Some(file.file), file.path, file.missing_segments, par2);
            held.hashes = file.hashes;
            self.held.push(held);
        }
        // Scanning checks the MD5 of every packet, recovery blocks and all, so the files are
        // scanned side by side.
        let (held, kept) = (&self.held, &self.kept);
        let scans: Vec<Result<Scanned, JobError>> = (first..held.len())
            .filter(|&position| held[position].par2)
            .collect::<Vec<_>>()
            .into_par_iter()
            .map(|position| {
                let scan = par2::scan_file(&held[position].path, kept)?;
                Ok(Scanned {
                    held: position,
                    scan,
                })
            })
            .collect();
        for scanned in scans {
            self.scans.push(scanned?);
            par2_added = true;
        }
        if let (true, Par2State::Loaded(recovery)) = (par2_added, &mut self.par2) {
            let par2::Described::Set(set) = par2::build_set(&self.scans)? else {
                return Err(JobError::Internal(
                    "the recovery set vanished when a volume arrived".into(),
                ));
            };
            recovery.set = set;
        }
        Ok(())
    }

    /// Finds the set the PAR2 files describe, matches the other files to it, renames the ones a
    /// poster obfuscated, and verifies. When the PAR2 files describe no set yet, it asks for the
    /// smallest skipped volume to stand in for the index, until none is left.
    fn load(&mut self, observe: &Observe<'_>) -> Result<Option<PostOutcome>, JobError> {
        let described = par2::build_set(&self.scans)?;
        let par2::Described::Set(set) = described else {
            if matches!(described, par2::Described::Incomplete)
                && let Some(volume) = par2::take_smallest(&mut self.skipped)
            {
                return Ok(Some(PostOutcome::NeedRecoveryVolumes {
                    volumes: vec![volume],
                    shortfall: 1,
                }));
            }
            if !self.scans.is_empty() {
                observe(Update::Event(JobEvent::Warning(
                    JobWarning::NoUsableRecoveryData,
                )));
            }
            self.par2 = Par2State::Absent;
            return Ok(None);
        };
        let members = par2::pair(&set, &self.held)?;
        let wanted = par2::wanted_names(&set, &members, &self.held);
        par2::rename(&mut self.held, &wanted, observe);
        let report = par2::verify(&set, &members, &self.held, &self.work.files, observe)?;
        self.report.damaged_files = report
            .files
            .iter()
            .filter(|(_, state)| *state != fusenet_par2::FileState::Complete)
            .count()
            .try_into()
            .unwrap_or(u32::MAX);
        self.damaged = report
            .files
            .iter()
            .filter(|(_, state)| *state != fusenet_par2::FileState::Complete)
            .filter_map(|(id, _)| members.get(id).copied())
            .collect();
        self.par2 = Par2State::Loaded(Box::new(Recovery {
            set,
            members,
            report,
        }));
        Ok(None)
    }

    /// The position among the held files of the file the NZB lists at `file`.
    fn position_of(&self, file: FileIndex) -> Option<usize> {
        self.held.iter().position(|held| held.file == Some(file))
    }

    /// Whether the download lost a segment of any of `files`, or PAR2 found any of them damaged.
    fn damaged_among(&self, files: &[FileIndex]) -> bool {
        files.iter().any(|&file| {
            self.position_of(file).is_none_or(|position| {
                self.held[position].missing_segments > 0 || self.damaged.contains(&position)
            })
        })
    }

    /// A set whose volume is damaged will be unpacked again after repair, so there is no use in
    /// letting its unpacking go on.
    fn stop_direct_if_a_volume_is_damaged(&mut self) {
        let mut direct = std::mem::take(&mut self.direct);
        for set in &mut direct {
            if self.damaged_among(&delivered(set)) {
                set.halt(DirectUnpackDiscard::DamagedVolume);
            }
        }
        self.direct = direct;
    }

    /// Repairs what verification found, or says what is needed to.
    fn repair_damage(&mut self, observe: &Observe<'_>) -> Result<Option<PostOutcome>, JobError> {
        let Par2State::Loaded(recovery) = &mut self.par2 else {
            return Ok(None);
        };
        if !recovery.is_damaged() {
            return Ok(None);
        }
        let blocks_available = recovery
            .blocks_found()
            .saturating_add(par2::skipped_blocks(&self.skipped, recovery.set.slice_size));
        if self.mode == PostProcess::Verify {
            return Err(JobError::Damaged {
                files: recovery.damaged_files(),
                blocks_needed: recovery.blocks_needed(),
                blocks_available,
            });
        }
        if !self.announced {
            self.announced = true;
            observe(Update::Event(JobEvent::RepairPlanned {
                blocks_needed: recovery.blocks_needed(),
                blocks_available,
            }));
        }
        let started = Instant::now();
        let plan = match par2::plan(recovery, &mut self.skipped)? {
            Plan::Fetch { volumes, shortfall } => {
                return Ok(Some(PostOutcome::NeedRecoveryVolumes {
                    volumes,
                    shortfall,
                }));
            }
            Plan::Ready(plan) => plan,
        };
        observe(Update::Stage(Stage::Repair));
        crash_point!("repairing");
        let stats = par2::repair(
            recovery,
            &self.scans,
            &plan,
            &mut self.held,
            &self.work.files,
            observe,
        )?;
        self.report.repaired = Some(stats);
        self.report.repair += started.elapsed();
        Ok(None)
    }

    /// A file that PAR2 does not describe is vouched for by its articles alone. If any of its
    /// articles is missing, nothing can say whether it is right, and nothing can repair it.
    /// PAR2 files are never payload, so none needs vouching for. What became of the files the
    /// download got nothing of is [`absent::unrebuilt`]'s to say.
    fn check_every_file_is_vouched_for(&mut self, observe: &Observe<'_>) -> Result<(), JobError> {
        let recovery = match &self.par2 {
            Par2State::Loaded(recovery) => Some(recovery),
            _ => None,
        };
        let covered: HashSet<usize> = recovery
            .map(|recovery| recovery.members.values().copied().collect())
            .unwrap_or_default();
        let made: Vec<absent::Made<'_>> = recovery
            .map(|recovery| {
                recovery
                    .members
                    .iter()
                    .filter(|&(_, &held)| self.held[held].file.is_none())
                    .filter_map(|(id, _)| recovery.set.file(*id))
                    .map(|file| absent::Made {
                        name: &file.name,
                        length: file.length,
                    })
                    .collect()
            })
            .unwrap_or_default();
        let others = self
            .held
            .iter()
            .map(|file| Some(file.name.as_str()))
            .chain(self.skipped.iter().map(|file| file.name_guess.as_deref()));
        let unrebuilt = absent::unrebuilt(&self.absent, &made, others, recovery.is_some());
        let missing = self
            .held
            .iter()
            .enumerate()
            .filter(|(position, file)| !file.par2 && !covered.contains(position))
            .fold(unrebuilt.missing, |sum, (_, file)| {
                sum.saturating_add(file.missing_segments)
            });
        if missing > 0 {
            return Err(JobError::Incomplete {
                missing_segments: missing,
                total_segments: self.total_segments,
                work_dir: self.work.root.clone(),
            });
        }
        let Some(recovery) = recovery.filter(|_| !unrebuilt.unexplained.is_empty()) else {
            return Ok(());
        };
        let uncovered = UncoveredMissing {
            files: u32::try_from(unrebuilt.unexplained.len()).unwrap_or(u32::MAX),
            segments: unrebuilt
                .unexplained
                .iter()
                .fold(0u32, |sum, file| sum.saturating_add(file.segments)),
            likely_index: match unrebuilt.unexplained.as_slice() {
                [file] => self.smaller_than_any_par2_file_and_no_index_came(recovery, file)?,
                _ => false,
            },
        };
        observe(Update::Event(JobEvent::Warning(
            JobWarning::UncoveredSegmentsMissing(uncovered),
        )));
        self.report.uncovered_missing = Some(uncovered);
        Ok(())
    }

    /// Whether `file` was likely the set's index: every PAR2 file that arrived holds recovery
    /// blocks, so the index is not among them, and the NZB gives `file`'s size, at no more
    /// bytes than the smallest of them, as an index is smaller than any volume of its set.
    fn smaller_than_any_par2_file_and_no_index_came(
        &self,
        recovery: &Recovery,
        file: &AbsentFile,
    ) -> Result<bool, JobError> {
        let index_came = (0..self.scans.len()).any(|source| {
            !recovery
                .set
                .recovery_blocks
                .iter()
                .any(|block| block.source == source)
        });
        if index_came {
            return Ok(false);
        }
        let mut smallest = u64::MAX;
        for scanned in &self.scans {
            let path = &self.held[scanned.held].path;
            let length = fs::metadata(path)
                .map_err(|source| JobError::from_io(path, source))?
                .len();
            smallest = smallest.min(length);
        }
        Ok(file.bytes.is_some_and(|bytes| bytes.get() <= smallest))
    }

    /// Unpacks the archives among the files. Only what is left over when they are all unpacked
    /// is cleaned up, so a failure leaves every file in place.
    fn unpack(&mut self, observe: &Observe<'_>) -> Result<extract::Unpacked, JobError> {
        let mut archives = extract::find_archives(&self.held)?;
        let extra = if self.output_policy.unpack_archives {
            extended::separate(&mut archives, &self.held)
        } else {
            Vec::new()
        };
        for archive in archives.left_packed(&self.held) {
            observe(Update::Event(JobEvent::Warning(
                JobWarning::ArchiveLeftPacked {
                    name: archive.name.clone(),
                    format: archive.format,
                },
            )));
            self.report.left_packed.push(archive);
        }
        let sets = archives.sets;
        let direct = std::mem::take(&mut self.direct);
        if sets.is_empty() && extra.is_empty() {
            return Ok(extract::Unpacked::default());
        }
        let started = Instant::now();
        observe(Update::Stage(Stage::Extract));
        crash_point!("extracting");
        let mut volumes: HashSet<usize> = sets.iter().flat_map(|set| set.volumes.clone()).collect();
        volumes.extend(extra.iter().map(|(position, _)| *position));
        let reserved: Vec<String> = self
            .held
            .iter()
            .enumerate()
            .filter(|(position, file)| {
                self.keep_intermediates || !(file.par2 || volumes.contains(position))
            })
            .map(|(_, file)| file.name())
            .collect();
        let candidates: Vec<Option<&str>> = if self.passwords.is_empty() {
            vec![None]
        } else {
            self.passwords
                .iter()
                .map(|word| Some(word.as_str()))
                .collect()
        };
        let reserved = Claims::reserving(&reserved);
        let native_share = if !self.output_policy.unpack_archives {
            1.0
        } else if sets.is_empty() {
            0.0
        } else {
            0.5
        };
        let native = |update| {
            observe(match update {
                Update::Fraction(n) => Update::Fraction(native_share * n),
                other => other,
            })
        };
        let mut claims = reserved.clone();
        let (mut early, waited) =
            self.adopt_all(direct, &sets, &mut claims, candidates[0], &native);
        let (used, left) = sets.split_at(early.len());
        // What is left to unpack is the rest of the stage. It goes on from the fraction last told,
        // though a set that was waited for is refused, or a password turns out wrong, and work is
        // done again.
        let behind = waited.max(share(self.packed_bytes(used), self.packed_bytes(&sets)));
        let told = Mutex::new(behind);
        let observe_left = |update| {
            native(match update {
                Update::Fraction(of_left) => {
                    let mut told = told.lock().unwrap_or_else(PoisonError::into_inner);
                    *told = told.max((behind + (1.0 - behind) * of_left).min(1.0));
                    Update::Fraction(*told)
                }
                other => other,
            })
        };
        // Unpacking after the download tries each password on every set at once, and the sets
        // used were unpacked with the first. With it the others unpack as they would beside
        // them. If it is wrong for one of them, it is wrong for the whole post, and every set
        // is unpacked as if none had been used, from the second password on.
        let rest = match (early.is_empty(), left.is_empty()) {
            (true, _) => self.unpack_sets(&sets, &claims, &candidates, &observe_left),
            (false, true) => {
                if waited > 0.0 {
                    native(Update::Fraction(1.0));
                }
                Ok(extract::Unpacked::default())
            }
            (false, false) => {
                match self.unpack_sets(left, &claims, &candidates[..1], &observe_left) {
                    Err(JobError::WrongPassword) if candidates.len() > 1 => {
                        for (archive, done) in early.drain(..) {
                            let _ = std::fs::remove_dir_all(done.staging);
                            observe(Update::Event(JobEvent::DirectUnpackDiscarded {
                                archive,
                                reason: DirectUnpackDiscard::Password,
                            }));
                        }
                        self.unpack_sets(&sets, &reserved, &candidates[1..], &observe_left)
                    }
                    other => other,
                }
            }
        };
        let mut unpacked = extract::Unpacked::default();
        let mut stagings = Vec::new();
        for (_, done) in early {
            stagings.push(done.staging);
            unpacked.files += done.unpacked.files;
            unpacked.bytes += done.unpacked.bytes;
            unpacked.results.extend(done.unpacked.results);
        }
        match rest {
            Ok(rest) => {
                unpacked.files += rest.files;
                unpacked.bytes += rest.bytes;
                unpacked.results.extend(rest.results);
            }
            Err(error) => {
                for staging in stagings {
                    let _ = std::fs::remove_dir_all(staging);
                }
                return Err(error);
            }
        }
        if self.output_policy.unpack_archives {
            let further = |update| {
                observe(match update {
                    Update::Fraction(n) => {
                        Update::Fraction(native_share + (1.0 - native_share) * n)
                    }
                    other => other,
                })
            };
            self.expand(&mut unpacked, extra, reserved, &further)?;
        }
        self.report.direct_unpack = !stagings.is_empty();
        self.report.extracted_files = unpacked.files;
        self.report.extracted_bytes = unpacked.bytes;
        self.report.extract += started.elapsed();
        self.unpacked_volumes = volumes;
        Ok(unpacked)
    }

    /// The size of the volumes of `sets`.
    fn packed_bytes(&self, sets: &[extract::RarSet]) -> u64 {
        sets.iter()
            .flat_map(|set| &set.volumes)
            .filter_map(|&position| fs::metadata(&self.held[position].path).ok())
            .fold(0, |sum, volume| sum.saturating_add(volume.len()))
    }

    /// Unpacks the sets with the first password that is not wrong.
    fn unpack_sets(
        &self,
        sets: &[extract::RarSet],
        claims: &Claims,
        candidates: &[Option<&str>],
        observe: &Observe<'_>,
    ) -> Result<extract::Unpacked, JobError> {
        let staging = staging_of(&self.work);
        for (attempt, password) in candidates.iter().enumerate() {
            let outcome = extract::Unpack {
                held: &self.held,
                sets,
                password: *password,
                dictionary_cap: self.dictionary_cap,
                staging: &staging,
                claims,
                observe,
                written: &self.written,
            }
            .run();
            match outcome {
                Err(JobError::WrongPassword) if attempt + 1 < candidates.len() => {}
                other => return other,
            }
        }
        Err(JobError::Internal("no password was tried".into()))
    }

    /// Judges each set that was unpacked while the download ran, one at a time in the order of
    /// the post's sets, and returns the ones that are used, by the name of their first volume.
    /// They are the first sets of the post: the caller unpacks the rest after the download, as
    /// if no one had tried, beside them. Waits for the unpackers to end, and returns the fraction of
    /// the stage it told of meanwhile.
    ///
    /// The unpacking saw the volumes as they arrived, so each condition is one that could make
    /// its files differ from what unpacking now would make: the set has the same volumes as one
    /// that the post's files make, none of them lost an article or was found damaged by PAR2 (a
    /// repaired volume is a different volume), every checksum of the archive passed, it used the
    /// password that is tried first, every set before it is used, and no path it gave a file is
    /// one that unpacking now would have kept off it, because a downloaded file or a set before
    /// it has it. A set unpacked after the download takes its paths before every set after it,
    /// so a set is used only when every set before it is: the paths each used set's files have
    /// are then the paths unpacking every set after the download gives them.
    fn adopt_all(
        &self,
        direct: Vec<DirectUnpack>,
        sets: &[extract::RarSet],
        claims: &mut Claims,
        password: Option<&str>,
        observe: &Observe<'_>,
    ) -> (Vec<(String, direct::Done)>, f32) {
        let mut judged: Vec<(Option<usize>, DirectUnpack)> = direct
            .into_iter()
            .map(|unpacking| (self.set_of(&unpacking, sets), unpacking))
            .collect();
        judged.sort_by_key(|(set, _)| set.unwrap_or(usize::MAX));
        let packed = self.packed_bytes(sets);
        let told = Cell::new(0.0f32);
        let mut used = Vec::new();
        for (set, unpacking) in judged {
            let archive = unpacking.name().to_owned();
            let before = self.packed_bytes(&sets[..used.len()]);
            let go_on = |read: u64| {
                let now = share(before.saturating_add(read), packed).min(WAITED_AT_MOST);
                told.set(told.get().max(now));
                observe(Update::Fraction(told.get()))
            };
            match self.adopt(unpacking, set, used.len(), claims, password, &go_on) {
                Ok(done) => used.push((archive, done)),
                Err(reason) => {
                    observe(Update::Event(JobEvent::DirectUnpackDiscarded {
                        archive,
                        reason,
                    }));
                }
            }
        }
        (used, told.get())
    }

    /// The set among `sets` that is made of the files `direct` was given, if there is one.
    fn set_of(&self, direct: &DirectUnpack, sets: &[extract::RarSet]) -> Option<usize> {
        let mut given = delivered(direct);
        given.sort_unstable();
        sets.iter().position(|set| {
            let mut found: Vec<FileIndex> = set
                .volumes
                .iter()
                .filter_map(|&position| self.held[position].file)
                .collect();
            found.sort_unstable();
            found == given
        })
    }

    /// Uses `direct` for set `set` of the post when nothing contradicts it, and `turn` is the
    /// first set not yet used. While its thread still unpacks, asks `go_on` whether to wait for it,
    /// with the bytes read of its volumes: none for a set that is not going to be used.
    fn adopt(
        &self,
        mut direct: DirectUnpack,
        set: Option<usize>,
        turn: usize,
        claims: &mut Claims,
        password: Option<&str>,
        go_on: &dyn Fn(u64) -> bool,
    ) -> Result<direct::Done, DirectUnpackDiscard> {
        let given = delivered(&direct);
        let contradiction = match set {
            None => Some(DirectUnpackDiscard::DifferentSet),
            Some(_) if self.damaged_among(&given) => Some(DirectUnpackDiscard::DamagedVolume),
            Some(set) if set != turn => Some(DirectUnpackDiscard::EarlierSet),
            Some(_) => None,
        };
        let contradiction = contradiction.map(|reason| {
            direct.halt(reason);
            // The first reason given stays: a set that lost a volume says so.
            direct.halted().unwrap_or(reason)
        });
        // The thread may have ended before it was halted, with every file made: what the post
        // says counts against it all the same.
        let (refused, read) = (contradiction.is_some(), direct.read());
        let ended = direct.finish(&|| {
            go_on(if refused {
                0
            } else {
                read.load(Ordering::Relaxed)
            })
        });
        let done = match (contradiction, ended) {
            (Some(reason), ended) => {
                if let Ok(done) = ended {
                    let _ = std::fs::remove_dir_all(done.staging);
                }
                return Err(reason);
            }
            (None, Err(reason)) => return Err(reason),
            (None, Ok(done)) => done,
        };
        let mut trial = claims.clone();
        let same_volumes = done.volumes as usize == given.len();
        let same_password = done.password.as_deref() == password;
        let keeps_off = done
            .unpacked
            .results
            .iter()
            .all(|result| trial.claim_exact(&result.relative));
        if same_volumes && same_password && keeps_off {
            *claims = trial;
            Ok(done)
        } else {
            let _ = std::fs::remove_dir_all(&done.staging);
            Err(DirectUnpackDiscard::DifferentSet)
        }
    }

    /// Splits the files into results and intermediates. The intermediates stay where they are,
    /// unless the job keeps them, and the caller deletes them with the rest of the job's
    /// directory once the results are published.
    fn finish(&mut self, unpacked: extract::Unpacked) -> Finished {
        let clean = matches!(self.mode, PostProcess::Repair | PostProcess::Unpack);
        let mut results = Vec::new();
        let mut removed = Vec::new();
        for (position, file) in self.held.iter().enumerate() {
            let intermediate = clean && (file.par2 || self.unpacked_volumes.contains(&position));
            if !intermediate || self.keep_intermediates {
                results.push(ResultFile {
                    file: file.file,
                    path: file.path.clone(),
                    relative: PathBuf::from(file.name()),
                });
            } else {
                removed.push((file.path.clone(), file.name()));
            }
        }
        results.extend(unpacked.results);
        Finished {
            results,
            removed,
            report: self.report.clone(),
        }
    }
}

#[cfg(test)]
mod tests;
