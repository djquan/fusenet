//! What a hostile or careless indexer cannot make `fusenet serve` do (HP12 of
//! `docs/web-server/plan.md`): an item whose link points at a machine on the LAN, and a download
//! that redirects to the cloud metadata address.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use fusenet_testserver::{IndexerConfig, IndexerFaults, IndexerServer, dated_episodes};
use support::indexers::{INDEXER_KEY, NEWEST, Opts, World};

async fn link_of(world: &World) -> String {
    let feed = world.items("t=tvsearch&cat=5000").await;
    World::local(&feed.items[0].download_url)
}

/// Rewrites `allow_private` in the file and has the server read it again.
async fn set_allow_private(world: &World, on: bool) {
    let serve = &world.stack.serve;
    let text = std::fs::read_to_string(&serve.config).unwrap();
    let edited = text
        .replace("allow_private = true", "allow_private = PLACEHOLDER")
        .replace("allow_private = false", "allow_private = PLACEHOLDER")
        .replace("PLACEHOLDER", if on { "true" } else { "false" });
    std::fs::write(&serve.config, edited).unwrap();
    assert_eq!(serve.reload().await.status, 200);
}

#[tokio::test]
async fn a_link_to_the_lan_is_not_followed_unless_the_indexer_may_reach_private_addresses() {
    let nzb = {
        let source = support::files_source(&[("a.bin", 3000)], 1000);
        source.nzb("news.test").into_bytes()
    };
    let listener = IndexerServer::start(IndexerConfig::new(
        INDEXER_KEY,
        dated_episodes("Show", 81189, 5, NEWEST, 3600, &nzb),
    ))
    .await
    .unwrap();
    let world = World::start(
        "safety-lan",
        Opts {
            faults: IndexerFaults {
                link_origin: Some(listener.url()),
                ..IndexerFaults::default()
            },
            ..Opts::default()
        },
    )
    .await;
    let link = link_of(&world).await;

    set_allow_private(&world, false).await;
    let refused = world.stack.serve.get(&link).await;
    assert_eq!(refused.status, 502, "{}", refused.text());
    assert!(
        refused.text().contains("allow_private"),
        "it names the setting that would change it: {}",
        refused.text()
    );
    assert!(!refused.text().contains(INDEXER_KEY));
    assert!(
        !world.everything_stored().contains(INDEXER_KEY),
        "the line the failed call logged holds no key"
    );
    assert!(
        listener.requests().is_empty(),
        "the machine the link pointed at received nothing: {:?}",
        listener.requests()
    );
    let held: i64 = world
        .db()
        .query_row(
            "SELECT COUNT(*) FROM indexer_state WHERE disabled_until IS NOT NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(held, 0, "a refused link is no sign the indexer is down");

    set_allow_private(&world, true).await;
    let allowed = world.stack.serve.get(&link).await;
    assert_eq!(allowed.status, 200, "{}", allowed.text());
    assert_eq!(listener.requests().len(), 1, "now the link was followed");
}

#[tokio::test]
async fn a_redirect_to_the_cloud_metadata_address_is_refused_even_for_a_private_indexer() {
    let world = World::start(
        "safety-redirect",
        Opts {
            faults: IndexerFaults {
                redirect_download_to: Some("http://169.254.169.254/latest/meta-data/".into()),
                ..IndexerFaults::default()
            },
            ..Opts::default()
        },
    )
    .await;
    let link = link_of(&world).await;
    let refused = world.stack.serve.get(&link).await;
    assert_eq!(refused.status, 502, "{}", refused.text());
    assert!(!refused.text().contains(INDEXER_KEY));
    assert!(
        !world.everything_stored().contains(INDEXER_KEY),
        "the line the failed call logged holds no key"
    );
    assert_eq!(world.rows("grab"), 1);
    let error: String = world
        .db()
        .query_row("SELECT error FROM grab", [], |row| row.get(0))
        .unwrap();
    assert!(!error.contains(INDEXER_KEY));
    assert!(
        error.contains("169.254.169.254 is an address that is never reached"),
        "refused by the address rule before any connection, not after a timeout: {error}"
    );
}

#[tokio::test]
async fn an_indexer_on_loopback_is_not_asked_without_the_opt_in() {
    let world = World::start(
        "safety-public",
        Opts {
            public: true,
            ..Opts::default()
        },
    )
    .await;
    let response = world.feed("t=tvsearch&cat=5000").await;
    assert_eq!(response.status, 502, "{}", response.text());
    assert!(
        response.text().contains("allow_private"),
        "{}",
        response.text()
    );
    assert!(
        world.indexer.requests().is_empty(),
        "the indexer on the loopback address received nothing"
    );
}
