//! What a scrape of `/metrics` reads of the database, in one transaction.

use rusqlite::Connection;

use super::{StoreError, job, pause, stats};
use crate::domain::stats::DayCount;
use crate::domain::{JobRow, PauseState, PhaseKind};

/// The rows of one scrape.
#[derive(Debug, Clone, Default)]
pub struct Scrape {
    /// The jobs that are not finished.
    pub queue: Vec<JobRow>,
    /// The global pause.
    pub pause: PauseState,
    /// The jobs in history that completed, archived ones included.
    pub completed: u64,
    /// The jobs in history that failed, archived ones included.
    pub failed: u64,
    /// Every row of `server_day`.
    pub days: Vec<DayCount>,
    /// The grabs each indexer served an app, by the indexer's id. An indexer with none is absent.
    pub grabs: Vec<(u16, u64)>,
}

/// Reads it all in one transaction, so that a job that finishes meanwhile is in the queue or in
/// history, never in both and never in neither.
pub(super) fn scrape(conn: &Connection) -> Result<Scrape, StoreError> {
    let tx = conn.unchecked_transaction()?;
    let queue = job::in_phases(
        &tx,
        &[
            PhaseKind::Grabbing,
            PhaseKind::Waiting,
            PhaseKind::Held,
            PhaseKind::Active,
        ],
    )?;
    let (mut completed, mut failed) = (0, 0);
    let mut outcomes =
        tx.prepare("SELECT outcome, COUNT(*) FROM job WHERE phase = 'finished' GROUP BY outcome")?;
    let rows = outcomes.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
    })?;
    for row in rows {
        let (outcome, count) = row?;
        let count = u64::try_from(count).unwrap_or(0);
        match outcome.as_str() {
            "completed" => completed = count,
            "failed" => failed = count,
            _ => {}
        }
    }
    drop(outcomes);
    let mut served = tx.prepare(
        "SELECT indexer_id, SUM(served) FROM \
             (SELECT indexer_id, COUNT(*) AS served FROM grab WHERE ok = 1 GROUP BY indexer_id \
              UNION ALL SELECT indexer_id, served FROM grab_pruned) \
             GROUP BY indexer_id ORDER BY indexer_id",
    )?;
    let grabs = served
        .query_map([], |row| Ok((row.get::<_, u16>(0)?, row.get::<_, i64>(1)?)))?
        .map(|row| row.map(|(id, count)| (id, u64::try_from(count).unwrap_or(0))))
        .collect::<Result<_, _>>()?;
    drop(served);
    Ok(Scrape {
        queue,
        pause: pause::read_in(&tx)?,
        completed,
        failed,
        days: stats::days(&tx)?,
        grabs,
    })
}
