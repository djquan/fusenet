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
//! A RAR set may already have been unpacked while the download ran ([`DirectUnpack`]). That
//! result is used only when the download and verification leave no doubt that it is what
//! unpacking after the download would make; otherwise it is discarded and unpacking goes on as
//! if it had never been tried.
//!
//! Nothing here deletes a file the download made: a job that fails keeps every file it was given,
//! and the unpacking directory is the only thing removed. The intermediates a finished job leaves
//! out of its results go when the caller deletes the job's directory, after it has published the
//! results, so a run that dies in between can be run again from the same files.

mod classify;
mod direct;
mod extract;
mod meter;
mod par2;
mod volumes;

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use fusenet_par2::RepairStats;

use self::classify::Signature;
pub(crate) use self::direct::{DirectPlan, DirectUnpack, Settings as DirectSettings};
pub(crate) use self::par2::{IndexFacts, read_index};
use self::par2::{Plan, Recovery, Scanned};
use crate::error::JobError;
use crate::events::{DirectUnpackDiscard, JobEvent, JobWarning};
use crate::hashing::WrittenHashes;
use crate::ids::FileIndex;
use crate::options::PostProcess;
use crate::report::{PackedArchive, SkippedFile};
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

/// A file of the post that the download got nothing of.
#[derive(Debug, Clone)]
pub(crate) struct AbsentFile {
    /// The name the NZB's subject suggests, if it suggests one.
    pub(crate) name: Option<String>,
    /// Segments it lacks.
    pub(crate) segments: u32,
}

/// What post-processing works on.
#[derive(Debug)]
pub(crate) struct PostInput {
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
    /// The largest RAR dictionary to allocate.
    pub(crate) dictionary_cap: u64,
    /// Segments the job needed, for the message of an incomplete job.
    pub(crate) total_segments: u32,
    /// The set that is being unpacked while the download runs, or has been.
    pub(crate) direct: Option<DirectUnpack>,
}

/// Where unpacked files are made before they are published.
pub(crate) fn staging_of(work: &WorkDir) -> PathBuf {
    work.root.join("extracted")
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
    /// Archives the engine does not unpack, which are results as they are.
    pub(crate) left_packed: Vec<PackedArchive>,
    /// The unpacked files are those that were made while the download ran.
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
    passwords: Vec<String>,
    keep_intermediates: bool,
    dictionary_cap: u64,
    total_segments: u32,
    held: Vec<Held>,
    pending: Vec<DownloadedFile>,
    absent: Vec<AbsentFile>,
    skipped: Vec<SkippedFile>,
    par2: Par2State,
    /// Where files in the PAR2 set were found damaged by the first verification.
    damaged: HashSet<usize>,
    direct: Option<DirectUnpack>,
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
            dictionary_cap: input.dictionary_cap,
            total_segments: input.total_segments,
            held: Vec::new(),
            pending: input.files,
            absent: input.absent,
            skipped: input.skipped,
            par2: Par2State::Unloaded,
            damaged: HashSet::new(),
            direct: input.direct,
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
            self.stop_direct_if_a_volume_is_damaged();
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
            scans,
            set,
            members,
            report,
        }));
        Ok(())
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
        let Some(mut direct) = self.direct.take() else {
            return;
        };
        if self.damaged_among(direct.plan().volumes()) {
            direct.halt(DirectUnpackDiscard::DamagedVolume);
        }
        self.direct = Some(direct);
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
    /// articles is missing, nothing can say whether it is right, and nothing can repair it. A
    /// file the download got nothing of is vouched for only by a file repair made in its place.
    fn check_every_file_is_vouched_for(&self) -> Result<(), JobError> {
        let covered: HashSet<usize> = match &self.par2 {
            Par2State::Loaded(recovery) => recovery.members.values().copied().collect(),
            _ => HashSet::new(),
        };
        let held = self
            .held
            .iter()
            .enumerate()
            .filter(|(position, file)| !file.par2 && !covered.contains(position))
            .fold(0u32, |sum, (_, file)| {
                sum.saturating_add(file.missing_segments)
            });
        let missing = held.saturating_add(self.unrebuilt_segments());
        if missing > 0 {
            return Err(JobError::Incomplete {
                missing_segments: missing,
                total_segments: self.total_segments,
                work_dir: self.work.root.clone(),
            });
        }
        Ok(())
    }

    /// Segments of the files the download got nothing of that repair did not rebuild. An absent
    /// file is matched to a rebuilt one by name; those left over are matched one to one, as an
    /// obfuscated post's names say nothing.
    fn unrebuilt_segments(&self) -> u32 {
        let mut rebuilt: Vec<String> = self
            .held
            .iter()
            .filter(|file| file.file.is_none())
            .map(Held::name)
            .collect();
        let mut leftover = Vec::new();
        for absent in &self.absent {
            let by_name = absent
                .name
                .as_ref()
                .and_then(|name| rebuilt.iter().position(|made| made == name));
            match by_name {
                Some(at) => {
                    rebuilt.swap_remove(at);
                }
                None => leftover.push(absent.segments),
            }
        }
        leftover
            .into_iter()
            .skip(rebuilt.len())
            .fold(0u32, u32::saturating_add)
    }

    /// Unpacks the archives among the files. Only what is left over when they are all unpacked
    /// is cleaned up, so a failure leaves every file in place.
    fn unpack(&mut self, observe: &Observe<'_>) -> Result<extract::Unpacked, JobError> {
        let archives = extract::find_archives(&self.held)?;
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
        let direct = self.direct.take();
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
        let candidates: Vec<Option<&str>> = if self.passwords.is_empty() {
            vec![None]
        } else {
            self.passwords
                .iter()
                .map(|word| Some(word.as_str()))
                .collect()
        };
        let early = direct.and_then(|direct| {
            self.adopt(
                direct,
                &sets,
                &reserved,
                candidates.first().copied().flatten(),
                observe,
            )
        });
        let unpacked = match early {
            Some(unpacked) => {
                self.report.direct_unpack = true;
                unpacked
            }
            None => self.unpack_sets(&sets, &reserved, &candidates, observe)?,
        };
        self.report.extracted_files = unpacked.files;
        self.report.extracted_bytes = unpacked.bytes;
        self.report.extract += started.elapsed();
        self.unpacked_volumes = volumes;
        Ok(unpacked)
    }

    /// Unpacks the sets with the first password that is not wrong.
    fn unpack_sets(
        &self,
        sets: &[extract::RarSet],
        reserved: &[String],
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
                reserved,
                observe,
            }
            .run();
            match outcome {
                Err(JobError::WrongPassword) if attempt + 1 < candidates.len() => {}
                other => return other,
            }
        }
        Err(JobError::Internal("no password was tried".into()))
    }

    /// The files of the set that was unpacked while the download ran, if they are the files that
    /// unpacking `sets` now would make. Waits for the unpacking to end. Otherwise says why they
    /// are not, and the caller unpacks.
    ///
    /// The unpacking saw the volumes as they arrived, so each condition is one that could make
    /// its files differ: it unpacked the same volumes in the same set, none of them lost an
    /// article or was found damaged by PAR2 (a repaired volume is a different volume), every
    /// checksum of the archive passed, it used the password that is tried first, and no name it
    /// gave a file is a name of a downloaded file that unpacking would have kept off it.
    fn adopt(
        &self,
        mut direct: DirectUnpack,
        sets: &[extract::RarSet],
        reserved: &[String],
        password: Option<&str>,
        observe: &Observe<'_>,
    ) -> Option<extract::Unpacked> {
        let planned = direct.plan().volumes().to_vec();
        let contradiction = self.contradicts(&planned, sets);
        if let Some(reason) = contradiction {
            direct.halt(reason);
        }
        // The thread may have ended before it was halted, with every file made: what the post
        // says counts against it all the same.
        let ended = direct.finish(&|| observe(Update::Fraction(0.0)));
        let verdict = match (contradiction, ended) {
            (Some(reason), _) | (None, Err(reason)) => Err(reason),
            (None, Ok(done)) => {
                let same_volumes = done.volumes as usize == planned.len();
                let same_password = done.password.as_deref() == password;
                let keeps_off = done.unpacked.results.iter().all(|result| {
                    let top = result
                        .relative
                        .iter()
                        .next()
                        .map(|name| name.to_string_lossy());
                    top.is_none_or(|top| {
                        reserved
                            .iter()
                            .all(|name| name.to_lowercase() != top.to_lowercase())
                    })
                });
                if same_volumes && same_password && keeps_off {
                    Ok(done.unpacked)
                } else {
                    Err(DirectUnpackDiscard::DifferentSet)
                }
            }
        };
        match verdict {
            Ok(unpacked) => Some(unpacked),
            Err(reason) => {
                let _ = std::fs::remove_dir_all(staging_of(&self.work));
                observe(Update::Event(JobEvent::DirectUnpackDiscarded { reason }));
                None
            }
        }
    }

    /// What the post says against the set that was unpacked as it came, without waiting for the
    /// unpacking to end.
    fn contradicts(
        &self,
        planned: &[FileIndex],
        sets: &[extract::RarSet],
    ) -> Option<DirectUnpackDiscard> {
        let [set] = sets else {
            return Some(DirectUnpackDiscard::DifferentSet);
        };
        let mut found: Vec<Option<FileIndex>> = set
            .volumes
            .iter()
            .map(|&position| self.held[position].file)
            .collect();
        let mut wanted: Vec<Option<FileIndex>> = planned.iter().copied().map(Some).collect();
        found.sort_unstable();
        wanted.sort_unstable();
        if found != wanted {
            return Some(DirectUnpackDiscard::DifferentSet);
        }
        self.damaged_among(planned)
            .then_some(DirectUnpackDiscard::DamagedVolume)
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
