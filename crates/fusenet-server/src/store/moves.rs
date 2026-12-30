//! The moves of a job that touch more than the one row, or that give back what they removed:
//! retry, the bulk releases and marks, priority, and deletes. The one-row moves are
//! `job::apply` with a method of `domain::lifecycle`.

use std::path::Path;

use fusenet::JobId;
use fusenet_config::HistoryRetention;
use rusqlite::Connection;

use super::{StoreError, history, job, library, narrate};
use crate::domain::{HoldKind, JobRow, NzoId, Phase, Priority, Timestamp};

const SECONDS_PER_DAY: i64 = 86_400;

/// Where a job goes within its priority.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// Before every other job that is not finished.
    First,
    /// After every other job that is not finished.
    Last,
}

/// What a history row becomes when the user removes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Removal {
    /// The row is deleted for good.
    Delete,
    /// The row stays, hidden in history's archive, and its target still counts as taken.
    Archive,
}

/// A job a delete took out of its list, as it was, with what the caller needs to decide what to
/// remove from the disk. Removing files is the caller's: this only says what is safe to remove.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Removed {
    /// The row before it was removed.
    pub row: JobRow,
    /// Whether another row, in any stage and archived or not, has the same output directory and
    /// folder (the folder compared without regard to case), or an output directory inside that
    /// folder. The folder is not safe to remove then.
    pub target_shared: bool,
    /// Whether another job that is not finished has the same NZB, or, for a job that history let
    /// go of by its age or number, another failed one. A failed job's work directory is not safe
    /// to discard then.
    pub content_shared: bool,
}

/// Makes a new job of the failed `old` and removes `old`, in one transaction: no row is both
/// there and gone. The new row is last in the queue, and a `password` goes first in its list. A
/// grab of a show that names `old` goes with it (see [`follow_retry`]). A taken `new` is
/// [`StoreError::DuplicateNzoId`], and the old row is still there then.
pub(super) fn retry(
    conn: &Connection,
    old: &NzoId,
    new: NzoId,
    now: Timestamp,
    password: Option<&str>,
) -> Result<(), StoreError> {
    let (row, mut fresh) = retried(conn, old, new, now)?;
    if let Some(password) = password.filter(|password| !password.is_empty()) {
        fresh.passwords.retain(|have| have != password);
        fresh.passwords.insert(0, password.to_owned());
    }
    renew(conn, &row, &fresh)
}

/// The same for each `(old, new)` of `jobs`, in that order and in the one transaction of the
/// caller, and says the new ids. An `old` that is gone or is no failure is passed over. The links
/// among them are due a second apart, so that an indexer is not asked for all of them at once.
pub(super) fn retry_each(
    conn: &Connection,
    jobs: &[(NzoId, NzoId)],
    now: Timestamp,
    reviewed: Option<&history::ReviewedFailures>,
) -> Result<Vec<NzoId>, StoreError> {
    let mut made = Vec::with_capacity(jobs.len());
    let mut due = now.secs();
    for (old, new) in jobs {
        if let Some(review) = reviewed
            && !review.allows(conn, old)?
        {
            continue;
        }
        if super::manual::reserved(conn, old)? {
            continue;
        }
        let (row, mut fresh) = match retried(conn, old, new.clone(), now) {
            Ok(rows) => rows,
            Err(StoreError::NoSuchJob(_) | StoreError::JobMoved { .. }) => continue,
            Err(error) => return Err(error),
        };
        if let Phase::Grabbing { next_try, .. } = &mut fresh.phase {
            *next_try = Timestamp::from_secs(due);
            due = due.saturating_add(1);
        }
        renew(conn, &row, &fresh)?;
        made.push(fresh.nzo_id);
    }
    Ok(made)
}

/// The failed job `old`, and the job `new` that retries it.
fn retried(
    conn: &Connection,
    old: &NzoId,
    new: NzoId,
    now: Timestamp,
) -> Result<(JobRow, JobRow), StoreError> {
    let row = job::by_nzo_id(conn, old)?.ok_or_else(|| StoreError::NoSuchJob(old.clone()))?;
    let fresh = row
        .retried(new, now)
        .map_err(|wrong| job::moved(old, wrong))?;
    Ok((row, fresh))
}

/// Puts `fresh` in the place of the failed `row`.
fn renew(conn: &Connection, row: &JobRow, fresh: &JobRow) -> Result<(), StoreError> {
    let old = &row.nzo_id;
    job::delete(conn, old)?;
    job::insert(conn, fresh)?;
    library::follow_retry(conn, old, &fresh.nzo_id)?;
    narrate::retried(row, &fresh.nzo_id);
    history::touch(conn)
}

/// Takes every job held for `cause` back to waiting, in the position it had, and says which.
pub(super) fn release_holds(conn: &Connection, cause: HoldKind) -> Result<Vec<NzoId>, StoreError> {
    let mut released = Vec::new();
    for row in job::held_for(conn, cause)? {
        job::apply(conn, &row.nzo_id, JobRow::release)?;
        released.push(row.nzo_id);
    }
    Ok(released)
}

/// Marks the journal of every failed job that has an NZB untrusted, and says how many it marked.
pub(super) fn distrust_journals(conn: &rusqlite::Connection) -> Result<u64, StoreError> {
    let mut marked = 0;
    for row in job::trusting_failures(conn)? {
        job::apply(conn, &row.nzo_id, JobRow::distrust_journal)?;
        marked += 1;
    }
    Ok(marked)
}

/// Gives the job a priority. A job that already has it stays where it is. One that changes goes
/// before every job of its new priority if that is `Force`, and after them otherwise, as SABnzbd
/// places it. Says how many jobs now run before it.
pub(super) fn set_priority(
    conn: &Connection,
    id: &NzoId,
    priority: Priority,
) -> Result<u64, StoreError> {
    let range = job::position_range(conn)?;
    job::apply(conn, id, |row| {
        row.set_priority(priority, place_for(range, row, priority))
    })?;
    job::queue_index(conn, id)
}

/// Apply the same placement as individual changes in request order. Only
/// the end we extend matters for subsequent jobs at this same priority.
pub(super) fn set_priorities(
    conn: &Connection,
    ids: &[NzoId],
    priority: Priority,
) -> Result<job::EditedJobs, StoreError> {
    let mut range = job::position_range(conn)?;
    job::apply_selected(conn, ids, |row| {
        let position = place_for(range, row, priority);
        row.set_priority(priority, position)?;
        range = (range.0.min(position), range.1.max(position));
        Ok(())
    })
}

/// The position `row` takes when it takes `priority`, given the lowest and highest position of the
/// jobs that are not finished: where it is if it has the priority already, before every job if
/// the priority is `Force`, and after every job if not.
pub(super) fn place_for(range: (i64, i64), row: &JobRow, priority: Priority) -> i64 {
    let (first, last) = range;
    if row.priority == priority {
        row.position
    } else if priority == Priority::Force {
        first.saturating_sub(1)
    } else {
        last.saturating_add(1)
    }
}

/// Puts the job before or after every job that is not finished, which orders it first or last
/// within its priority.
pub(super) fn move_job(conn: &Connection, id: &NzoId, place: Place) -> Result<(), StoreError> {
    let (first, last) = job::position_range(conn)?;
    let position = match place {
        Place::First => first.saturating_sub(1),
        Place::Last => last.saturating_add(1),
    };
    job::apply(conn, id, |row| row.move_to(position))
}

fn removed(conn: &Connection, row: JobRow) -> Result<Removed, StoreError> {
    Ok(Removed {
        target_shared: job::target_shared(conn, &row)?,
        content_shared: job::content_shared(conn, &row)?,
        row,
    })
}

/// Deletes jobs that are not finished, and gives back each one it deleted. An id that names no
/// such job is skipped.
pub(super) fn delete_queued(conn: &Connection, ids: &[NzoId]) -> Result<Vec<Removed>, StoreError> {
    let mut gone = Vec::new();
    for id in ids {
        let Some(row) = job::by_nzo_id(conn, id)? else {
            continue;
        };
        if row.is_finished() {
            continue;
        }
        job::delete(conn, id)?;
        if row.in_history() {
            history::touch(conn)?;
        }
        gone.push(removed(conn, row)?);
    }
    Ok(gone)
}

/// Deletes the finished jobs that `retention` lets go of, archived or not, oldest first, and gives
/// back each one. `days` lets go of those that finished before `now` less that many days, and
/// `number` of all but the ones that finished last, ties going to the one added last. A job that a
/// grab of a show names stays until the watcher has settled the grab, because its row is how the
/// watcher learns what became of it; it still counts as one of the `number` kept. A failure that
/// stays shares its NZB here as a job that is not finished does: its partial files are its own to
/// keep, for as long as [`lose_partials`] says.
pub(super) fn retain(
    conn: &Connection,
    retention: HistoryRetention,
    now: Timestamp,
) -> Result<Vec<Removed>, StoreError> {
    let (sql, bound) = match retention {
        HistoryRetention::All => return Ok(Vec::new()),
        HistoryRetention::Days(days) => (
            "SELECT nzo_id, finished, id FROM job WHERE phase = 'finished' AND finished < ?1",
            now.secs().saturating_sub(i64::from(days) * SECONDS_PER_DAY),
        ),
        HistoryRetention::Number(keep) => (
            "SELECT nzo_id, finished, id FROM job WHERE phase = 'finished' \
             ORDER BY finished DESC, id DESC LIMIT -1 OFFSET ?1",
            i64::from(keep),
        ),
    };
    let ids: Vec<String> = conn
        .prepare(&format!(
            "SELECT nzo_id FROM ({sql}) AS old WHERE NOT {live} ORDER BY finished, id",
            live = library::live_grab_sql("old.nzo_id"),
        ))?
        .query_map([bound], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    let ids: Vec<NzoId> = ids.iter().filter_map(|id| NzoId::parse(id)).collect();
    let mut gone = delete_history(conn, &ids, Removal::Delete)?;
    for one in &mut gone {
        if let (false, Some(nzb)) = (one.content_shared, one.row.nzb()) {
            one.content_shared = !job::failures_of(conn, nzb.content)?.is_empty();
        }
    }
    Ok(gone)
}

/// The failed jobs whose partial files are those of the NZB `content`, when nothing keeps the
/// files: the last of the jobs failed at `before` or earlier, and no job that is not finished has
/// the NZB. Empty otherwise.
fn done_with(
    conn: &Connection,
    content: JobId,
    before: Timestamp,
) -> Result<Vec<JobRow>, StoreError> {
    let failed = job::failures_of(conn, content)?;
    let last = failed.iter().max_by_key(|row| row.finished());
    let Some(last) = last.filter(|row| row.finished() <= Some(before)) else {
        return Ok(Vec::new());
    };
    if job::content_shared(conn, last)? {
        return Ok(Vec::new());
    }
    Ok(failed)
}

/// Which of `contents` have partial files that nothing keeps, as [`lose_partials`] judges it.
pub(super) fn old_partials(
    conn: &Connection,
    contents: Vec<JobId>,
    before: Timestamp,
) -> Result<Vec<JobId>, StoreError> {
    let mut old = Vec::new();
    for content in contents {
        if !done_with(conn, content, before)?.is_empty() {
            old.push(content);
        }
    }
    Ok(old)
}

/// Takes the partial files in `dir`, those of the NZB `content`, off every failed job that has the
/// NZB, and says which rows named them; `None` when something keeps the files. The caller has the
/// engine discard `dir` next. In that order a job added or retried meanwhile either keeps the
/// files or starts at nothing, and a crash in between leaves files that the next look takes.
pub(super) fn lose_partials(
    conn: &Connection,
    content: JobId,
    dir: &Path,
    before: Timestamp,
) -> Result<Option<Vec<NzoId>>, StoreError> {
    let failed = done_with(conn, content, before)?;
    if failed.is_empty() {
        return Ok(None);
    }
    let mut named = Vec::new();
    for row in failed {
        if job::apply(conn, &row.nzo_id, |row| row.lose_partials(dir))? {
            named.push(row.nzo_id);
        }
    }
    Ok(Some(named))
}

/// Gives each of `ids` that is still a failed job the files in `dir` back, which the engine did
/// not discard.
pub(super) fn keep_partials(
    conn: &Connection,
    ids: &[NzoId],
    dir: &Path,
) -> Result<(), StoreError> {
    for id in ids {
        match job::apply(conn, id, |row| row.keep_partials(dir)) {
            Ok(()) | Err(StoreError::NoSuchJob(_) | StoreError::JobMoved { .. }) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// The finished jobs among `ids`, left as they are, each with what is safe to remove from its
/// disk. An id that names no finished job is skipped.
pub(super) fn finished(conn: &Connection, ids: &[NzoId]) -> Result<Vec<Removed>, StoreError> {
    let mut found = Vec::new();
    for id in ids {
        if let Some(row) = job::by_nzo_id(conn, id)?.filter(JobRow::is_finished) {
            found.push(removed(conn, row)?);
        }
    }
    Ok(found)
}

/// Brings an archived job back to the list. Nothing happens for a job that is not archived.
pub(super) fn unarchive(conn: &Connection, id: &NzoId) -> Result<(), StoreError> {
    match job::by_nzo_id(conn, id)? {
        Some(row) if row.archived => job::apply(conn, id, JobRow::unarchive),
        _ => Ok(()),
    }
}

/// Deletes or archives finished jobs, and gives back each one it removed from the list. An id that
/// names no finished job is skipped.
pub(super) fn delete_history(
    conn: &Connection,
    ids: &[NzoId],
    how: Removal,
) -> Result<Vec<Removed>, StoreError> {
    let mut gone = Vec::new();
    // History owns the confirmation. A cascade between publication and
    // the catalogue commit would lose the only record of the move.
    let mut held =
        conn.prepare("SELECT 1 FROM manual_import WHERE nzo_id=?1 AND pending IS NOT NULL")?;
    for id in ids {
        let Some(row) = job::by_nzo_id(conn, id)? else {
            continue;
        };
        if !row.is_finished()
            || (how == Removal::Archive && row.archived)
            || held.exists([id.as_str()])?
        {
            continue;
        }
        match how {
            Removal::Delete => {
                job::delete(conn, id)?;
                history::touch(conn)?;
            }
            Removal::Archive => job::apply(conn, id, JobRow::archive)?,
        }
        gone.push(removed(conn, row)?);
    }
    Ok(gone)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::testing::{job_scans, with_history};

    #[test]
    fn history_delete_and_retention_keep_only_pending_manual_imports() {
        let (conn, _dir) = with_history(5);
        let job = |n| NzoId::parse(&format!("SABnzbd_nzo_{n:08}")).unwrap();
        conn.execute_batch("INSERT INTO manual_import(nzo_id,videos,pending)
            SELECT nzo_id,'[]',CASE WHEN id=1 THEN json_object('request',json_object('target','movie-1')) END
            FROM job WHERE id<=3").unwrap();
        let removed = delete_history(&conn, &[job(1), job(2)], Removal::Delete).unwrap();
        assert_eq!(removed.len(), 1);
        assert_eq!(removed[0].row.nzo_id, job(2));
        let retired = retain(
            &conn,
            HistoryRetention::Number(1),
            Timestamp::from_secs(2_000_000_000),
        )
        .unwrap();
        assert_eq!(
            retired.iter().map(|r| &r.row.nzo_id).collect::<Vec<_>>(),
            [&job(3), &job(4)]
        );
        assert!(job::by_nzo_id(&conn, &job(1)).unwrap().is_some());
        conn.execute("UPDATE manual_import SET pending=NULL", [])
            .unwrap();
        assert_eq!(
            delete_history(&conn, &[job(1)], Removal::Delete)
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn a_look_for_old_partial_files_reads_the_jobs_of_each_directory_and_not_history() {
        let (mut conn, _dir) = with_history(10_000);
        let contents: Vec<JobId> = conn
            .prepare("SELECT lower(hex(content)) FROM job WHERE outcome = 'failed' ORDER BY id")
            .unwrap()
            .query_map([], |row| row.get::<_, String>(0))
            .unwrap()
            .map(|hex| JobId::from_hex(&hex.unwrap()).unwrap())
            .collect();
        let oldest = contents[..3].to_vec();
        let before = Timestamp::from_secs(1_700_000_000 + 20);
        let scans = job_scans(&mut conn, |conn| {
            let old = old_partials(conn, oldest.clone(), before).unwrap();
            assert_eq!(
                old,
                oldest[..2],
                "the jobs that failed 10 and 20 seconds in"
            );
        });
        assert!(scans.is_empty(), "{scans:#?}");
    }
}
