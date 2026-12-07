//! The live snapshot: what the engine is doing right now, in memory, for the pages and the
//! SABnzbd mapping to read and for the UI's stream to send. None of it is stored, so none of it
//! outlives a restart (V16 of the plan).
//!
//! ```text
//!   follower ──progress, stage──▶ Board ──view()──▶ queue mapping, SSE's first message
//!   dispatcher ──holds──────────▶   │
//!                                   └─ broadcaster, at most once a period ──▶ subscribers
//! ```
//!
//! A subscriber that lags gets the newest view and nothing else: a view is the whole state, so
//! there is nothing to replay.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use fusenet::{JobState, Progress};
use tokio::sync::broadcast;

use crate::domain::{HoldKind, LiveStage, NzoId};

/// The state of one job the engine runs.
#[derive(Clone, Debug, PartialEq)]
pub struct JobLive {
    /// The job.
    pub nzo_id: NzoId,
    /// What it is doing.
    pub stage: LiveStage,
    /// The bytes written to disk in this run, resumed ones included.
    pub bytes_done: u64,
    /// The size the engine expects.
    pub bytes_total: u64,
    /// The speed, smoothed by the engine.
    pub bytes_per_sec: u64,
    /// How far verification, repair or extraction has come, from 0 to 1.
    pub stage_fraction: Option<f32>,
    /// Segments that could not be fetched.
    pub segments_missing: u32,
}

/// Everything the live snapshot says.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct View {
    /// The speed of the jobs the engine runs, in bytes per second. 0 when none downloads.
    pub speed: u64,
    /// The jobs the engine runs: at most one downloads, and others may post-process or wait to
    /// (M13).
    pub jobs: Vec<JobLive>,
    /// The jobs the queue holds back and why, from the same read of the store that the
    /// dispatcher decided on.
    pub holds: Vec<(NzoId, HoldKind)>,
}

impl View {
    fn add_up_speed(&mut self) {
        self.speed = self.jobs.iter().map(|job| job.bytes_per_sec).sum();
    }

    /// What the snapshot says about `id`, if the engine runs it.
    pub fn job(&self, id: &NzoId) -> Option<&JobLive> {
        self.jobs.iter().find(|job| &job.nzo_id == id)
    }
}

/// The stage the engine's state is, given whether the job is in its first download and whether it
/// has been through verification: a download after a verify fetches recovery volumes, and one
/// past the first download with no verify yet has every byte and waits to post-process. A job
/// that has ended has no stage of its own, and keeps the last.
pub fn stage_of(state: JobState, first_pass: bool, verified: bool) -> Option<LiveStage> {
    Some(match state {
        JobState::Queued => LiveStage::Submitted,
        JobState::Downloading if verified => LiveStage::Fetching,
        JobState::Downloading if !first_pass => LiveStage::Waiting,
        JobState::Downloading => LiveStage::Downloading,
        JobState::Paused => LiveStage::PausedInPlace,
        JobState::Verifying => LiveStage::Verifying,
        JobState::Repairing => LiveStage::Repairing,
        JobState::Extracting => LiveStage::Extracting,
        JobState::Completed | JobState::Failed | JobState::Cancelled => return None,
    })
}

#[derive(Debug, Default)]
struct State {
    view: Arc<View>,
    dirty: bool,
}

#[derive(Debug)]
struct Inner {
    state: Mutex<State>,
    sender: broadcast::Sender<Arc<View>>,
    #[cfg(test)]
    after_end: Mutex<Option<AfterEnd>>,
}

/// What a unit test runs after the board lets a job go, before the caller of [`Board::end`]
/// goes on.
#[cfg(test)]
struct AfterEnd(Box<dyn FnMut(&NzoId) + Send>);

#[cfg(test)]
impl std::fmt::Debug for AfterEnd {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AfterEnd")
    }
}

/// The snapshot and its broadcaster. Cloning shares them.
#[derive(Clone, Debug)]
pub struct Board {
    inner: Arc<Inner>,
}

impl Default for Board {
    fn default() -> Self {
        Self::new()
    }
}

fn locked(mutex: &Mutex<State>) -> MutexGuard<'_, State> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Board {
    /// An empty snapshot.
    pub fn new() -> Self {
        let (sender, _) = broadcast::channel(4);
        Self {
            inner: Arc::new(Inner {
                state: Mutex::new(State::default()),
                sender,
                #[cfg(test)]
                after_end: Mutex::default(),
            }),
        }
    }

    /// The snapshot as it is now. Cheap: it clones a pointer.
    pub fn view(&self) -> Arc<View> {
        Arc::clone(&locked(&self.inner.state).view)
    }

    /// Views as the broadcaster sends them, at most one a period and only after a change. Read
    /// [`view`](Self::view) for the first message of a stream, and again after a lag.
    pub fn subscribe(&self) -> broadcast::Receiver<Arc<View>> {
        self.inner.sender.subscribe()
    }

    /// Sends the view if anything changed since the last send. Says whether it did.
    pub fn publish(&self) -> bool {
        let view = {
            let mut state = locked(&self.inner.state);
            if !std::mem::take(&mut state.dirty) {
                return false;
            }
            Arc::clone(&state.view)
        };
        let _ = self.inner.sender.send(view);
        true
    }

    /// Publishes every `period` until the task is dropped, so a burst of changes is one message.
    pub async fn broadcast_every(self, period: Duration) {
        let mut ticks = tokio::time::interval(period);
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticks.tick().await;
            self.publish();
        }
    }

    fn change(&self, change: impl FnOnce(&mut View)) {
        let mut state = locked(&self.inner.state);
        let mut next = (*state.view).clone();
        change(&mut next);
        if next != *state.view {
            state.view = Arc::new(next);
            state.dirty = true;
        }
    }

    pub(crate) fn begin(&self, id: &NzoId, bytes_total: u64) {
        let job = JobLive {
            nzo_id: id.clone(),
            stage: LiveStage::Submitted,
            bytes_done: 0,
            bytes_total,
            bytes_per_sec: 0,
            stage_fraction: None,
            segments_missing: 0,
        };
        self.change(|view| {
            view.jobs.retain(|other| &other.nzo_id != id);
            view.jobs.push(job);
            view.add_up_speed();
        });
    }

    pub(crate) fn progress(&self, id: &NzoId, progress: &Progress, verified: bool) {
        self.change(|view| {
            let Some(job) = view.jobs.iter_mut().find(|job| &job.nzo_id == id) else {
                return;
            };
            if job.stage != LiveStage::Moving && job.stage != LiveStage::Running {
                job.stage =
                    stage_of(progress.state, progress.first_pass, verified).unwrap_or(job.stage);
            }
            job.bytes_done = progress.bytes_done;
            job.bytes_total = progress.bytes_total;
            job.bytes_per_sec = progress.bytes_per_sec;
            job.stage_fraction = progress.stage_fraction;
            job.segments_missing = progress.segments_missing;
            view.add_up_speed();
        });
    }

    pub(crate) fn stage(&self, id: &NzoId, stage: LiveStage) {
        self.change(|view| {
            if let Some(job) = view.jobs.iter_mut().find(|job| &job.nzo_id == id) {
                job.stage = stage;
                job.bytes_per_sec = 0;
                job.stage_fraction = None;
            }
            view.add_up_speed();
        });
    }

    pub(crate) fn end(&self, id: &NzoId) {
        self.change(|view| {
            view.jobs.retain(|job| &job.nzo_id != id);
            view.add_up_speed();
        });
        #[cfg(test)]
        if let Some(hook) = self
            .inner
            .after_end
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_mut()
        {
            (hook.0)(id);
        }
    }

    /// Runs `hook` after every [`end`](Self::end), on the caller's thread.
    #[cfg(test)]
    pub(crate) fn after_end(&self, hook: impl FnMut(&NzoId) + Send + 'static) {
        *self
            .inner
            .after_end
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(AfterEnd(Box::new(hook)));
    }

    pub(crate) fn holds(&self, holds: Vec<(NzoId, HoldKind)>) {
        self.change(|view| view.holds = holds);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u32) -> NzoId {
        NzoId::parse(&format!("SABnzbd_nzo_{n:08}")).unwrap()
    }

    #[test]
    fn every_running_engine_state_has_a_stage_and_a_download_after_a_verify_fetches_recovery_volumes()
     {
        let stage = |state, verified| stage_of(state, true, verified);
        assert_eq!(stage(JobState::Queued, false), Some(LiveStage::Submitted));
        assert_eq!(
            stage(JobState::Downloading, false),
            Some(LiveStage::Downloading)
        );
        assert_eq!(
            stage(JobState::Downloading, true),
            Some(LiveStage::Fetching)
        );
        assert_eq!(
            stage(JobState::Paused, false),
            Some(LiveStage::PausedInPlace)
        );
        assert_eq!(
            stage(JobState::Verifying, false),
            Some(LiveStage::Verifying)
        );
        assert_eq!(stage(JobState::Repairing, true), Some(LiveStage::Repairing));
        assert_eq!(
            stage(JobState::Extracting, true),
            Some(LiveStage::Extracting)
        );
        for ended in [JobState::Completed, JobState::Failed, JobState::Cancelled] {
            assert_eq!(stage(ended, true), None, "{ended}");
        }
    }

    #[test]
    fn a_job_past_its_first_download_with_no_verify_yet_waits_for_its_post() {
        assert_eq!(
            stage_of(JobState::Downloading, false, false),
            Some(LiveStage::Waiting)
        );
        assert_eq!(
            stage_of(JobState::Downloading, false, true),
            Some(LiveStage::Fetching),
            "a recovery fetch"
        );
        assert_eq!(
            stage_of(JobState::Queued, true, false),
            Some(LiveStage::Submitted),
            "a job that yielded its slot to a recovery fetch waits in the queue"
        );
    }

    #[test]
    fn the_speed_is_what_every_job_fetches() {
        let board = Board::new();
        board.begin(&id(1), 100);
        board.begin(&id(2), 100);
        board.change(|view| {
            view.jobs[0].bytes_per_sec = 300;
            view.jobs[1].bytes_per_sec = 700;
            view.add_up_speed();
        });
        assert_eq!(board.view().speed, 1000);
        board.stage(&id(1), LiveStage::Moving);
        assert_eq!(board.view().speed, 700);
        board.end(&id(2));
        assert_eq!(board.view().speed, 0);
    }

    #[test]
    fn a_change_marks_the_view_and_one_publish_sends_it_and_a_second_sends_nothing() {
        let board = Board::new();
        let mut stream = board.subscribe();
        assert!(!board.publish(), "nothing changed yet");
        board.begin(&id(1), 100);
        board.holds(vec![(id(2), HoldKind::Disk)]);
        assert!(board.publish());
        assert!(!board.publish());
        let sent = stream.try_recv().unwrap();
        assert_eq!(sent.jobs.len(), 1);
        assert_eq!(sent.holds, [(id(2), HoldKind::Disk)]);
        assert!(
            stream.try_recv().is_err(),
            "a burst of changes is one message"
        );
        assert_eq!(*board.view(), *sent);
    }

    #[test]
    fn a_change_that_changes_nothing_is_not_sent() {
        let board = Board::new();
        board.begin(&id(1), 100);
        assert!(board.publish());
        board.holds(Vec::new());
        board.stage(&id(9), LiveStage::Moving);
        assert!(!board.publish());
    }

    #[test]
    fn a_job_that_ends_leaves_the_view_and_the_speed_goes_with_it() {
        let board = Board::new();
        board.begin(&id(1), 100);
        board.stage(&id(1), LiveStage::Moving);
        assert_eq!(board.view().job(&id(1)).unwrap().stage, LiveStage::Moving);
        board.end(&id(1));
        assert_eq!(*board.view(), View::default());
    }
}
