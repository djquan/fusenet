//! Reads over `indexer_event` for Prowlarr's API: when an indexer's failing streak began and when
//! it last failed, how many requests of what kind there were, and the requests a page at a time.
//! The events are written by the indexer client (`indexers.rs`).
//!
//! Dashboards ask for the counts of every event that is kept, again and again, and there may be
//! hundreds of thousands. So the store keeps those counts in memory ([`Counted`]): events are only
//! added, and each read counts those that are new. When some were deleted, which the hourly prune
//! does, the next read counts again from the start.

use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, PoisonError};

use rusqlite::{Connection, Row, params};

use super::{EventKind, Store, StoreError};
use crate::domain::Timestamp;

/// When an indexer's failures began and when the last was, in epoch seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FailureSpan {
    /// The first failed request since the last good one.
    pub first: i64,
    /// The last failed request.
    pub last: i64,
}

impl Store {
    /// The failures of `indexer_id` since its last good request, as of `now`, or `None` when it has
    /// none: it has never failed, or the failures have been pruned with the rest of its events. An
    /// event after `now` was written by a clock that was ahead, and counts as none.
    pub async fn failure_span(
        &self,
        indexer_id: u16,
        now: Timestamp,
    ) -> Result<Option<FailureSpan>, StoreError> {
        self.inner
            .readers
            .read(move |conn| failure_span(conn, indexer_id, now))
            .await
    }
}

/// Walks the indexer's own events of each kind from the newest back to the last good one, by the
/// index of them. Every page of the UI and the notifications ask this for as long as an indexer
/// fails, which may be for months, beside others that answer hundreds of times a day.
pub(super) fn failure_span(
    conn: &Connection,
    indexer_id: u16,
    now: Timestamp,
) -> Result<Option<FailureSpan>, StoreError> {
    let mut statement = conn.prepare(
        "SELECT ok, at, id FROM indexer_event INDEXED BY indexer_event_window \
         WHERE indexer_id = ?1 AND kind = ?2 AND at BETWEEN ?3 AND ?4 ORDER BY at DESC, id DESC",
    )?;
    let mut good = (0, 0);
    let mut failed: Vec<(i64, i64)> = Vec::new();
    for kind in EventKind::ALL {
        let mut rows = statement.query(params![indexer_id, kind.as_str(), good.0, now.secs()])?;
        while let Some(row) = rows.next()? {
            let event = (row.get(1)?, row.get(2)?);
            if row.get(0)? {
                good = good.max(event);
                break;
            }
            failed.push(event);
        }
    }
    let since = || {
        failed
            .iter()
            .filter(|event| **event > good)
            .map(|(at, _)| *at)
    };
    Ok(since()
        .min()
        .zip(since().max())
        .map(|(first, last)| FailureSpan { first, last }))
}

/// Which events a read looks at: those from `from` to `to`, both included, of these indexers.
#[derive(Debug, Clone)]
pub struct EventScope {
    /// The first second.
    pub from: i64,
    /// The last second.
    pub to: i64,
    /// The indexers whose events count. None means no event does.
    pub indexers: Vec<u16>,
}

impl EventScope {
    /// Whether no event is left out for its time.
    fn is_all_time(&self) -> bool {
        (self.from, self.to) == (i64::MIN, i64::MAX)
    }
}

/// The requests of a scope, counted.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EventCounts {
    /// For each indexer, by number, and each kind of request it has: how many.
    pub totals: Vec<KindTotals>,
    /// For each user agent, by name.
    pub agents: Vec<Tally>,
    /// For each address, in the order of their text.
    pub hosts: Vec<Tally>,
}

/// What one indexer saw of one kind of request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KindTotals {
    /// The indexer.
    pub indexer_id: u16,
    /// The kind of request.
    pub kind: EventKind,
    /// How many there were.
    pub total: u64,
    /// How many of them did not get a usable answer.
    pub failed: u64,
    /// How many have a time that is more than nothing.
    pub timed: u64,
    /// The sum of those times, in milliseconds.
    pub millis: u64,
}

/// The requests of one user agent or one host, other than caps fetches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tally {
    /// The user agent or the address; empty when the request had none.
    pub who: String,
    /// Searches and RSS syncs.
    pub queries: u64,
    /// Downloads.
    pub grabs: u64,
}

/// Searches with RSS syncs, and downloads, by who asked.
type Asked = BTreeMap<String, (u64, u64)>;

/// The events of one indexer, counted.
#[derive(Debug, Default)]
struct OfIndexer {
    kinds: BTreeMap<EventKind, KindTotals>,
    agents: Asked,
    hosts: Asked,
}

/// The text of the column `at`, empty for NULL.
fn text<'a>(row: &'a Row<'_>, at: usize) -> rusqlite::Result<&'a str> {
    Ok(row.get_ref(at)?.as_str_or_null()?.unwrap_or_default())
}

/// Events counted by indexer.
#[derive(Debug, Default)]
struct Tallied(BTreeMap<u16, OfIndexer>);

impl Tallied {
    /// Counts the rows of `sql`, whose columns are [`COUNTED`], and says the id of the last.
    fn count(
        &mut self,
        conn: &Connection,
        sql: &str,
        values: impl rusqlite::Params,
    ) -> Result<Option<i64>, StoreError> {
        let mut last = None;
        let mut statement = conn.prepare(sql)?;
        let mut rows = statement.query(values)?;
        while let Some(row) = rows.next()? {
            last = Some(row.get(0)?);
            let indexer_id = row.get(1)?;
            let Some(kind) = EventKind::parse(text(row, 2)?) else {
                continue;
            };
            let ok: bool = row.get(3)?;
            let millis = row.get::<_, Option<i64>>(4)?.map_or(0, count);
            let of = self.0.entry(indexer_id).or_default();
            let totals = of.kinds.entry(kind).or_insert(KindTotals {
                indexer_id,
                kind,
                total: 0,
                failed: 0,
                timed: 0,
                millis: 0,
            });
            totals.total += 1;
            totals.failed += u64::from(!ok);
            totals.timed += u64::from(millis > 0);
            totals.millis = totals.millis.saturating_add(millis);
            let (query, grab) = match kind {
                EventKind::Query | EventKind::Rss => (1, 0),
                EventKind::Grab => (0, 1),
                EventKind::Caps => continue,
            };
            for (asked, who) in [(&mut of.agents, 5), (&mut of.hosts, 6)] {
                let who = text(row, who)?;
                if let Some((queries, grabs)) = asked.get_mut(who) {
                    (*queries, *grabs) = (*queries + query, *grabs + grab);
                } else {
                    asked.insert(who.to_owned(), (query, grab));
                }
            }
        }
        Ok(last)
    }

    fn of<'a>(&'a self, indexers: &'a [u16]) -> impl Iterator<Item = &'a OfIndexer> {
        let named = |(id, _): &(&u16, &OfIndexer)| indexers.contains(id);
        self.0.iter().filter(named).map(|(_, of)| of)
    }

    fn counts(&self, indexers: &[u16]) -> EventCounts {
        let asked = |by: fn(&OfIndexer) -> &Asked| {
            let mut all = Asked::new();
            for (who, (queries, grabs)) in self.of(indexers).flat_map(by) {
                let sum = all.entry(who.clone()).or_default();
                (sum.0, sum.1) = (sum.0 + queries, sum.1 + grabs);
            }
            let tally = |(who, (queries, grabs))| Tally {
                who,
                queries,
                grabs,
            };
            all.into_iter().map(tally).collect()
        };
        EventCounts {
            totals: (self.of(indexers))
                .flat_map(|of| of.kinds.values().copied())
                .collect(),
            agents: asked(|of| &of.agents),
            hosts: asked(|of| &of.hosts),
        }
    }
}

/// Every event that is kept, counted.
#[derive(Debug, Default)]
pub(super) struct Counted {
    tallied: Tallied,
    /// The id of the newest event that is counted.
    last: i64,
    /// How many events commits had deleted when the count began (`Counters::events`).
    deleted: u64,
}

impl Counted {
    /// Counts the events that were added since the last call, or every one when some were deleted.
    /// `deleted` is how many were before this read began: one that is deleted meanwhile is counted
    /// until the next call.
    fn catch_up(&mut self, conn: &Connection, deleted: u64) -> Result<&Tallied, StoreError> {
        let mut now = if self.deleted == deleted {
            std::mem::take(self)
        } else {
            Self {
                deleted,
                ..Self::default()
            }
        };
        let sql = format!("SELECT {COUNTED} FROM indexer_event WHERE id > ?1 ORDER BY id");
        // A read that fails leaves nothing counted, and the next begins again.
        let last = now.tallied.count(conn, &sql, [now.last])?;
        now.last = last.unwrap_or(now.last);
        *self = now;
        Ok(&self.tallied)
    }
}

/// Which `indexer_event` rows a page lists, and which page.
#[derive(Debug, Clone)]
pub struct EventPageQuery {
    /// Of which indexers. None means no event is.
    pub indexers: Vec<u16>,
    /// The kinds of request that are listed.
    pub kinds: Vec<EventKind>,
    /// Only the ones that did or did not get a usable answer, if set.
    pub successful: Option<bool>,
    /// Newest first, or oldest.
    pub newest_first: bool,
    /// Rows to skip.
    pub offset: u64,
    /// Rows to give.
    pub limit: u64,
}

/// An `indexer_event` row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventRow {
    /// The row's id.
    pub id: i64,
    /// The indexer.
    pub indexer_id: u16,
    /// When, in epoch seconds.
    pub at: i64,
    /// What kind of request.
    pub kind: EventKind,
    /// Whether the indexer gave a usable answer.
    pub ok: bool,
    /// How long it took, in milliseconds.
    pub millis: Option<u64>,
    /// The `User-Agent` of the app that caused it.
    pub user_agent: Option<String>,
    /// The address of the app.
    pub host: Option<String>,
    /// What went wrong.
    pub error: Option<String>,
}

/// One page of events and how many there are in all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventPage {
    /// Every row that matches, not only this page's.
    pub total: u64,
    /// The page.
    pub rows: Vec<EventRow>,
}

fn count(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}

/// The columns [`Tallied::count`] reads.
const COUNTED: &str = "id, indexer_id, kind, ok, millis, user_agent, host";

impl Store {
    /// The requests in `scope`, counted by indexer and kind, by user agent and by host.
    pub async fn event_counts(&self, scope: EventScope) -> Result<EventCounts, StoreError> {
        self.counting(move |conn, counted, deleted| {
            if scope.is_all_time() {
                return Ok(counted.catch_up(conn, deleted)?.counts(&scope.indexers));
            }
            let mut tallied = Tallied::default();
            let sql = format!(
                "SELECT {COUNTED} FROM indexer_event INDEXED BY indexer_event_at \
                 WHERE at BETWEEN ?1 AND ?2"
            );
            tallied.count(conn, &sql, [scope.from, scope.to])?;
            Ok(tallied.counts(&scope.indexers))
        })
        .await
    }

    /// A page of the events that match, in the order of their time and then of their id.
    pub async fn event_page(&self, query: EventPageQuery) -> Result<EventPage, StoreError> {
        self.counting(move |conn, counted, deleted| {
            let tx = conn.unchecked_transaction()?;
            page(&tx, counted.catch_up(&tx, deleted)?, &query)
        })
        .await
    }

    /// Runs `read` with the counts of every event and how many events had been deleted before it.
    async fn counting<T: Send + 'static>(
        &self,
        read: impl FnOnce(&Connection, &mut Counted, u64) -> Result<T, StoreError> + Send + 'static,
    ) -> Result<T, StoreError> {
        let counted = Arc::clone(&self.inner.counted);
        let counters = Arc::clone(&self.inner.counters);
        self.inner
            .readers
            .read(move |conn| {
                let mut counted = counted.lock().unwrap_or_else(PoisonError::into_inner);
                let deleted = counters.events.load(Ordering::Acquire);
                read(conn, &mut counted, deleted)
            })
            .await
    }
}

/// The page of the events that match `query`, and how many do, which `tallied` knows.
fn page(
    conn: &Connection,
    tallied: &Tallied,
    query: &EventPageQuery,
) -> Result<EventPage, StoreError> {
    let total = tallied
        .of(&query.indexers)
        .flat_map(|of| of.kinds.values())
        .filter(|totals| query.kinds.contains(&totals.kind))
        .map(|totals| match query.successful {
            None => totals.total,
            Some(true) => totals.total - totals.failed,
            Some(false) => totals.failed,
        })
        .sum();
    if query.offset >= total {
        return Ok(EventPage {
            total,
            rows: Vec::new(),
        });
    }
    let order = if query.newest_first { "DESC" } else { "ASC" };
    let kinds: Vec<&str> = query.kinds.iter().map(|kind| kind.as_str()).collect();
    let mut statement = conn.prepare(&format!(
        "SELECT id, indexer_id, at, kind, ok, millis, user_agent, host, error \
         FROM indexer_event INDEXED BY indexer_event_at \
         WHERE indexer_id IN (SELECT value FROM json_each(?1)) \
           AND kind IN (SELECT value FROM json_each(?2)) AND (?3 IS NULL OR ok = ?3) \
         ORDER BY at {order}, id {order} LIMIT ?4 OFFSET ?5"
    ))?;
    let rows = statement.query_map(
        params![
            serde_json::to_string(&query.indexers).unwrap_or_default(),
            serde_json::to_string(&kinds).unwrap_or_default(),
            query.successful,
            i64::try_from(query.limit).unwrap_or(i64::MAX),
            i64::try_from(query.offset).unwrap_or(i64::MAX),
        ],
        |row| {
            Ok((
                EventRow {
                    id: row.get(0)?,
                    indexer_id: row.get(1)?,
                    at: row.get(2)?,
                    kind: EventKind::Caps,
                    ok: row.get(4)?,
                    millis: row.get::<_, Option<i64>>(5)?.map(count),
                    user_agent: row.get(6)?,
                    host: row.get(7)?,
                    error: row.get(8)?,
                },
                row.get::<_, String>(3)?,
            ))
        },
    )?;
    let mut page = Vec::new();
    for row in rows {
        let (mut event, kind) = row?;
        if let Some(kind) = EventKind::parse(&kind) {
            event.kind = kind;
            page.push(event);
        }
    }
    Ok(EventPage { total, rows: page })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::testing::{TempDir, steps_of, with_library};
    use crate::store::{DataDirLock, EVENT_KEEP_SECS, NewEvent};

    const ALL: EventScope = EventScope {
        from: i64::MIN,
        to: i64::MAX,
        indexers: Vec::new(),
    };

    fn of(indexers: &[u16], from: i64, to: i64) -> EventScope {
        EventScope {
            from,
            to,
            indexers: indexers.to_vec(),
        }
    }

    /// `count` events, a second apart from `from`, of five indexers that answer three apps.
    fn insert(conn: &Connection, from: i64, count: i64) {
        conn.execute_batch(&format!(
            "WITH RECURSIVE n(i) AS (SELECT {from} UNION ALL SELECT i + 1 FROM n WHERE i < {from} + {count} - 1) \
             INSERT INTO indexer_event (indexer_id, at, kind, ok, millis, user_agent, host) \
             SELECT i % 5 + 1, i, CASE i % 7 WHEN 0 THEN 'grab' WHEN 1 THEN 'caps' WHEN 2 THEN 'query' ELSE 'rss' END, \
               i % 11 > 0, CASE WHEN i % 3 THEN i % 400 END, \
               CASE i % 4 WHEN 0 THEN 'Sonarr' WHEN 1 THEN 'Radarr' WHEN 2 THEN '' END, \
               CASE WHEN i % 2 THEN '10.0.0.' || (i % 3) END FROM n;"
        ))
        .unwrap();
    }

    /// What the events that are there come to, by SQL that reads each one.
    fn by_sql(conn: &Connection, scope: &EventScope) -> EventCounts {
        let ids = serde_json::to_string(&scope.indexers).unwrap();
        let within = "FROM indexer_event WHERE at >= ?1 AND at <= ?2 \
                      AND indexer_id IN (SELECT value FROM json_each(?3))";
        let values = params![scope.from, scope.to, ids];
        let mut totals: Vec<KindTotals> = conn
            .prepare(&format!(
                "SELECT indexer_id, kind, COUNT(*), SUM(ok = 0), SUM(COALESCE(millis, 0) > 0), \
                 SUM(COALESCE(millis, 0)) {within} GROUP BY indexer_id, kind"
            ))
            .unwrap()
            .query_map(values, |row| {
                Ok(KindTotals {
                    indexer_id: row.get(0)?,
                    kind: EventKind::parse(&row.get::<_, String>(1)?).unwrap(),
                    total: count(row.get(2)?),
                    failed: count(row.get(3)?),
                    timed: count(row.get(4)?),
                    millis: count(row.get(5)?),
                })
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        totals.sort_by_key(|totals| (totals.indexer_id, totals.kind));
        let tallies = |column: &str| -> Vec<Tally> {
            conn.prepare(&format!(
                "SELECT COALESCE({column}, ''), SUM(kind IN ('query', 'rss')), SUM(kind = 'grab') \
                 {within} AND kind <> 'caps' GROUP BY 1 ORDER BY 1"
            ))
            .unwrap()
            .query_map(values, |row| {
                Ok(Tally {
                    who: row.get(0)?,
                    queries: count(row.get(1)?),
                    grabs: count(row.get(2)?),
                })
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
        };
        EventCounts {
            totals,
            agents: tallies("user_agent"),
            hosts: tallies("host"),
        }
    }

    /// The counts and a page of the store are what its events are, at each scope a client asks for.
    async fn assert_true(store: &Store, what: &str) {
        for scope in [
            of(&[1, 2, 3, 4, 5], ALL.from, ALL.to),
            of(&[2, 4, 9], ALL.from, ALL.to),
            of(&[], ALL.from, ALL.to),
            of(&[1, 3], 1_200, 2_500),
        ] {
            let asked = scope.clone();
            let truth = store.sql(move |conn| Ok(by_sql(conn, &asked))).await;
            let counts = store.event_counts(scope).await.unwrap();
            assert_eq!(counts, truth.unwrap(), "{what}");
        }
        for (kinds, successful) in [
            (EventKind::ALL.to_vec(), None),
            (vec![EventKind::Grab, EventKind::Caps], Some(true)),
            (vec![EventKind::Rss], Some(false)),
        ] {
            let names: Vec<&str> = kinds.iter().map(|kind| kind.as_str()).collect();
            let names = serde_json::to_string(&names).unwrap();
            let ids = store.sql(move |conn| {
                let mut statement = conn.prepare(
                    "SELECT id FROM indexer_event WHERE indexer_id IN (2, 5) \
                     AND kind IN (SELECT value FROM json_each(?1)) AND ok = COALESCE(?2, ok) \
                     ORDER BY at DESC, id DESC",
                )?;
                let ids = statement.query_map(params![names, successful], |row| row.get(0))?;
                Ok(ids.collect::<Result<Vec<i64>, _>>()?)
            });
            let ids = ids.await.unwrap();
            let page = store.event_page(EventPageQuery {
                indexers: vec![2, 5],
                kinds,
                successful,
                newest_first: true,
                offset: 3,
                limit: 10,
            });
            let page = page.await.unwrap();
            assert_eq!(page.total, ids.len() as u64, "{what}");
            let listed: Vec<i64> = page.rows.iter().map(|row| row.id).collect();
            let expected: Vec<i64> = ids.into_iter().skip(3).take(10).collect();
            assert_eq!(listed, expected, "{what}");
        }
    }

    #[tokio::test]
    async fn the_counts_are_those_of_the_events_that_are_there_whatever_came_and_went() {
        let dir = TempDir::new("event-counts");
        let store = Store::open(DataDirLock::acquire(dir.path()).unwrap()).unwrap();
        assert_true(&store, "with no event").await;
        for (from, count) in [(1_000, 1_000), (2_000, 700), (2_700, 1)] {
            let add = move |conn: &Connection| {
                insert(conn, from, count);
                Ok(())
            };
            store.sql(add).await.unwrap();
            assert_true(&store, "after some more").await;
        }
        let at = |secs: i64| Timestamp::from_secs(secs + EVENT_KEEP_SECS);
        assert_eq!(store.prune(at(1_500)).await.unwrap().events, 500);
        assert_true(&store, "after the oldest went").await;
        assert_eq!(store.prune(at(9_000)).await.unwrap().events, 1_201);
        // The number of an event that is gone is given again.
        let event = NewEvent {
            indexer_id: 2,
            at: Timestamp::from_secs(1_300),
            kind: EventKind::Grab,
            ok: true,
            millis: Some(7),
            user_agent: Some("Lidarr".into()),
            host: None,
            error: None,
        };
        store.record_event(event).await.unwrap();
        assert_true(&store, "after all went and one came").await;
    }

    /// A dashboard asks for them every few seconds.
    #[test]
    fn the_counts_are_read_from_the_events_that_are_new_and_a_page_from_those_it_lists() {
        let (mut conn, _dir) = with_library(1);
        insert(&conn, 1, 60_000);
        let mut counted = Counted::default();
        let asked = |kinds: &[EventKind], offset| EventPageQuery {
            indexers: vec![1, 2, 3, 4, 5],
            kinds: kinds.to_vec(),
            successful: None,
            newest_first: true,
            offset,
            limit: 50,
        };
        let mut read = |conn: &mut Connection| {
            steps_of(conn, |conn| {
                counted.catch_up(conn, 0).unwrap();
            })
        };
        let first = read(&mut conn);
        assert!(first > 60_000, "{first} steps for the first read");
        insert(&conn, 60_001, 3);
        let next = read(&mut conn);
        assert!(next < 100, "{next} steps for three new events");
        let tallied = counted.catch_up(&conn, 0).unwrap();
        let newest = steps_of(&mut conn, |conn| {
            let listed = page(conn, tallied, &asked(&EventKind::ALL, 0)).unwrap();
            assert_eq!((listed.total, listed.rows.len()), (60_003, 50));
        });
        assert!(newest < 5_000, "{newest} steps for the newest page");
        let past = page(&conn, tallied, &asked(&EventKind::ALL, 60_003)).unwrap();
        assert!(past.rows.is_empty(), "a page past the last");
    }
}
