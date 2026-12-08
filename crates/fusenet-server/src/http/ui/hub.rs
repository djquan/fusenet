//! The live queue for every browser: one task looks at the queue once a second, and a client
//! that is connected gets what changed (HP18).
//!
//! ```text
//!   store ───rows, when something was committed───┐
//!   dispatcher's Board ──what the engine does─────┼─► build ─► QueueState ─┐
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
//! one after the frame it has, and is sent the whole state: nothing is queued per client.
//!
//! The history counter rides along: it is read when the rows are, and a change of it is a frame, so
//! that a stream of the History page is told (`QueueState::history`, `events::Feed`).
//!
//! Nothing runs while nobody watches. The tick does nothing with no stream connected, and the
//! rows are read again only when a commit has changed a row of `job` since the last read (what the
//! servers sent, a warning or a session do not count), so a queue that sits still costs a
//! `statvfs`, the pause and a comparison a second.

use std::sync::{Arc, Weak};
use std::time::Duration;

use axum::body::Bytes;
use fusenet_config::Settings;
use serde_json::json;
use tokio::sync::{Mutex, watch};

use super::queue::model::{self, Delta, Inputs, QueueState};
use crate::domain::{JobRow, PauseState, PhaseKind, Timestamp};
use crate::live::Board;
use crate::settings::Live;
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
    pub numbers: Option<Bytes>,
}

struct Builder {
    rows: Vec<JobRow>,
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
    live: Arc<Live>,
}

/// The shared live view of the queue. Cloning shares it.
#[derive(Clone)]
pub struct Hub {
    shared: Arc<Shared>,
}

/// The message of numbers: the header's, and for each row in `rows` its id, tenths of a percent,
/// percent, bytes done, speed and time left, all as the page shows them. The page's script writes
/// each as text.
fn numbers(state: &QueueState, rows: &[usize]) -> Bytes {
    let header = &state.header;
    let rows: Vec<serde_json::Value> = rows
        .iter()
        .filter_map(|at| state.rows.get(*at))
        .map(|row| {
            json!([
                row.id.as_str(),
                row.bar(),
                row.percent(),
                row.done_text(),
                row.speed_text(),
                row.eta_text(),
            ])
        })
        .collect();
    let message = json!({
        "speed": header.speed_text(),
        "left": header.left_text(),
        "size_left": header.size_left_text(),
        "free": header.free,
        "limit": header.limit_note(),
        "rows": rows,
    });
    Bytes::from(message.to_string())
}

impl Frame {
    /// The numbers of the whole header and no rows, for the first message of a stream: the rows
    /// came with the list.
    pub fn header_numbers(&self) -> Bytes {
        numbers(&self.state, &[])
    }

    /// The header's numbers and every row's, for a stream whose page already has the list: the
    /// numbers are all that can differ.
    pub fn all_numbers(&self) -> Bytes {
        let rows: Vec<usize> = (0..self.state.rows.len()).collect();
        numbers(&self.state, &rows)
    }
}

/// The free space on the disk of `path`, or of the nearest folder above it that exists.
async fn free_space(path: std::path::PathBuf) -> u64 {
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

impl Hub {
    /// The hub of a server whose queue lives in `store`, whose engine reports to `board`, and
    /// whose settings are `live`'s. Starts its tick.
    pub fn spawn(store: Store, board: Board, live: Arc<Live>) -> Self {
        let first = Frame {
            seq: 0,
            prev: 0,
            state: Arc::new(QueueState::empty()),
            delta: model::diff(&QueueState::empty(), &QueueState::empty()),
            numbers: None,
        };
        let (frames, _) = watch::channel(Arc::new(first));
        let (stop, _) = watch::channel(false);
        let shared = Arc::new(Shared {
            frames,
            stop,
            builder: Mutex::new(Builder {
                rows: Vec::new(),
                history: 0,
                pause: PauseState::running(),
                read_at: None,
            }),
            store,
            board,
            live,
        });
        tokio::spawn(tick(Arc::downgrade(&shared)));
        Self { shared }
    }

    /// A receiver of the frames, which holds the newest at once.
    pub fn subscribe(&self) -> watch::Receiver<Arc<Frame>> {
        self.shared.frames.subscribe()
    }

    /// Resolves, with the value `true`, when the server is stopping: a stream ends then.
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

    /// Looks at the queue now. When it differs from the newest frame, a frame is made and sent to
    /// every stream. Says the newest frame either way. A page view and a new stream call this
    /// first, so what they show is the queue as it is and not as it was when the tick last ran.
    pub async fn refresh(&self) -> Arc<Frame> {
        let shared = &self.shared;
        let mut builder = shared.builder.lock().await;
        // Read the count before the rows: a commit that lands in between is read again next time.
        let changes = shared.store.job_changes();
        if builder.read_at != Some(changes) {
            match shared.store.jobs_in(&STAGES).await {
                Ok(rows) => {
                    builder.rows = rows;
                    builder.read_at = Some(changes);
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
        let view = shared.board.view();
        let state = model::build(&Inputs {
            rows: &builder.rows,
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
        });
        let latest = self.latest();
        if *latest.state == state {
            return latest;
        }
        let delta = model::diff(&latest.state, &state);
        let numbers =
            (delta.header || !delta.moved.is_empty()).then(|| numbers(&state, &delta.moved));
        let frame = Arc::new(Frame {
            seq: latest.seq + 1,
            prev: latest.seq,
            state: Arc::new(state),
            delta,
            numbers,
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
    use std::collections::HashMap;
    use crate::domain::{PauseState, Timestamp, shapes};
    use crate::http::sab::slot::Status;
    use crate::http::ui::queue::model::{Inputs, build};
    use crate::live::View;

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
            grabs: &HashMap::new(),
            history: 0,
        });
        state.rows[0].fixed.status = Status::Verifying;
        state.rows[0].live.stage = None;
        let message: serde_json::Value =
            serde_json::from_slice(&numbers(&state, &[0])).unwrap();
        assert_eq!(message["rows"][0][1], serde_json::Value::Null, "{message}");
        state.rows[0].live.stage = Some(300);
        let message: serde_json::Value =
            serde_json::from_slice(&numbers(&state, &[0])).unwrap();
        assert_eq!(message["rows"][0][1], 300);
        assert_eq!(message["rows"][0][2], "30.0%");
    }
}
