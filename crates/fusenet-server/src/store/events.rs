//! Reads over `indexer_event` for Prowlarr's API: when an indexer's failing streak began and when
//! it last failed. The events are written by the indexer client (`indexers.rs`).

use rusqlite::params;

use super::{Store, StoreError};

/// When an indexer's failures began and when the last was, in epoch seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FailureSpan {
    /// The first failed request since the last good one.
    pub first: i64,
    /// The last failed request.
    pub last: i64,
}

impl Store {
    /// The failures of `indexer_id` since its last good request, or `None` when it has none:
    /// it has never failed, or the failures have been pruned with the rest of its events.
    pub async fn failure_span(&self, indexer_id: u16) -> Result<Option<FailureSpan>, StoreError> {
        self.inner
            .readers
            .read(move |conn| {
                let (first, last): (Option<i64>, Option<i64>) = conn
                    .prepare(
                        "SELECT MIN(at), MAX(at) FROM indexer_event \
                         WHERE indexer_id = ?1 AND ok = 0 AND id > COALESCE( \
                           (SELECT MAX(id) FROM indexer_event WHERE indexer_id = ?1 AND ok = 1), 0)",
                    )?
                    .query_row(params![indexer_id], |row| Ok((row.get(0)?, row.get(1)?)))?;
                Ok(first.zip(last).map(|(first, last)| FailureSpan { first, last }))
            })
            .await
    }
}
