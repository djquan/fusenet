use std::collections::HashSet;
use std::path::PathBuf;

use rusqlite::{Connection, OptionalExtension};

use super::{Store, StoreError};

/// A key of the `meta` table. Each value is bytes; the format is per key.
///
/// `LinkSecret` is 32 raw bytes. `SetupTokenHash` and `CredentialsDigest` are 32 raw bytes of a
/// SHA-256. Every other value is
/// UTF-8 text: `CleanExit` is `0` or `1`, `HistoryCounter` and `PauseUntil` are decimal numbers,
/// `BootId` is the kernel's boot id, and `PauseReasons`, `IndexerIdsUsed`,
/// `Libraries` and `LibraryStrays` are JSON.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MetaKey {
    /// The secret that signs grab links.
    LinkSecret,
    /// SABnzbd's `last_history_update`.
    HistoryCounter,
    /// `/proc/sys/kernel/random/boot_id` at the last start.
    BootId,
    /// Whether the last run stopped cleanly.
    CleanExit,
    /// The set of reasons the queue is paused: `user`, `disk`.
    PauseReasons,
    /// Epoch seconds at which a timed pause ends.
    PauseUntil,
    /// The hash of the setup token, until the first password is set.
    SetupTokenHash,
    /// The indexer ids ever used.
    IndexerIdsUsed,
    /// Set once the default categories were written for this data directory.
    CategoriesSeeded,
    /// A digest of the API keys and the password hash as the last run saw them. When the next
    /// start finds another, a key or the password was changed while the server was stopped, and
    /// every session ends.
    CredentialsDigest,
    /// Present from the start that found a reboot after a run that did not stop cleanly until the
    /// power-loss rule of HP2 has run: it says the work directories of the unfinished jobs cannot
    /// be trusted. The value is `1`.
    PowerLoss,
    /// The folders that had files of shows or of movies, a JSON list of paths.
    Libraries,
    /// The folders of jobs that were published in such a folder while its disk was away, a JSON list
    /// of paths.
    LibraryStrays,
    /// The recurring windows, wire quotas and daily backup time as JSON.
    Automation,
    /// The daily library check time and the counts from the last check.
    LibraryCheck,
    /// Search subscriptions with their recent release fingerprints.
    Subscriptions,
    /// Whether local download outcomes may break ties between watched releases.
    ReleaseHistory,
    /// The last successful automatic backup, as a date in the schedule time zone.
    LastBackup,
    /// Which backup was restored and which holds the previous state.
    LastRestore,
}

impl MetaKey {
    /// The key as the table holds it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LinkSecret => "link_secret",
            Self::HistoryCounter => "history_counter",
            Self::BootId => "boot_id",
            Self::CleanExit => "clean_exit",
            Self::PauseReasons => "pause_reasons",
            Self::PauseUntil => "pause_until",
            Self::SetupTokenHash => "setup_token_hash",
            Self::IndexerIdsUsed => "indexer_ids_used",
            Self::CategoriesSeeded => "categories_seeded",
            Self::CredentialsDigest => "credentials_digest",
            Self::PowerLoss => "power_loss",
            Self::Libraries => "libraries",
            Self::LibraryStrays => "library_strays",
            Self::Automation => "automation",
            Self::LibraryCheck => "library_check",
            Self::Subscriptions => "subscriptions",
            Self::ReleaseHistory => "release_history",
            Self::LastBackup => "last_backup",
            Self::LastRestore => "last_restore",
        }
    }
}

pub(super) fn get(conn: &Connection, key: MetaKey) -> Result<Option<Vec<u8>>, StoreError> {
    Ok(conn
        .prepare("SELECT value FROM meta WHERE key = ?1")?
        .query_row([key.as_str()], |row| row.get(0))
        .optional()?)
}

pub(super) fn set(conn: &Connection, key: MetaKey, value: &[u8]) -> Result<(), StoreError> {
    conn.prepare(
        "INSERT INTO meta (key, value) VALUES (?1, ?2) \
         ON CONFLICT (key) DO UPDATE SET value = excluded.value",
    )?
    .execute((key.as_str(), value))?;
    Ok(())
}

pub(super) fn delete(conn: &Connection, key: MetaKey) -> Result<(), StoreError> {
    conn.prepare("DELETE FROM meta WHERE key = ?1")?
        .execute([key.as_str()])?;
    Ok(())
}

impl Store {
    /// A check that finishes after the operator changes or disables the
    /// schedule must never publish the old schedule again.
    pub(crate) async fn update_library_check(
        &self,
        previous: Option<Vec<u8>>,
        value: Vec<u8>,
    ) -> Result<bool, StoreError> {
        self.sql(move |conn| {
            if get(conn, MetaKey::LibraryCheck)? != previous {
                return Ok(false);
            }
            set(conn, MetaKey::LibraryCheck, &value)?;
            Ok(true)
        })
        .await
    }

    /// Add one root or stray folder to the set in the writer's transaction. Two imports may
    /// finish together and both paths must survive for the next check of the mount point.
    pub(crate) async fn remember_library_path(
        &self,
        key: MetaKey,
        path: PathBuf,
    ) -> Result<(), StoreError> {
        debug_assert!(matches!(key, MetaKey::Libraries | MetaKey::LibraryStrays));
        self.sql(move |conn| {
            let mut paths: HashSet<PathBuf> = get(conn, key)?
                .and_then(|text| serde_json::from_slice(&text).ok())
                .unwrap_or_default();
            if paths.insert(path) {
                let bytes = serde_json::to_vec(&paths)
                    .map_err(|_| StoreError::Unrepresentable("library path"))?;
                set(conn, key, &bytes)?;
            }
            Ok(())
        })
        .await
    }
}
