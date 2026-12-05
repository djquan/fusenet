//! `GET /api/v1/indexerstats`: what the indexers saw, counted as Prowlarr counts it from its
//! history (Homepage sums the four numbers of each indexer). The events are the requests that
//! reached an indexer: a caps fetch is Prowlarr's auth query, a search with text or ids is its
//! query, one with neither its RSS sync, a download its grab. A repeat served from `nzb/` is no
//! request to the indexer and is not counted.

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Response, StatusCode};
use serde::Serialize;

use super::{message, ok, read};
use crate::http::body::Params;
use crate::http::ctx::Ctx;
use crate::store::{EventKind, EventScope, GroupBy, KindTotals, Tally};

/// Prowlarr's `IndexerStatistics`.
#[derive(Serialize, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct IndexerStats {
    indexer_id: u16,
    indexer_name: String,
    average_response_time: i32,
    average_grab_response_time: i32,
    number_of_queries: i32,
    number_of_grabs: i32,
    number_of_rss_queries: i32,
    number_of_auth_queries: i32,
    number_of_failed_queries: i32,
    number_of_failed_grabs: i32,
    number_of_failed_rss_queries: i32,
    number_of_failed_auth_queries: i32,
}

/// Prowlarr's `UserAgentStatistics` and `HostStatistics`, which differ only in the name of the
/// first field.
#[derive(Serialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct UserAgentStats {
    user_agent: String,
    number_of_queries: i32,
    number_of_grabs: i32,
}

#[derive(Serialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct HostStats {
    host: String,
    number_of_queries: i32,
    number_of_grabs: i32,
}

/// Prowlarr's `IndexerStatsResource`.
#[derive(Serialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct Stats {
    id: i32,
    indexers: Vec<IndexerStats>,
    user_agents: Vec<UserAgentStats>,
    hosts: Vec<HostStats>,
}

fn whole(count: u64) -> i32 {
    i32::try_from(count).unwrap_or(i32::MAX)
}

/// The mean of the times that are more than nothing, as Prowlarr takes it, in milliseconds.
fn mean(millis: u64, timed: u64) -> i32 {
    whole(millis.checked_div(timed).unwrap_or(0))
}

/// The events of `scope` as a stat for each indexer in `names`, in the order of their numbers. An
/// indexer with no event in the scope has no entry.
fn per_indexer(names: &BTreeMap<u16, &str>, totals: &[KindTotals]) -> Vec<IndexerStats> {
    let mut stats: BTreeMap<u16, IndexerStats> = BTreeMap::new();
    let mut searches: BTreeMap<u16, (u64, u64)> = BTreeMap::new();
    for total in totals {
        let Some(name) = names.get(&total.indexer_id) else {
            continue;
        };
        let entry = stats
            .entry(total.indexer_id)
            .or_insert_with(|| IndexerStats {
                indexer_id: total.indexer_id,
                indexer_name: (*name).to_owned(),
                ..IndexerStats::default()
            });
        let (count, failed) = (whole(total.total), whole(total.failed));
        match total.kind {
            EventKind::Query => {
                (entry.number_of_queries, entry.number_of_failed_queries) = (count, failed);
            }
            EventKind::Rss => {
                (
                    entry.number_of_rss_queries,
                    entry.number_of_failed_rss_queries,
                ) = (count, failed);
            }
            EventKind::Caps => {
                (
                    entry.number_of_auth_queries,
                    entry.number_of_failed_auth_queries,
                ) = (count, failed);
            }
            EventKind::Grab => {
                (entry.number_of_grabs, entry.number_of_failed_grabs) = (count, failed);
                entry.average_grab_response_time = mean(total.millis, total.timed);
            }
        }
        if matches!(total.kind, EventKind::Query | EventKind::Rss) {
            let (millis, timed) = searches.entry(total.indexer_id).or_default();
            *millis += total.millis;
            *timed += total.timed;
        }
    }
    for (id, (millis, timed)) in searches {
        if let Some(entry) = stats.get_mut(&id) {
            entry.average_response_time = mean(millis, timed);
        }
    }
    stats.into_values().collect()
}

fn resource(
    names: &BTreeMap<u16, &str>,
    totals: &[KindTotals],
    agents: Vec<Tally>,
    hosts: Vec<Tally>,
) -> Stats {
    Stats {
        id: 0,
        indexers: per_indexer(names, totals),
        user_agents: agents
            .into_iter()
            .map(|tally| UserAgentStats {
                user_agent: tally.who,
                number_of_queries: whole(tally.queries),
                number_of_grabs: whole(tally.grabs),
            })
            .collect(),
        hosts: hosts
            .into_iter()
            .map(|tally| HostStats {
                host: tally.who,
                number_of_queries: whole(tally.queries),
                number_of_grabs: whole(tally.grabs),
            })
            .collect(),
    }
}

/// What a request asks to be counted: `startDate` and `endDate`, and of the configured indexers
/// those in `indexers`, in `protocols` (fusenet has usenet ones only) and with `tags` (it has no
/// tags, so any tag names no indexer).
fn scope(params: &Params, configured: &[u16]) -> Result<EventScope, String> {
    let from = read::when(params, "startDate")?.unwrap_or(i64::MIN);
    let to = read::when(params, "endDate")?.unwrap_or(i64::MAX);
    let mut indexers = configured.to_vec();
    let usenet = |protocol: &str| protocol.eq_ignore_ascii_case("usenet") || protocol == "1";
    if params.list("protocols").next().is_some() && !params.list("protocols").any(usenet) {
        indexers.clear();
    }
    if params.list("tags").next().is_some() {
        indexers.clear();
    }
    let wanted = read::numbers(params, "indexers")?;
    if !wanted.is_empty() {
        indexers.retain(|id| wanted.contains(&i64::from(*id)));
    }
    Ok(EventScope { from, to, indexers })
}

/// The answer. The future holds none of the request, which could not be held across an await.
pub fn stats(ctx: &Ctx) -> impl Future<Output = Response<Body>> + Send + use<> {
    let snap = Arc::clone(&ctx.snap);
    let app = ctx.app.clone();
    let configured: Vec<u16> = snap
        .settings
        .indexers
        .iter()
        .map(|cfg| cfg.id.get())
        .collect();
    let scope = scope(&ctx.request.params, &configured);
    async move {
        let scope = match scope {
            Ok(scope) => scope,
            Err(text) => return message(StatusCode::BAD_REQUEST, &text),
        };
        let store = app.store();
        let read = tokio::try_join!(
            store.kind_totals(scope.clone()),
            store.tallies(scope.clone(), GroupBy::UserAgent),
            store.tallies(scope, GroupBy::Host),
        );
        let (totals, agents, hosts) = match read {
            Ok(read) => read,
            Err(error) => {
                tracing::warn!(%error, "the indexer stats could not be read");
                return message(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "fusenet could not answer",
                );
            }
        };
        let names: BTreeMap<u16, &str> = snap
            .settings
            .indexers
            .iter()
            .map(|cfg| (cfg.id.get(), cfg.name.as_str()))
            .collect();
        ok(&resource(&names, &totals, agents, hosts))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn total(
        indexer_id: u16,
        kind: EventKind,
        total: u64,
        failed: u64,
        timed: u64,
        millis: u64,
    ) -> KindTotals {
        KindTotals {
            indexer_id,
            kind,
            total,
            failed,
            timed,
            millis,
        }
    }

    fn names() -> BTreeMap<u16, &'static str> {
        BTreeMap::from([(1, "One"), (2, "Two")])
    }

    #[test]
    fn each_kind_is_counted_with_its_failures_and_searches_and_grabs_are_averaged_apart() {
        let totals = [
            total(1, EventKind::Query, 4, 1, 3, 300),
            total(1, EventKind::Rss, 2, 0, 2, 100),
            total(1, EventKind::Caps, 1, 1, 1, 50),
            total(1, EventKind::Grab, 3, 2, 1, 900),
        ];
        let stats = per_indexer(&names(), &totals);
        assert_eq!(
            stats,
            [IndexerStats {
                indexer_id: 1,
                indexer_name: "One".into(),
                average_response_time: 80,
                average_grab_response_time: 900,
                number_of_queries: 4,
                number_of_grabs: 3,
                number_of_rss_queries: 2,
                number_of_auth_queries: 1,
                number_of_failed_queries: 1,
                number_of_failed_grabs: 2,
                number_of_failed_rss_queries: 0,
                number_of_failed_auth_queries: 1,
            }]
        );
    }

    #[test]
    fn the_caps_fetch_is_not_in_the_average_of_searches() {
        let totals = [
            total(1, EventKind::Query, 1, 0, 1, 10),
            total(1, EventKind::Caps, 1, 0, 1, 1000),
        ];
        assert_eq!(per_indexer(&names(), &totals)[0].average_response_time, 10);
    }

    #[test]
    fn requests_with_no_time_have_no_average_and_the_mean_is_whole() {
        let totals = [
            total(1, EventKind::Query, 3, 0, 0, 0),
            total(2, EventKind::Query, 3, 0, 3, 10),
        ];
        let stats = per_indexer(&names(), &totals);
        assert_eq!(stats[0].average_response_time, 0);
        assert_eq!(stats[1].average_response_time, 3, "10 ms over 3 is 3");
    }

    #[test]
    fn indexers_are_in_the_order_of_their_numbers_and_one_that_is_gone_is_left_out() {
        let totals = [
            total(2, EventKind::Query, 1, 0, 0, 0),
            total(7, EventKind::Query, 9, 0, 0, 0),
            total(1, EventKind::Query, 1, 0, 0, 0),
        ];
        let ids: Vec<u16> = per_indexer(&names(), &totals)
            .iter()
            .map(|stat| stat.indexer_id)
            .collect();
        assert_eq!(ids, [1, 2]);
    }

    #[test]
    fn a_count_too_big_for_an_int_is_the_biggest_int() {
        assert_eq!(whole(u64::MAX), i32::MAX);
        assert_eq!(whole(5), 5);
    }

    fn scope_of(query: &str) -> Result<EventScope, String> {
        scope(&Params::from_query(Some(query)), &[1, 2, 3])
    }

    #[test]
    fn with_no_parameter_every_configured_indexer_counts_for_all_time() {
        let scope = scope_of("").unwrap();
        assert_eq!((scope.from, scope.to), (i64::MIN, i64::MAX));
        assert_eq!(scope.indexers, [1, 2, 3]);
    }

    #[test]
    fn dates_bound_the_scope_and_indexers_narrow_it() {
        let scope =
            scope_of("startDate=2023-11-14T22:13:20Z&endDate=2023-11-15&indexers=3,1,9").unwrap();
        assert_eq!((scope.from, scope.to), (1_700_000_000, 1_700_006_400));
        assert_eq!(scope.indexers, [1, 3]);
    }

    #[test]
    fn a_protocol_other_than_usenet_and_any_tag_name_no_indexer() {
        for query in [
            "protocols=torrent",
            "protocols=unknown,2",
            "tags=a",
            "tags=1",
        ] {
            assert!(scope_of(query).unwrap().indexers.is_empty(), "{query}");
        }
        for query in [
            "protocols=usenet",
            "protocols=Torrent,USENET",
            "protocols=1",
            "protocols=",
            "tags=",
        ] {
            assert_eq!(scope_of(query).unwrap().indexers, [1, 2, 3], "{query}");
        }
    }

    #[test]
    fn what_cannot_be_read_is_refused() {
        for query in ["startDate=soon", "endDate=2023-02-30", "indexers=one"] {
            assert!(scope_of(query).is_err(), "{query}");
        }
    }
}
