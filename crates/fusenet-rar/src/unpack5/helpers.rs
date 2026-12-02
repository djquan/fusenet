//! Threads that decode the symbols of later blocks while the window takes earlier ones.
//!
//! ```text
//!  calling thread                                   helpers (HELPERS of them)
//!  read block N+3, its tables ──── job ──────────▶  bits ─▶ literals + commands
//!                                                       │  batches, at most
//!  apply block N ◀── batches of block N, in order ──────┘  BATCHES_AHEAD queued per block
//!  filters, checksum, write
//! ```
//!
//! Each job has its own channel, and the calling thread drains them in block order. Helpers
//! take jobs in that order too, so the earliest unfinished block always has a helper that is
//! not blocked on a full channel. The threads live only for one [`Unpack5::unpack`] call and
//! end when the calling thread drops its side of the channels, on success or failure.
//!
//! [`Unpack5::unpack`]: super::Unpack5::unpack

use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::{self, Scope};

use super::bits::BitReader;
use super::symbols::{self, Batch, Tables};

/// The threads one entry decodes on besides the calling one. Two keep the calling thread, which
/// copies matches and writes the output, busy on text; more would wait on it.
pub(super) const HELPERS: usize = 2;
/// Batches a helper may finish ahead of the calling thread on one block.
const BATCHES_AHEAD: usize = 2;

pub(super) struct Job {
    bits: BitReader,
    tables: Arc<Tables>,
    batches: SyncSender<Batch>,
}

/// What the helpers share: the job queue and the batches to reuse.
pub(super) struct Shared {
    queue: Mutex<Receiver<Job>>,
    spare: Mutex<Vec<Batch>>,
}

/// The calling thread's side of the helpers, which start with the first job.
pub(super) struct Helpers<'scope, 'env> {
    scope: &'scope Scope<'scope, 'env>,
    shared: &'env Shared,
    /// `None` once no helper could be started.
    jobs: Option<Sender<Job>>,
    started: bool,
}

/// A job queue for helpers that do not run yet.
pub(super) fn queue() -> (Sender<Job>, Shared) {
    let (jobs, queue) = mpsc::channel();
    let shared = Shared {
        queue: Mutex::new(queue),
        spare: Mutex::new(Vec::new()),
    };
    (jobs, shared)
}

impl<'scope, 'env> Helpers<'scope, 'env> {
    pub(super) fn new(
        scope: &'scope Scope<'scope, 'env>,
        shared: &'env Shared,
        jobs: Sender<Job>,
    ) -> Self {
        Self {
            scope,
            shared,
            jobs: Some(jobs),
            started: false,
        }
    }

    /// Hands a block to the helpers and returns where its batches will come, or hands the
    /// block back when no helper thread could be started.
    pub(super) fn decode(
        &mut self,
        bits: BitReader,
        tables: Arc<Tables>,
    ) -> Result<Receiver<Batch>, (BitReader, Arc<Tables>)> {
        if !self.started {
            self.started = true;
            self.start();
        }
        let Some(jobs) = &self.jobs else {
            return Err((bits, tables));
        };
        let (batches, receiver) = mpsc::sync_channel(BATCHES_AHEAD);
        match jobs.send(Job {
            bits,
            tables,
            batches,
        }) {
            Ok(()) => Ok(receiver),
            Err(mpsc::SendError(job)) => Err((job.bits, job.tables)),
        }
    }

    fn start(&mut self) {
        let shared = self.shared;
        let started = (0..HELPERS)
            .filter(|_| {
                thread::Builder::new()
                    .name("rar5-decode".into())
                    .spawn_scoped(self.scope, move || run(shared))
                    .is_ok()
            })
            .count();
        if started == 0 {
            self.jobs = None;
        }
    }

    /// Takes back a batch the calling thread has applied, for a helper to fill again.
    pub(super) fn recycle(&self, batch: Batch) {
        if let Ok(mut spare) = self.shared.spare.lock() {
            spare.push(batch);
        }
    }
}

fn run(shared: &Shared) {
    loop {
        let job = match shared.queue.lock() {
            Ok(queue) => queue.recv(),
            Err(_) => return,
        };
        let Ok(Job {
            mut bits,
            tables,
            batches,
        }) = job
        else {
            return;
        };
        loop {
            let mut batch = shared
                .spare
                .lock()
                .ok()
                .and_then(|mut spare| spare.pop())
                .unwrap_or_default();
            symbols::decode(&mut bits, &tables, &mut batch);
            let ended = batch.end.is_some();
            // A closed channel means the calling thread has stopped: nothing more is wanted.
            if batches.send(batch).is_err() || ended {
                break;
            }
        }
    }
}
