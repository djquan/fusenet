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
//! not blocked on a full channel.
//!
//! The threads start with the decoder's first job and serve it until it is dropped, which
//! closes the job queue. A job owns what it reads, so a thread outliving a failed entry only
//! finds that nobody wants its batches. If every thread is gone, handing over a job fails and
//! the caller decodes the block itself.

use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread;

use super::bits::BitReader;
use super::symbols::{self, Batch, Tables};

/// The threads a decoder uses besides the calling one. Two keep the calling thread, which
/// copies matches and writes the output, busy on text; more would wait on it.
pub(super) const HELPERS: usize = 2;
/// Batches a helper may finish ahead of the calling thread on one block.
const BATCHES_AHEAD: usize = 2;

struct Job {
    bits: BitReader,
    tables: Arc<Tables>,
    batches: SyncSender<Batch>,
}

/// The calling thread's side of the helpers.
#[derive(Default)]
pub(super) struct Helpers {
    /// `None` until the first job, and after no thread could be started.
    jobs: Option<Sender<Job>>,
    started: bool,
    /// Applied batches, for the helpers to fill again.
    spare: Arc<Mutex<Vec<Batch>>>,
}

impl Helpers {
    /// Hands a block to the helpers and returns where its batches will come, or hands the
    /// block back when no helper thread runs.
    pub(super) fn decode(
        &mut self,
        bits: BitReader,
        tables: Arc<Tables>,
    ) -> Result<Receiver<Batch>, (BitReader, Arc<Tables>)> {
        if !self.started {
            self.started = true;
            self.jobs = start(&self.spare);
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

    /// Takes back a batch the calling thread has applied.
    pub(super) fn recycle(&self, batch: Batch) {
        if let Ok(mut spare) = self.spare.lock() {
            spare.push(batch);
        }
    }
}

/// Starts the threads, and returns their job queue if any started.
fn start(spare: &Arc<Mutex<Vec<Batch>>>) -> Option<Sender<Job>> {
    let (jobs, queue) = mpsc::channel();
    let queue = Arc::new(Mutex::new(queue));
    let started = (0..HELPERS)
        .filter(|_| {
            let (queue, spare) = (Arc::clone(&queue), Arc::clone(spare));
            thread::Builder::new()
                .name("rar5-decode".into())
                .spawn(move || run(&queue, &spare))
                .is_ok()
        })
        .count();
    (started > 0).then_some(jobs)
}

fn run(queue: &Mutex<Receiver<Job>>, spare: &Mutex<Vec<Batch>>) {
    loop {
        let job = match queue.lock() {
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
            let mut batch = spare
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
