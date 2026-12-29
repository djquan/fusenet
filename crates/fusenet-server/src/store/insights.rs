//! Local evidence for System and the optional release tie-break. Reads are
//! bounded by row count as well as time. They never request new listings.

use std::collections::{HashMap, HashSet};

use rusqlite::{Connection, params};

use super::{EventKind, MetaKey, Store, StoreError, meta};
use crate::collect::history::{History, Results};
use crate::domain::{FailKind, Timestamp};
use crate::indexers::aggregate::normalized;

const WINDOW: i64 = 30 * 86_400;
const JOBS: i64 = 500;
const SAMPLE: i64 = 2_000;

#[derive(Default)]
pub(crate) struct Performance {
    pub enabled: bool,
    pub indexers: HashMap<u16, Indexer>,
}

#[derive(Default)]
pub(crate) struct Indexer {
    pub searches: Requests,
    pub grabs: Requests,
    pub titles: u32,
    pub unique: u32,
    pub downloads: Results,
}

#[derive(Default)]
pub(crate) struct Requests {
    pub total: u32,
    pub ok: u32,
    timed: u64,
    millis: u64,
}

impl Requests {
    pub fn mean(&self) -> Option<u64> {
        self.millis.checked_div(self.timed)
    }
}

impl Store {
    /// Read a single snapshot per watcher step or comparison. A missing
    /// preference or an unreadable store cannot enable the tie-break.
    pub(crate) async fn release_history(&self, now: Timestamp) -> History {
        self.inner
            .readers
            .read(move |conn| {
                if enabled(conn)? {
                    Ok(history(conn, now)?)
                } else {
                    Ok(History::default())
                }
            })
            .await
            .unwrap_or_else(|error| {
                tracing::warn!(%error, "could not read release history");
                History::default()
            })
    }

    pub(crate) async fn indexer_performance(
        &self,
        now: Timestamp,
    ) -> Result<Performance, StoreError> {
        self.inner
            .readers
            .read(move |conn| {
                let mut indexers = HashMap::new();
                requests(conn, now, &mut indexers)?;
                titles(conn, now, &mut indexers)?;
                for (id, results) in history(conn, now)?.indexers {
                    indexers.entry(id).or_default().downloads = results;
                }
                Ok(Performance {
                    enabled: enabled(conn)?,
                    indexers,
                })
            })
            .await
    }
}

fn enabled(conn: &Connection) -> Result<bool, StoreError> {
    Ok(meta::get(conn, MetaKey::ReleaseHistory)?.as_deref() == Some(b"1"))
}

/// Only failures attributable to the release get a vote. Network failures,
/// passwords, failed scripts, duplicate refusals and local errors do not.
fn outcome(outcome: &str, failure: Option<&str>) -> Option<bool> {
    match outcome {
        "completed" => Some(true),
        "failed" => matches!(
            FailKind::parse(failure?)?,
            FailKind::Incomplete
                | FailKind::Damaged
                | FailKind::Unrepairable
                | FailKind::RepairFailed
                | FailKind::ExtractFailed
        )
        .then_some(false),
        _ => None,
    }
}

fn history(conn: &Connection, now: Timestamp) -> rusqlite::Result<History> {
    // Apply LIMIT inside the history walk so 100,000 uploads without a
    // release link cost no more than the same number of grabs.
    let mut statement = conn.prepare(
        "SELECT j.content, j.release_title, r.indexer_id, j.outcome, j.fail_kind FROM
           (SELECT id, finished, content, release_title, release_id, outcome, fail_kind
              FROM job INDEXED BY job_history
             WHERE phase='finished' AND finished BETWEEN ?1 AND ?2
             ORDER BY finished DESC LIMIT ?3) j
         LEFT JOIN release r ON r.id = j.release_id
         WHERE length(CAST(j.release_title AS BLOB)) BETWEEN 1 AND 512
         ORDER BY j.finished DESC, j.id DESC",
    )?;
    let mut rows = statement.query(params![now.secs().saturating_sub(WINDOW), now.secs(), JOBS])?;
    let mut seen = HashSet::new();
    let mut history = History::default();
    while let Some(row) = rows.next()? {
        let Some(completed) = outcome(row.get_ref(3)?.as_str()?, row.get_ref(4)?.as_str_or_null()?)
        else {
            continue;
        };
        let Some(id) = row.get_ref(0)?.as_blob_or_null()? else {
            continue;
        };
        let Ok(content) = <[u8; 32]>::try_from(id) else {
            continue;
        };
        if seen.insert(content) {
            history.record(row.get(2)?, row.get_ref(1)?.as_str()?, completed);
        }
    }
    Ok(history)
}

fn requests(
    conn: &Connection,
    now: Timestamp,
    by_id: &mut HashMap<u16, Indexer>,
) -> rusqlite::Result<()> {
    let mut statement = conn.prepare(
        "SELECT indexer_id, kind, ok, millis FROM indexer_event INDEXED BY indexer_event_at
         WHERE at BETWEEN ?1 AND ?2 ORDER BY at DESC, id DESC LIMIT ?3",
    )?;
    let mut rows = statement.query(params![
        now.secs().saturating_sub(WINDOW),
        now.secs(),
        SAMPLE
    ])?;
    while let Some(row) = rows.next()? {
        let indexer = by_id.entry(row.get(0)?).or_default();
        let count = match EventKind::parse(row.get_ref(1)?.as_str()?) {
            Some(EventKind::Query | EventKind::Rss) => &mut indexer.searches,
            Some(EventKind::Grab) => &mut indexer.grabs,
            Some(EventKind::Caps) | None => continue,
        };
        count.total += 1;
        count.ok += u32::from(row.get::<_, bool>(2)?);
        if let Some(ms) = row
            .get::<_, Option<i64>>(3)?
            .and_then(|ms| u64::try_from(ms).ok())
        {
            count.millis = count.millis.saturating_add(ms);
            count.timed += 1;
        }
    }
    Ok(())
}

/// Count distinct release names, once per indexer. This is a measure of
/// observed coverage, not proof that an NZB is exclusive to an indexer.
fn titles(
    conn: &Connection,
    now: Timestamp,
    by_id: &mut HashMap<u16, Indexer>,
) -> rusqlite::Result<()> {
    let mut statement = conn.prepare(
        "SELECT indexer_id, title FROM
           (SELECT indexer_id, title FROM release INDEXED BY release_seen
             WHERE last_seen BETWEEN ?1 AND ?2 ORDER BY last_seen DESC, id DESC LIMIT ?3)
         WHERE length(CAST(title AS BLOB)) BETWEEN 1 AND 512",
    )?;
    let mut rows = statement.query(params![
        now.secs().saturating_sub(WINDOW),
        now.secs(),
        SAMPLE
    ])?;
    let mut sources: HashMap<String, HashSet<u16>> = HashMap::new();
    while let Some(row) = rows.next()? {
        let title = normalized(row.get_ref(1)?.as_str()?);
        if !title.is_empty() {
            sources.entry(title).or_default().insert(row.get(0)?);
        }
    }
    for listed in sources.values() {
        for &id in listed {
            let indexer = by_id.entry(id).or_default();
            indexer.titles += 1;
            indexer.unique += u32::from(listed.len() == 1);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::testing::{steps_of, with_history};

    #[test]
    fn only_content_failures_can_lower_the_rating() {
        for failure in FailKind::ALL {
            let recorded = outcome("failed", Some(failure.as_str()));
            let attributable = matches!(
                failure,
                FailKind::Incomplete
                    | FailKind::Damaged
                    | FailKind::Unrepairable
                    | FailKind::RepairFailed
                    | FailKind::ExtractFailed
            );
            assert_eq!(recorded, attributable.then_some(false), "{failure:?}");
        }
        assert_eq!(outcome("completed", None), Some(true));
        assert_eq!(outcome("failed", Some("new_kind")), None);
    }

    #[test]
    fn the_history_read_is_bounded_even_with_thousands_of_uploads_and_expires() {
        let (mut db, _dir) = with_history(10_000);
        let now = Timestamp::from_secs(1_700_010_000);
        let steps = steps_of(&mut db, |conn| {
            assert!(history(conn, now).unwrap().indexers.is_empty());
        });
        assert!(steps < 30_000, "{steps} steps on uploads without links");
        db.execute_batch(
            "INSERT INTO release(indexer_id, guid, title, upstream_url, last_seen)
                VALUES (7, 'old', 'old title', 'https://example.test', 1700010000);
             UPDATE job SET release_id=1, release_title=name WHERE phase='finished';
             UPDATE job SET content=(SELECT content FROM job WHERE id=9998) WHERE id=9999;",
        )
        .unwrap();
        let measured = history(&db, now).unwrap();
        assert_eq!(
            measured.indexers[&7],
            Results {
                completed: 449,
                total: 499
            }
        );
        let expired = Timestamp::from_secs(now.secs() + WINDOW + 1);
        assert!(history(&db, expired).unwrap().indexers.is_empty());
    }

    #[test]
    fn refreshed_listings_count_even_after_thousands_of_other_titles_arrive() {
        let (mut db, _dir) = with_history(1);
        db.execute_batch(
            "INSERT INTO release(indexer_id, guid, title, upstream_url, last_seen)
                VALUES (1, 'first', 'Same.Title', '', 1);
             WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i < 10000)
                INSERT INTO release(indexer_id, guid, title, upstream_url, last_seen)
                SELECT 2, i, 'Other.' || i, '', 1 FROM n;
             UPDATE release SET last_seen=3 WHERE guid='first';
             INSERT INTO release(indexer_id, guid, title, upstream_url, last_seen)
                VALUES (2, 'second', 'SAME title', '', 2), (3, 'future', 'Future', '', 4);",
        )
        .unwrap();
        let mut totals = HashMap::new();
        let steps = steps_of(&mut db, |conn| {
            titles(conn, Timestamp::from_secs(3), &mut totals).unwrap();
        });
        assert_eq!(totals.len(), 2);
        assert_eq!((totals[&1].titles, totals[&1].unique), (1, 0));
        assert_eq!((totals[&2].titles, totals[&2].unique), (1_999, 1_998));
        assert!(steps < 60_000, "{steps} steps on the latest 2,000 listings");
    }

    #[test]
    fn failed_requests_and_zero_durations_count_but_caps_and_unknown_times_do_not_skew_the_mean() {
        let (db, _dir) = with_history(1);
        db.execute_batch(
            "INSERT INTO indexer_event(indexer_id, at, kind, ok, millis) VALUES
                (1, 3, 'query', 1, 0), (1, 2, 'rss', 0, 8), (1, 1, 'query', 1, NULL),
                (1, 1, 'grab', 1, 20), (1, 2, 'caps', 1, 1000), (1, 4, 'rss', 1, 9999);",
        )
        .unwrap();
        let mut totals = HashMap::new();
        requests(&db, Timestamp::from_secs(3), &mut totals).unwrap();
        let row = &totals[&1];
        assert_eq!(
            (row.searches.ok, row.searches.total, row.searches.mean()),
            (2, 3, Some(4))
        );
        assert_eq!(row.grabs.mean(), Some(20));
    }
}
