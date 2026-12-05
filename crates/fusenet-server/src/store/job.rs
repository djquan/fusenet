//! The `job` table: what an add writes, and the rows a queue poll or a lookup reads back.

use fusenet::JobId;
use rusqlite::types::Type;
use rusqlite::{Connection, OptionalExtension, Row, named_params};

use super::{StagedNzb, StoreError};
use crate::domain::{CategoryName, NzoId, PhaseKind, Pp, Priority, Source, Target, Timestamp};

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
    /// Where the job's folder goes.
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

/// A job row as stored, with its columns parsed into domain types. It holds the columns a queue
/// poll and a lookup need; the columns of holds, outcomes and post-processing steps join it with
/// the commands that write them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredJob {
    /// The job's id.
    pub nzo_id: NzoId,
    /// The id of its NZB; `None` while the job is still being grabbed.
    pub content: Option<JobId>,
    /// The name shown in the queue.
    pub name: String,
    /// The category, `*` when none.
    pub category: CategoryName,
    /// The priority.
    pub priority: Priority,
    /// Whether the job is paused.
    pub paused: bool,
    /// The order within a priority: smaller runs first.
    pub position: i64,
    /// How far post-processing goes.
    pub pp: Pp,
    /// The passwords to try, in order.
    pub passwords: Vec<String>,
    /// How the job came to be.
    pub source: Source,
    /// Where the job's folder goes; `None` while the job is still being grabbed.
    pub target: Option<Target>,
    /// The size of the NZB's articles, in bytes.
    pub bytes_total: u64,
    /// How much of it was fetched when the job last stopped.
    pub bytes_done: u64,
    /// The number of files in the NZB.
    pub files_total: u32,
    /// Ends in a row with one hold cause and no new bytes.
    pub strikes: u8,
    /// When the job was added.
    pub added: Timestamp,
    /// When the dispatcher first submitted it.
    pub first_submit: Option<Timestamp>,
    /// Which stage of its life the job is in.
    pub phase: PhaseKind,
}

pub(super) fn insert(conn: &Connection, job: &NewJob) -> Result<(), StoreError> {
    let too_big = |field| StoreError::Unrepresentable(field);
    let output_dir = job
        .target
        .output_dir
        .to_str()
        .ok_or(too_big("the output directory"))?;
    let bytes_total = i64::try_from(job.bytes_total).map_err(|_| too_big("bytes_total"))?;
    let passwords = serde_json::to_string(&job.passwords).map_err(|_| too_big("the passwords"))?;
    let source = job.source.columns();
    conn.prepare(
        "INSERT INTO job (nzo_id, content, name, output_dir, folder, category, priority, paused, \
         position, pp, passwords, source, source_name, grab_origin, bytes_total, files_total, \
         added, phase) \
         VALUES (:nzo_id, :content, :name, :output_dir, :folder, :category, :priority, :paused, \
         (SELECT COALESCE(MAX(position), 0) + 1 FROM job WHERE phase != 'finished'), \
         :pp, :passwords, :source, :source_name, :grab_origin, :bytes_total, :files_total, \
         :added, 'waiting')",
    )?
    .execute(named_params! {
        ":nzo_id": job.nzo_id.as_str(),
        ":content": job.nzb.content().as_bytes().as_slice(),
        ":name": job.name,
        ":output_dir": output_dir,
        ":folder": job.target.folder,
        ":category": job.category.as_str(),
        ":priority": job.priority.number(),
        ":paused": job.paused,
        ":pp": job.pp.number(),
        ":passwords": passwords,
        ":source": source.kind,
        ":source_name": source.name.as_deref(),
        ":grab_origin": source.grab_origin,
        ":bytes_total": bytes_total,
        ":files_total": job.files_total,
        ":added": job.added.secs(),
    })
    .map_err(|error| match error {
        rusqlite::Error::SqliteFailure(failure, _)
            if failure.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE =>
        {
            StoreError::DuplicateNzoId(job.nzo_id.clone())
        }
        other => other.into(),
    })?;
    Ok(())
}

const COLUMNS: &str = "nzo_id, content, name, output_dir, folder, category, priority, paused, \
                       position, pp, passwords, source, source_name, grab_origin, bytes_total, \
                       bytes_done, files_total, strikes, added, first_submit, phase";

pub(super) fn by_nzo_id(conn: &Connection, id: &NzoId) -> Result<Option<StoredJob>, StoreError> {
    Ok(conn
        .prepare(&format!("SELECT {COLUMNS} FROM job WHERE nzo_id = ?1"))?
        .query_row([id.as_str()], parse)
        .optional()?)
}

/// The jobs that are not finished, in the order the dispatcher runs them: highest priority
/// first, then by position.
pub(super) fn queue(
    conn: &Connection,
    start: u32,
    limit: u32,
) -> Result<Vec<StoredJob>, StoreError> {
    Ok(conn
        .prepare(&format!(
            "SELECT {COLUMNS} FROM job WHERE phase != 'finished' \
             ORDER BY priority DESC, position LIMIT ?1 OFFSET ?2"
        ))?
        .query_map([limit, start], parse)?
        .collect::<Result<_, _>>()?)
}

/// The text of a column this code cannot make sense of.
#[derive(Debug, thiserror::Error)]
#[error("the stored {0} is not valid")]
struct BadColumn(&'static str);

fn bad(index: usize, kind: Type, column: &'static str) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(index, kind, Box::new(BadColumn(column)))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn parse(row: &Row<'_>) -> rusqlite::Result<StoredJob> {
    let nzo_id =
        NzoId::parse(&row.get::<_, String>(0)?).ok_or_else(|| bad(0, Type::Text, "nzo_id"))?;
    let content = row
        .get::<_, Option<Vec<u8>>>(1)?
        .map(|blob| JobId::from_hex(&hex(&blob)))
        .map(|id| id.ok_or_else(|| bad(1, Type::Blob, "content")))
        .transpose()?;
    let target = match (
        row.get::<_, Option<String>>(3)?,
        row.get::<_, Option<String>>(4)?,
    ) {
        (Some(output_dir), Some(folder)) => Some(Target {
            output_dir: output_dir.into(),
            folder,
        }),
        (None, None) => None,
        _ => return Err(bad(3, Type::Text, "output_dir and folder")),
    };
    let category =
        CategoryName::new(&row.get::<_, String>(5)?).map_err(|_| bad(5, Type::Text, "category"))?;
    let priority =
        Priority::from_number(row.get(6)?).ok_or_else(|| bad(6, Type::Integer, "priority"))?;
    let pp = Pp::from_number(row.get(9)?).ok_or_else(|| bad(9, Type::Integer, "pp"))?;
    let passwords = serde_json::from_str(&row.get::<_, String>(10)?)
        .map_err(|_| bad(10, Type::Text, "passwords"))?;
    let source = Source::from_columns(
        &row.get::<_, String>(11)?,
        row.get::<_, Option<String>>(12)?.as_deref(),
        row.get::<_, Option<String>>(13)?.as_deref(),
    )
    .ok_or_else(|| bad(11, Type::Text, "source"))?;
    let phase =
        PhaseKind::parse(&row.get::<_, String>(20)?).ok_or_else(|| bad(20, Type::Text, "phase"))?;
    Ok(StoredJob {
        nzo_id,
        content,
        name: row.get(2)?,
        category,
        priority,
        paused: row.get(7)?,
        position: row.get(8)?,
        pp,
        passwords,
        source,
        target,
        bytes_total: u64::try_from(row.get::<_, i64>(14)?)
            .map_err(|_| bad(14, Type::Integer, "bytes_total"))?,
        bytes_done: u64::try_from(row.get::<_, i64>(15)?)
            .map_err(|_| bad(15, Type::Integer, "bytes_done"))?,
        files_total: u32::try_from(row.get::<_, i64>(16)?)
            .map_err(|_| bad(16, Type::Integer, "files_total"))?,
        strikes: u8::try_from(row.get::<_, i64>(17)?)
            .map_err(|_| bad(17, Type::Integer, "strikes"))?,
        added: Timestamp::from_secs(row.get(18)?),
        first_submit: row.get::<_, Option<i64>>(19)?.map(Timestamp::from_secs),
        phase,
    })
}
