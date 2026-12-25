//! Holds: the facts a held job waits on, the probe that asks the servers, the check that asks the
//! disk, and when the dispatcher next has to look (HP20, HP17).

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use fusenet::{Engine, JobId, human_size};

use super::{Actor, Probe, Probed, Why, held_for};
use crate::category_dir::write_probe;
use crate::domain::dispatch::{Cause, LEAST_ROOM, Stopped, due};
use crate::domain::watchdog::{self, Move};
use crate::domain::{
    Hold, HoldKind, JobRow, NzoId, PauseReason, PauseState, Phase, Progress, QueueState, Timestamp,
};
use crate::server_status::{self, NewsServer, ServerStatus, locks_out, problem_of};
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
    let content = *content;
    tokio::task::spawn_blocking(move || crate::store::read_nzb(&path, content))
        .await
        .map_err(io::Error::other)?
}

/// Whether the engine has begun the job: `<work_dir>/<content hex>` exists. A directory that
/// cannot be looked at counts as there, so a folder the engine may have begun on is never moved.
pub(super) async fn work_dir_exists(work_dir: &Path, content: JobId) -> bool {
    tokio::fs::try_exists(work_dir.join(content.to_string()))
        .await
        .unwrap_or(true)
}

/// The bytes free on the disk `path` is on, or on the nearest folder above it that exists, since
/// a folder is made when its first job runs. `None` for a disk that cannot be read. Blocks.
fn free_space_now(path: &Path) -> Option<u64> {
    path.ancestors()
        .find_map(|dir| fs4::statvfs(dir).ok())
        .map(|stats| stats.available_space())
}

/// Whether the disk `path` is on takes a new file, as far as its room goes. Blocks.
fn takes_a_file(path: &Path) -> bool {
    let made = path
        .ancestors()
        .find(|dir| dir.is_dir())
        .map_or(Ok(()), write_probe);
    let full = [io::ErrorKind::StorageFull, io::ErrorKind::QuotaExceeded];
    !made.is_err_and(|error| full.contains(&error.kind()))
}

async fn free_space(path: &Path) -> Option<u64> {
    let path = path.to_owned();
    tokio::task::spawn_blocking(move || free_space_now(&path))
        .await
        .ok()
        .flatten()
}

/// Whether the disk `path` is on has `needed` bytes free beside what `engine`'s jobs are promised
/// there, and `download_free` on top: the engine's rule at submit, which the refusal's `needed`
/// leaves the promises out of because they change as those jobs write and end. A disk that
/// cannot be read has room: the engine's own check at submit decides. One that takes no new file has
/// none, whatever it tells: a user share of Unraid that is below its "Minimum free space" is one.
pub(super) async fn has_room(
    path: &Path,
    needed: u64,
    download_free: Option<u64>,
    engine: &Engine,
) -> bool {
    let (path, engine) = (path.to_owned(), engine.clone());
    tokio::task::spawn_blocking(move || {
        let promised = engine.promised_at(&path);
        free_space_now(&path)
            .is_none_or(|free| watchdog::room(free, needed, promised, download_free))
            && takes_a_file(&path)
    })
    .await
    .unwrap_or(true)
}

/// Whether the job's own disk is too small for it even with nothing else on it. One whose size cannot
/// be read is not. `download_free` does not count: a person can lower it.
///
/// `path` need not exist: a refusal at submit names the work directory, which the engine has made,
/// or the output directory, which it makes when the job is done. So the disk is read at the nearest
/// folder above, and that is the disk below the mount point when the job's own is not mounted. It
/// is sure to be the job's own in `work_dir`, and at or in one of the `finished` folders of the
/// settings when it holds something, as an empty folder may be a mount point.
pub(super) async fn never_fits(
    path: &Path,
    needed: u64,
    work_dir: &Path,
    finished: &[PathBuf],
) -> bool {
    let (path, work_dir, finished) = (path.to_owned(), work_dir.to_owned(), finished.to_vec());
    let size = tokio::task::spawn_blocking(move || {
        let there = path.ancestors().find(|dir| dir.exists())?;
        let holds_something = || {
            there
                .read_dir()
                .is_ok_and(|mut found| found.next().is_some())
        };
        let own = there.starts_with(work_dir)
            || (finished.iter().any(|dir| there.starts_with(dir)) && holds_something());
        let stats = own.then(|| fs4::statvfs(there).ok())??;
        Some(stats.total_space())
    });
    let size = size.await.ok().flatten().filter(|&total| total > 0);
    size.is_some_and(|total| needed > total)
}

/// What a job waits for on the disk of `path` when it was full again though it had the room the job was
/// thought to need: more than it has now. Another try with no more room would end the same way.
pub(super) async fn more_than_is_free(path: &Path) -> u64 {
    let free = free_space(path).await.unwrap_or(0);
    free.saturating_add(LEAST_ROOM)
}

/// Whether the work directory of the held `row` is still another's, so that its job would be refused
/// as busy again. Blocks on the disk of the work directory only.
async fn is_busy_still(row: &JobRow, engine: &Engine) -> bool {
    let Some(content) = row.nzb().map(|nzb| nzb.content) else {
        return false;
    };
    let engine = engine.clone();
    let asked = tokio::task::spawn_blocking(move || engine.is_in_use(content));
    asked.await.unwrap_or(false)
}

/// Asks `servers` for the first article of the NZB's largest file, which is what `check_article`
/// does on a connection of its own: it sees a server that lets a client in and then cannot
/// deliver, which logging in does not. What each server's login came to goes to `status` under
/// the login it was asked with, as every probe's does: a refused one keeps the server out of the
/// next jobs and probes, and one that logged in ends a refusal noted before the probe began, not
/// one noted while it waited. With no server to ask, since every one refused the login, nothing is
/// connected to.
pub(super) async fn ask_servers(
    engine: Engine,
    nzb: std::path::PathBuf,
    content: JobId,
    servers: Vec<NewsServer>,
    status: ServerStatus,
) -> Probed {
    if servers.is_empty() {
        return Probed::Silent;
    }
    let article = tokio::task::spawn_blocking(move || {
        let bytes = crate::store::read_nzb(&nzb, content).ok()?;
        let parsed = fusenet::nzb::parse(&bytes).ok()?;
        crate::domain::dispatch::probe_article(&parsed)
    })
    .await
    .ok()
    .flatten();
    let Some(article) = article else {
        return Probed::Unknown;
    };
    let configs = servers.iter().map(|server| server.config.clone()).collect();
    let begun = status.mark();
    let checks = match engine.check_article(configs, &article).await {
        Ok(checks) => checks,
        Err(error) => {
            tracing::warn!(%error, "the servers could not be asked for an article");
            return Probed::Unknown;
        }
    };
    for check in &checks {
        let Some(server) = usize::try_from(check.server.get())
            .ok()
            .and_then(|at| servers.get(at))
        else {
            continue;
        };
        match &check.outcome {
            Ok(_) => status.record_since(
                &server.name,
                server.login,
                server_status::Probe::Ok {
                    ms: u64::try_from(check.elapsed.as_millis()).unwrap_or(u64::MAX),
                    logged_in: server.config.credentials.is_some(),
                },
                begun,
            ),
            Err(failure) if locks_out(failure) => status.record(
                &server.name,
                server.login,
                server_status::Probe::Failed(problem_of(failure, &server.target(), check.elapsed)),
            ),
            Err(_) => {}
        }
    }
    Probed::of(checks.iter().map(|check| &check.outcome))
}

fn seconds(later: Timestamp, now: Timestamp) -> Duration {
    Duration::from_secs(u64::try_from(later.secs() - now.secs()).unwrap_or(0))
}

impl Actor {
    /// Releases the holds that are due: a busy job at its next try, a disk-held job when its disk
    /// has the room, and, when the servers are held and the next probe is due, asks them, unless a
    /// job is `downloading`: its connections may be all the servers allow. A busy job that would be
    /// refused again waits on beside a job that downloads, which it could stop for its try. With no engine there is
    /// nothing to try a job with. Says whether it released a job, which the rule must read again.
    pub(super) async fn release_due(
        &mut self,
        rows: &[JobRow],
        now: Timestamp,
        engine: Option<&Engine>,
        downloading: bool,
    ) -> Result<bool, StoreError> {
        let mut released = false;
        let Some(engine) = engine else {
            return Ok(false);
        };
        let download_free = (self.rules)().download_free;
        for row in rows {
            let Phase::Queued {
                state: QueueState::Held(hold),
                ..
            } = &row.phase
            else {
                continue;
            };
            let free = match hold {
                Hold::Busy { since, .. }
                    if downloading && due(hold, now) && is_busy_still(row, engine).await =>
                {
                    let retry = super::timing::secs_up(self.timing.busy_retry);
                    let next_try = Timestamp::from_secs(now.secs().saturating_add(retry));
                    let hold = Hold::Busy {
                        since: *since,
                        next_try,
                    };
                    self.hold_on(row, hold).await?;
                    false
                }
                Hold::Busy { .. } => due(hold, now),
                Hold::Disk { needed, path, .. } => {
                    has_room(path, *needed, download_free, engine).await
                }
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
        if downloading {
            return Ok(released);
        }
        let held = rows
            .iter()
            .find_map(|row| held_for(row, HoldKind::Servers).map(|hold| (row, hold)));
        if held.is_none() {
            self.probe_now = false;
            self.ask_refused = false;
        }
        if self.questions.idle()
            && let Some((row, hold)) = held
            && (self.probe_now || due(hold, now))
            && let Some(nzb) = row.nzb()
        {
            let servers = if self.ask_refused {
                self.status.servers()
            } else {
                self.status.usable()
            };
            self.probe_now = false;
            self.ask_refused = false;
            if !servers.is_empty() {
                let task = tokio::spawn(ask_servers(
                    engine.clone(),
                    self.store.nzb_path(&nzb.content),
                    nzb.content,
                    servers,
                    self.status.clone(),
                ));
                self.questions.asking = Some(Probe {
                    why: Why::Held(row.nzo_id.clone()),
                    task,
                });
            }
        }
        Ok(released)
    }

    /// The disk watchdog (HP17): every [`Timing::disk_recheck`] it reads the free space of the
    /// work and complete disks and, with `download_free` set, pauses downloading for the disk
    /// when one has less than the setting, and lifts that pause when every disk has a tenth more
    /// than it. Says whether it changed the pause, which the rule must read again with.
    pub(super) async fn watch_disks(
        &mut self,
        engine: Option<&Engine>,
    ) -> Result<bool, StoreError> {
        if self
            .disks_looked_at
            .is_some_and(|at| at.elapsed() < self.timing.disk_recheck)
        {
            return Ok(false);
        }
        self.disks_looked_at = Some(tokio::time::Instant::now());
        let rules = (self.rules)();
        let download_free = rules.download_free;
        let paused = self.store.pause_state().await?.has(PauseReason::Disk);
        if download_free.is_none_or(|limit| limit == 0) && !paused {
            return Ok(false);
        }
        let mut disks = vec![rules.complete_dir];
        disks.extend(engine.map(|engine| engine.work_dir().to_owned()));
        let mut free = Vec::new();
        for disk in &disks {
            if let Some(bytes) = free_space(disk).await {
                free.push((disk, bytes));
            }
        }
        let bytes: Vec<u64> = free.iter().map(|(_, bytes)| *bytes).collect();
        match watchdog::judge(&bytes, download_free, paused) {
            Move::Keep => Ok(false),
            Move::Resume => {
                self.store.set_disk_pause(false).await?;
                tracing::info!("the disks have room again; downloading goes on");
                Ok(true)
            }
            Move::Pause => {
                self.store.set_disk_pause(true).await?;
                let (path, least) = free
                    .iter()
                    .min_by_key(|(_, bytes)| *bytes)
                    .map(|(path, bytes)| (path.display().to_string(), *bytes))
                    .unwrap_or_default();
                let text = format!(
                    "downloading is paused: {path} has {} free, which is less than download_free ({})",
                    human_size(least),
                    human_size(download_free.unwrap_or(0))
                );
                self.warn("disk", &text).await;
                Ok(true)
            }
        }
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
        self.hold_on(&row, hold).await
    }

    /// Holds a held job on, with what it has and its strikes as they are.
    async fn hold_on(&self, row: &JobRow, hold: Hold) -> Result<(), StoreError> {
        let progress = Progress {
            bytes_done: row.bytes_done,
            strikes: row.strikes,
        };
        match self.store.hold(&row.nzo_id, hold, progress).await {
            Err(StoreError::JobMoved { .. } | StoreError::NoSuchJob(_)) => Ok(()),
            other => other,
        }
    }

    /// How long until something the dispatcher watches is due: the end of a timed pause, the next
    /// probe while a server is left to ask and no job is `downloading`, the next try of a busy job,
    /// the next look at the disks (always, so that a `download_free` that is added while a job runs
    /// is read within one), and when the rule says to look again at a job a higher priority waits
    /// for (`look_again`).
    pub(super) fn nap_for(
        &self,
        rows: &[JobRow],
        pause: &PauseState,
        now: Timestamp,
        look_again: Option<Duration>,
        downloading: bool,
    ) -> Option<Duration> {
        let mut least: Option<Duration> = None;
        let mut soon = |wait: Duration| least = Some(least.map_or(wait, |least| least.min(wait)));
        if let Some(wait) = look_again {
            soon(wait);
        }
        if let Some(until) = pause.until() {
            soon(seconds(until, now));
        }
        soon(self.timing.disk_recheck);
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
                Hold::Busy { next_try, .. } if self.engine().is_some() => {
                    soon(seconds(*next_try, now));
                }
                Hold::Busy { .. } => {}
                Hold::Disk { .. } => {}
                Hold::Servers { next_probe, .. } => {
                    if !std::mem::replace(&mut servers_seen, true)
                        && !downloading
                        && self.questions.idle()
                        && !self.status.usable().is_empty()
                    {
                        soon(seconds(*next_probe, now));
                    }
                }
            }
        }
        least.map(|wait| wait.max(super::LEAST_NAP))
    }
}
