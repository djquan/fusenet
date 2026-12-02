//! Unpacking RAR sets while the rest of the post downloads, as the scheduler drives it.
//!
//! ```text
//!  per planned set
//!  Off ◀── the set cannot be used: a volume lost an article, or cannot be told from another file
//!   ▲
//!  Waiting ── volume 0 is whole ──▶ Running ── the download ends ──▶ handed to post-processing
//!  (volumes that are whole are kept)   │
//!                                      └─ a volume loses an article ──▶ halted, still handed on
//! ```
//!
//! The scheduler only tells each unpacker which of its volumes are whole. A volume that lost an
//! article is never handed to one: that set will be repaired and unpacked after the download.
//! The sets come from the NZB's names when they show RAR sets. When they show none, the post
//! may be obfuscated, and its PAR2 data says which files are volumes of which sets: the first
//! PAR2 file the download finishes is read, and the files finished so far, and each one after,
//! are matched to what it describes.

use std::path::Path;

use fusenet_par2::{RecoverySet, first_16k_md5};

use super::*;
use crate::events::DirectUnpackDiscard;
use crate::postprocess::{
    Bound, DirectArrival, DirectPermits, DirectPlace as Place, DirectPlan, DirectSettings,
    DirectUnpack, early_staging_of, read_described,
};

/// How many files of a post are looked at to find out whether they are PAR2 files, when their
/// names do not say.
const MAX_LOOKED_AT: u32 = 4096;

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
    /// The NZB's names show no set. A PAR2 file may say what the files are.
    Searching { looked_at: u32 },
    /// A PAR2 file said what the files are.
    Described(Box<RecoverySet>),
}

pub(super) struct Direct {
    plan: DirectPlan,
    runs: Vec<Run>,
    names: Names,
    permits: Arc<DirectPermits>,
}

impl Direct {
    fn off() -> Self {
        Self {
            plan: DirectPlan::default(),
            runs: Vec::new(),
            names: Names::Nzb,
            permits: DirectPermits::new(),
        }
    }

    fn waiting(&mut self, plan: DirectPlan, names: Names) {
        self.runs = (0..plan.sets()).map(|_| Run::Waiting(Vec::new())).collect();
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
            direct.names = Names::Searching { looked_at: 0 };
        } else {
            direct.waiting(named, Names::Nzb);
        }
        direct
    }
}

impl Scheduler {
    /// A file is whole in `files/`. If it is a volume of a set, that set's unpacker gets it,
    /// unless the download lost a segment of it, which ends the unpacking of the set.
    pub(super) fn direct_arrived(&mut self, file: FileIndex) {
        self.direct_look_at(file);
        self.direct_deliver(file);
    }

    /// Reads a file that might be PAR2 data, if the plan is waiting for some.
    fn direct_look_at(&mut self, file: FileIndex) {
        let Names::Searching { looked_at } = &mut self.direct.names else {
            return;
        };
        let entry = &self.job.plan.nzb.files[file.index()];
        let by_name = match entry.kind {
            FileKind::Par2Index | FileKind::Par2Volume { .. } => true,
            FileKind::Payload => entry
                .name_guess
                .as_deref()
                .is_none_or(|name| !name.contains('.')),
        };
        let Some(path) = self.files[file.index()]
            .output
            .as_ref()
            .map(|output| output.path.clone())
        else {
            return;
        };
        if !by_name || *looked_at >= MAX_LOOKED_AT {
            return;
        }
        *looked_at += 1;
        let inbox = self.inbox_tx.clone();
        tokio::task::spawn_blocking(move || {
            if let Some(found) = read_described(&path) {
                let _ = inbox.blocking_send(Inbound::DirectIndex(Box::new(found)));
            }
        });
    }

    /// A PAR2 file said what the post's files are. The plan is made from it, and the files the
    /// download has finished are matched to it.
    pub(super) fn direct_index(&mut self, found: RecoverySet) {
        if !matches!(self.direct.names, Names::Searching { .. }) {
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
                self.direct_deliver(FileIndex::new(position as u32));
            }
        }
    }

    /// Gives a finished file to the unpacker of the set it is a volume of, if it is one.
    fn direct_deliver(&mut self, file: FileIndex) {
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

    fn start_direct(&self, set: usize, arrived: Vec<DirectArrival>) -> Run {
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

    /// Stops unpacking early. What the unpackers made goes with them.
    pub(super) fn direct_stop(&mut self) {
        self.direct = Direct::off();
    }
}
