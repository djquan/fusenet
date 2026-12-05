//! The `job` table: the one place that moves a [`JobRow`] to and from its columns, the writes that
//! start a job's life, and the reads of the queue.
//!
//! Every later change to a row goes through [`apply`]: read the row, run one of the moves of
//! `domain::lifecycle` on it, write it back. The writer thread runs a command inside one
//! transaction, so the row cannot change between the read and the write.

use std::sync::LazyLock;

use rusqlite::types::{ToSql, Value};
use rusqlite::{Connection, OptionalExtension, Row, params_from_iter};

use super::{StagedNzb, StoreError, history, target};
use crate::domain::{
    CategoryName, FetchUrl, Fetched, HoldKind, JobColumns, JobRow, NzoId, Phase, PhaseKind, Pp,
    Priority, QueueState, Source, Target, Timestamp, WrongStage,
};

/// A job to add: everything the table needs for a row that is waiting in the queue.
#[derive(Debug)]
pub struct NewJob {
    /// The id the client will know the job by. [`NzoId::generate`] makes one.
    pub nzo_id: NzoId,
    /// The name shown in the queue.
    pub name: String,
    /// The category the job picked, `*` when none.
    pub category: CategoryName,
    /// The priority after the category's default was applied.
    pub priority: Priority,
    /// How far post-processing goes.
    pub pp: Pp,
    /// Whether the job starts paused.
    pub paused: bool,
    /// The passwords to try on an encrypted archive, in order.
    pub passwords: Vec<String>,
    /// How the job came to be.
    pub source: Source,
    /// The folder the job asks for. The writer gives it the first free one at or after this
    /// name, so the folder the row ends with can be `name.1`.
    pub target: Target,
    /// The sum of the NZB's segment sizes.
    pub bytes_total: u64,
    /// The number of files in the NZB.
    pub files_total: u32,
    /// When the job was added.
    pub added: Timestamp,
    /// The NZB file, staged by [`Store::stage`](super::Store::stage).
    pub nzb: StagedNzb,
}

impl NewJob {
    fn row(&self, target: Target) -> JobRow {
        JobRow {
            nzo_id: self.nzo_id.clone(),
            name: self.name.clone(),
            category: self.category.clone(),
            priority: self.priority,
            paused: self.paused,
            position: 0,
            pp: self.pp,
            passwords: self.passwords.clone(),
            source: self.source.clone(),
            release: None,
            bytes_total: self.bytes_total,
            bytes_done: 0,
            files_total: self.files_total,
            strikes: 0,
            added: self.added,
            first_submit: None,
            archived: false,
            phase: Phase::Queued {
                nzb: Fetched {
                    content: self.nzb.content(),
                    target,
                },
                state: QueueState::Waiting,
            },
        }
    }
}

/// An `addurl` job to add: a row that is grabbing, because its NZB is not fetched yet.
#[derive(Debug)]
pub struct NewGrab {
    /// The id the client will know the job by.
    pub nzo_id: NzoId,
    /// The name shown in the queue until the NZB brings its own.
    pub name: String,
    /// The category the job picked, `*` when none.
    pub category: CategoryName,
    /// The priority after the category's default was applied.
    pub priority: Priority,
    /// How far post-processing goes.
    pub pp: Pp,
    /// Whether the job starts paused.
    pub paused: bool,
    /// The passwords to try on an encrypted archive, in order.
    pub passwords: Vec<String>,
    /// The URL with the values of key-bearing parameters blanked: what the queue and history show.
    pub shown_url: String,
    /// The real URL, which the fetch needs and nothing else may print.
    pub fetch_url: FetchUrl,
    /// When the job was added, and when the first try is due.
    pub added: Timestamp,
}

impl NewGrab {
    fn row(&self) -> JobRow {
        JobRow {
            nzo_id: self.nzo_id.clone(),
            name: self.name.clone(),
            category: self.category.clone(),
            priority: self.priority,
            paused: self.paused,
            position: 0,
            pp: self.pp,
            passwords: self.passwords.clone(),
            source: Source::Url {
                url: self.shown_url.clone(),
            },
            release: None,
            bytes_total: 0,
            bytes_done: 0,
            files_total: 0,
            strikes: 0,
            added: self.added,
            first_submit: None,
            archived: false,
            phase: Phase::Grabbing {
                url: self.fetch_url.clone(),
                attempts: 0,
                next_try: self.added,
            },
        }
    }
}

/// The NZB a grabbing job fetched, to turn it into a waiting one.
#[derive(Debug)]
pub struct Fetch {
    /// The NZB file, staged by [`Store::stage`](super::Store::stage).
    pub nzb: StagedNzb,
    /// The job's name from now on: the one it had, or the NZB's own.
    pub name: String,
    /// The folder the job asks for, resolved now that the name is known. The writer gives it the
    /// first free one at or after this name.
    pub target: Target,
    /// The sum of the NZB's segment sizes.
    pub bytes_total: u64,
    /// The number of files in the NZB.
    pub files_total: u32,
}

/// The table's columns, once: the field list of [`JobColumns`] read from a row and bound to a
/// statement by name, so a column cannot be read in one place and forgotten in another.
macro_rules! job_columns {
    ($($field:ident),+ $(,)?) => {
        const NAMES: &[&str] = &[$(stringify!($field)),+];

        fn read_columns(row: &Row<'_>) -> rusqlite::Result<JobColumns> {
            Ok(JobColumns { $($field: row.get(stringify!($field))?),+ })
        }

        fn bound(columns: &JobColumns) -> Vec<(&'static str, &dyn ToSql)> {
            vec![$((concat!(":", stringify!($field)), &columns.$field as &dyn ToSql)),+]
        }
    };
}

job_columns!(
    nzo_id,
    content,
    name,
    output_dir,
    folder,
    category,
    priority,
    paused,
    position,
    pp,
    passwords,
    source,
    source_name,
    fetch_url,
    fetch_credential,
    grab_origin,
    release_id,
    release_indexer,
    release_title,
    grab_attempts,
    next_try,
    hold,
    hold_needed,
    hold_path,
    hold_since,
    strikes,
    bytes_total,
    bytes_done,
    files_total,
    added,
    phase,
    first_submit,
    post_step,
    post_input,
    outcome,
    fail_kind,
    fail_message,
    storage,
    finished,
    download_secs,
    postproc_secs,
    bytes_fetched,
    stage_log,
    archived,
    journal_untrusted,
);

/// The position a new job gets: after every job that is not finished.
const LAST: &str = "(SELECT COALESCE(MAX(position), 0) + 1 FROM job WHERE phase != 'finished')";

static SELECT: LazyLock<String> = LazyLock::new(|| format!("SELECT {} FROM job", NAMES.join(", ")));

static INSERT: LazyLock<String> = LazyLock::new(|| {
    let values: Vec<String> = NAMES
        .iter()
        .map(|name| {
            if *name == "position" {
                LAST.to_owned()
            } else {
                format!(":{name}")
            }
        })
        .collect();
    format!(
        "INSERT INTO job ({}) VALUES ({})",
        NAMES.join(", "),
        values.join(", ")
    )
});

static UPDATE: LazyLock<String> = LazyLock::new(|| {
    let sets: Vec<String> = NAMES
        .iter()
        .filter(|name| **name != "nzo_id")
        .map(|name| format!("{name} = :{name}"))
        .collect();
    format!("UPDATE job SET {} WHERE nzo_id = :nzo_id", sets.join(", "))
});

fn parse(columns: JobColumns) -> Result<JobRow, StoreError> {
    let nzo_id = columns.nzo_id.clone();
    JobRow::from_columns(columns).map_err(|source| StoreError::CorruptRow { nzo_id, source })
}

fn rows(conn: &Connection, tail: &str, args: Vec<Value>) -> Result<Vec<JobRow>, StoreError> {
    conn.prepare(&format!("{} {tail}", *SELECT))?
        .query_map(params_from_iter(args), read_columns)?
        .map(|columns| parse(columns?))
        .collect()
}

/// Writes a job as the last of the queue, whatever `row.position` says. A taken id is
/// [`StoreError::DuplicateNzoId`].
pub(super) fn insert(conn: &Connection, row: &JobRow) -> Result<(), StoreError> {
    let columns = row.columns()?;
    let params: Vec<_> = bound(&columns)
        .into_iter()
        .filter(|(name, _)| *name != ":position")
        .collect();
    conn.prepare(&INSERT)?
        .execute(params.as_slice())
        .map_err(|error| match error {
            rusqlite::Error::SqliteFailure(failure, _)
                if failure.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE =>
            {
                StoreError::DuplicateNzoId(row.nzo_id.clone())
            }
            other => other.into(),
        })?;
    Ok(())
}

/// The jobs `conditions` select, with its own `WHERE`, order and limit already in it.
pub(super) fn rows_where(
    conn: &Connection,
    conditions: &str,
    args: Vec<Value>,
) -> Result<Vec<JobRow>, StoreError> {
    rows(conn, &format!("WHERE {conditions}"), args)
}

/// Adds the job in the first free folder at or after the one it asked for, and says which.
pub(super) fn add(conn: &Connection, job: &NewJob) -> Result<Target, StoreError> {
    let target = target::free(conn, &job.target, None)?;
    insert(conn, &job.row(target.clone()))?;
    Ok(target)
}

pub(super) fn add_grab(conn: &Connection, grab: &NewGrab) -> Result<(), StoreError> {
    insert(conn, &grab.row())
}

fn update(conn: &Connection, row: &JobRow) -> Result<(), StoreError> {
    let columns = row.columns()?;
    let changed = conn.prepare(&UPDATE)?.execute(bound(&columns).as_slice())?;
    if changed == 1 {
        Ok(())
    } else {
        Err(StoreError::NoSuchJob(row.nzo_id.clone()))
    }
}

/// Reads the job, runs `change` on it, and writes it back. A job that is not there is
/// [`StoreError::NoSuchJob`], and one that `change` refuses is [`StoreError::JobMoved`], with
/// nothing written either way. A change that touches what history shows counts as a change of
/// history.
pub(super) fn apply<T>(
    conn: &Connection,
    id: &NzoId,
    change: impl FnOnce(&mut JobRow) -> Result<T, WrongStage>,
) -> Result<T, StoreError> {
    let mut row = by_nzo_id(conn, id)?.ok_or_else(|| StoreError::NoSuchJob(id.clone()))?;
    let was_in_history = row.in_history();
    let value = change(&mut row).map_err(|wrong| moved(id, wrong))?;
    update(conn, &row)?;
    if was_in_history || row.in_history() {
        history::touch(conn)?;
    }
    Ok(value)
}

pub(super) fn moved(id: &NzoId, wrong: WrongStage) -> StoreError {
    StoreError::JobMoved {
        nzo_id: id.clone(),
        wanted: wrong.wanted,
        found: wrong.found,
    }
}

/// Removes the job's row. `false` when there was none.
pub(super) fn delete(conn: &Connection, id: &NzoId) -> Result<bool, StoreError> {
    let removed = conn
        .prepare("DELETE FROM job WHERE nzo_id = ?1")?
        .execute([id.as_str()])?;
    Ok(removed == 1)
}

pub(super) fn by_nzo_id(conn: &Connection, id: &NzoId) -> Result<Option<JobRow>, StoreError> {
    conn.prepare(&format!("{} WHERE nzo_id = ?1", *SELECT))?
        .query_row([id.as_str()], read_columns)
        .optional()?
        .map(parse)
        .transpose()
}

const DISPATCH_ORDER: &str = "ORDER BY priority DESC, position, id";

/// The jobs that are not finished, in the order the dispatcher runs them: highest priority
/// first, then by position, then by when they were added.
pub(super) fn queue(conn: &Connection, start: u32, limit: u32) -> Result<Vec<JobRow>, StoreError> {
    rows(
        conn,
        &format!("WHERE phase != 'finished' {DISPATCH_ORDER} LIMIT ?1 OFFSET ?2"),
        vec![Value::from(i64::from(limit)), Value::from(i64::from(start))],
    )
}

/// The jobs in any of `phases`, in dispatch order.
pub(super) fn in_phases(
    conn: &Connection,
    phases: &[PhaseKind],
) -> Result<Vec<JobRow>, StoreError> {
    if phases.is_empty() {
        return Ok(Vec::new());
    }
    let marks = vec!["?"; phases.len()].join(", ");
    rows(
        conn,
        &format!("WHERE phase IN ({marks}) {DISPATCH_ORDER}"),
        phases
            .iter()
            .map(|phase| Value::from(phase.as_str().to_owned()))
            .collect(),
    )
}

/// The jobs held for `cause`, in dispatch order.
pub(super) fn held_for(conn: &Connection, cause: HoldKind) -> Result<Vec<JobRow>, StoreError> {
    rows(
        conn,
        &format!("WHERE phase = 'held' AND hold = ?1 {DISPATCH_ORDER}"),
        vec![Value::from(cause.as_str().to_owned())],
    )
}

/// Failed jobs that still have an NZB and whose journal is not yet marked untrusted.
pub(super) fn trusting_failures(conn: &Connection) -> Result<Vec<JobRow>, StoreError> {
    rows(
        conn,
        "WHERE phase = 'finished' AND outcome = 'failed' AND content IS NOT NULL \
         AND journal_untrusted = 0",
        Vec::new(),
    )
}

/// How many jobs that are not finished run before this one.
pub(super) fn queue_index(conn: &Connection, id: &NzoId) -> Result<u64, StoreError> {
    let ahead: i64 = conn
        .prepare(
            "SELECT COUNT(*) FROM job AS other, job AS mine \
             WHERE mine.nzo_id = ?1 AND other.phase != 'finished' AND \
             (other.priority > mine.priority OR (other.priority = mine.priority AND \
             (other.position < mine.position OR \
             (other.position = mine.position AND other.id < mine.id))))",
        )?
        .query_row([id.as_str()], |row| row.get(0))?;
    Ok(u64::try_from(ahead).unwrap_or(0))
}

/// The lowest and highest position of the jobs that are not finished, or 0 and 0 when there are
/// none.
pub(super) fn position_range(conn: &Connection) -> Result<(i64, i64), StoreError> {
    Ok(conn
        .prepare(
            "SELECT COALESCE(MIN(position), 0), COALESCE(MAX(position), 0) \
             FROM job WHERE phase != 'finished'",
        )?
        .query_row([], |row| Ok((row.get(0)?, row.get(1)?)))?)
}

/// Whether a job other than `row` has its target, with the folder compared without regard to
/// case, as the engine's name registry does.
pub(super) fn target_shared(conn: &Connection, row: &JobRow) -> Result<bool, StoreError> {
    let Some(nzb) = row.nzb() else {
        return Ok(false);
    };
    let Some(output_dir) = nzb.target.output_dir.to_str() else {
        return Ok(false);
    };
    Ok(conn
        .prepare(
            "SELECT EXISTS (SELECT 1 FROM job WHERE nzo_id != ?1 AND output_dir = ?2 \
             AND folder = ?3 COLLATE NOCASE)",
        )?
        .query_row(
            (row.nzo_id.as_str(), output_dir, nzb.target.folder.as_str()),
            |found| found.get(0),
        )?)
}

/// Whether a job other than `row` that is not finished has its NZB.
pub(super) fn content_shared(conn: &Connection, row: &JobRow) -> Result<bool, StoreError> {
    let Some(nzb) = row.nzb() else {
        return Ok(false);
    };
    Ok(conn
        .prepare(
            "SELECT EXISTS (SELECT 1 FROM job WHERE nzo_id != ?1 AND content = ?2 \
             AND phase != 'finished')",
        )?
        .query_row(
            (row.nzo_id.as_str(), nzb.content.as_bytes().as_slice()),
            |found| found.get(0),
        )?)
}

/// Whether any job, in any stage and archived or not, has this NZB.
pub(super) fn has_content(conn: &Connection, content: &fusenet::JobId) -> Result<bool, StoreError> {
    Ok(conn
        .prepare("SELECT EXISTS (SELECT 1 FROM job WHERE content = ?1)")?
        .query_row([content.as_bytes().as_slice()], |found| found.get(0))?)
}

/// Writes `columns` as they are, in no order: the unit tests of the table and of the shapes use
/// it to see what the table takes.
#[cfg(test)]
pub(super) fn insert_columns(conn: &Connection, columns: &JobColumns) -> rusqlite::Result<usize> {
    let values: Vec<String> = NAMES.iter().map(|name| format!(":{name}")).collect();
    conn.prepare(&format!(
        "INSERT INTO job ({}) VALUES ({})",
        NAMES.join(", "),
        values.join(", ")
    ))?
    .execute(bound(columns).as_slice())
}

#[cfg(test)]
mod tests;
