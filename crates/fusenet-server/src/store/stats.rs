//! `server_day`: what each news server sent, by UTC day. The writer adds each run's share, and
//! a read sums them.

use rusqlite::{Connection, params};

use super::StoreError;
use crate::domain::stats::{Calendar, Contribution, DayCount, Sums};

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
        "INSERT INTO server_day (server, day, bytes, articles_tried, articles_ok,
                                      supplied, rescued, backup_jobs)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT (server, day) DO UPDATE SET
           bytes = bytes + excluded.bytes,
           articles_tried = articles_tried + excluded.articles_tried,
           articles_ok = articles_ok + excluded.articles_ok,
           supplied = supplied + excluded.supplied,
           rescued = rescued + excluded.rescued,
           backup_jobs = backup_jobs + excluded.backup_jobs",
    )?;
    for count in counts {
        statement.execute(params![
            count.server,
            count.day,
            stored(count.bytes),
            stored(count.tried),
            stored(count.ok),
            stored(count.contribution.supplied),
            stored(count.contribution.rescued),
            stored(count.contribution.backup_jobs),
        ])?;
    }
    Ok(())
}

/// Every row, oldest day first.
pub(super) fn days(conn: &Connection) -> Result<Vec<DayCount>, StoreError> {
    let mut statement = conn.prepare(
        "SELECT server, day, bytes, articles_tried, articles_ok, supplied, rescued, backup_jobs
         FROM server_day
         ORDER BY day, server",
    )?;
    Ok(statement.query_map([], day)?.collect::<Result<_, _>>()?)
}

fn day(row: &rusqlite::Row<'_>) -> rusqlite::Result<DayCount> {
    Ok(DayCount {
        server: row.get(0)?,
        day: row.get(1)?,
        bytes: counted(row.get(2)?),
        tried: counted(row.get(3)?),
        ok: counted(row.get(4)?),
        contribution: Contribution {
            supplied: counted(row.get(5)?),
            rescued: counted(row.get(6)?),
            backup_jobs: counted(row.get(7)?),
        },
    })
}

/// The sums over all servers, in one read: for all time, from the first of the month, from the
/// Monday, and for today.
pub(super) fn sums(conn: &Connection, calendar: &Calendar) -> Result<Sums, StoreError> {
    let mut statement = conn.prepare(
        "SELECT COALESCE(SUM(bytes), 0),
                COALESCE(SUM(CASE WHEN day BETWEEN ?1 AND ?3 THEN bytes END), 0),
                COALESCE(SUM(CASE WHEN day BETWEEN ?2 AND ?3 THEN bytes END), 0),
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

/// Usage in the active quota period, including both calendar boundaries.
pub(super) fn quota_days(
    conn: &Connection,
    from: &str,
    through: &str,
) -> Result<Vec<DayCount>, StoreError> {
    let mut statement = conn.prepare(
        "SELECT server, day, bytes, articles_tried, articles_ok, supplied, rescued, backup_jobs
         FROM server_day
         WHERE day BETWEEN ?1 AND ?2 ORDER BY day, server",
    )?;
    Ok(statement
        .query_map([from, through], day)?
        .collect::<Result<_, _>>()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::testing::{steps_of, with_history};

    #[test]
    fn usage_and_quota_windows_end_on_the_same_day_after_a_clock_correction() {
        let (conn, _dir) = with_history(1);
        conn.execute_batch(
            "INSERT INTO server_day (server, day, bytes, articles_tried, articles_ok) VALUES
                ('news', '2026-11-30', 2, 1, 1),
                ('news', '2026-12-05', 9, 1, 1),
                ('news', '2026-12-06', 17, 1, 1);",
        )
        .unwrap();
        let calendar = Calendar::of(crate::domain::Timestamp::from_secs(1_796_428_800));
        let bytes = |start: &str| {
            quota_days(&conn, start, &calendar.today)
                .unwrap()
                .iter()
                .map(|day| day.bytes)
                .sum::<u64>()
        };
        let usage = sums(&conn, &calendar).unwrap();
        assert_eq!(usage.total, 28);
        assert_eq!(usage.month, bytes(&calendar.month_start));
        assert_eq!(usage.week, bytes(&calendar.week_start));
        assert_eq!(usage.day, 9);
    }

    #[test]
    fn quota_checks_only_read_the_current_period() {
        let (mut conn, _dir) = with_history(1);
        conn.execute_batch(
            "WITH RECURSIVE days(d) AS (
               SELECT '2010-01-01' UNION ALL SELECT date(d,'+1 day') FROM days WHERE d < '2030-01-01'
             )
             INSERT INTO server_day (server, day, bytes, articles_tried, articles_ok) SELECT 'news', d, 1000, 1, 1 FROM days;"
        ).unwrap();
        let steps = steps_of(&mut conn, |conn| {
            let rows = quota_days(conn, "2026-11-30", "2026-12-06").unwrap();
            assert_eq!(rows.len(), 7);
            assert_eq!(rows[0].day, "2026-11-30");
            assert_eq!(rows[6].day, "2026-12-06");
        });
        assert!(steps < 400, "{steps} SQLite steps for a single week");
    }
}
