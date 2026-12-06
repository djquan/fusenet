//! The indexer ids that a data directory has had. An id is never given to another indexer, and
//! the server keeps the list in its database (`meta.indexer_ids_used`), so an import must not give
//! one out either.

use std::collections::BTreeSet;
use std::path::Path;

use rusqlite::{Connection, OpenFlags};

/// The ids in `<data_dir>/fusenet.db`, or none if there is no such database or it holds no list.
pub(crate) fn used(data_dir: &Path) -> BTreeSet<u16> {
    let path = data_dir.join("fusenet.db");
    if !path.is_file() {
        return BTreeSet::new();
    }
    let Ok(connection) = Connection::open_with_flags(
        &path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    ) else {
        return BTreeSet::new();
    };
    let stored: Option<Vec<u8>> = connection
        .query_row(
            "SELECT value FROM meta WHERE key = 'indexer_ids_used'",
            [],
            |row| row.get(0),
        )
        .ok();
    stored.map(|bytes| parse(&bytes)).unwrap_or_default()
}

fn parse(stored: &[u8]) -> BTreeSet<u16> {
    serde_json::from_slice::<Vec<u16>>(stored)
        .unwrap_or_default()
        .into_iter()
        .filter(|id| (1..=999).contains(id))
        .collect()
}
