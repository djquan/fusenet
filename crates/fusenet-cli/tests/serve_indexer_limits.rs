//! An indexer's limits and what it says about them, as an app sees them from `fusenet serve`
//! (HP11 of `docs/web-server/plan.md`). The windows and the backoff schedule need a clock that
//! moves, so `crates/fusenet-server/tests/indexers_clock.rs` holds those; here is what shows over
//! HTTP: the status, `Retry-After`, the words apps match, and a count that survives a restart.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use fusenet_newznab::ApiLimits;
use fusenet_testserver::{ErrorReply, IndexerFaults};
use support::indexers::{Opts, World};

#[tokio::test]
async fn a_query_limit_is_a_429_with_the_words_sonarr_matches_and_a_retry_after() {
    let world = World::start(
        "limits-query",
        Opts {
            indexer_config: "query_limit = 2".into(),
            ..Opts::default()
        },
    )
    .await;
    assert_eq!(world.feed("t=tvsearch&cat=5000").await.status, 200);
    assert_eq!(world.feed("t=tvsearch&cat=5010").await.status, 200);
    let refused = world.feed("t=tvsearch&cat=5020").await;
    assert_eq!(refused.status, 429, "{}", refused.text());
    assert!(
        refused.text().contains("Request limit reached"),
        "{}",
        refused.text()
    );
    let wait: u64 = refused.header("retry-after").unwrap().parse().unwrap();
    assert!((86_000..=86_400).contains(&wait), "a daily limit: {wait}");
    let seen = world.searches_seen();
    assert_eq!(
        world.feed("t=tvsearch&cat=5000").await.status,
        200,
        "a cached answer is free"
    );
    assert_eq!(world.searches_seen(), seen);
}

#[tokio::test]
async fn the_count_is_still_there_after_a_restart() {
    let mut world = World::start(
        "limits-restart",
        Opts {
            indexer_config: "query_limit = 1".into(),
            ..Opts::default()
        },
    )
    .await;
    assert_eq!(world.feed("t=tvsearch&cat=5000").await.status, 200);
    world.stack.serve.stop().await;
    world.stack.serve.restart().await;
    assert_eq!(world.feed("t=tvsearch&cat=5010").await.status, 429);
}

#[tokio::test]
async fn a_grab_limit_refuses_the_second_release_and_still_serves_the_first_again() {
    let world = World::start(
        "limits-grab",
        Opts {
            indexer_config: "grab_limit = 1".into(),
            ..Opts::default()
        },
    )
    .await;
    let feed = world.items("t=tvsearch&cat=5000").await;
    let links: Vec<String> = feed
        .items
        .iter()
        .map(|i| World::local(&i.download_url))
        .collect();
    let serve = &world.stack.serve;
    assert_eq!(serve.get(&links[0]).await.status, 200);
    let refused = serve.get(&links[1]).await;
    assert_eq!(refused.status, 429);
    assert!(refused.header("retry-after").is_some());
    assert_eq!(serve.get(&links[0]).await.status, 200);
    assert_eq!(world.downloads_seen(), 1);
}

#[tokio::test]
async fn the_indexers_own_429_is_passed_on_with_its_retry_after_and_holds_the_indexer() {
    let world = World::start(
        "limits-429",
        Opts {
            faults: IndexerFaults {
                rate_limit: Some(300),
                ..IndexerFaults::default()
            },
            ..Opts::default()
        },
    )
    .await;
    let first = world.feed("t=tvsearch&cat=5000").await;
    assert_eq!(first.status, 429, "{}", first.text());
    assert_eq!(first.header("retry-after"), Some("300"));
    let seen = world.indexer.requests().len();
    assert_eq!(world.feed("t=tvsearch&cat=5010").await.status, 429);
    assert_eq!(
        world.indexer.requests().len(),
        seen,
        "not asked again while it said wait"
    );
}

#[tokio::test]
async fn error_500_request_limit_reached_with_status_200_is_a_429_too() {
    let world = World::start(
        "limits-500",
        Opts {
            faults: IndexerFaults {
                error: Some(ErrorReply {
                    status: 200,
                    code: 500,
                    description: "Request limit reached".into(),
                }),
                ..IndexerFaults::default()
            },
            ..Opts::default()
        },
    )
    .await;
    let response = world.feed("t=tvsearch&cat=5000").await;
    assert_eq!(response.status, 429, "{}", response.text());
    assert!(response.header("retry-after").is_some());
}

#[tokio::test]
async fn what_an_indexer_reports_of_its_own_count_closes_the_door_before_it_does() {
    let world = World::start(
        "limits-apilimits",
        Opts {
            faults: IndexerFaults {
                api_limits: Some(ApiLimits {
                    api_current: Some(5),
                    api_max: Some(5),
                    ..ApiLimits::default()
                }),
                ..IndexerFaults::default()
            },
            ..Opts::default()
        },
    )
    .await;
    assert_eq!(world.feed("t=tvsearch&cat=5000").await.status, 200);
    let seen = world.searches_seen();
    let refused = world.feed("t=tvsearch&cat=5010").await;
    assert_eq!(refused.status, 429, "{}", refused.text());
    assert_eq!(world.searches_seen(), seen, "the indexer was not asked");
}
