//! The global pause, kept in two `meta` keys that are always written together.

use rusqlite::Connection;

use super::StoreError;
use super::meta::{self, MetaKey};
use crate::domain::PauseState;

/// The pause as stored, read in one transaction so a reader never sees the reasons of one write and
/// the end time of another.
pub(super) fn read(conn: &Connection) -> Result<PauseState, StoreError> {
    let tx = conn.unchecked_transaction()?;
    read_in(&tx)
}

pub(super) fn read_in(conn: &Connection) -> Result<PauseState, StoreError> {
    let reasons = meta::get(conn, MetaKey::PauseReasons)?;
    let until = meta::get(conn, MetaKey::PauseUntil)?;
    Ok(PauseState::from_meta(reasons.as_deref(), until.as_deref())?)
}

/// Reads the pause, changes it, and writes it back, inside the writer's transaction, so two
/// changes from two tasks both land.
pub(super) fn change(
    conn: &Connection,
    change: impl FnOnce(&mut PauseState),
) -> Result<PauseState, StoreError> {
    let mut state = read_in(conn)?;
    change(&mut state);
    meta::set(conn, MetaKey::PauseReasons, state.reasons_json().as_bytes())?;
    match state.until_text() {
        Some(until) => meta::set(conn, MetaKey::PauseUntil, until.as_bytes())?,
        None => meta::delete(conn, MetaKey::PauseUntil)?,
    }
    Ok(state)
}
