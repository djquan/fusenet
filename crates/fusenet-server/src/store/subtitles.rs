//! Catalogue and claim columns store the same JSON on every write.

use rusqlite::Row;
use serde::{Serialize, de::DeserializeOwned};

use super::StoreError;

pub(super) fn encode<T: Serialize>(set: Option<&T>) -> Result<Option<String>, StoreError> {
    set.map(serde_json::to_string)
        .transpose()
        .map_err(|e| std::io::Error::other(e).into())
}

pub(super) fn read<T: DeserializeOwned>(
    row: &Row<'_>,
    column: usize,
) -> rusqlite::Result<Option<T>> {
    use rusqlite::types::ValueRef;
    let parsed = match row.get_ref(column)? {
        ValueRef::Null => return Ok(None),
        ValueRef::Text(bytes) => serde_json::from_slice(bytes).ok(),
        _ => None,
    };
    if parsed.is_none() {
        tracing::warn!("unreadable subtitle records ignored, leaving those files in place");
    }
    Ok(parsed)
}
