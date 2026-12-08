//! The UI's sessions and the warning rows: small tables the server's login and failure log use.

use rusqlite::{Connection, OptionalExtension};

use super::StoreError;
use crate::domain::Timestamp;

/// A session as the table holds it. The table keeps the SHA-256 of the cookie's token, never the
/// token, so a copy of the database cannot be used to log in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionRow {
    /// When the session was made. A session ends 90 days after this.
    pub created: Timestamp,
    /// The last time it was used, as far as the server bothered to record. A session ends 30
    /// days after this.
    pub last_seen: Timestamp,
    /// The digest of the credentials it was made under (`Snapshot::credentials_digest`), if it
    /// was made since fusenet kept one.
    pub credentials: Option<[u8; 32]>,
}

/// A row of the `warning` table, which the System page and `fullstatus` list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WarningRow {
    pub at: Timestamp,
    /// What raised it, such as `auth`.
    pub kind: String,
    pub text: String,
}

pub(super) fn create(
    conn: &Connection,
    token_hash: &[u8; 32],
    now: Timestamp,
    credentials: &[u8; 32],
) -> Result<(), StoreError> {
    conn.prepare(
        "INSERT INTO session (token_hash, created, last_seen, credentials) VALUES (?1, ?2, ?2, ?3)",
    )?
    .execute((token_hash.as_slice(), now.secs(), credentials.as_slice()))?;
    Ok(())
}

pub(super) fn get(
    conn: &Connection,
    token_hash: &[u8; 32],
) -> Result<Option<SessionRow>, StoreError> {
    Ok(conn
        .prepare("SELECT created, last_seen, credentials FROM session WHERE token_hash = ?1")?
        .query_row([token_hash.as_slice()], |row| {
            Ok(SessionRow {
                created: Timestamp::from_secs(row.get(0)?),
                last_seen: Timestamp::from_secs(row.get(1)?),
                credentials: row
                    .get::<_, Option<Vec<u8>>>(2)?
                    .and_then(|bytes| <[u8; 32]>::try_from(bytes).ok()),
            })
        })
        .optional()?)
}

pub(super) fn touch(
    conn: &Connection,
    token_hash: &[u8; 32],
    now: Timestamp,
) -> Result<(), StoreError> {
    conn.prepare("UPDATE session SET last_seen = ?2 WHERE token_hash = ?1")?
        .execute((token_hash.as_slice(), now.secs()))?;
    Ok(())
}

pub(super) fn delete(conn: &Connection, token_hash: &[u8; 32]) -> Result<(), StoreError> {
    conn.prepare("DELETE FROM session WHERE token_hash = ?1")?
        .execute([token_hash.as_slice()])?;
    Ok(())
}

pub(super) fn delete_all(conn: &Connection) -> Result<u64, StoreError> {
    Ok(conn.prepare("DELETE FROM session")?.execute([])? as u64)
}

pub(super) fn delete_expired(
    conn: &Connection,
    created_before: Timestamp,
    seen_before: Timestamp,
) -> Result<u64, StoreError> {
    Ok(conn
        .prepare("DELETE FROM session WHERE created < ?1 OR last_seen < ?2")?
        .execute((created_before.secs(), seen_before.secs()))? as u64)
}

pub(super) fn add_warning(
    conn: &Connection,
    at: Timestamp,
    kind: &str,
    text: &str,
) -> Result<(), StoreError> {
    conn.prepare("INSERT INTO warning (at, kind, text) VALUES (?1, ?2, ?3)")?
        .execute((at.secs(), kind, text))?;
    Ok(())
}

pub(super) fn clear_warnings(conn: &Connection) -> Result<u64, StoreError> {
    Ok(conn.prepare("DELETE FROM warning")?.execute([])? as u64)
}

/// The newest `limit` warnings, oldest first.
pub(super) fn recent_warnings(
    conn: &Connection,
    limit: u32,
) -> Result<Vec<WarningRow>, StoreError> {
    let mut statement = conn.prepare(
        "SELECT at, kind, text FROM \
           (SELECT id, at, kind, text FROM warning ORDER BY id DESC LIMIT ?1) ORDER BY id",
    )?;
    let rows = statement.query_map([limit], |row| {
        Ok(WarningRow {
            at: Timestamp::from_secs(row.get(0)?),
            kind: row.get(1)?,
            text: row.get(2)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}
