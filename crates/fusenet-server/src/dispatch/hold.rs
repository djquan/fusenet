//! Holds: the facts a held job waits on, the probe that asks the servers, the check that asks the
//! disk, and when the dispatcher next has to look (HP20, HP17).

use std::io;
use std::path::Path;
use std::time::Duration;

use fusenet::{Engine, JobId, human_size};

use super::{Actor, Probe, Probed, Why, held_for};
use crate::domain::dispatch::{Cause, Stopped, due};
use crate::domain::{
    Hold, HoldKind, JobRow, NzoId, PauseState, Phase, Progress, QueueState, Timestamp,
};
use crate::store::{Store, StoreError};

/// The jobs held back, and why.
pub(super) fn held(rows: &[JobRow]) -> Vec<(NzoId, HoldKind)> {
    rows.iter()
        .filter_map(|row| match &row.phase {
            Phase::Queued {
                state: QueueState::Held(hold),
                ..
            } => Some((row.nzo_id.clone(), hold.kind())),
            _ => None,
        })
        .collect()
}

/// The text of the warning a hold raises, with its kind.
pub(super) fn warning(row: &JobRow, stopped: &Stopped) -> (&'static str, String) {
    match &stopped.cause {
        Cause::Servers => (
            "servers",
            format!(
                "no news server delivers articles, so {} is held until one does",
                row.name
            ),
        ),
        Cause::Disk { needed, path } => (
            "disk",
            format!(
                "{} needs {} free on the disk of {}",
                row.name,
                human_size(*needed),
                path.display()
            ),
        ),
        Cause::Busy => (
            "dispatch",
            format!("{} is held: {}", row.name, stopped.failing.message),
        ),
    }
}

/// The NZB the store keeps for `content`.
pub(super) async fn read_nzb(store: &Store, content: &JobId) -> io::Result<Vec<u8>> {
    let path = store.nzb_path(content);
    tokio::task::spawn_blocking(move || std::fs::read(path))
        .await
        .map_err(io::Error::other)?
}

/// Whether the engine has begun the job: `<work_dir>/<content hex>` exists. A directory that
/// cannot be looked at counts as there, so a folder the engine may have begun on is never moved.
pub(super) async fn work_dir_exists(engine: &Engine, content: JobId) -> bool {
    tokio::fs::try_exists(engine.work_dir().join(content.to_string()))
        .await
        .unwrap_or(true)
}

/// Whether the disk `path` is on has `needed` bytes free, or the nearest folder above it that
/// exists, since a folder is made when its first job runs. A disk that cannot be read has room:
/// the engine's own check at submit decides.
async fn has_room(path: &Path, needed: u64) -> bool {
    let path = path.to_owned();
    tokio::task::spawn_blocking(move || {
        path.ancestors()
            .find_map(|dir| fs4::statvfs(dir).ok())
            .is_none_or(|stats| stats.available_space() >= needed)
    })
    .await
    .unwrap_or(true)
}

/// Asks the servers for the first article of the NZB's largest file, which is what `check_article`
/// does on a connection of its own: it sees a server that lets a client in and then cannot
/// deliver, which logging in does not.
pub(super) async fn ask_servers(engine: Engine, nzb: std::path::PathBuf) -> Probed {
    let article = tokio::task::spawn_blocking(move || {
        let bytes = std::fs::read(nzb).ok()?;
        let parsed = fusenet::nzb::parse(&bytes).ok()?;
        crate::domain::dispatch::probe_article(&parsed)
    })
    .await
    .ok()
    .flatten();
    let Some(article) = article else {
        return Probed::Unknown;
    };
    let checks = engine.check_article(&article).await;
    if checks.is_empty() {
        Probed::Unknown
    } else if checks.iter().any(|check| check.outcome.is_ok()) {
        Probed::Answered
    } else {
        Probed::Silent
    }
}

fn seconds(later: Timestamp, now: Timestamp) -> Duration {
    Duration::from_secs(u64::try_from(later.secs() - now.secs()).unwrap_or(0))
}

impl Actor {
    /// Releases the holds that are due: a busy job at its next try, a disk-held job when its disk
    /// has the room, and, when the servers are held and the next probe is due, asks them. Says
    /// whether it released a job, which the rule must read again.
    pub(super) async fn release_due(
        &mut self,
        rows: &[JobRow],
        now: Timestamp,
        engine: Option<&Engine>,
    ) -> Result<bool, StoreError> {
        let mut released = false;
        for row in rows {
            let Phase::Queued {
                state: QueueState::Held(hold),
                ..
            } = &row.phase
            else {
                continue;
            };
            let free = match hold {
                Hold::Busy { .. } => due(hold, now),
                Hold::Disk { needed, path, .. } => has_room(path, *needed).await,
                Hold::Servers { .. } => false,
            };
            if free {
                match self.store.release(&row.nzo_id).await {
                    Ok(()) => released = true,
                    Err(StoreError::JobMoved { .. } | StoreError::NoSuchJob(_)) => {}
                    Err(error) => return Err(error),
                }
            }
        }
        let held = rows
            .iter()
            .find_map(|row| held_for(row, HoldKind::Servers).map(|hold| (row, hold)));
        if held.is_none() {
            self.probe_now = false;
        }
        if self.probe.is_none()
            && let Some(engine) = engine
            && let Some((row, hold)) = held
            && (self.probe_now || due(hold, now))
            && let Some(nzb) = row.nzb()
        {
            let task = tokio::spawn(ask_servers(
                engine.clone(),
                self.store.nzb_path(&nzb.content),
            ));
            self.probe = Some(Probe {
                why: Why::Held(row.nzo_id.clone()),
                task,
            });
            self.probe_now = false;
        }
        Ok(released)
    }

    /// The probe found no server that answers: the job that was asked about is held until the next
    /// probe, which comes later each time.
    pub(super) async fn reprobe(&self, nzo: &NzoId) -> Result<(), StoreError> {
        let Some(row) = self.store.job(nzo).await? else {
            return Ok(());
        };
        let Some(Hold::Servers { since, .. }) = held_for(&row, HoldKind::Servers) else {
            return Ok(());
        };
        let delay = self.timing.probe_delay(self.failed_probes);
        let next = Timestamp::from_secs(Timestamp::now().secs() + super::timing::secs_up(delay));
        let hold = Hold::Servers {
            since: *since,
            next_probe: next,
        };
        let progress = Progress {
            bytes_done: row.bytes_done,
            strikes: row.strikes,
        };
        match self.store.hold(nzo, hold, progress).await {
            Err(StoreError::JobMoved { .. } | StoreError::NoSuchJob(_)) => Ok(()),
            other => other,
        }
    }

    /// How long until something the dispatcher watches is due: the end of a timed pause, the next
    /// probe, the next try of a busy job, the next look at the disk, and when the rule says to
    /// look again at a job a higher priority waits for (`look_again`).
    pub(super) fn nap_for(
        &self,
        rows: &[JobRow],
        pause: &PauseState,
        now: Timestamp,
        look_again: Option<Duration>,
    ) -> Option<Duration> {
        let mut least: Option<Duration> = None;
        let mut soon = |wait: Duration| least = Some(least.map_or(wait, |least| least.min(wait)));
        if let Some(wait) = look_again {
            soon(wait);
        }
        if let Some(until) = pause.until() {
            soon(seconds(until, now));
        }
        let mut servers_seen = false;
        for row in rows {
            let Phase::Queued {
                state: QueueState::Held(hold),
                ..
            } = &row.phase
            else {
                continue;
            };
            match hold {
                Hold::Busy { next_try, .. } => soon(seconds(*next_try, now)),
                Hold::Disk { .. } => soon(self.timing.disk_recheck),
                Hold::Servers { next_probe, .. } => {
                    if !std::mem::replace(&mut servers_seen, true) && self.probe.is_none() {
                        soon(seconds(*next_probe, now));
                    }
                }
            }
        }
        least.map(|wait| wait.max(super::LEAST_NAP))
    }
}
