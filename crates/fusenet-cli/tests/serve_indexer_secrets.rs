//! The value-level secret test of HP21 for an indexer's key: the fake indexer puts its key in
//! every place an indexer does, `fusenet serve` is asked for a feed, a download and every other
//! endpoint, and the responses, the log, the output and the database are searched for the value.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use fusenet_testserver::{ErrorReply, IndexerFaults, LinkKey};
use support::indexers::{INDEXER_KEY, Opts, World};
use support::serve::Req;

#[tokio::test]
async fn the_indexers_key_is_in_no_response_no_log_and_no_database() {
    for style in [LinkKey::ApiKey, LinkKey::RParam, LinkKey::FetchPath] {
        let world = World::start(
            "secret-indexer",
            Opts {
                faults: IndexerFaults {
                    link_key: style,
                    key_in_extras: true,
                    ..IndexerFaults::default()
                },
                ..Opts::default()
            },
        )
        .await;
        let serve = &world.stack.serve;
        let (full, feed) = (world.full_key(), world.feed_key());
        let items = world.items("t=tvsearch&cat=5000").await;
        let link = World::local(&items.items[0].download_url);
        let nzb = serve.get(&link).await;
        assert_eq!(nzb.status, 200, "{style:?}");
        let mut seen = vec![nzb.everything()];
        let paths = [
            format!("/3/api?t=caps&apikey={feed}"),
            format!("/3/api?t=tvsearch&cat=5000&apikey={feed}"),
            format!("/3/api?t=tvsearch&cat=5000&q=none&apikey={feed}"),
            format!("/api?mode=get_config&apikey={full}"),
            format!("/api?mode=fullstatus&output=json&apikey={full}"),
            format!("/api?mode=queue&output=json&apikey={full}"),
            format!("/api?mode=history&output=json&apikey={full}"),
            "/api?mode=version".to_owned(),
            "/ping".to_owned(),
            "/3/api?t=caps".to_owned(),
            format!("/99/api?t=caps&apikey={feed}"),
        ];
        for path in &paths {
            seen.push(serve.get(path).await.everything());
        }
        let native = Req::get("/native/v1/status").header("X-Api-Key", &full);
        seen.push(serve.send(&native).await.everything());
        let uploaded = support::sab::upload(
            serve,
            "mode=addfile&cat=tv",
            &full,
            &[("name", "x.nzb", &nzb.body)],
        )
        .await;
        let id = support::sab::added(&uploaded);
        world.stack.completed(&id).await;
        for text in &seen {
            assert!(
                !text.contains(INDEXER_KEY),
                "{style:?}: a response holds the key: {text}"
            );
        }
        let stored = world.everything_stored();
        assert!(
            !stored.contains(INDEXER_KEY),
            "{style:?}: the log or the database holds the key"
        );
        assert!(!serve.log().is_empty(), "the log has lines to search");
    }
}

#[tokio::test]
async fn an_indexer_that_echoes_the_key_in_its_error_text_does_not_pass_it_on() {
    let world = World::start(
        "secret-echo",
        Opts {
            faults: IndexerFaults {
                error: Some(ErrorReply {
                    status: 200,
                    code: 100,
                    description: format!("Incorrect user credentials: {INDEXER_KEY}"),
                }),
                ..IndexerFaults::default()
            },
            ..Opts::default()
        },
    )
    .await;
    let response = world.feed("t=tvsearch&cat=5000").await;
    assert_eq!(response.status, 403, "{}", response.text());
    assert!(response.text().contains("code=\"100\""));
    assert!(
        !response.everything().contains(INDEXER_KEY),
        "{}",
        response.text()
    );
    let stored = world.everything_stored();
    assert!(!stored.contains(INDEXER_KEY));
    let held: String = world
        .db()
        .query_row("SELECT last_error FROM indexer_state", [], |row| row.get(0))
        .unwrap();
    assert_eq!(held, "The API key was refused.", "the web UI's words");
    let logged: String = world
        .db()
        .query_row("SELECT error FROM indexer_event WHERE ok = 0", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert!(
        logged.contains("Incorrect user credentials"),
        "the event keeps the indexer's own words, without the key: {logged}"
    );
}
