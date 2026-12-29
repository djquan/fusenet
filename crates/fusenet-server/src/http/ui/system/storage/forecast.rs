//! Plan for remaining downloads on the work disk. A separate destination also
//! needs the whole output. An NZB only gives us an estimate of that size.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use rustix::fs::{Dev, fstat, fstatvfs};

use super::super::{DiskSpace, Visit, fmt, used_percent};
use crate::collect::{INCOMING, inventory};
use crate::domain::{PauseReason, Priority, Timestamp};
use crate::http::measure;
use crate::store::StoreError;

const JOBS: u32 = 10_000;
const DESTINATIONS: usize = 128;

#[derive(Default)]
pub(super) struct Queue {
    pub count: usize,
    pub partial: bool,
    pub remaining: u64,
    pub paused: u64,
    pub unknown: usize,
    pub reserve: u64,
    pub estimate: Option<String>,
    outputs: BTreeMap<PathBuf, u64>,
}

pub(super) async fn queue(v: &Visit) -> Result<Queue, StoreError> {
    let store = v.app.store();
    let (rows, pause) = tokio::try_join!(store.queue(0, JOBS + 1), store.pause_state())?;
    let paused = pause.has(PauseReason::Disk) || measure::user_pause(&pause, Timestamp::now()).0;
    let stopped = v
        .app
        .live()
        .engine()
        .policy()
        .stops_queue(v.app.server_status());
    let live = v.app.dispatcher().board().view();
    let mut queue = Queue {
        partial: rows.len() > JOBS as usize,
        reserve: v
            .snap
            .settings
            .downloads
            .download_free
            .map_or(0, |n| n.bytes()),
        ..Queue::default()
    };
    for job in rows
        .iter()
        .take(JOBS as usize)
        .filter(|job| !job.in_history())
    {
        queue.count += 1;
        let Some(nzb) = job.nzb().filter(|_| job.bytes_total > 0) else {
            queue.unknown += 1;
            continue;
        };
        let done = live
            .job(&job.nzo_id)
            .map_or(job.bytes_done, |j| j.bytes_done.max(job.bytes_done));
        let left = job.bytes_total.saturating_sub(done);
        queue.remaining = queue.remaining.saturating_add(left);
        if stopped || job.paused || (paused && job.priority != Priority::Force) {
            queue.paused = queue.paused.saturating_add(left);
        }
        let path = &nzb.target.output_dir;
        if queue.outputs.len() >= DESTINATIONS && !queue.outputs.contains_key(path) {
            queue.partial = true;
            continue;
        }
        let bytes = queue.outputs.entry(path.clone()).or_default();
        *bytes = bytes.saturating_add(job.bytes_total);
    }
    let running = queue.remaining.saturating_sub(queue.paused);
    if live.speed > 0 && running > 0 {
        queue.estimate = Some(format!(
            "{} at {}",
            fmt::duration(running.div_ceil(live.speed)),
            fmt::rate(live.speed)
        ));
    }
    Ok(queue)
}

pub(super) struct Drive {
    pub used_percent: u8,
    pub total: String,
    pub free: String,
    pub paths: Vec<PathBuf>,
    pub need: u64,
    pub used: String,
    pub balance: String,
    pub short: bool,
}

struct Volume {
    space: DiskSpace,
    paths: Vec<PathBuf>,
    need: u64,
}

impl Volume {
    fn forecast(self, reserve: u64) -> Drive {
        let cost = u128::from(self.need) + u128::from(reserve);
        let free = u128::from(self.space.free);
        let balance = u64::try_from(cost.abs_diff(free)).unwrap_or(u64::MAX);
        Drive {
            used_percent: used_percent(self.space),
            total: fmt::bytes(self.space.total),
            free: fmt::bytes(self.space.free),
            paths: self.paths,
            need: self.need,
            used: fmt::bytes(self.space.total.saturating_sub(self.space.free)),
            balance: fmt::bytes(balance),
            short: cost > free,
        }
    }
}

fn capacity(path: &Path, complete: &Path, work: &Path) -> io::Result<(Dev, DiskSpace)> {
    let mut dir = path;
    // A first download may create a subfolder. Never fall back past a missing external mount.
    let external = !path.starts_with(complete) && path != work;
    let folder = loop {
        match inventory::directory(dir) {
            Ok(fd) => break fd,
            Err(error)
                if error.kind() == io::ErrorKind::NotFound
                    && (!external || dir.file_name().is_some_and(|n| n == INCOMING)) =>
            {
                dir = dir.parent().ok_or(error)?;
            }
            Err(error) => return Err(error),
        }
    };
    let stats = fstatvfs(&folder)?;
    Ok((
        fstat(folder)?.st_dev,
        DiskSpace {
            free: stats.f_bavail.saturating_mul(stats.f_frsize),
            total: stats.f_blocks.saturating_mul(stats.f_frsize),
        },
    ))
}

pub(super) struct Projection {
    pub queue: Queue,
    pub drives: Vec<Drive>,
    pub unavailable: Vec<PathBuf>,
}

pub(super) fn project(queue: Queue, work: &Path, complete: &Path) -> Projection {
    calculate(queue, work, complete, |path| {
        capacity(path, complete, work).ok()
    })
}

fn calculate(
    mut queue: Queue,
    work: &Path,
    complete: &Path,
    space: impl Fn(&Path) -> Option<(Dev, DiskSpace)>,
) -> Projection {
    let mut volumes = BTreeMap::new();
    let mut unavailable = Vec::new();
    let mut work_device = None;
    let mut paths = std::mem::take(&mut queue.outputs);
    paths.entry(complete.to_owned()).or_default();
    paths.remove(work);
    let first = std::iter::once((work.to_owned(), queue.remaining));
    for (path, bytes) in first.chain(paths) {
        let Some((device, space)) = space(&path) else {
            unavailable.push(path);
            continue;
        };
        let volume = volumes.entry(device).or_insert_with(|| Volume {
            space,
            paths: Vec::new(),
            need: 0,
        });
        if work_device != Some(device) {
            volume.need = volume.need.saturating_add(bytes);
        }
        if path == work {
            work_device = Some(device);
        }
        volume.paths.push(path);
    }
    queue.partial |= queue.unknown > 0 || !unavailable.is_empty();
    let drives = volumes
        .into_values()
        .map(|v| v.forecast(queue.reserve))
        .collect();
    Projection {
        queue,
        drives,
        unavailable,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_separate_output_needs_the_whole_job_and_an_alias_shares_the_reserve() {
        let queue = Queue {
            remaining: 600,
            reserve: 100,
            outputs: BTreeMap::from([
                (PathBuf::from("/same"), 400),
                (PathBuf::from("/other"), 700),
                (PathBuf::from("/other/series"), 50),
            ]),
            ..Queue::default()
        };
        let work = Path::new("/work");
        let projection = calculate(queue, work, Path::new("/same"), |path| {
            let device = if path.starts_with("/other") { 2 } else { 1 };
            Some((
                device,
                DiskSpace {
                    free: 800,
                    total: 1_000,
                },
            ))
        });
        assert_eq!(projection.drives.len(), 2);
        let local = &projection.drives[0];
        assert_eq!(local.need, 600);
        assert!(!local.short);
        assert_eq!(local.balance, "100 B");
        let remote = &projection.drives[1];
        assert_eq!(remote.need, 750);
        assert!(remote.short);
        assert_eq!(remote.balance, "50 B");
    }
}
