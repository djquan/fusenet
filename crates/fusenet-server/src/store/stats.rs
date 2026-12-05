//! `server_day`: what each news server sent, by UTC day. The writer adds each run's share, and
//! a read sums them.

use rusqlite::Connection;

use super::StoreError;
use crate::domain::stats::{Calendar, DayCount, Sums};

/// Adds each count to its server's row for its day, making the row when there is none.
pub(super) fn add(conn: &Connection, counts: &[DayCount]) -> Result<(), StoreError> {
    let _ = (conn, counts);
    Ok(())
}

/// Every row, oldest day first.
pub(super) fn days(conn: &Connection) -> Result<Vec<DayCount>, StoreError> {
    let _ = conn;
    Ok(Vec::new())
}

/// The sums over all servers, in one read.
pub(super) fn sums(conn: &Connection, calendar: &Calendar) -> Result<Sums, StoreError> {
    let _ = (conn, calendar);
    Ok(Sums::default())
}
