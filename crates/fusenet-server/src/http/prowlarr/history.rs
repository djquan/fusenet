//! `GET /api/v1/history`: the requests that reached the indexers, a page of them at a time, as
//! Prowlarr's history lists them. A record is an `indexer_event`: a caps fetch is its auth
//! query, a search with text or ids its query, one with neither its RSS sync, a download its
//! release grabbed. Events of an indexer that is no longer configured are not listed, as
//! Prowlarr drops an indexer's history with it, and the events are kept for 90 days.

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Response, StatusCode};
use serde::Serialize;

use super::{message, ok, read};
use crate::http::body::Params;
use crate::http::ctx::Ctx;
use crate::http::date::iso8601;
use crate::store::{EventKind, EventPageQuery, EventRow, EventScope};

/// A page is at most this many records, as Q33 of the plan says for the SABnzbd history.
const MOST_PER_PAGE: u64 = 1000;

/// A page is this many records when the request does not say.
const PER_PAGE: u64 = 10;

/// Prowlarr's `HistoryEventType`. Its numbers are what a request filters by.
#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
enum EventType {
    ReleaseGrabbed,
    IndexerQuery,
    IndexerRss,
    IndexerAuth,
}

impl EventType {
    fn of(kind: EventKind) -> Self {
        match kind {
            EventKind::Grab => Self::ReleaseGrabbed,
            EventKind::Query => Self::IndexerQuery,
            EventKind::Rss => Self::IndexerRss,
            EventKind::Caps => Self::IndexerAuth,
        }
    }
}

/// The kind of event a number of `HistoryEventType` names, for the numbers that name one:
/// 0 (unknown) and 5 (info) are events fusenet never writes.
fn kind_of(number: i64) -> Option<EventKind> {
    match number {
        1 => Some(EventKind::Grab),
        2 => Some(EventKind::Query),
        3 => Some(EventKind::Rss),
        4 => Some(EventKind::Caps),
        _ => None,
    }
}

#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
enum Direction {
    Ascending,
    Descending,
}

/// Prowlarr's `HistoryResource`.
#[derive(Serialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct Record {
    id: i64,
    indexer_id: u16,
    date: String,
    download_id: Option<String>,
    successful: bool,
    event_type: EventType,
    data: BTreeMap<&'static str, String>,
}

impl Record {
    fn of(row: EventRow) -> Self {
        let mut data = BTreeMap::new();
        if let Some(agent) = row.user_agent {
            data.insert("source", agent);
        }
        if let Some(host) = row.host {
            data.insert("host", host);
        }
        if let Some(millis) = row.millis {
            data.insert("elapsedTime", millis.to_string());
        }
        data.insert("cached", "0".to_owned());
        if let Some(error) = row.error {
            data.insert("error", error);
        }
        Self {
            id: row.id,
            indexer_id: row.indexer_id,
            date: iso8601(row.at),
            download_id: None,
            successful: row.ok,
            event_type: EventType::of(row.kind),
            data,
        }
    }
}

/// Prowlarr's `HistoryResourcePagingResource`.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Page {
    page: u64,
    page_size: u64,
    sort_key: &'static str,
    sort_direction: Direction,
    total_records: u64,
    records: Vec<Record>,
}

/// What a request asks for.
#[derive(Debug, PartialEq, Eq)]
struct Query {
    page: u64,
    page_size: u64,
    direction: Direction,
    kinds: Vec<EventKind>,
    successful: Option<bool>,
    indexers: Vec<u16>,
}

const ALL_KINDS: [EventKind; 4] = [
    EventKind::Grab,
    EventKind::Query,
    EventKind::Rss,
    EventKind::Caps,
];

/// Reads the request. A page past 1 and a page size past the most are what they are clamped to,
/// and the one sort Prowlarr has is the date, so `sortKey` is read and ignored. A `downloadId`
/// matches nothing, because fusenet's requests have none. The error is what a client is told
/// with a 400.
fn query(params: &Params, configured: &[u16]) -> Result<Query, String> {
    let page = read::number(params, "page")?.unwrap_or(1).max(1);
    let page_size = match read::number(params, "pageSize")? {
        None | Some(0) => PER_PAGE,
        Some(size) => size.min(MOST_PER_PAGE),
    };
    let direction = match params
        .get("sortDirection")
        .map(str::trim)
        .filter(|word| !word.is_empty())
    {
        Some(word) if word.eq_ignore_ascii_case("ascending") => Direction::Ascending,
        Some(word)
            if word.eq_ignore_ascii_case("descending") || word.eq_ignore_ascii_case("default") =>
        {
            Direction::Descending
        }
        None => Direction::Descending,
        Some(word) => {
            return Err(format!(
                "sortDirection is default, ascending or descending, not {word}"
            ));
        }
    };
    let numbers = read::numbers(params, "eventType")?;
    let kinds = if numbers.is_empty() {
        ALL_KINDS.to_vec()
    } else {
        ALL_KINDS
            .into_iter()
            .filter(|kind| numbers.iter().any(|number| kind_of(*number) == Some(*kind)))
            .collect()
    };
    let successful = read::flag(params, "successful")?;
    let asked = read::numbers(params, "indexerIds")?;
    let mut indexers = configured.to_vec();
    if !asked.is_empty() {
        indexers.retain(|id| asked.contains(&i64::from(*id)));
    }
    if params
        .get("downloadId")
        .is_some_and(|id| !id.trim().is_empty())
    {
        indexers.clear();
    }
    Ok(Query {
        page,
        page_size,
        direction,
        kinds,
        successful,
        indexers,
    })
}

/// The answer. The future holds none of the request, which could not be held across an await.
pub fn history(ctx: &Ctx) -> impl Future<Output = Response<Body>> + Send + use<> {
    let app = ctx.app.clone();
    let configured: Vec<u16> = Arc::clone(&ctx.snap)
        .settings
        .indexers
        .iter()
        .map(|cfg| cfg.id.get())
        .collect();
    let asked = query(&ctx.request.params, &configured);
    async move {
        let asked = match asked {
            Ok(asked) => asked,
            Err(text) => return message(StatusCode::BAD_REQUEST, &text),
        };
        let page = app
            .store()
            .event_page(EventPageQuery {
                scope: EventScope {
                    from: i64::MIN,
                    to: i64::MAX,
                    indexers: asked.indexers,
                },
                kinds: asked.kinds,
                successful: asked.successful,
                newest_first: asked.direction == Direction::Descending,
                offset: (asked.page - 1).saturating_mul(asked.page_size),
                limit: asked.page_size,
            })
            .await;
        match page {
            Ok(page) => ok(&Page {
                page: asked.page,
                page_size: asked.page_size,
                sort_key: "date",
                sort_direction: asked.direction,
                total_records: page.total,
                records: page.rows.into_iter().map(Record::of).collect(),
            }),
            Err(error) => {
                tracing::warn!(%error, "the indexer history could not be read");
                message(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "fusenet could not answer",
                )
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(text: &str) -> Result<Query, String> {
        query(&Params::from_query(Some(text)), &[1, 2, 3])
    }

    #[test]
    fn with_no_parameter_it_is_the_first_ten_newest_first_of_every_kind_and_indexer() {
        assert_eq!(
            ask("").unwrap(),
            Query {
                page: 1,
                page_size: 10,
                direction: Direction::Descending,
                kinds: ALL_KINDS.to_vec(),
                successful: None,
                indexers: vec![1, 2, 3],
            }
        );
    }

    #[test]
    fn a_page_and_a_page_size_are_clamped() {
        let query = ask("page=0&pageSize=0").unwrap();
        assert_eq!((query.page, query.page_size), (1, 10));
        let query = ask("page=7&pageSize=5000").unwrap();
        assert_eq!((query.page, query.page_size), (7, 1000));
        assert_eq!(ask("pageSize=1000").unwrap().page_size, 1000);
        assert_eq!(ask("pageSize=1").unwrap().page_size, 1);
    }

    #[test]
    fn the_numbers_of_event_types_pick_the_kinds_and_the_unknown_ones_pick_none() {
        let kinds = |text: &str| ask(text).unwrap().kinds;
        assert_eq!(kinds("eventType=1"), [EventKind::Grab]);
        assert_eq!(
            kinds("eventType=3&eventType=2"),
            [EventKind::Query, EventKind::Rss]
        );
        assert_eq!(kinds("eventType=4,1"), [EventKind::Grab, EventKind::Caps]);
        assert_eq!(kinds("eventType=0&eventType=5&eventType=6"), []);
        assert_eq!(kinds("eventType="), ALL_KINDS);
    }

    #[test]
    fn indexers_narrow_to_the_configured_ones_asked_for_and_a_download_id_matches_none() {
        assert_eq!(ask("indexerIds=2&indexerIds=9").unwrap().indexers, [2]);
        assert!(ask("indexerIds=-1").unwrap().indexers.is_empty());
        assert!(ask("downloadId=abc").unwrap().indexers.is_empty());
        assert_eq!(ask("downloadId=%20").unwrap().indexers, [1, 2, 3]);
    }

    #[test]
    fn a_direction_is_ascending_descending_or_default() {
        assert_eq!(
            ask("sortDirection=Ascending").unwrap().direction,
            Direction::Ascending
        );
        assert_eq!(
            ask("sortDirection=default").unwrap().direction,
            Direction::Descending
        );
        assert_eq!(
            ask("sortDirection=").unwrap().direction,
            Direction::Descending
        );
    }

    #[test]
    fn what_cannot_be_read_is_refused_in_words() {
        for text in [
            "page=x",
            "pageSize=-1",
            "sortDirection=up",
            "eventType=a",
            "successful=maybe",
            "indexerIds=1;2",
        ] {
            assert!(!ask(text).unwrap_err().is_empty(), "{text}");
        }
    }

    #[test]
    fn a_record_has_what_the_event_has_and_says_it_was_not_cached() {
        let record = Record::of(EventRow {
            id: 7,
            indexer_id: 2,
            at: 1_700_000_000,
            kind: EventKind::Caps,
            ok: false,
            millis: Some(42),
            user_agent: Some("Sonarr/4".into()),
            host: Some("10.0.0.5".into()),
            error: Some("HTTP 503".into()),
        });
        assert_eq!(record.date, "2023-11-14T22:13:20Z");
        assert_eq!(record.event_type, EventType::IndexerAuth);
        assert!(!record.successful);
        assert_eq!(
            record.data,
            BTreeMap::from([
                ("source", "Sonarr/4".to_owned()),
                ("host", "10.0.0.5".to_owned()),
                ("elapsedTime", "42".to_owned()),
                ("cached", "0".to_owned()),
                ("error", "HTTP 503".to_owned()),
            ])
        );
        let bare = Record::of(EventRow {
            id: 8,
            indexer_id: 1,
            at: 0,
            kind: EventKind::Grab,
            ok: true,
            millis: None,
            user_agent: None,
            host: None,
            error: None,
        });
        assert_eq!(bare.data, BTreeMap::from([("cached", "0".to_owned())]));
    }
}
