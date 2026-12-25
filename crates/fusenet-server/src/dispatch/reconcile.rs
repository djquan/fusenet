//! The start of a run (HP2, "Sequence: restart recovery"): the power-loss rule, the jobs whose NZB
//! file went missing, and the work directories no job has. The active rows are not here: the
//! dispatcher's own pass gives each a job again, which is what a restart is.
//!
//! ```text
//!   begin_run:   meta boot_id, clean_exit ─▶ one commit: PowerLoss marker (if rebooted after an
//!                                            unclean stop), clean_exit = 0, boot_id = now
//!   Dispatcher::start (engine present) or the first pass after it arrives:
//!                PowerLoss marker ─▶ discard every unfinished job's work dir, progress to 0,
//!                                    mark failed jobs' journals untrusted ─▶ marker gone
//! ```
//!
//! The marker is written with the new `boot_id`, and removed after the rule ran, so a crash
//! anywhere in between runs the rule again: every step is a discard of what may be
//! gone, a progress reset to what it may already be, and a mark that may already be set.

use fusenet::{Engine, JobId};

use crate::domain::dispatch::Failing;
use crate::domain::{
    FailKind, Failure, JobRow, Phase, PhaseKind, PostStep, Progress, QueueState, Report, Timestamp,
};
use crate::store::{MetaKey, Store, StoreError};

/// What `begin_run` found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RunStart {
    /// The last run did not write its clean-exit flag.
    pub unclean: bool,
    /// The machine rebooted after an unclean stop, so the power-loss rule is owed.
    pub power_loss: bool,
}

/// The kernel's boot id, which changes at every boot. With the `crash-points` feature
/// `FUSENET_BOOT_ID` replaces it, so a test can fake a reboot.
pub fn current_boot_id() -> Option<String> {
    #[cfg(feature = "crash-points")]
    if let Ok(fake) = std::env::var("FUSENET_BOOT_ID") {
        return Some(fake);
    }
    std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
        .ok()
        .map(|id| id.trim().to_owned())
}

/// Records that this run started: reads how the last one ended, says so if a reboot followed an
/// unclean stop, and stores `clean_exit = 0` and the boot id of this run, with the `PowerLoss`
/// marker after a reboot that followed an unclean stop, all in one commit. No crash can leave
/// the new boot id without the marker, nor `clean_exit = 0` with the old boot id.
pub async fn begin_run(store: &Store, boot_id: Option<&str>) -> Result<RunStart, StoreError> {
    let unclean = store.meta(MetaKey::CleanExit).await?.as_deref() == Some(b"0");
    let rebooted = match (store.meta(MetaKey::BootId).await?, boot_id) {
        (Some(before), Some(now)) => before != now.as_bytes(),
        _ => false,
    };
    let power_loss = unclean && rebooted;
    store
        .record_start(power_loss, boot_id.map(str::to_owned))
        .await?;
    Ok(RunStart {
        unclean,
        power_loss,
    })
}

fn in_server_step(row: &JobRow) -> bool {
    matches!(
        row.phase,
        Phase::Queued {
            state: QueueState::Active {
                post: Some(PostStep::Moving(_) | PostStep::Running { .. })
            },
            ..
        }
    )
}

/// HP2's power-loss rule. The engine's journal may vouch for segments whose bytes never reached the
/// disk, so a resumed job could trust zeros: every unfinished job loses its work directory and its
/// progress, and a failed job that a retry could resume is marked so its retry discards first. A
/// job in its server step is left alone, as a completed one is: the engine finished it.
pub(super) async fn power_loss(store: &Store, engine: &Engine) -> Result<(), StoreError> {
    let rows = store
        .jobs_in(&[PhaseKind::Waiting, PhaseKind::Held, PhaseKind::Active])
        .await?;
    for row in rows.iter().filter(|row| !in_server_step(row)) {
        let Some(nzb) = row.nzb() else { continue };
        if let Err(error) = engine.discard(nzb.content).await {
            tracing::error!(%error, job = %row.nzo_id, "the work directory of a job could not be discarded after a power loss");
            // Keep the reboot marker and never submit a job against its suspect journal.
            return Err(std::io::Error::other(error).into());
        }
        crash_point!("mid_power_loss");
        if row.bytes_done != 0 || row.strikes != 0 {
            let none = Progress {
                bytes_done: 0,
                strikes: 0,
            };
            match store.record_progress(&row.nzo_id, none).await {
                Ok(()) | Err(StoreError::JobMoved { .. } | StoreError::NoSuchJob(_)) => {}
                Err(error) => return Err(error),
            }
        }
    }
    let marked = store.distrust_journals().await?;
    store.delete_meta(MetaKey::PowerLoss).await?;
    tracing::warn!(
        jobs = rows.len(),
        failed_marked = marked,
        "the machine lost power: the downloads of the unfinished jobs start again"
    );
    Ok(())
}

/// The failure of a job whose NZB file is not in `nzb/`.
pub(super) fn nzb_lost() -> Failing {
    Failing {
        kind: FailKind::NzbLost,
        message: "NZB file lost".into(),
    }
}

/// Fails the queued jobs whose NZB file is gone, which nothing can run.
pub(super) async fn lose_nzbs(store: &Store) -> Result<(), StoreError> {
    let rows = store
        .jobs_in(&[PhaseKind::Waiting, PhaseKind::Held, PhaseKind::Active])
        .await?;
    for row in rows.iter().filter(|row| !in_server_step(row)) {
        let Some(nzb) = row.nzb() else { continue };
        if tokio::fs::try_exists(store.nzb_path(&nzb.content))
            .await
            .unwrap_or(true)
        {
            continue;
        }
        let failing = nzb_lost();
        tracing::error!(job = %row.nzo_id, "the NZB file of a queued job is gone");
        let failure = Failure {
            kind: failing.kind,
            storage: None,
            finished: Timestamp::now(),
            report: Some(Report::failed(
                &row.source,
                &failing.message,
                row.bytes_done,
            )),
            message: failing.message,
        };
        match store.fail(&row.nzo_id, failure).await {
            Ok(()) | Err(StoreError::JobMoved { .. } | StoreError::NoSuchJob(_)) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// The engine's work directories that no job has.
pub(super) async fn orphans(store: &Store, engine: &Engine) -> Result<Vec<JobId>, StoreError> {
    let leftovers = engine.leftovers().await;
    let held = store.held_contents(leftovers.clone()).await?;
    Ok(leftovers
        .into_iter()
        .filter(|content| !held.contains(content))
        .collect())
}
