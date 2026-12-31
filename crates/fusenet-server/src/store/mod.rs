//! The server's state on disk: the data-directory lock, and the SQLite store beside the NZB
//! files it owns.
//!
//! One writer thread owns the only writing connection. It takes every write from a channel and
//! commits a burst of them in one transaction, so a burst costs one fsync on the WAL. Reads go
//! through a pool of four read-only connections and never wait for the writer.
//!
//! ```text
//! tasks ──Store::set_meta──▶ channel ──▶ writer thread ──▶ BEGIN IMMEDIATE
//!                                         (one connection)   command, command, ...
//!                                                            COMMIT  (fsync)  ──▶ answers
//! tasks ──Store::meta ─────▶ 4 read-only connections, on spawn_blocking
//! ```

pub(crate) mod activity;
mod apps;
mod arrivals;
pub(crate) mod audit;
pub(crate) mod bulk;
mod commands;
mod dupes;
mod edit;
mod error;
mod events;
pub(crate) mod files;
mod follows;
mod history;
pub(crate) mod impact;
mod indexers;
pub(crate) mod insights;
mod job;
mod library;
mod lock;
pub(crate) mod manual;
mod marks;
mod media;
mod meta;
mod metrics;
mod migrate;
mod moves;
mod movies;
mod narrate;
mod notices;
mod nzb;
mod pause;
mod profiles;
mod readers;
pub(crate) mod recorded;
mod replaced;
pub(crate) mod rescan;
pub(crate) mod restore;
mod roots;
mod series;
mod session;
mod stats;
mod subtitles;
mod target;
#[cfg(test)]
pub(crate) mod testing;
pub(crate) mod title_search;
mod watchlist;
mod writer;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use fusenet::JobId;
use rusqlite::Connection;
use tokio::sync::{Mutex, mpsc, oneshot};

pub use apps::{AppRemote, RemoteKind};
pub use arrivals::{
    Airs, ArrivedMovie, ArrivedRow, CalendarEpisode, CalendarMovie, ComingRow, Episode, MovieDays,
    Week,
};
pub use edit::CategoryChange;
pub use error::StoreError;
pub use events::{
    EventCounts, EventPage, EventPageQuery, EventRow, EventScope, FailureSpan, KindTotals, Tally,
};
pub(crate) use follows::Follow;
pub(crate) use history::ReviewedFailures;
pub use history::{
    Counted, FailureFilter, HISTORY_LIMIT, HistoryPage, HistoryQuery, PendingFailures, Taking,
};
pub use indexers::{
    EVENT_KEEP_SECS, EventKind, GrabLink, GrabRecord, NZB_KEEP_SECS, NewEvent, NewRelease, Pruned,
    RELEASE_KEEP_SECS, ReleaseRow, StateRow, WARNING_KEEP,
};
pub(crate) use job::EditedJobs;
pub use job::{Added, Fetch, JobRelease, NewGrab, NewJob};
pub(crate) use library::BelowCutoff;
pub use library::{LibraryGrab, LibraryKind, LibraryPick, Placing};
pub use lock::{
    DataDirLock, Holder, LOCK_FILE, LockError, RUNNING_FILE, lock_holder, record_listen,
    recorded_listen,
};
pub use marks::{ReleaseMark, Standing};
pub use meta::MetaKey;
pub use metrics::Scrape;
pub(crate) use migrate::matches_schema;
pub use moves::{Place, Removal, Removed};
pub use movies::{
    MovieAdded, MovieEnd, MovieFile, MovieGrab, MoviePick, MovieReplace, MovieRow, MovieSearch,
    MovieStanding, NewMovie, NewMovieGrab,
};
pub use notices::{ClaimedMessage, NoticeTopic, WaitingEvent};
pub(crate) use notices::{NoticeSubscription, NoticeTarget};
pub use nzb::StagedNzb;
pub(crate) use nzb::{inspect_queue, read_nzb, stream_nzb};
pub(crate) const SCHEMA_VERSION: usize = migrate::MIGRATIONS.len();
pub(crate) use profiles::{ProfileChange, ReleaseProfile};
pub use replaced::{GaveWay, ReplacedFile};
pub(crate) use replaced::{Owner, Stamps, Upgrade};
pub(crate) use roots::Root;
pub use series::{
    AcrossRow, EpisodeFile, EpisodeRow, FileAge, LastSearch, NamedShow, NewSeries, NewSeriesGrab,
    OnDisk, Refreshed, ReplaceAsked, SceneSaved, SearchResult, SearchRow, SearchScope,
    SeasonCounts, SeasonsTaken, SeriesAdded, SeriesCounts, SeriesEpisodes, SeriesGrab, SeriesPick,
    SeriesRow, SeriesSearch, SeriesSeasons, SettledGrab, Settlement, SpecialRow, TitleRow,
    WantedShows,
};
pub use session::{SessionRow, WarningRow};
pub(crate) use watchlist::Origin;

use crate::domain::{JobRow, NzoId, Said, Timestamp};
use files::Layout;
use readers::Readers;
use writer::{Command, Counters, Message, Reply, Sql, Writer};

/// How many read-only connections serve reads.
const READERS: usize = 4;
/// How many commands wait for the writer before a sender waits.
const CHANNEL: usize = 1024;
/// `PRAGMA cache_size`: 512 KiB per connection.
const CACHE_SIZE: i64 = -512;
/// `PRAGMA journal_size_limit`: 4 MiB, a little over what SQLite lets the write-ahead log grow to
/// between two checkpoints (1,000 pages). Without it the log of one large commit keeps its size on
/// the disk for as long as the server runs.
const WAL_KEPT: i64 = 4 << 20;
/// How long a connection waits for a lock another holds, in milliseconds.
const BUSY_TIMEOUT: u64 = 5_000;

/// What the writer has done since it started.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WriterStats {
    /// Transactions begun.
    pub batches: u64,
    /// Commands run in them.
    pub commands: u64,
}

/// The store: a handle every task clones. When the last clone drops the writer stops; [`shutdown`]
/// stops it deliberately, and waits.
///
/// [`shutdown`]: Store::shutdown
#[derive(Clone)]
pub struct Store {
    inner: Arc<Inner>,
}

struct Inner {
    layout: Arc<Layout>,
    writes: mpsc::Sender<Message>,
    readers: Readers,
    counters: Arc<Counters>,
    retiring: Mutex<Said>,
    filing_series: Mutex<()>,
    filing_movies: Mutex<()>,
    /// The counts of every event, which the reads of them keep up to date.
    counted: Arc<std::sync::Mutex<events::Counted>>,
    /// The counts of history since it last changed.
    kept: Arc<std::sync::Mutex<history::Kept>>,
}

impl Store {
    /// Opens the store in the locked data directory: creates the database if it is missing,
    /// takes it to the latest schema, and starts the writer thread, which keeps the lock until it
    /// stops. Blocking: call it from startup, or from `spawn_blocking`.
    pub fn open(lock: DataDirLock) -> Result<Self, StoreError> {
        Self::open_with(lock, None)
    }

    /// [`Store::open`] for a server that runs on the settings file `config`: when the database is
    /// migrated, a copy of that file as it is now is kept beside that of the database.
    pub fn open_with(lock: DataDirLock, config: Option<&Path>) -> Result<Self, StoreError> {
        let layout = Arc::new(Layout::new(lock.data_dir()));
        let conn = open_writer(&layout, config)?;
        let swept = nzb::sweep(&layout)?;
        if swept > 0 {
            tracing::info!(swept, "removed NZB files that no add finished from nzb/tmp");
        }
        let readers = Readers::open(&layout.db(), READERS)?;
        let counters = Arc::new(Counters::default());
        let (writes, inbox) = mpsc::channel(CHANNEL);
        let writer = Writer {
            conn,
            layout: Arc::clone(&layout),
            counters: Arc::clone(&counters),
            _lock: lock,
        };
        std::thread::Builder::new()
            .name("store-writer".into())
            .spawn(move || writer.run(inbox))?;
        Ok(Self {
            inner: Arc::new(Inner {
                layout,
                writes,
                readers,
                counters,
                retiring: Mutex::default(),
                filing_series: Mutex::default(),
                filing_movies: Mutex::default(),
                counted: Arc::default(),
                kept: Arc::default(),
            }),
        })
    }

    /// Writes `bytes` to a new private file in `nzb/tmp/` and syncs it, as the first step of an
    /// add. The bytes are an NZB already decompressed and validated; the file is named by their
    /// hash. Runs on a blocking thread.
    pub async fn stage(
        &self,
        bytes: impl AsRef<[u8]> + Send + 'static,
    ) -> Result<StagedNzb, StoreError> {
        let layout = Arc::clone(&self.inner.layout);
        tokio::task::spawn_blocking(move || nzb::stage(&layout, bytes.as_ref()))
            .await
            .map_err(|_| StoreError::Closed)?
            .map_err(StoreError::from)
    }

    /// Adds a job to the end of its priority in the queue, and says what came of it. The writer
    /// renames the job's staged NZB to `nzb/<content>.nzb`, syncs `nzb/`, looks for a job the new
    /// one duplicates and applies `dupes` (HP14), picks the first free folder at or after the one
    /// the job asked for (see [`Store::retarget`]), commits the row, and only then answers, so an
    /// answer of `Ok` means the job and its file survive a power cut. [`Added::Discarded`] writes
    /// no row, and its file waits for the prune. A job whose id is taken fails with
    /// [`StoreError::DuplicateNzoId`] and leaves the rest of its batch alone.
    pub async fn add_job(&self, job: NewJob) -> Result<Added, StoreError> {
        self.write(|reply| Command::AddJob {
            job: Box::new(job),
            release: None,
            grab: None,
            reply,
        })
        .await
    }

    /// Adds a job as [`Store::add_job`] does, grabbed as `release` and linked to it in the same
    /// commit. When a job that is not finished already has one of the copies
    /// [`JobRelease::once_of`] names, nothing is written and the answer is
    /// [`Added::Existing`]: the check and the add are one step, so two grabs at once cannot both
    /// find no job.
    pub async fn add_grabbed(&self, job: NewJob, release: JobRelease) -> Result<Added, StoreError> {
        self.write(|reply| Command::AddJob {
            job: Box::new(job),
            release: Some(Box::new(release)),
            grab: None,
            reply,
        })
        .await
    }

    /// Adds a job as [`Store::add_grabbed`] does, for a show or a movie, and records its grab in
    /// the same commit: the job is never there without the grab that says what it is for. A grab
    /// that cannot be recorded, of a show, an episode or a movie that is not stored, fails the
    /// add, and no job is written. [`Added::Discarded`] records no grab either.
    pub async fn add_library_job(
        &self,
        job: NewJob,
        release: JobRelease,
        grab: LibraryGrab,
    ) -> Result<Added, StoreError> {
        self.write(|reply| Command::AddJob {
            job: Box::new(job),
            release: Some(Box::new(release)),
            grab: Some(Box::new(grab)),
            reply,
        })
        .await
    }

    /// The oldest job that is not finished and was grabbed as one of the releases `ids`.
    pub async fn open_job_of(&self, ids: Vec<i64>) -> Result<Option<NzoId>, StoreError> {
        self.inner
            .readers
            .read(move |conn| job::open_job_of(conn, &ids))
            .await
    }

    /// The job with this id, in the queue or in history.
    pub async fn job(&self, id: &NzoId) -> Result<Option<JobRow>, StoreError> {
        let id = id.clone();
        self.inner
            .readers
            .read(move |conn| job::by_nzo_id(conn, &id))
            .await
    }

    /// The jobs that are not finished, in dispatch order (highest priority first, then by
    /// position), skipping `start` and returning at most `limit`.
    pub async fn queue(&self, start: u32, limit: u32) -> Result<Vec<JobRow>, StoreError> {
        self.inner
            .readers
            .read(move |conn| job::queue(conn, start, limit))
            .await
    }

    /// How many jobs that are not finished run before this one. A job that is not there has
    /// none before it, so a caller that needs to tell reads the job first.
    pub async fn queue_index(&self, id: &NzoId) -> Result<u64, StoreError> {
        let id = id.clone();
        self.inner
            .readers
            .read(move |conn| job::queue_index(conn, &id))
            .await
    }

    /// Which of `contents` a job has, in any stage and archived or not, in one read. A work
    /// directory whose NZB no job has is an orphan.
    pub async fn held_contents(
        &self,
        contents: Vec<JobId>,
    ) -> Result<std::collections::HashSet<JobId>, StoreError> {
        self.inner
            .readers
            .read(move |conn| job::held_contents(conn, &contents))
            .await
    }

    /// The path of the NZB file of `content`, once a job with it was added.
    pub fn nzb_path(&self, content: &JobId) -> PathBuf {
        self.inner.layout.nzb_file(content)
    }

    /// A consistent copy of the database in a new file at `target`, which is made with mode 0600
    /// and holds nothing before the copy: a backup (HP21). It is made inside a read transaction of
    /// a reader, so it holds what the store committed at one moment and does not hold the writer
    /// up, and it is synced to disk before this returns. The path must not exist.
    pub async fn copy_database(&self, target: &Path) -> Result<(), StoreError> {
        let target = target.to_owned();
        self.inner
            .readers
            .read(move |conn| migrate::copy_into(conn, &target))
            .await
    }

    /// The value stored under `key`, if any.
    pub async fn meta(&self, key: MetaKey) -> Result<Option<Vec<u8>>, StoreError> {
        self.inner
            .readers
            .read(move |conn| meta::get(conn, key))
            .await
    }

    /// Stores `value` under `key`, replacing what was there. The answer comes after the commit
    /// reached the disk.
    pub async fn set_meta(
        &self,
        key: MetaKey,
        value: impl Into<Vec<u8>>,
    ) -> Result<(), StoreError> {
        let value = value.into();
        self.write(|reply| Command::SetMeta { key, value, reply })
            .await
    }

    /// Records the start of a run in one commit: the `PowerLoss` marker when `power_loss`,
    /// `clean_exit = 0`, and `boot_id` when there is one. A start that dies before the commit
    /// leaves the record of the last run as it was.
    pub async fn record_start(
        &self,
        power_loss: bool,
        boot_id: Option<String>,
    ) -> Result<(), StoreError> {
        self.sql(move |conn| {
            if power_loss {
                meta::set(conn, MetaKey::PowerLoss, b"1")?;
            }
            meta::set(conn, MetaKey::CleanExit, b"0")?;
            crash_point!("mid_begin_run");
            if let Some(now) = boot_id {
                meta::set(conn, MetaKey::BootId, now.as_bytes())?;
            }
            Ok(())
        })
        .await
    }

    /// Removes `key`, if it is there.
    pub async fn delete_meta(&self, key: MetaKey) -> Result<(), StoreError> {
        self.write(|reply| Command::DeleteMeta { key, reply }).await
    }

    /// Records a new UI session by the SHA-256 of its token, made under the credentials whose
    /// digest is `credentials`.
    pub async fn create_session(
        &self,
        token_hash: [u8; 32],
        now: Timestamp,
        credentials: [u8; 32],
    ) -> Result<(), StoreError> {
        self.write(|reply| Command::CreateSession {
            token_hash,
            now,
            credentials,
            reply,
        })
        .await
    }

    /// The session with this token hash, if there is one. Whether it has expired is the caller's
    /// to judge from its times.
    pub async fn session(&self, token_hash: [u8; 32]) -> Result<Option<SessionRow>, StoreError> {
        self.inner
            .readers
            .read(move |conn| session::get(conn, &token_hash))
            .await
    }

    /// Records that the session was used at `now`.
    pub async fn touch_session(
        &self,
        token_hash: [u8; 32],
        now: Timestamp,
    ) -> Result<(), StoreError> {
        self.write(|reply| Command::TouchSession {
            token_hash,
            now,
            reply,
        })
        .await
    }

    /// Ends one session.
    pub async fn delete_session(&self, token_hash: [u8; 32]) -> Result<(), StoreError> {
        self.write(|reply| Command::DeleteSession { token_hash, reply })
            .await
    }

    /// Ends every session, and says how many there were.
    pub async fn delete_sessions(&self) -> Result<u64, StoreError> {
        self.write(|reply| Command::DeleteSessions { reply }).await
    }

    /// Ends the sessions made before `created_before` or last used before `seen_before`, and
    /// says how many there were.
    pub async fn delete_expired_sessions(
        &self,
        created_before: Timestamp,
        seen_before: Timestamp,
    ) -> Result<u64, StoreError> {
        self.write(|reply| Command::DeleteExpiredSessions {
            created_before,
            seen_before,
            reply,
        })
        .await
    }

    /// Adds a row to the `warning` table, which the System page lists.
    pub async fn add_warning(
        &self,
        at: Timestamp,
        kind: &str,
        text: &str,
    ) -> Result<(), StoreError> {
        let (kind, text) = (kind.to_owned(), text.to_owned());
        self.write(|reply| Command::AddWarning {
            at,
            kind,
            text,
            reply,
        })
        .await
    }

    /// The newest `limit` rows of the `warning` table, oldest first.
    pub async fn recent_warnings(&self, limit: u32) -> Result<Vec<WarningRow>, StoreError> {
        self.inner
            .readers
            .read(move |conn| session::recent_warnings(conn, limit))
            .await
    }

    /// How many sessions commits have deleted since the store opened: a user's log out, Log out
    /// everywhere, a password or key change, and the sweep of the expired. A stream that is
    /// open reads its session again when this moves.
    pub fn session_ends(&self) -> u64 {
        self.inner.counters.sessions.load(Ordering::Acquire)
    }

    /// How many times a commit has inserted, updated or deleted a row of `job` since the store
    /// opened. Writes that touch no job (a session, a warning, what the servers sent, a setting)
    /// do not move it. A reader that takes this number before it reads the jobs has seen
    /// everything the commits up to it wrote, so a read that finds the number unchanged has
    /// nothing new to find.
    pub fn job_changes(&self) -> u64 {
        self.inner.counters.jobs.load(Ordering::Acquire)
    }

    /// Removes every row of the `warning` table, and says how many there were.
    pub async fn clear_warnings(&self) -> Result<u64, StoreError> {
        self.sql(session::clear_warnings).await
    }

    /// What the writer has done so far.
    pub fn stats(&self) -> WriterStats {
        WriterStats {
            batches: self.inner.counters.batches.load(Ordering::Relaxed),
            commands: self.inner.counters.commands.load(Ordering::Relaxed),
        }
    }

    /// Commits every write sent before this call, closes the database and releases the data
    /// directory, then returns. Later writes fail with [`StoreError::Closed`]; so does a second
    /// call.
    pub async fn shutdown(&self) -> Result<(), StoreError> {
        let (done, stopped) = oneshot::channel();
        self.inner
            .writes
            .send(Message::Stop(done))
            .await
            .map_err(|_| StoreError::Closed)?;
        stopped.await.map_err(|_| StoreError::Closed)
    }

    /// Runs `run` on the writer thread, inside the batch's transaction and a savepoint of its
    /// own, and answers after the batch committed.
    async fn sql<T: Send + 'static>(
        &self,
        run: impl FnOnce(&Connection) -> Result<T, StoreError> + Send + 'static,
    ) -> Result<T, StoreError> {
        self.write(|reply| Command::Sql(Sql::new(None, reply, run)))
            .await
    }

    /// Runs `hook` on the reading thread after every read, before the reader's caller goes on.
    #[cfg(test)]
    pub(crate) fn after_each_read(&self, hook: impl FnMut() + Send + 'static) {
        *self
            .inner
            .readers
            .after_read
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Box::new(hook));
    }

    async fn write<T>(&self, command: impl FnOnce(Reply<T>) -> Command) -> Result<T, StoreError> {
        let (reply, answer) = oneshot::channel();
        self.inner
            .writes
            .send(Message::Write(command(reply)))
            .await
            .map_err(|_| StoreError::Closed)?;
        answer.await.map_err(|_| StoreError::Closed)?
    }
}

/// Makes the writing connection count three things its transactions do, in a temporary table that
/// temporary triggers bump in the same transaction as the change, so that the writer can read the
/// numbers after each commit (`Store::job_changes`, `Store::session_ends`, `events::Counted`): the rows
/// of `job` that were inserted, updated or deleted, and the rows of `session` and of `indexer_event`
/// that were deleted. Nothing of it is
/// in the database file. The columns take NULL, which nothing writes: with a constraint on them
/// SQLite would journal every delete in case the trigger fails.
fn count_changes(conn: &Connection) -> Result<(), StoreError> {
    conn.pragma_update(None, "temp_store", "MEMORY")?;
    conn.execute_batch(
        "CREATE TEMP TABLE changes (jobs INTEGER, sessions INTEGER, events INTEGER);
         INSERT INTO temp.changes VALUES (0, 0, 0);
         CREATE TEMP TRIGGER job_inserted AFTER INSERT ON main.job
           BEGIN UPDATE temp.changes SET jobs = jobs + 1; END;
         CREATE TEMP TRIGGER job_updated AFTER UPDATE ON main.job
           BEGIN UPDATE temp.changes SET jobs = jobs + 1; END;
         CREATE TEMP TRIGGER job_deleted AFTER DELETE ON main.job
           BEGIN UPDATE temp.changes SET jobs = jobs + 1; END;
         CREATE TEMP TRIGGER session_deleted AFTER DELETE ON main.session
           BEGIN UPDATE temp.changes SET sessions = sessions + 1; END;
         CREATE TEMP TRIGGER event_deleted AFTER DELETE ON main.indexer_event
           BEGIN UPDATE temp.changes SET events = events + 1; END;",
    )?;
    Ok(())
}

/// The writing connection: WAL, `synchronous=FULL`, foreign keys on, at the latest schema.
fn open_writer(layout: &Layout, config: Option<&Path>) -> Result<Connection, StoreError> {
    // SQLite gives the WAL and shm files the mode of the database file, so the database is
    // private before it holds anything.
    files::touch_private(&layout.db())?;
    let mut conn = Connection::open(layout.db())?;
    conn.busy_timeout(std::time::Duration::from_millis(BUSY_TIMEOUT))?;
    let mode: String =
        conn.pragma_update_and_check(None, "journal_mode", "WAL", |row| row.get(0))?;
    if !mode.eq_ignore_ascii_case("wal") {
        return Err(StoreError::NotWal(mode));
    }
    conn.pragma_update(None, "synchronous", "FULL")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    conn.pragma_update(None, "cache_size", CACHE_SIZE)?;
    conn.pragma_update_and_check(None, "journal_size_limit", WAL_KEPT, |_| Ok(()))?;
    let mut settings = vec![("secrets.toml", layout.data_dir().join("secrets.toml"))];
    if let Some(config) = config {
        settings.push(("config.toml", config.to_owned()));
    }
    migrate::migrate_keeping(&mut conn, migrate::MIGRATIONS, &layout.backups(), &settings)?;
    library::register_score(&conn)?;
    count_changes(&conn)?;
    for path in layout.db_files() {
        files::restrict_existing(&path, 0o600)?;
    }
    Ok(conn)
}

#[cfg(test)]
mod tests {
    use super::testing::TempDir;
    use super::*;

    fn pragma(conn: &Connection, name: &str) -> String {
        conn.pragma_query_value(None, name, |row| row.get::<_, rusqlite::types::Value>(0))
            .map(|value| match value {
                rusqlite::types::Value::Integer(n) => n.to_string(),
                rusqlite::types::Value::Text(text) => text,
                other => format!("{other:?}"),
            })
            .unwrap()
    }

    #[test]
    fn the_writer_connection_has_the_pragmas_of_the_data_model() {
        let dir = TempDir::new("pragmas");
        let conn = open_writer(&Layout::new(dir.path()), None).unwrap();
        assert_eq!(pragma(&conn, "journal_mode"), "wal");
        assert_eq!(pragma(&conn, "synchronous"), "2", "FULL");
        assert_eq!(pragma(&conn, "foreign_keys"), "1");
        assert_eq!(pragma(&conn, "cache_size"), "-512");
        assert_eq!(
            pragma(&conn, "user_version"),
            migrate::MIGRATIONS.len().to_string()
        );
    }

    /// SQLite journals each statement that writes more than one row and that a constraint can
    /// stop half way, in memory that every later statement of the same command walks, so the
    /// deletes of a long history in one command would take the square of their number.
    #[test]
    fn no_constraint_can_stop_the_count_of_a_delete_half_way() {
        let dir = TempDir::new("delete-journal");
        let conn = open_writer(&Layout::new(dir.path()), None).unwrap();
        for sql in [
            "DELETE FROM job WHERE nzo_id = 'x'",
            "DELETE FROM session WHERE token_hash = x'00'",
            "DELETE FROM indexer_event WHERE at < 0",
        ] {
            let steps: Vec<String> = conn
                .prepare(&format!("EXPLAIN {sql}"))
                .unwrap()
                .query_map([], |row| row.get("opcode"))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            assert!(steps.iter().any(|step| step == "Program"), "{steps:?}");
            assert!(!steps.iter().any(|step| step == "HaltIfNull"), "{steps:?}");
        }
    }

    #[tokio::test]
    async fn the_readers_are_read_only_with_the_same_cache() {
        let dir = TempDir::new("readers");
        let layout = Layout::new(dir.path());
        let _writer = open_writer(&layout, None).unwrap();
        let readers = Readers::open(&layout.db(), READERS).unwrap();
        let (cache, write) = readers
            .read(|conn| {
                Ok((
                    pragma(conn, "cache_size"),
                    conn.execute("INSERT INTO meta (key, value) VALUES ('x', x'00')", []),
                ))
            })
            .await
            .unwrap();
        assert_eq!(cache, "-512");
        assert!(write.is_err(), "a reader cannot write");
    }

    /// The read calls the writer thread has made.
    #[cfg(target_os = "linux")]
    async fn writer_reads(store: &Store) -> u64 {
        let count = |_: &Connection| {
            let io = std::fs::read_to_string("/proc/thread-self/io").unwrap();
            let calls = io.lines().find_map(|line| line.strip_prefix("syscr: "));
            Ok(calls.unwrap().parse().unwrap())
        };
        store.sql(count).await.unwrap()
    }

    /// Every page asks when an indexer began to fail, for as long as it fails, among 90 days of
    /// events of busy ones: it reads few of them, whichever way the indexer fails.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn when_an_indexer_began_to_fail_is_read_from_few_events_however_long_it_has_failed() {
        let dir = TempDir::new("failing-reads");
        let lock = DataDirLock::acquire(dir.path()).unwrap();
        let store = Store::open(lock).unwrap();
        // Indexers 1 to 4 answer all the while. 5 answered until 20,000 and failed now and then
        // since, 6 never answered, 7 failed once at 20,001 and was not asked again, and 8 began to
        // fail at the end.
        let fill = |conn: &Connection| {
            conn.execute_batch(
                "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 60000), \
                 one(id) AS (VALUES (1), (2), (3), (4), (5), (6), (7), (8)), \
                 asked(id, at, ok) AS (SELECT id, i, CASE id WHEN 5 THEN i <= 20000 WHEN 6 THEN 0 \
                     WHEN 7 THEN i <= 20000 WHEN 8 THEN i <= 59980 ELSE 1 END \
                   FROM n CROSS JOIN one ON i % 8 = id - 1) \
                 INSERT INTO indexer_event (indexer_id, at, kind, ok, millis, user_agent) \
                   SELECT id, at, CASE WHEN at % 3 THEN 'rss' ELSE 'query' END, ok, 120, 'fusenet' \
                   FROM asked WHERE ok OR id = 8 OR at % 1000 = id - 1 AND (id <> 7 OR at < 21000) \
                   ORDER BY at;",
            )?;
            Ok(())
        };
        store.sql(fill).await.unwrap();
        let now = Timestamp::from_secs(60_000);
        for (indexer, first, last) in [
            (5, 20_004, 59_004),
            (6, 5, 59_005),
            (7, 20_006, 20_006),
            (8, 59_983, 59_999),
        ] {
            let before = writer_reads(&store).await;
            let span = store
                .sql(move |conn| events::failure_span(conn, indexer, now))
                .await;
            assert_eq!(
                span.unwrap(),
                Some(FailureSpan { first, last }),
                "{indexer}"
            );
            let reads = writer_reads(&store).await - before;
            assert!(reads < 100, "{reads} reads for indexer {indexer}");
        }
    }

    /// The step of every minute looks for the episodes that are due among those that are missing. By
    /// an index of every episode it reads a page of the table for each one, wherever it is.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn what_is_due_is_found_with_no_read_for_each_episode_that_is_here() {
        let dir = TempDir::new("due-reads");
        let lock = DataDirLock::acquire(dir.path()).unwrap();
        let store = Store::open(lock).unwrap();
        let fill = |conn: &Connection| {
            conn.execute_batch(
                "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 200) \
                 INSERT INTO series (id, tvmaze, title, status, folder, resolution, monitored, added) \
                   SELECT i, i, 'Show ' || i, 'Running', 'Show ' || i, '1080p', 1, 1 FROM n; \
                 WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n WHERE i < 9999) \
                 INSERT INTO episode (series, tvmaze, season, number, title, aired, monitored, file) \
                   SELECT i / 50 + 1, i, 1, i % 50 + 1, 'Episode ' || i, (i % 50) * 604800 + i / 50, 1, \
                     CASE WHEN i % 100 THEN 'Show/Season 01/Show - S01E01 - ' || i || '.mkv' END FROM n;",
            )?;
            Ok(())
        };
        store.sql(fill).await.unwrap();
        let before = writer_reads(&store).await;
        let now = Timestamp::from_secs(60 * 604_800);
        assert_eq!(
            store.queue_due_series_searches(now, 500).await.unwrap(),
            100
        );
        let reads = writer_reads(&store).await - before;
        assert!(reads < 1_000, "{reads} reads for 100 of 10,000 episodes");
    }
}
