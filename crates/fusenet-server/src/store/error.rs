use std::io;

use crate::domain::{NzoId, PauseError, PhaseKind, RowError, Unrepresentable};

/// Why a store call failed.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// SQLite refused a statement.
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),
    /// A file or directory under the data directory could not be read, written or synced.
    #[error("io: {0}")]
    Io(#[from] io::Error),
    /// A job with this id is already stored. Ids are random, so a caller makes a new one and adds
    /// again.
    #[error("a job with the id {0} already exists")]
    DuplicateNzoId(NzoId),
    /// A value the database cannot hold: a path that is not UTF-8, a size past `i64::MAX`.
    #[error("{0} cannot be stored")]
    Unrepresentable(&'static str),
    /// This movie or one of the episodes is being filed by hand.
    #[error("a manual import is pending for this title")]
    ImportPending,
    /// No job has this id, so a move on it had nothing to move.
    #[error("no job has the id {0}")]
    NoSuchJob(NzoId),
    /// The job is not where the caller left it: the move needs `wanted` and the row is `found`.
    /// Nothing was written. The caller read the row before, so it is stale: read it again.
    #[error("job {nzo_id} is {}, and this move needs {wanted}", .found.as_str())]
    JobMoved {
        /// The job.
        nzo_id: NzoId,
        /// The stage the move needs, in words.
        wanted: &'static str,
        /// The stage the row is in.
        found: PhaseKind,
    },
    /// A stored job is not a job any stage writes. Something other than this server changed the
    /// database, or a bug wrote it.
    #[error("the stored job {nzo_id} is not valid: {source}")]
    CorruptRow {
        /// The row's id, as stored.
        nzo_id: String,
        /// What is wrong with it.
        source: RowError,
    },
    /// The stored global pause is not a pause.
    #[error(transparent)]
    CorruptPause(#[from] PauseError),
    /// The writer could not put the database in WAL mode, which every durability promise here
    /// rests on. SQLite answers with the mode it kept, typically on a filesystem that cannot
    /// share memory between processes.
    #[error("the database would not enter WAL mode and stays in {0} mode")]
    NotWal(String),
    /// The command's transaction did not commit, so nothing it asked for happened. The text is
    /// SQLite's.
    #[error("the transaction did not commit: {0}")]
    NotCommitted(String),
    /// The store's writer has stopped, after `shutdown` or a panic. A read still works.
    #[error("the store has stopped")]
    Closed,
    /// The database was written by a newer fusenet than this one.
    #[error(
        "the database is at schema version {found}, and this fusenet reads up to {supported}; \
         run a newer fusenet, or restore a backup from the data directory's backups/"
    )]
    SchemaTooNew {
        /// The version the file says.
        found: u32,
        /// The newest version this build knows.
        supported: u32,
    },
}

impl From<Unrepresentable> for StoreError {
    fn from(error: Unrepresentable) -> Self {
        Self::Unrepresentable(error.0)
    }
}
