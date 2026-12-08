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
//!
//! The board is the one meter of the page, the SABnzbd API and the metrics (D19 of the second UX
//! sprint). The view's speed is the engine's, not a sum of the jobs': the bytes every job wrote
//! over the last [`WINDOW`] of wall time, divided by that time, so it does not fall to 0 while one
//! job hands the slot to the next. Each job's speed is the same figure over its own reports, so
//! with one job the row and the header say the same. A sample is a report of a job that fetches
//! (downloading, with a connection open). A speed is 0 once its newest sample is [`STALE`] old,
//! which is a pause, a hold or a server that went away, at once and not over the window. A stage
//! change starts a job's window again, and a pause in place the engine's too. SABnzbd's header
//! speed is the same kind of figure, over 5 s (`BPSMeter.bps`, `sabnzbd/bpsmeter.py`).

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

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
    /// The job's own speed over the board's window: 0 until it has fetched for [`WARM_UP`], and
    /// once it has not fetched for [`STALE`].
    pub bytes_per_sec: u64,
    /// The connections the engine has open for the job.
    pub connections: u16,
    /// How far verification, repair or extraction has come, from 0 to 1.
    pub stage_fraction: Option<f32>,
    /// Segments that could not be fetched.
    pub segments_missing: u32,
}

/// Everything the live snapshot says.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct View {
    /// What the engine fetched over the last 10 s, in bytes per second, whichever jobs
    /// fetched it. 0 once no job has fetched for [`STALE`], and for the first two seconds of a
    /// download after such a time.
    pub speed: u64,
    /// The jobs the engine runs: at most one downloads, and others may post-process or wait to
    /// (M13).
    pub jobs: Vec<JobLive>,
    /// The jobs the queue holds back and why, from the same read of the store that the
    /// dispatcher decided on.
    pub holds: Vec<(NzoId, HoldKind)>,
}

impl View {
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

/// How far back a speed looks.
const WINDOW: Duration = Duration::from_secs(10);
/// How much fetching a speed needs before it reads anything, so the time connections take to bring
/// their first articles does not make the whole of the measure.
const WARM_UP: Duration = Duration::from_secs(2);
/// How long a speed stands with no report of fetching. The engine reports every fifth of a second
/// while it runs a job, so a speed past this is a job that stopped fetching.
const STALE: Duration = Duration::from_secs(2);

/// `(when, count)` samples of a count that only grows, the oldest first, none older than the
/// window.
#[derive(Debug, Default)]
struct Window(VecDeque<(Instant, u64)>);

impl Window {
    /// Bytes a second over the window up to `now`, from the oldest sample it holds. Nothing until
    /// that sample is [`WARM_UP`] old, and nothing once the newest is [`STALE`] old.
    fn rate(&mut self, now: Instant) -> u64 {
        while self
            .0
            .front()
            .is_some_and(|(at, _)| now.saturating_duration_since(*at) > WINDOW)
        {
            self.0.pop_front();
        }
        let (Some(&(start, first)), Some(&(newest, last))) = (self.0.front(), self.0.back()) else {
            return 0;
        };
        let span = now.saturating_duration_since(start);
        if span < WARM_UP || now.saturating_duration_since(newest) > STALE {
            return 0;
        }
        (last.saturating_sub(first) as f64 / span.as_secs_f64()) as u64
    }
}

/// What the board knows of one job's speed: its bytes and stage when it last reported, and the
/// samples of its own fetching.
#[derive(Debug)]
struct Meter {
    bytes: u64,
    stage: LiveStage,
    window: Window,
}

/// The engine's speed and each job's.
#[derive(Debug, Default)]
struct Throughput {
    /// The bytes every job wrote since the board began, what earlier runs left aside.
    fetched: u64,
    /// `fetched` each time a job that fetches reports.
    engine: Window,
    jobs: HashMap<NzoId, Meter>,
}

impl Throughput {
    /// Job `id` has written `bytes` by `now`, in `stage`. The first report of a job is where it
    /// starts, so what an earlier run left is not counted as fetched. Only a report of a job that
    /// fetches is a sample.
    fn heard(&mut self, id: &NzoId, bytes: u64, stage: LiveStage, fetching: bool, now: Instant) {
        let meter = self.jobs.entry(id.clone()).or_insert_with(|| Meter {
            bytes,
            stage,
            window: Window::default(),
        });
        self.fetched += bytes.saturating_sub(meter.bytes);
        meter.bytes = bytes;
        if meter.stage != stage {
            meter.stage = stage;
            meter.window.0.clear();
            if stage == LiveStage::PausedInPlace {
                self.engine.0.clear();
            }
        }
        if fetching {
            meter.window.0.push_back((now, bytes));
            self.engine.0.push_back((now, self.fetched));
        }
    }

    /// The job is in `stage` now, which no fetching follows: its window starts again.
    fn staged(&mut self, id: &NzoId, stage: LiveStage) {
        if let Some(meter) = self.jobs.get_mut(id)
            && meter.stage != stage
        {
            meter.stage = stage;
            meter.window.0.clear();
        }
    }

    fn forget(&mut self, id: &NzoId) {
        self.jobs.remove(id);
    }

    /// The engine's speed at `now`.
    fn rate(&mut self, now: Instant) -> u64 {
        self.engine.rate(now)
    }

    /// Job `id`'s own speed at `now`.
    fn job_rate(&mut self, id: &NzoId, now: Instant) -> u64 {
        self.jobs
            .get_mut(id)
            .map_or(0, |meter| meter.window.rate(now))
    }
}

#[derive(Debug, Default)]
struct State {
    view: Arc<View>,
    dirty: bool,
    throughput: Throughput,
}

#[derive(Debug)]
struct Inner {
    state: Mutex<State>,
    sender: broadcast::Sender<Arc<View>>,
    #[cfg(test)]
    after_end: Mutex<Option<AfterEnd>>,
    #[cfg(test)]
    finished: Mutex<Option<Arc<Gate>>>,
}

/// Where a unit test holds each follower once the engine has finished its job, before the
/// follower reads whether the job is being removed.
#[cfg(test)]
#[derive(Debug)]
pub(crate) struct Gate {
    /// Told when a follower comes to the gate.
    pub(crate) reached: tokio::sync::Notify,
    /// A follower goes on with a permit.
    pub(crate) open: tokio::sync::Semaphore,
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
                #[cfg(test)]
                finished: Mutex::default(),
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
    /// The speed is measured again first, so it falls once nothing is fetched.
    pub async fn broadcast_every(self, period: Duration) {
        let mut ticks = tokio::time::interval(period);
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticks.tick().await;
            self.measure(None);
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

    /// Counts what job `id` reports, if anything, then takes the engine's speed and each job's now.
    fn measure(&self, heard: Option<(&NzoId, u64, LiveStage, bool)>) {
        let now = Instant::now();
        let (speed, rates) = {
            let mut state = locked(&self.inner.state);
            let state = &mut *state;
            if let Some((id, bytes, stage, fetching)) = heard {
                state.throughput.heard(id, bytes, stage, fetching, now);
            }
            let rates: Vec<(NzoId, u64)> = state
                .view
                .jobs
                .iter()
                .map(|job| {
                    let rate = state.throughput.job_rate(&job.nzo_id, now);
                    (job.nzo_id.clone(), rate)
                })
                .collect();
            (state.throughput.rate(now), rates)
        };
        self.change(|view| {
            view.speed = speed;
            for job in &mut view.jobs {
                job.bytes_per_sec = rates
                    .iter()
                    .find(|(id, _)| *id == job.nzo_id)
                    .map_or(0, |(_, rate)| *rate);
            }
        });
    }

    pub(crate) fn begin(&self, id: &NzoId, bytes_total: u64) {
        let job = JobLive {
            nzo_id: id.clone(),
            stage: LiveStage::Submitted,
            bytes_done: 0,
            bytes_total,
            bytes_per_sec: 0,
            connections: 0,
            stage_fraction: None,
            segments_missing: 0,
        };
        self.change(|view| {
            view.jobs.retain(|other| &other.nzo_id != id);
            view.jobs.push(job);
        });
    }

    pub(crate) fn progress(&self, id: &NzoId, progress: &Progress, verified: bool) {
        let mut heard = None;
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
            job.connections = progress.connections_active;
            job.stage_fraction = progress.stage_fraction;
            job.segments_missing = progress.segments_missing;
            let fetching = matches!(job.stage, LiveStage::Downloading | LiveStage::Fetching)
                && progress.connections_active > 0;
            heard = Some((job.stage, fetching));
        });
        if let Some((stage, fetching)) = heard {
            self.measure(Some((id, progress.bytes_done, stage, fetching)));
        }
    }

    pub(crate) fn stage(&self, id: &NzoId, stage: LiveStage) {
        locked(&self.inner.state).throughput.staged(id, stage);
        self.change(|view| {
            if let Some(job) = view.jobs.iter_mut().find(|job| &job.nzo_id == id) {
                job.stage = stage;
                job.bytes_per_sec = 0;
                job.stage_fraction = None;
            }
        });
    }

    pub(crate) fn end(&self, id: &NzoId) {
        locked(&self.inner.state).throughput.forget(id);
        self.change(|view| view.jobs.retain(|job| &job.nzo_id != id));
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

    /// Holds each follower at a [`Gate`] once the engine has finished its job, from now on.
    #[cfg(test)]
    pub(crate) fn hold_finished(&self) -> Arc<Gate> {
        let gate = Arc::new(Gate {
            reached: tokio::sync::Notify::new(),
            open: tokio::sync::Semaphore::new(0),
        });
        *self
            .inner
            .finished
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(Arc::clone(&gate));
        gate
    }

    /// Waits at the gate of [`hold_finished`](Self::hold_finished), if there is one.
    #[cfg(test)]
    pub(crate) async fn at_finished(&self) {
        let gate = self
            .inner
            .finished
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(gate) = gate {
            gate.reached.notify_one();
            if let Ok(permit) = gate.open.acquire().await {
                permit.forget();
            }
        }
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

    const MB: u64 = 1_000_000;

    fn within(reading: u64, rate: u64, percent: u64) -> bool {
        reading.abs_diff(rate) * 100 <= rate * percent
    }

    /// Job `job` writes `rate` bytes a second for `seconds`, reported every 200 ms from `from`.
    fn stream(
        meter: &mut Throughput,
        job: &NzoId,
        from: Instant,
        start_bytes: u64,
        rate: u64,
        seconds: u64,
    ) -> Instant {
        let mut now = from;
        for tick in 0..=seconds * 5 {
            now = from + Duration::from_millis(200 * tick);
            meter.heard(
                job,
                start_bytes + rate * tick / 5,
                LiveStage::Downloading,
                true,
                now,
            );
        }
        now
    }

    #[test]
    fn a_steady_stream_reads_its_rate_and_nothing_during_the_first_two_seconds() {
        let mut meter = Throughput::default();
        let start = Instant::now();
        meter.heard(&id(1), 0, LiveStage::Downloading, true, start);
        for tick in 1..=60u64 {
            let now = start + Duration::from_millis(200 * tick);
            meter.heard(&id(1), MB * tick / 5, LiveStage::Downloading, true, now);
            let reading = meter.rate(now);
            if tick < 10 {
                assert_eq!(reading, 0, "warming up at {} ms", 200 * tick);
            } else {
                assert!(within(reading, MB, 1), "{reading} B/s at {} ms", 200 * tick);
            }
        }
    }

    #[test]
    fn a_job_switch_keeps_the_engine_wide_figure() {
        let mut meter = Throughput::default();
        let start = Instant::now();
        let end = stream(&mut meter, &id(1), start, 0, MB, 5);
        meter.forget(&id(1));
        // The next job reports twice in its first half second, with nothing written yet: handed
        // to the engine, then downloading.
        let submitted = end + Duration::from_millis(300);
        meter.heard(&id(2), 0, LiveStage::Submitted, false, submitted);
        let waiting = end + Duration::from_millis(500);
        meter.heard(&id(2), 0, LiveStage::Downloading, true, waiting);
        let reading = meter.rate(waiting);
        assert!(
            within(reading, MB * 5000 / 5500, 1),
            "{reading} B/s: 5 MB over the 5.5 s since the first job began"
        );
    }

    #[test]
    fn what_an_earlier_run_left_is_not_fetched_now() {
        let mut meter = Throughput::default();
        let start = Instant::now();
        // The job comes back with 300 MB on disk and fetches 1 MB/s from there.
        let end = stream(&mut meter, &id(1), start, 300 * MB, MB, 4);
        let reading = meter.rate(end);
        assert!(within(reading, MB, 1), "{reading} B/s");
    }

    #[test]
    fn the_rate_is_nothing_once_its_newest_sample_is_two_seconds_old() {
        let mut meter = Throughput::default();
        let start = Instant::now();
        let end = stream(&mut meter, &id(1), start, 0, MB, 5);
        assert!(meter.rate(end + Duration::from_millis(1_900)) > 0);
        assert_eq!(
            meter.rate(end + Duration::from_millis(2_001)),
            0,
            "nothing reported for over 2 s: the job does not fetch"
        );
    }

    #[test]
    fn it_falls_to_nothing_once_nothing_was_fetched_for_a_window_and_warms_up_again() {
        let mut meter = Throughput::default();
        let start = Instant::now();
        let end = stream(&mut meter, &id(1), start, 0, MB, 5);
        assert!(meter.rate(end + Duration::from_secs(1)) > 0);
        let idle = end + WINDOW + Duration::from_millis(1);
        assert_eq!(meter.rate(idle), 0, "nothing fetched in the last 10 s");

        // A job with no connection open reports and is not fetching: it adds nothing.
        meter.heard(
            &id(1),
            5 * MB,
            LiveStage::Downloading,
            false,
            idle + Duration::from_secs(1),
        );
        assert_eq!(meter.rate(idle + Duration::from_secs(1)), 0);

        // Resumed: nothing until two seconds of the new download, then what came over them, not
        // a tiny figure stretched over the pause.
        let resumed = idle + Duration::from_secs(30);
        let end = stream(&mut meter, &id(1), resumed, 5 * MB, MB, 1);
        assert_eq!(meter.rate(end), 0, "one second in");
        let end = stream(&mut meter, &id(1), end, 6 * MB, MB, 1);
        let reading = meter.rate(end);
        assert!(within(reading, MB, 1), "{reading} B/s two seconds in");
    }

    #[test]
    fn with_one_job_its_speed_is_the_engine_s() {
        let mut meter = Throughput::default();
        let start = Instant::now();
        let end = stream(&mut meter, &id(1), start, 0, MB, 5);
        assert!(within(meter.rate(end), MB, 1));
        for later in [0, 700, 1_900, 2_001] {
            let now = end + Duration::from_millis(later);
            assert_eq!(
                meter.job_rate(&id(1), now),
                meter.rate(now),
                "{later} ms on"
            );
        }
    }

    #[test]
    fn a_pause_in_place_reads_nothing_at_once_and_warms_up_again_on_resume() {
        let mut meter = Throughput::default();
        let start = Instant::now();
        let end = stream(&mut meter, &id(1), start, 0, MB, 5);
        let paused = end + Duration::from_millis(100);
        meter.heard(&id(1), 5 * MB, LiveStage::PausedInPlace, false, paused);
        assert_eq!(meter.job_rate(&id(1), paused), 0);
        assert_eq!(meter.rate(paused), 0, "the engine's speed too");

        let resumed = paused + Duration::from_secs(3);
        let end = stream(&mut meter, &id(1), resumed, 5 * MB, MB, 1);
        assert_eq!(meter.rate(end), 0, "one second in");
        let end = stream(&mut meter, &id(1), end, 6 * MB, MB, 1);
        assert!(
            within(meter.rate(end), MB, 1),
            "not stretched over the pause"
        );
        assert_eq!(meter.job_rate(&id(1), end), meter.rate(end));
    }

    #[test]
    fn a_job_past_its_download_has_no_speed_of_its_own_and_the_engine_keeps_its_figure() {
        let mut meter = Throughput::default();
        let start = Instant::now();
        let end = stream(&mut meter, &id(1), start, 0, MB, 5);
        meter.heard(&id(1), 5 * MB, LiveStage::Verifying, false, end);
        assert_eq!(meter.job_rate(&id(1), end), 0);
        assert!(
            meter.rate(end) > 0,
            "the next job may start within the window"
        );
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
    fn a_job_that_ends_leaves_the_view() {
        let board = Board::new();
        board.begin(&id(1), 100);
        board.stage(&id(1), LiveStage::Moving);
        assert_eq!(board.view().job(&id(1)).unwrap().stage, LiveStage::Moving);
        board.end(&id(1));
        assert_eq!(*board.view(), View::default());
    }
}
