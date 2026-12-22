//! Reads over `indexer_event` for Prowlarr's API: when an indexer's failing streak began and when
//! it last failed. The events are written by the indexer client (`indexers.rs`).

use rusqlite::{Connection, params};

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
    /// The indexers as the JSON list the queries take them in.
    fn ids(&self) -> String {
        serde_json::to_string(&self.indexers).unwrap_or_default()
    }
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

/// How a count of requests is grouped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupBy {
    /// By the `User-Agent` of the app.
    UserAgent,
    /// By the address of the app.
    Host,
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

/// Which `indexer_event` rows a page lists, and which page.
#[derive(Debug, Clone)]
pub struct EventPageQuery {
    /// When and of which indexers.
    pub scope: EventScope,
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

/// The conditions every read below has in common, over `?1` the first second, `?2` the last,
/// and `?3` the indexers as a JSON list.
const IN_SCOPE: &str = "at >= ?1 AND at <= ?2 AND indexer_id IN (SELECT value FROM json_each(?3))";

impl Store {
    /// For each indexer and kind of request in `scope`: how many, how many failed, and how long
    /// the ones with a time took.
    pub async fn kind_totals(&self, scope: EventScope) -> Result<Vec<KindTotals>, StoreError> {
        self.inner
            .readers
            .read(move |conn| {
                let mut statement = conn.prepare(&format!(
                    "SELECT indexer_id, kind, COUNT(*), COALESCE(SUM(ok = 0), 0), \
                     COUNT(CASE WHEN millis > 0 THEN 1 END), \
                     COALESCE(SUM(CASE WHEN millis > 0 THEN millis END), 0) \
                     FROM indexer_event WHERE {IN_SCOPE} GROUP BY indexer_id, kind \
                     ORDER BY indexer_id"
                ))?;
                let rows =
                    statement.query_map(params![scope.from, scope.to, scope.ids()], |row| {
                        Ok((
                            row.get::<_, u16>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, i64>(2)?,
                            row.get::<_, i64>(3)?,
                            row.get::<_, i64>(4)?,
                            row.get::<_, i64>(5)?,
                        ))
                    })?;
                let mut totals = Vec::new();
                for row in rows {
                    let (indexer_id, kind, total, failed, timed, millis) = row?;
                    if let Some(kind) = EventKind::parse(&kind) {
                        totals.push(KindTotals {
                            indexer_id,
                            kind,
                            total: count(total),
                            failed: count(failed),
                            timed: count(timed),
                            millis: count(millis),
                        });
                    }
                }
                Ok(totals)
            })
            .await
    }

    /// The searches, RSS syncs and downloads in `scope`, counted for each user agent or host,
    /// in the order of their names.
    pub async fn tallies(&self, scope: EventScope, by: GroupBy) -> Result<Vec<Tally>, StoreError> {
        let column = match by {
            GroupBy::UserAgent => "user_agent",
            GroupBy::Host => "host",
        };
        self.inner
            .readers
            .read(move |conn| {
                let mut statement = conn.prepare(&format!(
                    "SELECT COALESCE({column}, ''), SUM(kind IN ('query', 'rss')), \
                     SUM(kind = 'grab') FROM indexer_event \
                     WHERE {IN_SCOPE} AND kind IN ('query', 'rss', 'grab') \
                     GROUP BY COALESCE({column}, '') ORDER BY 1"
                ))?;
                let rows =
                    statement.query_map(params![scope.from, scope.to, scope.ids()], |row| {
                        Ok(Tally {
                            who: row.get(0)?,
                            queries: count(row.get(1)?),
                            grabs: count(row.get(2)?),
                        })
                    })?;
                Ok(rows.collect::<Result<_, _>>()?)
            })
            .await
    }

    /// A page of the events that match, in the order of their time and then of their id.
    pub async fn event_page(&self, query: EventPageQuery) -> Result<EventPage, StoreError> {
        let order = if query.newest_first { "DESC" } else { "ASC" };
        self.inner
            .readers
            .read(move |conn| {
                let kinds: Vec<&str> = query.kinds.iter().map(|kind| kind.as_str()).collect();
                let kinds = serde_json::to_string(&kinds).unwrap_or_default();
                let filter = format!(
                    "{IN_SCOPE} AND kind IN (SELECT value FROM json_each(?4)) \
                     AND (?5 IS NULL OR ok = ?5)"
                );
                let scope = &query.scope;
                let total: i64 = conn
                    .prepare(&format!(
                        "SELECT COUNT(*) FROM indexer_event WHERE {filter}"
                    ))?
                    .query_row(
                        params![scope.from, scope.to, scope.ids(), kinds, query.successful],
                        |row| row.get(0),
                    )?;
                let mut statement = conn.prepare(&format!(
                    "SELECT id, indexer_id, at, kind, ok, millis, user_agent, host, error \
                     FROM indexer_event WHERE {filter} \
                     ORDER BY at {order}, id {order} LIMIT ?6 OFFSET ?7"
                ))?;
                let rows = statement.query_map(
                    params![
                        scope.from,
                        scope.to,
                        scope.ids(),
                        kinds,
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
                Ok(EventPage {
                    total: count(total),
                    rows: page,
                })
            })
            .await
    }
}
