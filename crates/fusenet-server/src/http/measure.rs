//! What `fullstatus` reports that only the running process knows: how long it has run, its pid,
//! how much disk is free where jobs are kept, and the warnings the store holds. The mapping in
//! `sab/` is pure, so this is where the clock, the file system and the database are read.

use std::path::Path;
use std::time::Duration;

use super::sab::{DiskSpace, StatusInput, Warning, WarningKind};
use crate::app::AppState;
use crate::domain::dispatch::pause_over;
use crate::domain::{PauseReason, PauseState, Timestamp};
use crate::settings::Dirs;
use crate::store::WarningRow;

/// How many warnings `fullstatus` lists, the newest.
const WARNINGS: u32 = 20;

/// The most names `fullstatus` lists as `folders`.
pub const FOLDERS: usize = 1_000;

/// The names of the engine's work directories that no job has, at most [`FOLDERS`], which
/// `fullstatus` lists. A dispatcher that cannot say lists none, since a status page must answer.
pub async fn folders(app: &AppState) -> Vec<String> {
    app.dispatcher()
        .orphans()
        .await
        .unwrap_or_default()
        .into_iter()
        .take(FOLDERS)
        .map(|orphan| orphan.to_string())
        .collect()
}

/// Reads the numbers of one `fullstatus`. The disks are read on a blocking thread, so a slow
/// mount cannot hold a runtime thread, and a disk or a store that cannot be read is reported as
/// empty, since a status page must answer when the system is unwell.
pub async fn status(app: &AppState, dirs: &Dirs) -> StatusInput {
    let (work, complete) = (dirs.work.clone(), dirs.complete.clone());
    let disks = tokio::task::spawn_blocking(move || (disk(&work), disk(&complete)));
    let warnings = app.store().recent_warnings(WARNINGS);
    let pause = app.store().pause_state();
    let (disks, warnings, pause) = tokio::join!(disks, warnings, pause);
    let (download_disk, complete_disk) = disks.unwrap_or_default();
    let (paused, pause_left) = user_pause(&pause.unwrap_or_default(), Timestamp::now());
    let policy = app.live().engine().policy();
    StatusInput {
        scheduled_rate: policy.rate,
        uptime: app.startup().started.elapsed(),
        pid: std::process::id(),
        paused: paused || policy.stops_queue(app.server_status()),
        pause_left,
        download_disk,
        complete_disk,
        warnings: warnings
            .unwrap_or_default()
            .into_iter()
            .map(warning)
            .collect(),
        folders: Vec::new(),
        server_errors: app
            .server_status()
            .failing()
            .into_iter()
            .map(|(name, problem, _)| (name, problem.text))
            .collect(),
    }
}

/// Whether the user's pause is on, and how long a timed one has left. A timed pause that has run
/// out is over, whether or not the dispatcher has taken it off yet, and a disk pause is not the
/// user's.
pub(super) fn user_pause(pause: &PauseState, now: Timestamp) -> (bool, Option<Duration>) {
    let paused = pause.has(PauseReason::User) && !pause_over(pause, now);
    let left = pause
        .until()
        .filter(|_| paused)
        .map(|until| Duration::from_secs(u64::try_from(until.secs() - now.secs()).unwrap_or(0)));
    (paused, left)
}

pub(super) fn warning(row: WarningRow) -> Warning {
    Warning {
        kind: WarningKind::Warning,
        text: row.text,
        time: row.at.secs(),
        origin: row.kind,
    }
}

/// The disk `path` is on, or the nearest folder above it that exists, since the folder of a job
/// is made when the first job needs it. Free space is what a user may use, as `df` says it.
fn disk(path: &Path) -> DiskSpace {
    path.ancestors()
        .find_map(|dir| fs4::statvfs(dir).ok())
        .map(|stats| DiskSpace {
            free: stats.available_space(),
            total: stats.total_space(),
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn nothing_here() -> PathBuf {
        std::env::temp_dir().join("fusenet-measure-no-such-dir/a/b")
    }

    #[test]
    fn a_folder_that_does_not_exist_yet_is_measured_by_the_folder_above_it() {
        let above = disk(&std::env::temp_dir());
        let below = disk(&nothing_here());
        assert!(above.total > 0, "{above:?}");
        assert_eq!(above.total, below.total);
    }

    #[test]
    fn only_the_users_pause_that_has_not_run_out_is_a_pause() {
        let now = Timestamp::from_secs(1_000);
        let at = |secs| Some(Timestamp::from_secs(secs));
        let state = |until| {
            let mut state = PauseState::running();
            state.pause_user(until);
            state
        };
        assert_eq!(user_pause(&PauseState::running(), now), (false, None));
        assert_eq!(user_pause(&state(None), now), (true, None));
        assert_eq!(
            user_pause(&state(at(1_090)), now),
            (true, Some(Duration::from_secs(90)))
        );
        assert_eq!(
            user_pause(&state(at(1_000)), now),
            (false, None),
            "a pause that ends now is over"
        );
        assert_eq!(user_pause(&state(at(900)), now), (false, None));
        let mut disk = PauseState::running();
        disk.set_disk(true);
        assert_eq!(user_pause(&disk, now), (false, None));
    }

    #[test]
    fn free_space_is_never_more_than_the_disk() {
        let space = disk(&std::env::temp_dir());
        assert!(space.free <= space.total, "{space:?}");
    }

    #[test]
    fn a_relative_path_with_nowhere_to_look_is_an_empty_disk() {
        assert_eq!(disk(Path::new("")), DiskSpace::default());
    }
}
