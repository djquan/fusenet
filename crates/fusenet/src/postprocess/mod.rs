//! Post-processing of a finished download: classify files by content, rename obfuscated ones by
//! hash, verify against PAR2, repair, unpack, and clean up.
//!
//! The scheduler owns a [`PostProcessor`] and drives it, because one stage can hand control back:
//! when verification finds more damage than the downloaded recovery blocks repair,
//! [`PostProcessor::run`] returns [`PostOutcome::NeedRecoveryVolumes`] naming skipped PAR2
//! volumes. The scheduler fetches them, passes them to [`PostProcessor::volumes_arrived`], and
//! calls `run` again. The processor keeps what it learned (the recovery set, which file is
//! which, the damage report), so nothing is verified twice.
//!
//! ```text
//! run -> Verifying -> clean? --------------------------------------> Extracting -> Finished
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
//! Failure never deletes anything: a job that fails here keeps every file it was given, and the
//! unpacking directory is the only thing removed.

#![cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the scheduler calls this module once it is wired in"
    )
)]

mod classify;
mod extract;
mod meter;
mod par2;
mod volumes;

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use fusenet_par2::RepairStats;

use self::classify::Signature;
use self::par2::{Plan, Recovery, Scanned};
use crate::error::JobError;
use crate::events::{JobEvent, JobWarning};
use crate::ids::FileIndex;
use crate::options::PostProcess;
use crate::report::SkippedFile;
use crate::state::JobState;
use crate::workdir::WorkDir;

/// Where the processor sends what happens while it runs. It is called from several threads.
pub(crate) type Observe<'a> = dyn Fn(Update) + Sync + 'a;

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
}

/// What post-processing works on.
#[derive(Debug)]
pub(crate) struct PostInput {
    /// The job's directory. Files are read from [`WorkDir::files`] and archives are unpacked into
    /// `extracted/` beside it.
    pub(crate) work: WorkDir,
    /// The files the download finished.
    pub(crate) files: Vec<DownloadedFile>,
    /// PAR2 recovery volumes the download left out, which repair may ask for.
    pub(crate) skipped: Vec<SkippedFile>,
    /// The archive password, resolved by the precedence of the job's options.
    pub(crate) password: Option<String>,
    /// How far to go.
    pub(crate) mode: PostProcess,
    /// Keep PAR2 files and unpacked archives' volumes among the results.
    pub(crate) keep_intermediates: bool,
    /// The largest RAR dictionary to allocate.
    pub(crate) dictionary_cap: u64,
    /// Segments the job needed, for the message of an incomplete job.
    pub(crate) total_segments: u32,
}

/// A file for the output directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ResultFile {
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
    /// Intermediates deleted, which are not in `results`.
    pub(crate) removed: Vec<PathBuf>,
    pub(crate) report: PostReport,
}

/// Where [`PostProcessor::run`] stopped.
#[derive(Debug)]
pub(crate) enum PostOutcome {
    /// The downloaded recovery blocks do not cover the damage. Fetch these skipped volumes,
    /// call [`PostProcessor::volumes_arrived`] with whatever came, and run again.
    NeedRecoveryVolumes {
        /// The volumes, the fewest blocks that make up the shortfall.
        volumes: Vec<FileIndex>,
        /// Blocks short of repairing the damage.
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
    path: PathBuf,
    missing_segments: u32,
    par2: bool,
}

impl Held {
    fn name(&self) -> String {
        self.path
            .file_name()
            .map_or_else(String::new, |name| name.to_string_lossy().into_owned())
    }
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
    work: WorkDir,
    mode: PostProcess,
    password: Option<String>,
    keep_intermediates: bool,
    dictionary_cap: u64,
    total_segments: u32,
    held: Vec<Held>,
    pending: Vec<DownloadedFile>,
    skipped: Vec<SkippedFile>,
    par2: Par2State,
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
            password: input.password,
            keep_intermediates: input.keep_intermediates,
            dictionary_cap: input.dictionary_cap,
            total_segments: input.total_segments,
            held: Vec::new(),
            pending: input.files,
            skipped: input.skipped,
            par2: Par2State::Unloaded,
            announced: false,
            unpacked_volumes: HashSet::new(),
            report: PostReport::default(),
        }
    }

    /// Takes the volumes the scheduler fetched after a [`PostOutcome::NeedRecoveryVolumes`]. A
    /// volume that did not come, or came with articles missing, is simply short of blocks: the
    /// next [`run`](Self::run) asks for more from what is left.
    pub(crate) fn volumes_arrived(&mut self, files: Vec<DownloadedFile>) {
        self.pending.extend(files);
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
        observe(Update::Stage(Stage::Verify));
        let started = Instant::now();
        self.absorb(true)?;
        if matches!(self.par2, Par2State::Unloaded) {
            self.load(observe)?;
        }
        self.report.verify += started.elapsed();

        if let Some(outcome) = self.repair_damage(observe)? {
            return Ok(outcome);
        }
        self.check_every_file_is_vouched_for()?;

        let unpacked = if self.mode == PostProcess::Unpack {
            self.unpack(observe)?
        } else {
            extract::Unpacked::default()
        };
        Ok(PostOutcome::Finished(self.finish(unpacked)))
    }

    /// Takes the files that arrived since the last call into the processor: judges what they
    /// are, and adds recovery volumes to the recovery set.
    fn absorb(&mut self, classify: bool) -> Result<(), JobError> {
        let mut volumes_added = false;
        for file in std::mem::take(&mut self.pending) {
            let par2 = classify
                && Signature::of(&file.path)
                    .map_err(|source| JobError::from_io(&file.path, source))?
                    == Signature::Par2;
            self.held.push(Held {
                file: Some(file.file),
                path: file.path,
                missing_segments: file.missing_segments,
                par2,
            });
            if let (true, Par2State::Loaded(recovery)) = (par2, &mut self.par2) {
                let held = self.held.len() - 1;
                recovery.scans.push(Scanned {
                    held,
                    scan: par2::scan_file(&self.held[held].path)?,
                });
                volumes_added = true;
            }
        }
        if let (true, Par2State::Loaded(recovery)) = (volumes_added, &mut self.par2) {
            recovery.set = par2::build_set(&recovery.scans)?.ok_or_else(|| {
                JobError::Internal("the recovery set vanished when a volume arrived".into())
            })?;
        }
        Ok(())
    }

    /// Reads every PAR2 file, matches the other files to the set it describes, renames the ones
    /// a poster obfuscated, and verifies.
    fn load(&mut self, observe: &Observe<'_>) -> Result<(), JobError> {
        let mut scans = Vec::new();
        for (held, file) in self.held.iter().enumerate().filter(|(_, file)| file.par2) {
            scans.push(Scanned {
                held,
                scan: par2::scan_file(&file.path)?,
            });
        }
        let Some(set) = par2::build_set(&scans)? else {
            if !scans.is_empty() {
                observe(Update::Event(JobEvent::Warning(
                    JobWarning::NoUsableRecoveryData,
                )));
            }
            self.par2 = Par2State::Absent;
            return Ok(());
        };
        let members = par2::pair(&set, &self.held)?;
        let wanted = par2::wanted_names(&set, &members, &self.held);
        par2::rename(&mut self.held, &wanted, observe)?;
        let report = par2::verify(&set, &members, &self.held, &self.work.files, observe)?;
        self.report.damaged_files = report
            .files
            .iter()
            .filter(|(_, state)| *state != fusenet_par2::FileState::Complete)
            .count()
            .try_into()
            .unwrap_or(u32::MAX);
        self.par2 = Par2State::Loaded(Box::new(Recovery {
            scans,
            set,
            members,
            report,
        }));
        Ok(())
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
            .saturating_add(par2::skipped_blocks(&self.skipped));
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
        let stats = par2::repair(recovery, &plan, &mut self.held, &self.work.files, observe)?;
        self.report.repaired = Some(stats);
        self.report.repair += started.elapsed();
        Ok(None)
    }

    /// A file that PAR2 does not describe is vouched for by its articles alone. If any of its
    /// articles is missing, nothing can say whether it is right, and nothing can repair it.
    fn check_every_file_is_vouched_for(&self) -> Result<(), JobError> {
        let covered: HashSet<usize> = match &self.par2 {
            Par2State::Loaded(recovery) => recovery.members.values().copied().collect(),
            _ => HashSet::new(),
        };
        let missing = self
            .held
            .iter()
            .enumerate()
            .filter(|(position, file)| !file.par2 && !covered.contains(position))
            .fold(0u32, |sum, (_, file)| {
                sum.saturating_add(file.missing_segments)
            });
        if missing > 0 {
            return Err(JobError::Incomplete {
                missing_segments: missing,
                total_segments: self.total_segments,
                work_dir: self.work.root.clone(),
            });
        }
        Ok(())
    }

    /// Unpacks the archives among the files. Only what is left over when they are all unpacked
    /// is cleaned up, so a failure leaves every file in place.
    fn unpack(&mut self, observe: &Observe<'_>) -> Result<extract::Unpacked, JobError> {
        let sets = extract::find_sets(&self.held)?;
        if sets.is_empty() {
            return Ok(extract::Unpacked::default());
        }
        observe(Update::Stage(Stage::Extract));
        let started = Instant::now();
        let volumes: HashSet<usize> = sets.iter().flat_map(|set| set.volumes.clone()).collect();
        let reserved: Vec<String> = self
            .held
            .iter()
            .enumerate()
            .filter(|(position, file)| {
                self.keep_intermediates || !(file.par2 || volumes.contains(position))
            })
            .map(|(_, file)| file.name())
            .collect();
        let staging = self.work.root.join("extracted");
        let unpacked = extract::Unpack {
            held: &self.held,
            sets: &sets,
            password: self.password.as_deref(),
            dictionary_cap: self.dictionary_cap,
            staging: &staging,
            reserved: &reserved,
            observe,
        }
        .run()?;
        self.report.extracted_files = unpacked.files;
        self.report.extracted_bytes = unpacked.bytes;
        self.report.extract += started.elapsed();
        self.unpacked_volumes = volumes;
        Ok(unpacked)
    }

    /// Splits the files into results and intermediates, deletes the intermediates unless they
    /// are kept, and lists what is left.
    fn finish(&mut self, unpacked: extract::Unpacked) -> Finished {
        let clean = matches!(self.mode, PostProcess::Repair | PostProcess::Unpack);
        let mut results = Vec::new();
        let mut removed = Vec::new();
        for (position, file) in self.held.iter().enumerate() {
            let intermediate = clean && (file.par2 || self.unpacked_volumes.contains(&position));
            if !intermediate || self.keep_intermediates {
                results.push(ResultFile {
                    path: file.path.clone(),
                    relative: PathBuf::from(file.name()),
                });
                continue;
            }
            match fs::remove_file(&file.path) {
                Ok(()) => removed.push(file.path.clone()),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => {
                    tracing::warn!(path = %file.path.display(), %error, "could not delete an intermediate file");
                }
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
