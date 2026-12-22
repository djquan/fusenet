//! The one thread that writes SQLite. It drains its channel into one transaction per wake, so a
//! burst of commands shares one fsync, and it answers each command only after its transaction
//! committed.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use rusqlite::{Connection, TransactionBehavior};
use tokio::sync::{mpsc, oneshot};

use super::files::{self, Layout};
use super::job::{self, Added, JobRelease, NewJob};
use super::library::{self, LibraryGrab};
use super::meta::{self, MetaKey};
use super::session;
use super::{DataDirLock, StagedNzb, StoreError, nzb};
use crate::domain::Timestamp;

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

/// A write, with the channel its answer goes back on.
///
/// A command touches the database with one statement, so a failure leaves nothing behind. A
/// command with several statements wraps them in a savepoint, so one failing command never undoes
/// its neighbours in the batch: an add reads what it may duplicate, then writes the row. An add
/// publishes its NZB file before the transaction opens.
pub(super) enum Command {
    SetMeta {
        key: MetaKey,
        value: Vec<u8>,
        reply: Reply<()>,
    },
    DeleteMeta {
        key: MetaKey,
        reply: Reply<()>,
    },
    AddJob {
        job: Box<NewJob>,
        /// The release the job is grabbed as, written with it.
        release: Option<Box<JobRelease>>,
        /// The grab of a show or a movie the job is for, written with it.
        grab: Option<Box<LibraryGrab>>,
        reply: Reply<Added>,
    },
    CreateSession {
        token_hash: [u8; 32],
        now: Timestamp,
        credentials: [u8; 32],
        reply: Reply<()>,
    },
    TouchSession {
        token_hash: [u8; 32],
        now: Timestamp,
        reply: Reply<()>,
    },
    DeleteSession {
        token_hash: [u8; 32],
        reply: Reply<()>,
    },
    DeleteSessions {
        reply: Reply<u64>,
    },
    DeleteExpiredSessions {
        created_before: Timestamp,
        seen_before: Timestamp,
        reply: Reply<u64>,
    },
    AddWarning {
        at: Timestamp,
        kind: String,
        text: String,
        reply: Reply<()>,
    },
    /// Any other write, as a function of the open transaction.
    Sql(Sql),
}

/// A write that is only SQL, as a function over the open transaction, with the reply it settles.
///
/// It runs inside a savepoint, so a command that fails after its first statement leaves nothing
/// behind and its neighbours in the batch are untouched. The function gets the transaction, or
/// the reason it cannot run: the NZB file it carries was not published, or the batch's
/// transaction did not begin.
pub(super) struct Sql {
    staged: Option<StagedNzb>,
    run: Run,
    /// Runs after every other command of its batch.
    late: bool,
}

type Run = Box<dyn FnOnce(Result<&Connection, StoreError>) -> Settled + Send>;

impl Sql {
    pub(super) fn new<T: Send + 'static>(
        staged: Option<StagedNzb>,
        reply: Reply<T>,
        run: impl FnOnce(&Connection) -> Result<T, StoreError> + Send + 'static,
    ) -> Self {
        Self {
            staged,
            run: Box::new(move |conn| match conn {
                Ok(conn) => Settled::new(reply, atomically(conn, || run(conn))),
                Err(error) => Settled::new(reply, Err(error)),
            }),
            late: false,
        }
    }

    /// Makes the command run after every other command of its batch, which is what the prune
    /// needs: an add of the same batch has published its file and must have its row first.
    pub(super) fn late(mut self) -> Self {
        self.late = true;
        self
    }
}

/// Runs `run` inside a savepoint: its writes all stay, or none do.
fn atomically<T>(
    conn: &Connection,
    run: impl FnOnce() -> Result<T, StoreError>,
) -> Result<T, StoreError> {
    conn.execute_batch("SAVEPOINT command")?;
    match run() {
        Ok(value) => {
            conn.execute_batch("RELEASE command")?;
            Ok(value)
        }
        Err(error) => {
            conn.execute_batch("ROLLBACK TO command; RELEASE command")?;
            Err(error)
        }
    }
}

/// What the writer has done, for tests and the System page.
#[derive(Default)]
pub(super) struct Counters {
    pub(super) batches: AtomicU64,
    pub(super) commands: AtomicU64,
    /// How many times a row of `job` was inserted, updated or deleted by a commit, counted after
    /// the commit: a reader that sees a count has everything those commits wrote.
    pub(super) jobs: AtomicU64,
    /// How many rows of `session` commits have deleted, counted the same way.
    pub(super) sessions: AtomicU64,
    /// How many rows of `indexer_event` commits have deleted, counted the same way.
    pub(super) events: AtomicU64,
}

pub(super) struct Writer {
    pub(super) conn: Connection,
    pub(super) layout: Arc<Layout>,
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
    /// Runs the command in the open transaction. `published` is how its NZB file fared: an add
    /// whose file is not on the disk, synced, writes no row.
    fn apply(self, conn: &Connection, published: Result<(), StoreError>) -> Settled {
        match self {
            Self::SetMeta { key, value, reply } => {
                Settled::new(reply, meta::set(conn, key, &value))
            }
            Self::DeleteMeta { key, reply } => Settled::new(reply, meta::delete(conn, key)),
            Self::AddJob {
                job,
                release,
                grab,
                reply,
            } => Settled::new(
                reply,
                published.and_then(|()| {
                    atomically(conn, || {
                        let added = job::add(conn, &job, release.as_deref())?;
                        if let Some(grab) = &grab
                            && added.target().is_some()
                        {
                            library::record(conn, &job.nzo_id, grab)?;
                        }
                        Ok(added)
                    })
                }),
            ),
            Self::CreateSession {
                token_hash,
                now,
                credentials,
                reply,
            } => Settled::new(reply, session::create(conn, &token_hash, now, &credentials)),
            Self::TouchSession {
                token_hash,
                now,
                reply,
            } => Settled::new(reply, session::touch(conn, &token_hash, now)),
            Self::DeleteSession { token_hash, reply } => {
                Settled::new(reply, session::delete(conn, &token_hash))
            }
            Self::DeleteSessions { reply } => Settled::new(reply, session::delete_all(conn)),
            Self::DeleteExpiredSessions {
                created_before,
                seen_before,
                reply,
            } => Settled::new(
                reply,
                session::delete_expired(conn, created_before, seen_before),
            ),
            Self::AddWarning {
                at,
                kind,
                text,
                reply,
            } => Settled::new(reply, session::add_warning(conn, at, &kind, &text)),
            Self::Sql(sql) => (sql.run)(published.map(|()| conn)),
        }
    }

    /// Whether the command must see the rows of the whole batch.
    fn runs_last(&self) -> bool {
        matches!(self, Self::Sql(sql) if sql.late)
    }

    /// The NZB file this command publishes before its transaction opens, if it carries one.
    fn staged_mut(&mut self) -> Option<&mut StagedNzb> {
        match self {
            Self::AddJob { job, .. } => Some(&mut job.nzb),
            Self::Sql(sql) => sql.staged.as_mut(),
            _ => None,
        }
    }

    fn refuse(self, why: &str) {
        fn refusal<T>(why: &str) -> Result<T, StoreError> {
            Err(StoreError::NotCommitted(why.to_owned()))
        }
        match self {
            Self::AddJob { reply, .. } => drop(reply.send(refusal(why))),
            Self::SetMeta { reply, .. }
            | Self::DeleteMeta { reply, .. }
            | Self::CreateSession { reply, .. }
            | Self::TouchSession { reply, .. }
            | Self::DeleteSession { reply, .. }
            | Self::AddWarning { reply, .. } => drop(reply.send(refusal(why))),
            Self::DeleteSessions { reply } | Self::DeleteExpiredSessions { reply, .. } => {
                drop(reply.send(refusal(why)));
            }
            Self::Sql(sql) => {
                (sql.run)(Err(StoreError::NotCommitted(why.to_owned()))).deliver(&Ok(()))
            }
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

    /// Renames each staged NZB a command carries into `nzb/` and syncs the directory once. The
    /// answer for each command says whether its file is safe to commit a row for.
    fn publish(&self, batch: &mut [Command]) -> Vec<Result<(), StoreError>> {
        let mut carrying = Vec::with_capacity(batch.len());
        let mut published: Vec<_> = batch
            .iter_mut()
            .map(|command| match command.staged_mut() {
                Some(staged) => {
                    carrying.push(true);
                    nzb::publish(&self.layout, staged).map_err(StoreError::from)
                }
                None => {
                    carrying.push(false);
                    Ok(())
                }
            })
            .collect();
        if carrying.contains(&true)
            && let Err(error) = files::sync_dir(&self.layout.nzb_dir())
        {
            for (carries, result) in carrying.into_iter().zip(&mut published) {
                if carries {
                    *result = Err(io::Error::new(error.kind(), error.to_string()).into());
                }
            }
        }
        published
    }

    /// One wake: publish the NZB files, run every command inside one transaction, commit, then
    /// answer them all.
    fn commit(&mut self, mut batch: Vec<Command>) {
        if batch.is_empty() {
            return;
        }
        batch.sort_by_key(Command::runs_last);
        let published = self.publish(&mut batch);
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
                let adds = batch
                    .iter()
                    .any(|command| matches!(command, Command::AddJob { .. }));
                let settled: Vec<Settled> = batch
                    .into_iter()
                    .zip(published)
                    .map(|(command, published)| command.apply(&tx, published))
                    .collect();
                // What the triggers counted in this transaction, published once it has committed.
                let changes = changes(&tx);
                let committed = tx.commit().map_err(|error| error.to_string());
                if let (Ok(()), Some([jobs, sessions, events])) = (&committed, changes) {
                    self.counters.jobs.store(jobs, Ordering::Release);
                    self.counters.sessions.store(sessions, Ordering::Release);
                    self.counters.events.store(events, Ordering::Release);
                }
                crash_point!("after_add_commit", if adds && committed.is_ok());
                for answer in settled {
                    answer.deliver(&committed);
                }
            }
        }
    }
}

/// What the temporary triggers of [`super::count_changes`] have counted on this connection: the
/// changes of `job` rows, and the deletes of `session` and of `indexer_event` rows. `None` if it cannot
/// say.
fn changes(conn: &Connection) -> Option<[u64; 3]> {
    let sql = "SELECT jobs, sessions, events FROM temp.changes";
    let read = |row: &rusqlite::Row<'_>| Ok([row.get(0)?, row.get(1)?, row.get(2)?]);
    let counts: [i64; 3] = conn.query_row(sql, [], read).ok()?;
    Some(counts.map(i64::cast_unsigned))
}
