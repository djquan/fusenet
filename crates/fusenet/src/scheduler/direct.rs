//! Unpacking a RAR set while the rest of it downloads, as the scheduler drives it.
//!
//! ```text
//!  Off ◀── no set in the NZB's names, or the job does not unpack, or the set cannot be used
//!   ▲
//!  Waiting ── volume 0 is whole ──▶ Running ── the download ends ──▶ handed to post-processing
//!  (volumes that are whole are kept)   │
//!                                      └─ a volume loses an article ──▶ halted, still handed on
//! ```
//!
//! The scheduler only tells the unpacker which volumes are whole. A volume that lost an article
//! is never handed to it: that set will be repaired and unpacked after the download.

use super::*;
use crate::events::DirectUnpackDiscard;
use crate::postprocess::{DirectPlan, DirectSettings, DirectUnpack, staging_of};

pub(super) enum Direct {
    Off,
    /// A set to unpack, whose first volume has not come yet.
    Waiting {
        plan: DirectPlan,
        /// The volumes that are whole already, by number.
        arrived: Vec<(u32, PathBuf)>,
    },
    Running(DirectUnpack),
}

impl Direct {
    /// What the job may unpack as it downloads: the one RAR set of at least two volumes that
    /// the NZB's names make, when the job unpacks at all and the caller has not turned it off.
    pub(super) fn of(job: &Job) -> Self {
        if !job.direct_unpack || job.post_process != PostProcess::Unpack {
            return Self::Off;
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
        DirectPlan::of(names).map_or(Self::Off, |plan| Self::Waiting {
            plan,
            arrived: Vec::new(),
        })
    }
}

impl Scheduler {
    /// A file is whole in `files/`. If it is a volume of the set, the unpacker gets it, unless
    /// the download lost a segment of it, which ends the unpacking.
    pub(super) fn direct_arrived(&mut self, file: FileIndex) {
        let damaged = self.lost_segments(file) > 0;
        let Some(path) = self.files[file.index()]
            .output
            .as_ref()
            .map(|output| output.path.clone())
        else {
            return;
        };
        self.direct = match std::mem::replace(&mut self.direct, Direct::Off) {
            Direct::Off => Direct::Off,
            Direct::Waiting { plan, mut arrived } => match plan.number_of(file) {
                None => Direct::Waiting { plan, arrived },
                Some(_) if damaged => Direct::Off,
                Some(number) => {
                    arrived.push((number, path));
                    if number == 0 {
                        self.start_direct(plan, arrived)
                    } else {
                        Direct::Waiting { plan, arrived }
                    }
                }
            },
            Direct::Running(mut running) => {
                if let Some(number) = running.plan().number_of(file) {
                    if damaged {
                        running.halt(DirectUnpackDiscard::DamagedVolume);
                    } else {
                        running.arrived(number, path);
                    }
                }
                Direct::Running(running)
            }
        };
    }

    fn start_direct(&self, plan: DirectPlan, arrived: Vec<(u32, PathBuf)>) -> Direct {
        let settings = DirectSettings {
            staging: staging_of(&self.job.work),
            password: self.job.passwords.first().cloned(),
            dictionary_cap: self.resources.dictionary_cap,
            remaining: self.bytes_remaining(),
        };
        match DirectUnpack::start(plan, settings, arrived, self.events.clone()) {
            Ok(running) => {
                if self.state == JobState::Paused {
                    running.pause();
                }
                Direct::Running(running)
            }
            Err(error) => {
                tracing::debug!(%error, "could not start unpacking while downloading");
                Direct::Off
            }
        }
    }

    /// A segment of `file` will not be in it: if the file is a volume of the set, it is the
    /// end of unpacking the set early.
    pub(super) fn direct_lost(&mut self, file: FileIndex) {
        self.direct = match std::mem::replace(&mut self.direct, Direct::Off) {
            Direct::Waiting { plan, arrived } if plan.number_of(file).is_none() => {
                Direct::Waiting { plan, arrived }
            }
            Direct::Running(mut running) => {
                if running.plan().number_of(file).is_some() {
                    running.halt(DirectUnpackDiscard::DamagedVolume);
                }
                Direct::Running(running)
            }
            Direct::Off | Direct::Waiting { .. } => Direct::Off,
        };
    }

    pub(super) fn direct_pause(&self, paused: bool) {
        if let Direct::Running(running) = &self.direct {
            if paused {
                running.pause();
            } else {
                running.resume();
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
        if let Direct::Running(running) = &self.direct {
            running.set_remaining(self.bytes_remaining());
        }
    }

    /// The download is over: whatever the unpacker is doing goes to post-processing, which says
    /// what to do with it. No volume will come that has not.
    pub(super) fn direct_handoff(&mut self) -> Option<DirectUnpack> {
        match std::mem::replace(&mut self.direct, Direct::Off) {
            Direct::Running(mut running) => {
                running.close();
                Some(running)
            }
            Direct::Off | Direct::Waiting { .. } => None,
        }
    }
}
