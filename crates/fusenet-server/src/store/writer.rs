//! The one thread that writes SQLite. It drains its channel into one transaction per wake, so a
//! burst of commands shares one fsync, and it answers each command only after its transaction
//! committed.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use rusqlite::{Connection, TransactionBehavior};
use tokio::sync::{mpsc, oneshot};

use super::meta::{self, MetaKey};
use super::{DataDirLock, StoreError};

/// The most commands one transaction takes. What is queued behind a slow commit drains in a few
/// wakes.
const MAX_BATCH: usize = 256;

pub(super) type Reply<T> = oneshot::Sender<Result<T, StoreError>>;

/// What the writer is sent.
pub(super) enum Message {
    Write(Command),
    /// Commit what was sent before this, close the database, release the data directory, then
    /// answer.
    Stop(oneshot::Sender<()>),
}

/// A write, with the channel its answer goes back on. A command that touches the database does
/// it with one statement, so a failure leaves nothing behind; a command with several statements
/// wraps them in a savepoint, so one failing command never undoes its neighbours in the batch.
pub(super) enum Command {
    SetMeta {
        key: MetaKey,
        value: Vec<u8>,
        reply: Reply<()>,
    },
}

/// What the writer has done, for tests and the System page.
#[derive(Default)]
pub(super) struct Counters {
    pub(super) batches: AtomicU64,
    pub(super) commands: AtomicU64,
}

pub(super) struct Writer {
    pub(super) conn: Connection,
    pub(super) counters: Arc<Counters>,
    /// Held for as long as the writer lives, so no second process can open the database while
    /// this one can still write it.
    pub(super) _lock: DataDirLock,
}

/// Whether a batch's transaction committed; if not, SQLite's reason.
type Committed = Result<(), String>;

/// A command's result, held until its batch's fate is known.
struct Settled(Box<dyn FnOnce(&Committed) + Send>);

impl Settled {
    fn new<T: Send + 'static>(reply: Reply<T>, result: Result<T, StoreError>) -> Self {
        Self(Box::new(move |committed| {
            let result = match (result, committed) {
                (Ok(_), Err(why)) => Err(StoreError::NotCommitted(why.clone())),
                (result, _) => result,
            };
            let _ = reply.send(result);
        }))
    }

    fn deliver(self, committed: &Committed) {
        (self.0)(committed);
    }
}

impl Command {
    fn apply(self, conn: &Connection) -> Settled {
        match self {
            Self::SetMeta { key, value, reply } => {
                Settled::new(reply, meta::set(conn, key, &value))
            }
        }
    }

    fn refuse(self, why: &str) {
        let refusal = || Err(StoreError::NotCommitted(why.to_owned()));
        match self {
            Self::SetMeta { reply, .. } => drop(reply.send(refusal())),
        }
    }
}

impl Writer {
    pub(super) fn run(mut self, mut inbox: mpsc::Receiver<Message>) {
        let mut stop = None;
        while stop.is_none() {
            let Some(first) = inbox.blocking_recv() else {
                break;
            };
            let mut batch = Vec::new();
            let mut next = Some(first);
            while let Some(message) = next.take() {
                match message {
                    Message::Write(command) => batch.push(command),
                    Message::Stop(done) => {
                        stop = Some(done);
                        break;
                    }
                }
                if batch.len() < MAX_BATCH {
                    next = inbox.try_recv().ok();
                }
            }
            self.commit(batch);
        }
        drop(self);
        if let Some(done) = stop {
            let _ = done.send(());
        }
    }

    /// One wake: run every command inside one transaction, commit, then answer them all.
    fn commit(&mut self, batch: Vec<Command>) {
        if batch.is_empty() {
            return;
        }
        self.counters.batches.fetch_add(1, Ordering::Relaxed);
        self.counters
            .commands
            .fetch_add(batch.len() as u64, Ordering::Relaxed);
        match self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
        {
            Err(error) => {
                let why = error.to_string();
                for command in batch {
                    command.refuse(&why);
                }
            }
            Ok(tx) => {
                let settled: Vec<Settled> = batch
                    .into_iter()
                    .map(|command| command.apply(&tx))
                    .collect();
                let committed = tx.commit().map_err(|error| error.to_string());
                for answer in settled {
                    answer.deliver(&committed);
                }
            }
        }
    }
}
