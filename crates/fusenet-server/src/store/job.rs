//! The `job` table: the one place that moves a [`JobRow`] to and from its columns, the writes that
//! start a job's life, and the reads of the queue.
//!
//! Every later change to a row goes through [`Changes::apply`]: read the row, run one of the moves of
//! `domain::lifecycle` on it, write it back. The writer thread runs a command inside one
//! transaction, so the row cannot change between the read and the write.

use std::collections::HashSet;
use std::sync::LazyLock;

use rusqlite::types::{ToSql, Value};
use rusqlite::{Connection, OptionalExtension, Row, Statement, params_from_iter};

use fusenet_config::NoDupes;

use super::{StagedNzb, StoreError, dupes, history, narrate, notices, target};
use crate::domain::{
    CategoryName, DUPLICATE_MESSAGE, FailKind, Failure, FetchUrl, Fetched, HoldKind, JobColumns,
    JobRow, NzoId, Phase, PhaseKind, Pp, Priority, QueueState, ReleaseLink, ScriptName, Source,
    Target, Timestamp, Verdict, WrongStage, judge,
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
    /// The script the job runs once its files are in place.
    pub script: Option<ScriptName>,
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
    /// What to do with the job if it duplicates another (HP14).
    pub dupes: NoDupes,
    /// The NZB file, staged by [`Store::stage`](super::Store::stage).
    pub nzb: StagedNzb,
}

/// The release a job is grabbed as, written in the commit that adds the job.
#[derive(Debug)]
pub struct JobRelease {
    /// What the job's row names.
    pub link: ReleaseLink,
    /// The copies of the release that a job that is not finished must not have already: when one
    /// does, nothing is added and the add answers with that job. A grab that always adds a job
    /// names none.
    pub once_of: Vec<i64>,
}

/// What an add came to. The folder is the one the job got, which can be `name.1`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Added {
    /// The job is in the queue, labelled and paused as the policy for a duplicate says.
    Queued(Target),
    /// The job is in history as failed, because it duplicates a completed one and `no_dupes` is
    /// `fail`. It keeps its NZB, so a retry can run it.
    Failed(Target),
    /// `no_dupes` is `discard` and the job duplicates a completed one: nothing was written.
    Discarded,
    /// This job, which is not finished, has one of the copies [`JobRelease::once_of`] names:
    /// nothing was written.
    Existing(NzoId),
}

impl Added {
    /// The folder the job got, unless nothing was added.
    pub fn target(&self) -> Option<&Target> {
        match self {
            Self::Queued(target) | Self::Failed(target) => Some(target),
            Self::Discarded | Self::Existing(_) => None,
        }
    }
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
            script: self.script.clone(),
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
            label: None,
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
    /// The script the job runs once its files are in place.
    pub script: Option<ScriptName>,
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
            script: self.script.clone(),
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
            label: None,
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
    /// The password the job's new name carried, if it carried one.
    pub password: Option<String>,
    /// What to do with the job if the NZB duplicates another job (HP14).
    pub dupes: NoDupes,
}

/// The table's columns, once: the field list of [`JobColumns`] read from a row by position, in the
/// order `SELECT` names them, and bound to a statement by name, so a column cannot be read in one
/// place and forgotten in another. A row is read by position because a name is a search of the
/// statement's column names, 47 times a row: it was most of the cost of reading a queue.
macro_rules! job_columns {
    ($($field:ident),+ $(,)?) => {
        const NAMES: &[&str] = &[$(stringify!($field)),+];

        fn read_columns(row: &Row<'_>) -> rusqlite::Result<JobColumns> {
            let mut at = 0;
            Ok(JobColumns { $($field: {
                at += 1;
                row.get(at - 1)?
            }),+ })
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
    script,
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
    script_started,
    outcome,
    fail_kind,
    fail_message,
    storage,
    storage_kind,
    finished,
    download_secs,
    postproc_secs,
    bytes_fetched,
    stage_log,
    script_line,
    script_log,
    archived,
    journal_untrusted,
    label,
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
    let mut row = JobRow::from_columns(columns)
        .map_err(|source| StoreError::CorruptRow { nzo_id, source })?;
    if let Source::Url { url } = &mut row.source {
        // Older stores may have displayed credentials that are now recognised.
        // Refresh only copies of the old display text, never the private fetch URL.
        let safe = crate::add::name::blank_url_keys(url);
        if safe != *url {
            if row.name == crate::add::name::grab_placeholder(url) {
                row.name = crate::add::name::grab_placeholder(&safe);
            }
            if let Phase::Finished(
                crate::domain::Outcome::Completed { report, .. }
                | crate::domain::Outcome::Failed {
                    report: Some(report),
                    ..
                },
            ) = &mut row.phase
                && let Some(source) = report.stage_log.first_mut()
                && source.name == "Source"
            {
                for line in &mut source.actions {
                    if line == url {
                        line.clone_from(&safe);
                    }
                }
            }
            *url = safe;
        }
    }
    Ok(row)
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

/// Include acknowledgement state only on a history read. It belongs
/// to this occurrence and is never part of a job written by the engine.
pub(super) fn history_rows(
    conn: &Connection,
    conditions: &str,
    args: Vec<Value>,
    dismissed: &mut std::collections::HashSet<NzoId>,
) -> Result<Vec<JobRow>, StoreError> {
    let sql = format!(
        "SELECT {}, dismissed_failure IS finished FROM job WHERE {conditions}",
        NAMES.join(", ")
    );
    conn.prepare(&sql)?
        .query_map(params_from_iter(args), |row| {
            Ok((read_columns(row)?, row.get::<_, bool>(NAMES.len())?))
        })?
        .map(|record| {
            let (columns, acknowledged) = record?;
            let job = parse(columns)?;
            if acknowledged {
                dismissed.insert(job.nzo_id.clone());
            }
            Ok(job)
        })
        .collect()
}

/// The jobs `conditions` select, with its own `WHERE`, order and limit already in it.
pub(super) fn rows_where(
    conn: &Connection,
    conditions: &str,
    args: Vec<Value>,
) -> Result<Vec<JobRow>, StoreError> {
    rows(conn, &format!("WHERE {conditions}"), args)
}

/// How a duplicate that `no_dupes` fails ends: in history, with SABnzbd's words and no run behind
/// it.
pub(super) fn duplicate_failure(finished: Timestamp) -> Failure {
    Failure {
        kind: FailKind::Duplicate,
        message: DUPLICATE_MESSAGE.to_owned(),
        storage: None,
        finished,
        report: None,
    }
}

/// What a verdict that keeps the job does to its row: the label, and the pause.
pub(super) fn mark(row: &mut JobRow, verdict: Verdict) {
    if let Verdict::Label { label, pause } = verdict {
        row.label = Some(label);
        row.paused |= pause;
    }
}

/// Adds the job in the first free folder at or after the one it asked for, linked to `release`,
/// unless a job that is not finished has the release already or `no_dupes` refuses it, and says
/// what came of it. Both are read in the same transaction that writes the job.
pub(super) fn add(
    conn: &Connection,
    job: &NewJob,
    release: Option<&JobRelease>,
) -> Result<Added, StoreError> {
    if let Some(release) = release
        && let Some(open) = open_job_of(conn, &release.once_of)?
    {
        return Ok(Added::Existing(open));
    }
    let found = dupes::find(conn, job.dupes, &job.name, job.nzb.content(), None)?;
    let verdict = judge(job.dupes, job.priority, found);
    if verdict == Verdict::Discard {
        return Ok(Added::Discarded);
    }
    let target = target::free(conn, &job.target, None)?;
    let mut row = job.row(target.clone());
    row.release = release.map(|release| release.link.clone());
    mark(&mut row, verdict);
    insert(conn, &row)?;
    narrate::added(&row);
    if verdict == Verdict::Fail {
        apply(conn, &row.nzo_id, |row| {
            row.fail(duplicate_failure(job.added))
        })?;
        return Ok(Added::Failed(target));
    }
    Ok(Added::Queued(target))
}

/// The oldest job that is not finished and was grabbed as one of the releases `ids`.
pub(super) fn open_job_of(conn: &Connection, ids: &[i64]) -> Result<Option<NzoId>, StoreError> {
    if ids.is_empty() {
        return Ok(None);
    }
    let ids = serde_json::to_string(ids).unwrap_or_default();
    let found: Option<String> = conn
        .prepare(
            "SELECT nzo_id FROM job WHERE release_id IN (SELECT value FROM json_each(?1)) \
             AND phase != 'finished' ORDER BY id LIMIT 1",
        )?
        .query_row([ids], |row| row.get(0))
        .optional()?;
    Ok(found.as_deref().and_then(NzoId::parse))
}

pub(super) fn add_grab(conn: &Connection, grab: &NewGrab) -> Result<(), StoreError> {
    let row = grab.row();
    insert(conn, &row)?;
    narrate::added(&row);
    Ok(())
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
    Changes::new(conn)?.apply(id, change)
}

/// The page reports a count. SABnzbd priority replies give the position
/// of the final requested job, even if the request also named it earlier.
pub(crate) struct EditedJobs {
    pub count: usize,
    pub last_position: Option<u64>,
}

/// Apply an edit to a selection in the same writer command. Skip jobs
/// that have left the queue. A write failure rolls back the whole command.
pub(super) fn apply_selected(
    conn: &Connection,
    ids: &[NzoId],
    mut change: impl FnMut(&mut JobRow) -> Result<(), WrongStage>,
) -> Result<EditedJobs, StoreError> {
    let mut changes = Changes::new(conn)?;
    let mut count = 0;
    let mut last = None;
    for id in ids {
        last = match changes.apply(id, &mut change) {
            Ok(()) => {
                count += 1;
                Some(id)
            }
            Err(StoreError::NoSuchJob(_) | StoreError::JobMoved { .. }) => None,
            Err(error) => return Err(error),
        };
    }
    Ok(EditedJobs {
        count,
        last_position: last.map(|id| queue_index(conn, id)).transpose()?,
    })
}

/// Keep both statements for the duration of one writer command. Each
/// move still reads the result of any earlier move in the transaction.
pub(super) struct Changes<'a> {
    conn: &'a Connection,
    read: Statement<'a>,
    write: Statement<'a>,
}

impl<'a> Changes<'a> {
    pub(super) fn new(conn: &'a Connection) -> Result<Self, StoreError> {
        Ok(Self {
            conn,
            read: select_one(conn)?,
            write: conn.prepare(&UPDATE)?,
        })
    }

    pub(super) fn apply<T>(
        &mut self,
        id: &NzoId,
        change: impl FnOnce(&mut JobRow) -> Result<T, WrongStage>,
    ) -> Result<T, StoreError> {
        let mut row =
            read_one(&mut self.read, id)?.ok_or_else(|| StoreError::NoSuchJob(id.clone()))?;
        let was_in_history = row.in_history();
        let before = row.phase.clone();
        let value = change(&mut row).map_err(|wrong| moved(id, wrong))?;
        let columns = row.columns()?;
        if self.write.execute(bound(&columns).as_slice())? != 1 {
            return Err(StoreError::NoSuchJob(id.clone()));
        }
        narrate::changed(&before, &row);
        notices::job_ended(self.conn, &before, &row)?;
        if was_in_history || row.in_history() {
            history::touch(self.conn)?;
        }
        Ok(value)
    }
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

fn select_one(conn: &Connection) -> rusqlite::Result<Statement<'_>> {
    conn.prepare(&format!("{} WHERE nzo_id = ?1", *SELECT))
}

pub(super) fn by_nzo_id(conn: &Connection, id: &NzoId) -> Result<Option<JobRow>, StoreError> {
    read_one(&mut select_one(conn)?, id)
}

fn read_one(read: &mut Statement<'_>, id: &NzoId) -> Result<Option<JobRow>, StoreError> {
    read.query_row([id.as_str()], read_columns)
        .optional()?
        .map(parse)
        .transpose()
}

const DISPATCH_ORDER: &str = "ORDER BY priority DESC, position, id";

/// A backup can pass SQLite's integrity check but still contain a job
/// the dispatcher cannot load. Decode one row at a time before restoring.
pub(super) fn check_queue(conn: &Connection) -> Result<(), StoreError> {
    let mut query = conn.prepare(&format!("{} WHERE phase != 'finished'", *SELECT))?;
    for columns in query.query_map([], read_columns)? {
        parse(columns?)?;
    }
    Ok(())
}

/// The jobs that are not finished, in the order the dispatcher runs them: highest priority
/// first, then by position, then by when they were added.
pub(super) fn queue(conn: &Connection, start: u32, limit: u32) -> Result<Vec<JobRow>, StoreError> {
    rows(
        conn,
        &format!("WHERE phase != 'finished' {DISPATCH_ORDER} LIMIT ?1 OFFSET ?2"),
        vec![Value::from(i64::from(limit)), Value::from(i64::from(start))],
    )
}

/// The jobs in any of `phases`, in dispatch order. A read without the finished phase says `phase
/// != 'finished'`, which lets it walk the queue's index and not the whole history.
pub(super) fn in_phases(
    conn: &Connection,
    phases: &[PhaseKind],
) -> Result<Vec<JobRow>, StoreError> {
    if phases.is_empty() {
        return Ok(Vec::new());
    }
    let marks = vec!["?"; phases.len()].join(", ");
    let queue = if phases.contains(&PhaseKind::Finished) {
        ""
    } else {
        "phase != 'finished' AND "
    };
    rows(
        conn,
        &format!("WHERE {queue}phase IN ({marks}) {DISPATCH_ORDER}"),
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
        &format!("WHERE phase != 'finished' AND phase = 'held' AND hold = ?1 {DISPATCH_ORDER}"),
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

/// Whether a job other than `?1` has the target `?2`, `?3`, or publishes into the folder `?4`.
///
/// Both halves search `job_target`. A folder or a path inside it sorts from `?4` up to, but not
/// including, `?4 || '0'`, since `'0'` is the byte after `'/'`. In that range, the paths that are
/// neither the folder nor inside it go on with a byte below `'/'`, so they sort before
/// `?4 || '/'`.
const TARGET_SHARED: &str = "SELECT \
     EXISTS (SELECT 1 FROM job WHERE nzo_id != ?1 \
     AND output_dir = ?2 AND folder = ?3 COLLATE NOCASE) \
     OR EXISTS (SELECT 1 FROM job WHERE nzo_id != ?1 \
     AND output_dir >= ?4 AND output_dir < ?4 || '0' \
     AND (output_dir = ?4 OR output_dir >= ?4 || '/'))";

/// Whether a job other than `row` has its target, with the folder compared without regard to
/// case, as the engine's name registry does, or publishes inside its folder.
pub(super) fn target_shared(conn: &Connection, row: &JobRow) -> Result<bool, StoreError> {
    let Some(nzb) = row.nzb() else {
        return Ok(false);
    };
    let Some(output_dir) = nzb.target.output_dir.to_str() else {
        return Ok(false);
    };
    let path = nzb.target.output_dir.join(&nzb.target.folder);
    let Some(folder) = path.to_str() else {
        return Ok(false);
    };
    Ok(conn.prepare(TARGET_SHARED)?.query_row(
        (
            row.nzo_id.as_str(),
            output_dir,
            nzb.target.folder.as_str(),
            folder,
        ),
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

/// The failed jobs, archived or not, that have the NZB `content`.
pub(super) fn failures_of(
    conn: &Connection,
    content: fusenet::JobId,
) -> Result<Vec<JobRow>, StoreError> {
    rows_where(
        conn,
        "content = ?1 AND outcome = 'failed'",
        vec![Value::from(content.as_bytes().to_vec())],
    )
}

/// Which of `contents` a job has, in any stage and archived or not.
pub(super) fn held_contents(
    conn: &Connection,
    contents: &[fusenet::JobId],
) -> Result<HashSet<fusenet::JobId>, StoreError> {
    let hex: Vec<String> = contents.iter().map(ToString::to_string).collect();
    let list = serde_json::to_string(&hex).unwrap_or_default();
    let mut statement = conn.prepare(
        "SELECT DISTINCT lower(hex(content)) FROM job \
         WHERE content IN (SELECT unhex(value) FROM json_each(?1))",
    )?;
    let held = statement
        .query_map([list], |row| row.get::<_, String>(0))?
        .filter_map(|hex| hex.map(|hex| fusenet::JobId::from_hex(&hex)).transpose())
        .collect::<Result<_, _>>()?;
    Ok(held)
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
