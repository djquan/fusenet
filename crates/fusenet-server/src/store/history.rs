//! History: the finished rows, newest first, with the filters the SABnzbd API gives them, and
//! the counter that says whether history changed.

use rusqlite::Connection;
use rusqlite::types::Value;

use super::meta::{self, MetaKey};
use super::{StoreError, job};
use crate::domain::{CategoryName, JobRow, NzoId, PhaseKind, Timestamp};

/// The most rows one history read returns, whatever the caller asked for. `limit=0`, which
/// means "all", gets this many.
pub const HISTORY_LIMIT: u32 = 1_000;

/// Which finished jobs to read. The default is the first page of every one that is not archived.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HistoryQuery {
    /// How many matching rows to skip.
    pub start: u32,
    /// How many rows to return. 0 and anything above [`HISTORY_LIMIT`] mean [`HISTORY_LIMIT`].
    pub limit: u32,
    /// Keeps the jobs whose name has this text in it, without regard to case (ASCII only).
    pub search: Option<String>,
    /// Keeps the jobs of these categories. Empty keeps every category.
    pub categories: Vec<CategoryName>,
    /// Keeps these jobs. Empty keeps every job.
    pub nzo_ids: Vec<NzoId>,
    /// Keeps the failed jobs only.
    pub failed_only: bool,
    /// Keeps the completed jobs only.
    pub completed_only: bool,
    /// Reads the archive instead of the jobs that are not archived.
    pub archived: bool,
}

/// A page of history, how many rows match the filters in all, and the active jobs as they were
/// when the page was read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryPage {
    /// The rows that match the query's filters, whatever its `start` and `limit`.
    pub total: u64,
    /// The page, newest first.
    pub jobs: Vec<JobRow>,
    /// Every active job, in dispatch order, whatever the filters. SABnzbd's history shows a job
    /// at its top while the server works on it, and reading these with the page means a job that
    /// finishes meanwhile is in one of the two.
    pub active: Vec<JobRow>,
}

fn filter(query: &HistoryQuery) -> (String, Vec<Value>) {
    let mut sql = String::from("phase = 'finished' AND archived = ?");
    let mut args = vec![Value::from(i64::from(query.archived))];
    if query.failed_only {
        sql.push_str(" AND outcome = 'failed'");
    }
    if query.completed_only {
        sql.push_str(" AND outcome = 'completed'");
    }
    if let Some(search) = &query.search {
        sql.push_str(" AND instr(lower(name), lower(?)) > 0");
        args.push(Value::from(search.clone()));
    }
    if !query.categories.is_empty() {
        sql.push_str(&format!(
            " AND category IN ({})",
            vec!["?"; query.categories.len()].join(", ")
        ));
        args.extend(
            query
                .categories
                .iter()
                .map(|category| Value::from(category.as_str().to_owned())),
        );
    }
    if !query.nzo_ids.is_empty() {
        sql.push_str(&format!(
            " AND nzo_id IN ({})",
            vec!["?"; query.nzo_ids.len()].join(", ")
        ));
        args.extend(
            query
                .nzo_ids
                .iter()
                .map(|id| Value::from(id.as_str().to_owned())),
        );
    }
    (sql, args)
}

/// One page of history, its rows, their count and the active jobs read in one transaction.
pub(super) fn page(conn: &Connection, query: &HistoryQuery) -> Result<HistoryPage, StoreError> {
    let tx = conn.unchecked_transaction()?;
    let (conditions, args) = filter(query);
    let total: i64 = tx
        .prepare(&format!("SELECT COUNT(*) FROM job WHERE {conditions}"))?
        .query_row(rusqlite::params_from_iter(args.iter()), |row| row.get(0))?;
    let limit = match query.limit {
        0 => HISTORY_LIMIT,
        limit => limit.min(HISTORY_LIMIT),
    };
    let mut args = args;
    args.push(Value::from(i64::from(limit)));
    args.push(Value::from(i64::from(query.start)));
    let jobs = job::rows_where(
        &tx,
        &format!("{conditions} ORDER BY finished DESC, id DESC LIMIT ? OFFSET ?"),
        args,
    )?;
    let active = job::in_phases(&tx, &[PhaseKind::Active])?;
    Ok(HistoryPage {
        total: u64::try_from(total).unwrap_or(0),
        jobs,
        active,
    })
}

/// How many jobs history holds: those outside the archive that completed and that failed, and
/// those in the archive.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HistoryTotals {
    /// The jobs that completed, not archived.
    pub completed: u64,
    /// The jobs that failed, not archived.
    pub failed: u64,
    /// The jobs in the archive, whatever their outcome.
    pub archived: u64,
}

/// The totals of history, counted from the index of finished jobs in one read.
pub(super) fn totals(conn: &Connection) -> Result<HistoryTotals, StoreError> {
    let mut totals = HistoryTotals::default();
    let mut statement = conn.prepare(
        "SELECT archived, outcome, COUNT(*) FROM job WHERE phase = 'finished' \
         GROUP BY archived, outcome",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, bool>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, i64>(2)?,
        ))
    })?;
    for row in rows {
        let (archived, outcome, count) = row?;
        let count = u64::try_from(count).unwrap_or(0);
        match (archived, outcome.as_str()) {
            (true, _) => totals.archived += count,
            (false, "completed") => totals.completed = count,
            (false, _) => totals.failed += count,
        }
    }
    Ok(totals)
}

/// How many jobs outside the archive failed at `since` or later.
pub(super) fn failed_since(conn: &Connection, since: Timestamp) -> Result<u64, StoreError> {
    let count: i64 = conn
        .prepare(
            "SELECT COUNT(*) FROM job WHERE phase = 'finished' AND archived = 0 \
             AND outcome = 'failed' AND finished >= ?1",
        )?
        .query_row([since.secs()], |row| row.get(0))?;
    Ok(u64::try_from(count).unwrap_or(0))
}

/// SABnzbd's `last_history_update`: how many times history changed. A client that holds the
/// current value has seen the current history.
pub(super) fn counter(conn: &Connection) -> Result<u64, StoreError> {
    Ok(meta::get(conn, MetaKey::HistoryCounter)?
        .and_then(|text| String::from_utf8(text).ok())
        .and_then(|text| text.parse().ok())
        .unwrap_or(0))
}

/// Counts one change of history. Every move that adds a row to history, takes one out, or
/// changes one calls it in the transaction that makes the change.
pub(super) fn touch(conn: &Connection) -> Result<(), StoreError> {
    let next = counter(conn)?.saturating_add(1);
    meta::set(conn, MetaKey::HistoryCounter, next.to_string().as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::metrics;
    use crate::store::testing::{job_scans, with_history};

    #[test]
    fn a_history_read_and_a_scrape_count_history_from_an_index_and_not_row_by_row() {
        let (mut conn, _dir) = with_history(10_000);
        let tv = CategoryName::new("tv").unwrap();
        let scans = job_scans(&mut conn, |conn| {
            let read = |query: HistoryQuery| page(conn, &query).unwrap();
            let all = read(HistoryQuery {
                limit: 60,
                ..HistoryQuery::default()
            });
            assert_eq!((all.total, all.jobs.len()), (9_800, 60));
            let tv = read(HistoryQuery {
                limit: 60,
                categories: vec![tv.clone()],
                ..HistoryQuery::default()
            });
            assert_eq!(tv.total, 3_267);
            let failed = read(HistoryQuery {
                limit: 60,
                failed_only: true,
                ..HistoryQuery::default()
            });
            assert_eq!(failed.total, 800);
            let completed = read(HistoryQuery {
                limit: 1,
                completed_only: true,
                ..HistoryQuery::default()
            });
            assert_eq!(completed.total, 9_000);
            let archived = read(HistoryQuery {
                limit: 60,
                archived: true,
                ..HistoryQuery::default()
            });
            assert_eq!(archived.total, 200);
            let scrape = metrics::scrape(conn).unwrap();
            assert_eq!((scrape.completed, scrape.failed), (9_000, 1_000));
        });
        assert!(scans.is_empty(), "{scans:#?}");
    }

    #[test]
    fn the_totals_and_the_failures_of_a_day_are_counted_past_any_page_from_an_index() {
        let (mut conn, _dir) = with_history(10_000);
        let scans = job_scans(&mut conn, |conn| {
            assert_eq!(
                totals(conn).unwrap(),
                HistoryTotals {
                    completed: 9_000,
                    failed: 800,
                    archived: 200
                }
            );
            let since = |seconds_after_the_first: i64| {
                failed_since(
                    conn,
                    Timestamp::from_secs(1_700_000_000 + seconds_after_the_first),
                )
                .unwrap()
            };
            assert_eq!(since(0), 800, "every failure outside the archive");
            assert_eq!(since(9_000), 80, "those of the last 1,000 seconds");
            assert_eq!(since(9_991), 0, "the last failure was archived");
        });
        assert!(scans.is_empty(), "{scans:#?}");
    }
}
