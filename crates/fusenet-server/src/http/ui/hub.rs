//! The live queue for every browser: one task looks at the queue once a second, and a client
//! that is connected gets what changed (HP18).
//!
//! ```text
//!   store ───rows, when something was committed───┐
//!   dispatcher's Board ──what the engine does─────┤
//!   ServerStatus ──every server failing?──────────┼─► build ─► QueueState ─┐
//!   disk, settings ───────────────────────────────┘                        │ differs?
//!                                                                          ▼
//!   page view, new stream, the tick ──► Hub::refresh ──► Frame { state, delta, numbers }
//!                                                                          │ watch
//!                                          every stream ◄──────────────────┘ the latest only
//! ```
//!
//! One frame is built for all the streams: its state is what a client that has just connected is
//! sent, its delta is what a client that has the frame before it is sent, and its numbers are
//! encoded once. A stream that falls behind sees only the newest frame, finds that it is not the
//! one after the frame it has, and is sent the whole state, of which the page takes what differs:
//! nothing is queued per client.
//!
//! The history counter rides along: it is read when the rows are, and a change of it is a frame, so
//! that a stream of the History page is told (`QueueState::history`, `events::Feed`). So do the
//! links added from the page that failed since the last read: a frame names each, and the stream
//! shows it as an error notice (queue-13 of the second UX sprint).
//!
//! Nothing runs while nobody watches. The tick does nothing with no stream connected, and the
//! rows are read again only when a commit has changed a row of `job` since the last read (what the
//! servers sent, a warning or a session do not count), so a queue that sits still costs a
//! `statvfs`, the pause and a comparison a second.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

use axum::body::Bytes;
use fusenet_config::Settings;
use serde::Serialize;
use tokio::sync::{Mutex, watch};

use super::fmt;
use super::queue::model::{self, Delta, DiskRoom, Inputs, QueueState, ServersDown};
use super::watched::{self, Watched};
use crate::domain::{JobRow, NzoId, Outcome, PauseReason, PauseState, Phase, PhaseKind, Timestamp};
use crate::live::Board;
use crate::movies::Movies;
use crate::series::Series;
use crate::server_status::ServerStatus;
use crate::settings::{Live, Snapshot};
use crate::store::Store;

/// How often the queue is looked at while someone watches.
const TICK: Duration = Duration::from_secs(1);

/// What a queue is: every job that is not finished.
const STAGES: [PhaseKind; 4] = [
    PhaseKind::Grabbing,
    PhaseKind::Waiting,
    PhaseKind::Held,
    PhaseKind::Active,
];

/// One look at the queue that differed from the one before it.
#[derive(Debug)]
pub struct Frame {
    /// Counts the frames. The first, which holds the empty queue, is 0.
    pub seq: u64,
    /// The frame this one's delta is from.
    pub prev: u64,
    pub state: Arc<QueueState>,
    /// What turns the frame before this one into it.
    pub delta: Delta,
    /// The message of the numbers that changed, encoded once for every stream. `None` when none
    /// did.
    pub numbers_event: Option<Bytes>,
    /// Only streams that join or fall behind need the whole list.
    all_numbers_event: OnceLock<Bytes>,
    /// The links that failed since the frame before, each as the sentence of an error notice.
    pub failed_links: Vec<String>,
}

struct Builder {
    rows: Vec<JobRow>,
    /// The show or the movie that grabbed each of `rows`, for those that a watched one did.
    watched: HashMap<NzoId, Watched>,
    /// How many times history had changed when `rows` was read.
    history: u64,
    pause: PauseState,
    /// How many changes of job rows the store had counted when `rows` was read, or `None` before
    /// the first read.
    read_at: Option<u64>,
}

struct Shared {
    frames: watch::Sender<Arc<Frame>>,
    stop: watch::Sender<bool>,
    builder: Mutex<Builder>,
    store: Store,
    board: Board,
    status: ServerStatus,
    live: Arc<Live>,
    series: Series,
    movies: Movies,
    /// The links added from the page that are still in the queue, by job, with their host.
    links: std::sync::Mutex<Vec<(NzoId, String)>>,
}

/// The shared live view of the queue. Cloning shares it.
#[derive(Clone)]
pub struct Hub {
    shared: Arc<Shared>,
}

/// The array order is shared with `apply` in app.js. Serialize each borrowed row
/// straight into the wire message, without a second tree of JSON values.
#[derive(Serialize)]
struct Numbers<'a, Rows> {
    speed: String,
    left: String,
    size_left: String,
    free: &'a str,
    limit: String,
    rows: Rows,
}

fn numbers(state: &QueueState, rows: impl IntoIterator<Item = usize>) -> String {
    let header = &state.header;
    let rows: Vec<_> = rows
        .into_iter()
        .filter_map(|at| state.rows.get(at))
        .map(|row| {
            (
                row.id.as_str(),
                row.bar(),
                row.percent(),
                row.done_text(),
                row.speed_text(),
                row.eta_text(),
                row.missing_text(),
            )
        })
        .collect();
    let message = Numbers {
        speed: header.speed_text(),
        left: header.left_text(),
        size_left: header.size_left_text(),
        free: &header.free,
        limit: header.limit_note(),
        rows,
    };
    // Only strings, integers and nulls are serialized.
    serde_json::to_string(&message).unwrap_or_default()
}

impl Frame {
    /// The first frame can reuse rows that are already on the page. Refresh their
    /// numbers too, sharing the event across browsers on this same frame.
    pub fn all_numbers_event(&self) -> Bytes {
        self.all_numbers_event
            .get_or_init(|| {
                super::events::numbers_event(&numbers(&self.state, 0..self.state.rows.len()))
            })
            .clone()
    }
}

/// The free space on the disk of `path`, or of the nearest folder above it that exists.
async fn free_space(path: PathBuf) -> u64 {
    tokio::task::spawn_blocking(move || {
        path.ancestors()
            .find_map(|dir| fs4::statvfs(dir).ok())
            .map_or(0, |stats| stats.available_space())
    })
    .await
    .unwrap_or(0)
}

fn limit_of(settings: &Settings) -> Option<u64> {
    settings.rate_limit.map(|rate| rate.bytes_per_second())
}

/// The disk the watchdog judges with the least room, of the complete and the work folders, and
/// Keep disk free, as the alert of a disk hold says them.
pub(crate) async fn disk_room(snapshot: &Snapshot) -> DiskRoom {
    let mut least: Option<(PathBuf, u64)> = None;
    for dir in [snapshot.dirs.complete.clone(), snapshot.dirs.work.clone()] {
        let free = free_space(dir.clone()).await;
        if least.as_ref().is_none_or(|(_, room)| free < *room) {
            least = Some((dir, free));
        }
    }
    let (folder, free) = least.unwrap_or_default();
    let limit = snapshot
        .settings
        .downloads
        .download_free
        .map_or(0, |limit| limit.bytes());
    DiskRoom {
        free: fmt::bytes(free),
        folder: folder.display().to_string(),
        limit: fmt::bytes(limit),
    }
}

/// The first enabled server, when every enabled server fails.
fn servers_down(status: &ServerStatus, settings: &Settings) -> Option<ServersDown> {
    let failing = status.failing();
    let mut first = None;
    for (index, server) in settings.servers.iter().enumerate() {
        if !server.enabled {
            continue;
        }
        let (_, problem, _) = failing.iter().find(|(name, ..)| *name == server.name)?;
        first.get_or_insert_with(|| ServersDown {
            index,
            name: server.name.clone(),
            problem: problem.text.clone(),
            login: problem.login,
        });
    }
    first
}

/// `host:port` of a link, without the user and password it may carry.
pub fn host_of(link: &str) -> &str {
    let location = link
        .split_once("://")
        .map_or(link, |(_, rest)| rest)
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default();
    location.rsplit_once('@').map_or(location, |(_, host)| host)
}

/// What became of the links added from the page that the queue no longer lists: the sentence of
/// an error notice for each that failed. Each is looked at once.
async fn failed_links(
    store: &Store,
    links: &mut Vec<(NzoId, String)>,
    now: &[JobRow],
) -> Vec<String> {
    let mut failed = Vec::new();
    let mut left = Vec::new();
    for (id, host) in links.drain(..) {
        if now.iter().any(|row| row.nzo_id == id) {
            left.push((id, host));
            continue;
        }
        if let Ok(Some(ended)) = store.job(&id).await
            && let Phase::Finished(Outcome::Failed { message, .. }) = &ended.phase
        {
            failed.push(format!(
                "Could not fetch the NZB from {host}: {}.",
                message.trim_end_matches('.')
            ));
        }
    }
    *links = left;
    failed
}

impl Hub {
    /// The hub of a server whose queue lives in `store`, whose engine reports to `board`, and
    /// whose settings are `live`'s, with the shows of `series` and the movies of `movies`. Starts its
    /// tick.
    pub fn spawn(
        store: Store,
        board: Board,
        status: ServerStatus,
        live: Arc<Live>,
        series: Series,
        movies: Movies,
    ) -> Self {
        let first = Frame {
            seq: 0,
            prev: 0,
            state: Arc::new(QueueState::empty()),
            delta: model::diff(&QueueState::empty(), &QueueState::empty()),
            numbers_event: None,
            all_numbers_event: OnceLock::new(),
            failed_links: Vec::new(),
        };
        let (frames, _) = watch::channel(Arc::new(first));
        let (stop, _) = watch::channel(false);
        let shared = Arc::new(Shared {
            frames,
            stop,
            builder: Mutex::new(Builder {
                rows: Vec::new(),
                watched: HashMap::new(),
                history: 0,
                pause: PauseState::running(),
                read_at: None,
            }),
            store,
            board,
            status,
            live,
            series,
            movies,
            links: std::sync::Mutex::default(),
        });
        tokio::spawn(tick(Arc::downgrade(&shared)));
        Self { shared }
    }

    /// Follows the link of job `id`, added from the page, until it leaves the queue: a frame names
    /// it if it failed, and the stream shows that as an error notice.
    pub fn follow_link(&self, id: NzoId, link: &str) {
        self.shared
            .links
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((id, host_of(link).to_owned()));
    }

    /// A receiver of the frames, which holds the newest at once.
    pub fn subscribe(&self) -> watch::Receiver<Arc<Frame>> {
        self.shared.frames.subscribe()
    }

    /// Holds `true` once the server is stopping: a stream ends then.
    pub fn stopped(&self) -> watch::Receiver<bool> {
        self.shared.stop.subscribe()
    }

    /// Tells every stream to end.
    pub fn close(&self) {
        self.shared.stop.send_replace(true);
    }

    /// The newest frame without looking at the world again.
    pub fn latest(&self) -> Arc<Frame> {
        Arc::clone(&self.shared.frames.borrow())
    }

    /// Has the next look read the rows again: a show or a movie is not watched any more, so its jobs
    /// lead nowhere, and no row of `job` changed.
    pub async fn show_left(&self) {
        self.shared.builder.lock().await.read_at = None;
    }

    /// Looks at the queue now. When it differs from the newest frame, a frame is made and sent to
    /// every stream. Says the newest frame either way. A page view and a new stream call this
    /// first, so what they show is the queue as it is and not as it was when the tick last ran.
    pub async fn refresh(&self) -> Arc<Frame> {
        let shared = &self.shared;
        let mut builder = shared.builder.lock().await;
        // Read the count before the rows: a commit that lands in between is read again next time.
        let changes = shared.store.job_changes();
        let mut failed = Vec::new();
        if builder.read_at != Some(changes) {
            match shared.store.jobs_in(&STAGES).await {
                Ok(rows) => {
                    builder.watched = watched::of_jobs(&shared.series, &shared.movies, &rows).await;
                    builder.rows = rows;
                    builder.read_at = Some(changes);
                    let mut links = std::mem::take(
                        &mut *shared
                            .links
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner),
                    );
                    failed = failed_links(&shared.store, &mut links, &builder.rows).await;
                    shared
                        .links
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .extend(links);
                }
                Err(error) => {
                    tracing::warn!(%error, "the queue could not be read: the page keeps what it had");
                }
            }
            // Every move that changes history changes a row of `job` in the same commit, so this
            // read is needed only when the rows were read again.
            match shared.store.history_counter().await {
                Ok(counter) => builder.history = counter,
                Err(error) => {
                    tracing::warn!(%error, "history's counter could not be read: the page keeps what it had");
                }
            }
        }
        match shared.store.pause_state().await {
            Ok(pause) => builder.pause = pause,
            Err(error) => {
                tracing::warn!(%error, "the pause could not be read: the page shows it as it was");
            }
        }
        let snapshot = shared.live.snapshot();
        let free = free_space(snapshot.dirs.work.clone()).await;
        let disk = if builder.pause.has(PauseReason::Disk) {
            Some(disk_room(&snapshot).await)
        } else {
            None
        };
        let down = servers_down(&shared.status, &snapshot.settings);
        let view = shared.board.view();
        let mut state = model::build(&Inputs {
            rows: &builder.rows,
            watched: &builder.watched,
            pause: &builder.pause,
            now: Timestamp::now(),
            view: &view,
            engine: shared.live.engine().get().is_some(),
            free,
            limit: limit_of(&snapshot.settings),
            grabs: &shared.live.grab_notes(),
            line: snapshot
                .settings
                .downloads
                .bandwidth_max
                .map(|rate| rate.bytes_per_second()),
            history: builder.history,
            servers_down: down.as_ref(),
            disk: disk.as_ref(),
        });
        let policy = shared.live.engine().policy();
        state.controls.automation = policy.summary();
        state.header.limit = policy
            .limit(snapshot.settings.rate_limit)
            .map(|rate| rate.bytes_per_second());
        let latest = self.latest();
        if *latest.state == state && failed.is_empty() {
            return latest;
        }
        let delta = model::diff(&latest.state, &state);
        let numbers_event = (delta.header || !delta.moved.is_empty())
            .then(|| super::events::numbers_event(&numbers(&state, delta.moved.iter().copied())));
        let frame = Arc::new(Frame {
            seq: latest.seq + 1,
            prev: latest.seq,
            state: Arc::new(state),
            delta,
            numbers_event,
            all_numbers_event: OnceLock::new(),
            failed_links: failed,
        });
        shared.frames.send_replace(Arc::clone(&frame));
        frame
    }
}

/// Looks at the queue every second while a stream is connected, until the hub is dropped or
/// closed.
async fn tick(shared: Weak<Shared>) {
    let mut ticks = tokio::time::interval(TICK);
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticks.tick().await;
        let Some(shared) = shared.upgrade() else {
            return;
        };
        if *shared.stop.borrow() {
            return;
        }
        if shared.frames.receiver_count() > 0 {
            Hub { shared }.refresh().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{PauseState, Timestamp, shapes};
    use crate::http::sab::slot::Status;
    use crate::http::ui::queue::model::{Inputs, build};
    use crate::live::View;

    #[test]
    fn a_link_s_host_is_named_without_its_login() {
        assert_eq!(host_of("http://127.0.0.1:9/get?id=1"), "127.0.0.1:9");
        assert_eq!(host_of("https://user:pw@nzb.example/x.nzb"), "nzb.example");
        assert_eq!(host_of("https://nzb.example#top"), "nzb.example");
    }

    #[test]
    fn the_numbers_of_a_row_in_a_server_step_name_a_bar_with_no_end_as_null() {
        let rows = [shapes::active(1)];
        let mut state = build(&Inputs {
            rows: &rows,
            pause: &PauseState::running(),
            now: Timestamp::from_secs(1),
            view: &View::default(),
            engine: true,
            free: 1,
            limit: None,
            line: None,
            watched: &HashMap::new(),
            grabs: &HashMap::new(),
            history: 0,
            servers_down: None,
            disk: None,
        });
        state.rows[0].fixed.status = Status::Verifying;
        state.rows[0].live.stage = None;
        let message: serde_json::Value = serde_json::from_str(&numbers(&state, [0])).unwrap();
        assert_eq!(message["rows"][0][1], serde_json::Value::Null, "{message}");
        state.rows[0].live.stage = Some(300);
        let message: serde_json::Value = serde_json::from_str(&numbers(&state, [0])).unwrap();
        assert_eq!(message["rows"][0][1], 300);
        assert_eq!(message["rows"][0][2], "30.0%");
    }
}
