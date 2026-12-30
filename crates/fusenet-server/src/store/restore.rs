//! The counts shown before a restore and the changes to the private copy
//! before it can become the live database.

use rusqlite::{Connection, OpenFlags, config::DbConfig};
use std::path::Path;

use super::{
    MetaKey, SCHEMA_VERSION, Store, StoreError, inspect_queue, job, matches_schema, meta, migrate,
    pause,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Counts {
    pub queue: i64,
    pub history: i64,
    pub series: i64,
    pub movies: i64,
    pub in_progress: bool,
}

impl Counts {
    pub fn saved(db: &Connection) -> Result<Self, StoreError> {
        pause::read_in(db)?;
        crate::automation::Plan::check_saved(meta::get(db, MetaKey::Automation)?)?;
        job::check_queue(db)?;
        Self::read(db)
    }

    pub fn read(db: &Connection) -> Result<Self, StoreError> {
        Ok(db.query_row(
            "SELECT (SELECT count(*) FROM job WHERE phase <> 'finished'),
                    (SELECT count(*) FROM job WHERE phase = 'finished'),
                    (SELECT count(*) FROM series), (SELECT count(*) FROM movie),
                    EXISTS(SELECT 1 FROM job WHERE phase = 'grabbing' OR post_step IS NOT NULL)
                    OR EXISTS(SELECT 1 FROM movie_grab g LEFT JOIN job j USING (nzo_id)
                              WHERE g.settled IS NULL AND (g.placing IS NOT NULL OR j.outcome = 'completed'))
                    OR EXISTS(SELECT 1 FROM series_grab g LEFT JOIN job j USING (nzo_id)
                              WHERE g.settled IS NULL AND (g.placing IS NOT NULL OR j.outcome = 'completed'))
                    OR EXISTS(SELECT 1 FROM replaced_file WHERE moved IS NULL)
                    OR EXISTS(SELECT 1 FROM upgrade WHERE restoring)
                    OR EXISTS(SELECT 1 FROM manual_import WHERE pending IS NOT NULL)
                    OR EXISTS(SELECT 1 FROM meta WHERE key = 'power_loss')",
            [],
            |row| Ok(Self {
                queue: row.get(0)?,
                history: row.get(1)?,
                series: row.get(2)?,
                movies: row.get(3)?,
                in_progress: row.get(4)?,
            }),
        )?)
    }
}

impl Store {
    pub(crate) async fn restore_counts(&self) -> Result<Counts, StoreError> {
        self.inner.readers.read(Counts::read).await
    }
}

fn open_copy(path: &Path) -> Result<Connection, StoreError> {
    let db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    db.set_db_config(DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false)?;
    db.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)?;
    db.execute_batch(
        "PRAGMA journal_mode=DELETE;
         PRAGMA synchronous=FULL;
         PRAGMA foreign_keys=ON;
         PRAGMA cell_size_check=ON;",
    )?;
    Ok(db)
}

pub(crate) fn upgrade(path: &Path) -> Result<Counts, StoreError> {
    let mut db = open_copy(path)?;
    migrate::upgrade_copy(&mut db)?;
    if !matches_schema(&db, SCHEMA_VERSION)? {
        return Err(std::io::Error::from(std::io::ErrorKind::InvalidData).into());
    }
    inspect_queue(&db, |_| Ok(()))?;
    Counts::saved(&db)
}

/// Runs only on a checked, disposable copy. A session that was valid when
/// the backup was made must never sign a former user back in.
pub(crate) fn prepare(path: &Path, report: &[u8]) -> Result<(), StoreError> {
    let mut db = open_copy(path)?;
    let tx = db.transaction()?;
    tx.execute("DELETE FROM session", [])?;
    // The running server may already have sent them since the backup.
    tx.execute("DELETE FROM notice_event WHERE routed IS NULL", [])?;
    tx.execute("DELETE FROM notice_message WHERE ended IS NULL", [])?;
    tx.execute(
        "UPDATE job SET phase='waiting' WHERE phase='active' AND post_step IS NULL",
        [],
    )?;
    tx.execute(
        "UPDATE job SET paused=1 WHERE phase <> 'finished' AND priority=?1",
        [crate::domain::Priority::Force.number()],
    )?;
    pause::change(&tx, |state| state.pause_user(None))?;
    meta::delete(&tx, MetaKey::SetupTokenHash)?;
    meta::set(&tx, MetaKey::CleanExit, b"1")?;
    meta::set(&tx, MetaKey::LastRestore, report)?;
    tx.commit()?;
    Ok(())
}
