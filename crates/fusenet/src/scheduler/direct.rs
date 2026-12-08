//! Unpacking RAR sets while the rest of the post downloads, as the scheduler drives it.
//!
//! ```text
//!  per planned set
//!  Off ◀── the set cannot be used: a volume lost an article, or cannot be told from another file
//!   ▲
//!  Waiting ── volume 0 is written to, ──▶ Running ── the download ends ──▶ handed to
//!  (volumes that      or is whole           │                                post-processing
//!   are whole are kept)                     └─ a volume loses an article ──▶ halted, still handed on
//! ```
//!
//! The scheduler tells each unpacker which of its volumes are whole. The volumes that the NZB's
//! names place and that this run creates are also read as they are written: before the first
//! article is asked for, the writer of each is told to say how far it is written
//! ([`crate::growth`]), and the set's unpacker starts once volume 0 has its first bytes. A volume
//! that lost an article is never handed to one: that set will be repaired and unpacked after the
//! download.
//! The sets come from the NZB's names when they show RAR sets. When they show none, the post
//! may be obfuscated, and its PAR2 index says which files are volumes of which sets: once the
//! download has read it (see [`super::index`]), the files finished so far, and each one after,
//! are matched to what it describes.

use std::path::Path;

use fusenet_par2::{RecoverySet, first_16k_md5};

use super::*;
use crate::events::DirectUnpackDiscard;
use crate::growth::Growth;
use crate::postprocess::{
    Bound, DirectArrival, DirectPermits, DirectPlace as Place, DirectPlan, DirectSettings,
    DirectUnpack, early_staging_of,
};

enum Run {
    Off,
    /// Its first volume has not come yet.
    Waiting(Vec<DirectArrival>),
    Running(DirectUnpack),
}

/// Where the plan's names come from.
enum Names {
    /// The NZB's names are the plan's, or there is nothing to unpack.
    Nzb,
    /// The NZB's names show no set. The PAR2 index may say what the files are.
    Searching,
    /// A PAR2 file said what the files are.
    Described(Box<RecoverySet>),
}

pub(super) struct Direct {
    plan: DirectPlan,
    runs: Vec<Run>,
    /// For each set, its volumes that are read as they are written, until its unpacker starts.
    growing: Vec<Vec<(u32, Arc<Growth>)>>,
    names: Names,
    permits: Arc<DirectPermits>,
}

impl Direct {
    fn off() -> Self {
        Self {
            plan: DirectPlan::default(),
            runs: Vec::new(),
            growing: Vec::new(),
            names: Names::Nzb,
            permits: DirectPermits::new(),
        }
    }

    fn waiting(&mut self, plan: DirectPlan, names: Names) {
        self.runs = (0..plan.sets()).map(|_| Run::Waiting(Vec::new())).collect();
        self.growing = (0..plan.sets()).map(|_| Vec::new()).collect();
        self.plan = plan;
        self.names = names;
    }

    /// What the job may unpack as it downloads, when it unpacks at all and the caller has not
    /// turned it off.
    pub(super) fn of(job: &Job) -> Self {
        let mut direct = Self::off();
        if !job.direct_unpack || job.post_process != PostProcess::Unpack {
            return direct;
        }
        let plan = &job.plan;
        let names = plan
            .nzb
            .files
            .iter()
            .enumerate()
            .filter(|(position, file)| {
                plan.files[*position].scheduled && file.kind == FileKind::Payload
            })
            .filter_map(|(position, file)| {
                let index = FileIndex::new(u32::try_from(position).ok()?);
                Some((index, file.name_guess.as_deref()?))
            });
        let named = DirectPlan::named(names);
        if named.is_empty() {
            direct.names = Names::Searching;
        } else {
            direct.waiting(named, Names::Nzb);
        }
        direct
    }
}

impl Scheduler {
    /// Has the writers say how far each volume that the NZB's names place is written, for the
    /// volumes no earlier run began. Runs before the first article is asked for, so a writer
    /// hears it before it writes.
    pub(super) fn direct_follow(&mut self) {
        if !matches!(self.direct.names, Names::Nzb) {
            return;
        }
        for set in 0..self.direct.plan.sets() {
            let volumes: Vec<(u32, FileIndex)> = self.direct.plan.files(set).collect();
            for (number, file) in volumes {
                if self.files[file.index()].created {
                    continue;
                }
                let growth = Arc::new(Growth::default());
                let follow = WriterCommand::Follow {
                    file,
                    growth: Arc::clone(&growth),
                };
                if self
                    .writer_of(file)
                    .is_some_and(|writer| writer.send(follow).is_ok())
                {
                    self.direct.growing[set].push((number, growth));
                }
            }
        }
    }

    /// This run wrote the first bytes of `file`: if it is volume 0 of a set and is read as it
    /// is written, the set's unpacker starts.
    pub(super) fn direct_first_bytes(&mut self, file: FileIndex) {
        let Some(place) = self
            .direct
            .plan
            .place(file)
            .filter(|place| place.number == 0)
        else {
            return;
        };
        let read_early = self.direct.growing[place.set]
            .iter()
            .any(|(number, _)| *number == 0);
        if !read_early {
            return;
        }
        let Run::Waiting(arrived) = &mut self.direct.runs[place.set] else {
            return;
        };
        let arrived = std::mem::take(arrived);
        self.direct.runs[place.set] = self.start_direct(place.set, arrived);
    }

    /// The PAR2 index said what the post's files are. If the NZB's names did not, the plan is
    /// made from it, and the files the download has finished are matched to it.
    pub(super) fn direct_index(&mut self, found: RecoverySet) {
        if !matches!(self.direct.names, Names::Searching) {
            return;
        }
        let plan = DirectPlan::described(&found);
        if plan.is_empty() {
            self.direct = Direct::off();
            return;
        }
        self.direct.waiting(plan, Names::Described(Box::new(found)));
        for position in 0..self.files.len() {
            if self.files[position].output.is_some() {
                self.direct_arrived(FileIndex::new(position as u32));
            }
        }
    }

    /// A file is whole in `files/`. If it is a volume of a set, that set's unpacker gets it,
    /// unless the download lost a segment of it, which ends the unpacking of the set.
    pub(super) fn direct_arrived(&mut self, file: FileIndex) {
        let damaged = self.lost_segments(file) > 0;
        let Some(path) = self.files[file.index()]
            .output
            .as_ref()
            .map(|output| output.path.clone())
        else {
            return;
        };
        let Some(place) = self.direct_place(file, &path) else {
            return;
        };
        let arrival = DirectArrival {
            number: place.number,
            file,
            path,
        };
        self.direct.runs[place.set] =
            match std::mem::replace(&mut self.direct.runs[place.set], Run::Off) {
                Run::Off => Run::Off,
                Run::Waiting(_) if damaged => Run::Off,
                Run::Waiting(mut arrived) => {
                    let first = place.number == 0;
                    arrived.push(arrival);
                    if first {
                        self.start_direct(place.set, arrived)
                    } else {
                        Run::Waiting(arrived)
                    }
                }
                Run::Running(mut running) => {
                    running.arrived(arrival, damaged);
                    Run::Running(running)
                }
            };
    }

    /// Where `file` is in the plan, which for a plan made from PAR2 data means finding out what
    /// the file is. A file that cannot be told from another, or from another's place, takes its
    /// set out of the plan.
    fn direct_place(&mut self, file: FileIndex, path: &Path) -> Option<Place> {
        if let Some(place) = self.direct.plan.place(file) {
            return Some(place);
        }
        let Direct {
            plan, runs, names, ..
        } = &mut self.direct;
        let Names::Described(recovery) = names else {
            return None;
        };
        let length = self.files[file.index()].output.as_ref()?.size;
        if !plan.wants_length(length) {
            return None;
        }
        let head = first_16k_md5(std::fs::File::open(path).ok()?).ok()?;
        match plan.bind(recovery, file, length, head) {
            Bound::Placed(place) => Some(place),
            Bound::Unrelated => None,
            Bound::Uncertain(sets) => {
                for set in sets {
                    runs[set] = Run::Off;
                }
                None
            }
        }
    }

    fn start_direct(&mut self, set: usize, arrived: Vec<DirectArrival>) -> Run {
        let settings = DirectSettings {
            staging: early_staging_of(&self.job.work, set),
            password: self.job.passwords.first().cloned(),
            dictionary_cap: self.resources.dictionary_cap,
            remaining: self.bytes_remaining(),
        };
        let started = DirectUnpack::start(
            self.direct.plan.name(set).to_owned(),
            self.direct.plan.volumes(set),
            settings,
            arrived,
            std::mem::take(&mut self.direct.growing[set]),
            self.events.clone(),
            Arc::clone(&self.direct.permits),
        );
        match started {
            Ok(running) => {
                if self.state == JobState::Paused {
                    running.pause();
                }
                Run::Running(running)
            }
            Err(error) => {
                tracing::debug!(%error, "could not start unpacking while downloading");
                Run::Off
            }
        }
    }

    /// A segment of `file` will not be in it: if the file is a volume of a set, it is the end
    /// of unpacking that set early.
    pub(super) fn direct_lost(&mut self, file: FileIndex) {
        let Some(place) = self.direct.plan.place(file) else {
            return;
        };
        let run = &mut self.direct.runs[place.set];
        match run {
            Run::Running(running) => running.halt(DirectUnpackDiscard::DamagedVolume),
            Run::Waiting(_) => *run = Run::Off,
            Run::Off => {}
        }
    }

    pub(super) fn direct_pause(&self, paused: bool) {
        for run in &self.direct.runs {
            if let Run::Running(running) = run {
                if paused {
                    running.pause();
                } else {
                    running.resume();
                }
            }
        }
    }

    /// Bytes the download still has to write, as far as it knows.
    fn bytes_remaining(&self) -> u64 {
        self.counters
            .bytes_total
            .saturating_sub(self.counters.bytes_done)
    }

    pub(super) fn direct_remaining(&self) {
        let remaining = self.bytes_remaining();
        for run in &self.direct.runs {
            if let Run::Running(running) = run {
                running.set_remaining(remaining);
            }
        }
    }

    /// The download is over: whatever the unpackers are doing goes to post-processing, which
    /// says what to do with each. No volume will come that has not.
    pub(super) fn direct_handoff(&mut self) -> Vec<DirectUnpack> {
        let ended = std::mem::replace(&mut self.direct, Direct::off());
        ended
            .runs
            .into_iter()
            .filter_map(|run| match run {
                Run::Running(mut running) => {
                    running.close();
                    Some(running)
                }
                Run::Off | Run::Waiting(_) => None,
            })
            .collect()
    }

    /// Stops unpacking early. What the unpackers made goes with them. Each unpacker's thread is
    /// joined on the blocking pool, since it ends only at its next look at the gate.
    pub(super) async fn direct_stop(&mut self) {
        let stopped = std::mem::replace(&mut self.direct, Direct::off());
        let _ = tokio::task::spawn_blocking(move || drop(stopped)).await;
    }
}
