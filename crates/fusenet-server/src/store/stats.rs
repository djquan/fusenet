//! `server_day`: what each news server sent, by UTC day. The writer adds each run's share, and
//! a read sums them.

use rusqlite::{Connection, params};

use super::StoreError;
use crate::domain::stats::{Calendar, DayCount, Sums};

/// A count as the database keeps it: SQLite's integers are signed.
fn stored(count: u64) -> i64 {
    i64::try_from(count).unwrap_or(i64::MAX)
}

fn counted(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}

/// Adds each count to its server's row for its day, making the row when there is none.
pub(super) fn add(conn: &Connection, counts: &[DayCount]) -> Result<(), StoreError> {
    let mut statement = conn.prepare(
        "INSERT INTO server_day (server, day, bytes, articles_tried, articles_ok)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT (server, day) DO UPDATE SET
           bytes = bytes + excluded.bytes,
           articles_tried = articles_tried + excluded.articles_tried,
           articles_ok = articles_ok + excluded.articles_ok",
    )?;
    for count in counts {
        statement.execute(params![
            count.server,
            count.day,
            stored(count.bytes),
            stored(count.tried),
            stored(count.ok)
        ])?;
    }
    Ok(())
}

/// Every row, oldest day first.
pub(super) fn days(conn: &Connection) -> Result<Vec<DayCount>, StoreError> {
    let mut statement = conn.prepare(
        "SELECT server, day, bytes, articles_tried, articles_ok FROM server_day
         ORDER BY day, server",
    )?;
    let rows = statement.query_map([], |row| {
        Ok(DayCount {
            server: row.get(0)?,
            day: row.get(1)?,
            bytes: counted(row.get(2)?),
            tried: counted(row.get(3)?),
            ok: counted(row.get(4)?),
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// The sums over all servers, in one read: for all time, from the first of the month, from the
/// Monday, and for today.
pub(super) fn sums(conn: &Connection, calendar: &Calendar) -> Result<Sums, StoreError> {
    let mut statement = conn.prepare(
        "SELECT COALESCE(SUM(bytes), 0),
                COALESCE(SUM(CASE WHEN day >= ?1 THEN bytes END), 0),
                COALESCE(SUM(CASE WHEN day >= ?2 THEN bytes END), 0),
                COALESCE(SUM(CASE WHEN day = ?3 THEN bytes END), 0)
         FROM server_day",
    )?;
    Ok(statement.query_row(
        params![calendar.month_start, calendar.week_start, calendar.today],
        |row| {
            Ok(Sums {
                total: counted(row.get(0)?),
                month: counted(row.get(1)?),
                week: counted(row.get(2)?),
                day: counted(row.get(3)?),
            })
        },
    )?)
}
