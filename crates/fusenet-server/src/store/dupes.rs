//! Finding what a new job duplicates (HP14). It runs on the writer's connection, inside the
//! transaction that writes the job, so two adds of one NZB cannot both find nothing: the second
//! sees the row the first wrote.

use fusenet::JobId;
use fusenet_config::NoDupes;
use rusqlite::Connection;

use super::StoreError;
use crate::domain::{Found, NzoId};

/// What a job with this `name` and this NZB duplicates. SABnzbd's rule: the same content or the
/// same name, in any case, as a job in the queue that is not itself marked as a duplicate, which
/// is `Queued`; else as a job that completed, archived or not, which is `Completed`. A failed job
/// and a job in the queue marked as a duplicate are no duplicates. The job `except` is the one
/// being turned from a link into a job, and does not count against itself.
///
/// The names are compared as SQLite folds case, which is ASCII only. Nothing is read when the
/// policy is `off`.
pub(super) fn find(
    conn: &Connection,
    policy: NoDupes,
    name: &str,
    content: JobId,
    except: Option<&NzoId>,
) -> Result<Found, StoreError> {
    if policy == NoDupes::Off {
        return Ok(Found::Nothing);
    }
    let except = except.map_or("", NzoId::as_str);
    let content = content.as_bytes().as_slice();
    let has = |conditions: &str| -> Result<bool, StoreError> {
        Ok(conn
            .prepare(&format!(
                "SELECT EXISTS (SELECT 1 FROM job WHERE {conditions} AND nzo_id != ?3 \
                 AND (name = ?1 COLLATE NOCASE OR content = ?2))"
            ))?
            .query_row((name, content, except), |found| found.get(0))?)
    };
    if has("phase != 'finished' AND label IS NULL")? {
        Ok(Found::Queued)
    } else if has("phase = 'finished' AND outcome = 'completed'")? {
        Ok(Found::Completed)
    } else {
        Ok(Found::Nothing)
    }
}
