//! `fusenet serve`'s download proxy, run as a process against the fake indexer and a news server:
//! the NZB behind a link in a feed, the 24 hour cache, the status an app sees for each thing that
//! can go wrong (HP7 of `docs/web-server/plan.md`), and the upload that names its release.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use fusenet_testserver::{ErrorReply, IndexerFaults, Takedown};
use sha2::{Digest, Sha256};
use support::indexers::{INDEXER_KEY, Opts, World};
use support::sab::upload;
use support::serve::Req;

/// The link of the release at `index` (0 is the newest), as a path for this server.
async fn link_of(world: &World, index: usize) -> String {
    let feed = world.items("t=tvsearch&cat=5000").await;
    World::local(&feed.items[index].download_url)
}

fn error_code(text: &str) -> String {
    let (_, rest) = text.split_once("code=\"").unwrap_or(("", ""));
    rest.split('"').next().unwrap_or("").to_owned()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

mod proxy {
    use super::*;

    #[tokio::test]
    async fn a_link_gives_the_nzb_as_the_indexer_sent_it_with_a_name_from_the_stored_title() {
        let world = World::start("grab-nzb", Opts::default()).await;
        let link = link_of(&world, 0).await;
        let response = world.stack.serve.get(&link).await;
        assert_eq!(response.status, 200, "{}", response.text());
        assert_eq!(response.header("content-type"), Some("application/x-nzb"));
        assert_eq!(response.body, world.stack.nzb.as_bytes());
        assert_eq!(
            response.header("content-disposition"),
            Some(
                "attachment; filename=\"Show.S01E01.1080p.WEB.h264-FUSE.nzb\"; \
                 filename*=UTF-8''Show.S01E01.1080p.WEB.h264-FUSE.nzb"
            )
        );
        assert_eq!(world.downloads_seen(), 1);
        let upstream = world
            .indexer
            .requests()
            .into_iter()
            .find(|seen| matches!(seen.kind, fusenet_testserver::SeenKind::Download { .. }))
            .unwrap();
        assert_eq!(upstream.param("apikey").as_deref(), Some(INDEXER_KEY));
    }

    #[tokio::test]
    async fn the_file_name_is_the_stored_title_not_the_unsigned_file_parameter() {
        let world = World::start("grab-name", Opts::default()).await;
        let link = link_of(&world, 1).await;
        let (path, _) = link.split_once("&file=").unwrap();
        let response = world
            .stack
            .serve
            .get(&format!(
                "{path}&file=..%2F..%2Fevil.nzb%22%0d%0aX-Evil%3A1"
            ))
            .await;
        assert_eq!(response.status, 200);
        let disposition = response.header("content-disposition").unwrap();
        assert!(
            disposition.contains("Show.S01E02.1080p.WEB.h264-FUSE.nzb"),
            "{disposition}"
        );
        assert!(!disposition.contains("evil") && response.header("x-evil").is_none());
    }

    #[tokio::test]
    async fn the_grab_is_written_down_with_the_bytes_it_served() {
        let world = World::start("grab-rows", Opts::default()).await;
        let link = link_of(&world, 0).await;
        let response = world.stack.serve.get(&link).await;
        let content: [u8; 32] = Sha256::digest(&response.body).into();
        let (origin, ok, from_cache, stored): (String, i64, i64, Vec<u8>) = world
            .db()
            .query_row(
                "SELECT origin, ok, from_cache, content FROM grab",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .unwrap();
        assert_eq!((origin.as_str(), ok, from_cache), ("newznab_link", 1, 0));
        assert_eq!(stored, content);
        let (release_content, at): (Vec<u8>, i64) = world
            .db()
            .query_row(
                "SELECT content, content_at FROM release WHERE guid = 'tvdb81189s1e1'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(release_content, content);
        assert!(at > 1_600_000_000);
        let file = world
            .stack
            .serve
            .data_dir()
            .join(format!("nzb/{}.nzb", hex(&content)));
        assert_eq!(std::fs::read(&file).unwrap(), response.body);
        assert_eq!(support::serve::mode_of(&file), 0o600);
        let kinds: Vec<String> = world
            .db()
            .prepare("SELECT kind FROM indexer_event ORDER BY id")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(kinds, ["caps", "rss", "grab"]);
    }

    #[tokio::test]
    async fn a_repeat_within_a_day_is_served_from_disk_and_costs_the_indexer_nothing() {
        let world = World::start("grab-repeat", Opts::default()).await;
        let link = link_of(&world, 0).await;
        let first = world.stack.serve.get(&link).await;
        let again = world.stack.serve.get(&link).await;
        assert_eq!((first.status, again.status), (200, 200));
        assert_eq!(first.body, again.body);
        assert_eq!(world.downloads_seen(), 1);
        let rows: Vec<(i64, i64)> = world
            .db()
            .prepare("SELECT ok, from_cache FROM grab ORDER BY id")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(rows, [(1, 0), (1, 1)]);
        assert_eq!(
            world.rows("indexer_event"),
            3,
            "a repeat is no request to the indexer"
        );
    }

    #[tokio::test]
    async fn a_repeat_still_works_when_the_indexer_has_gone_away() {
        let world = World::start("grab-repeat-down", Opts::default()).await;
        let link = link_of(&world, 0).await;
        world.stack.serve.get(&link).await;
        world.indexer.set_faults(IndexerFaults {
            error: Some(ErrorReply {
                status: 503,
                code: 900,
                description: "down".into(),
            }),
            ..IndexerFaults::default()
        });
        assert_eq!(world.stack.serve.get(&link).await.status, 200);
    }

    #[tokio::test]
    async fn the_upload_of_the_bytes_names_the_release_it_came_from() {
        let world = World::start("grab-link", Opts::default()).await;
        let link = link_of(&world, 2).await;
        let nzb = world.stack.serve.get(&link).await.body;
        let id = support::sab::added(
            &upload(
                &world.stack.serve,
                "mode=addfile&cat=tv",
                &world.full_key(),
                &[("name", "anything.nzb", &nzb)],
            )
            .await,
        );
        world.stack.completed(&id).await;
        let (release_id, indexer, title): (Option<i64>, String, String) = world
            .db()
            .query_row(
                "SELECT release_id, release_indexer, release_title FROM job WHERE nzo_id = ?1",
                [&id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert!(release_id.is_some());
        assert_eq!(indexer, "Fake");
        assert_eq!(title, "Show.S01E03.1080p.WEB.h264-FUSE");
        let other = support::sab::nzb("unrelated", None);
        let unrelated = world.stack.add_nzb("plain", &other, "").await;
        let linked: Option<String> = world
            .db()
            .query_row(
                "SELECT release_title FROM job WHERE nzo_id = ?1",
                [&unrelated],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(linked, None, "an upload nobody grabbed has no release");
    }
}

mod status {
    use super::*;

    /// What an app is told for a release that goes wrong at the indexer. Each case gets a fresh
    /// world, because a refused key and a limit hold the indexer.
    async fn grab_with(
        name: &str,
        faults: impl FnOnce(&str) -> IndexerFaults,
    ) -> (World, support::serve::Resp) {
        let world = World::start(name, Opts::default()).await;
        let link = link_of(&world, 0).await;
        world.indexer.set_faults(faults("tvdb81189s1e1"));
        let response = world.stack.serve.get(&link).await;
        (world, response)
    }

    #[tokio::test]
    async fn a_takedown_is_404_with_error_300_however_the_indexer_says_it() {
        for (takedown, label) in [
            (Takedown::NotFound, "404"),
            (Takedown::Gone, "410"),
            (Takedown::ErrorDocument, "error 300"),
        ] {
            let (world, response) = grab_with("grab-takedown", |guid| IndexerFaults {
                takedowns: [(guid.to_owned(), takedown)].into(),
                ..IndexerFaults::default()
            })
            .await;
            assert_eq!(response.status, 404, "{label}: {}", response.text());
            assert_eq!(error_code(&response.text()), "300", "{label}");
            let (ok, error): (i64, Option<String>) = world
                .db()
                .query_row("SELECT ok, error FROM grab", [], |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })
                .unwrap();
            assert_eq!(ok, 0);
            assert!(error.is_some());
            let after = world.get("/3/api?t=tvsearch&cat=5040").await;
            assert_eq!(
                after.status, 200,
                "{label}: one dead release does not back the indexer off"
            );
        }
    }

    #[tokio::test]
    async fn an_answer_that_is_no_nzb_is_404_with_the_reason() {
        let (_, response) = grab_with("grab-html", |guid| IndexerFaults {
            non_nzb: [guid.to_owned()].into(),
            ..IndexerFaults::default()
        })
        .await;
        assert_eq!(response.status, 404);
        assert_eq!(error_code(&response.text()), "300");
        assert!(response.text().contains("NZB"), "{}", response.text());
    }

    #[tokio::test]
    async fn a_refused_key_is_403_with_the_indexers_error_and_the_indexer_is_held() {
        let (world, response) = grab_with("grab-auth", |_| IndexerFaults {
            error: Some(ErrorReply {
                status: 200,
                code: 100,
                description: "Incorrect user credentials".into(),
            }),
            ..IndexerFaults::default()
        })
        .await;
        assert_eq!(response.status, 403, "{}", response.text());
        assert_eq!(error_code(&response.text()), "100");
        let seen = world.indexer.requests().len();
        let held = world.get("/3/api?t=tvsearch&cat=5040").await;
        assert_eq!(held.status, 403, "held until the indexer is edited");
        assert_eq!(world.indexer.requests().len(), seen);
    }

    #[tokio::test]
    async fn a_limit_is_429_with_retry_after_and_the_words_apps_match() {
        let (world, response) = grab_with("grab-limit", |_| IndexerFaults {
            rate_limit: Some(120),
            ..IndexerFaults::default()
        })
        .await;
        assert_eq!(response.status, 429, "{}", response.text());
        assert_eq!(response.header("retry-after"), Some("120"));
        assert!(response.text().contains("Request limit reached"));
        let held = world.get("/3/api?t=tvsearch&cat=5040").await;
        assert_eq!(held.status, 429);
        let wait: u64 = held.header("retry-after").unwrap().parse().unwrap();
        assert!((100..=120).contains(&wait), "{wait}");
    }

    #[tokio::test]
    async fn a_server_error_is_502_and_backs_the_indexer_off() {
        let (world, response) = grab_with("grab-5xx", |_| IndexerFaults {
            error: Some(ErrorReply {
                status: 503,
                code: 900,
                description: "down".into(),
            }),
            ..IndexerFaults::default()
        })
        .await;
        assert_eq!(response.status, 502, "{}", response.text());
        assert_eq!(error_code(&response.text()), "900");
        let (failures, until): (i64, Option<i64>) = world
            .db()
            .query_row(
                "SELECT failures, disabled_until FROM indexer_state WHERE indexer_id = 3",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(failures, 1);
        assert!(until.is_some());

        // What an app is told while the backoff holds is the answer apps already match: a 429
        // with Retry-After and Newznab's "Request limit reached", whatever the web UI says.
        let seen = world.indexer.requests().len();
        let held = world.get("/3/api?t=tvsearch&cat=5040").await;
        assert_eq!(held.status, 429, "{}", held.text());
        assert_eq!(error_code(&held.text()), "500");
        assert!(
            held.text().contains("Request limit reached"),
            "{}",
            held.text()
        );
        let wait: u64 = held.header("retry-after").unwrap().parse().unwrap();
        assert!((1..=300).contains(&wait), "{wait}");
        assert_eq!(
            world.indexer.requests().len(),
            seen,
            "a held indexer is not asked"
        );
    }

    #[tokio::test]
    async fn a_dead_indexer_is_502() {
        let world = World::start("grab-dead", Opts::default()).await;
        let link = link_of(&world, 0).await;
        let World { stack, indexer } = world;
        indexer.shutdown().await;
        let response = stack.serve.get(&link).await;
        assert_eq!(response.status, 502, "{}", response.text());
    }
}

mod links_and_keys {
    use super::*;

    /// How many rows the tables a bad request must not touch have.
    fn counts(world: &World) -> Vec<i64> {
        [
            "grab",
            "release",
            "indexer_event",
            "indexer_state",
            "warning",
            "job",
        ]
        .iter()
        .map(|table| world.rows(table))
        .collect()
    }

    #[tokio::test]
    async fn a_missing_key_is_401_and_a_bad_token_is_404_before_the_key_is_looked_at() {
        let world = World::start("grab-keys", Opts::default()).await;
        let link = link_of(&world, 0).await;
        let serve = &world.stack.serve;
        let (path, query) = link.split_once('?').unwrap();
        let token = World::link_param(&format!("x?{query}"), "link");
        let before = counts(&world);
        let without_key = serve.get(&format!("{path}?link={token}")).await;
        assert_eq!(without_key.status, 401);
        assert_eq!(error_code(&without_key.text()), "100");
        let mut flipped = token.clone().into_bytes();
        flipped[10] = if flipped[10] == b'A' { b'B' } else { b'A' };
        let flipped = String::from_utf8(flipped).unwrap();
        let feed = world.feed_key();
        for (what, request) in [
            (
                "a flipped token",
                format!("{path}?apikey={feed}&link={flipped}"),
            ),
            ("no token", format!("{path}?apikey={feed}")),
            ("no token and no key is a missing key", path.to_owned()),
            (
                "a short token",
                format!("{path}?apikey={feed}&link={}", &token[..20]),
            ),
            (
                "a flipped token and a wrong key",
                format!("{path}?apikey=nope&link={flipped}"),
            ),
            (
                "another indexer's number",
                format!("/4/download?apikey={feed}&link={token}"),
            ),
        ] {
            let response = serve.get(&request).await;
            let expected = if what.contains("missing key") {
                401
            } else {
                404
            };
            assert_eq!(response.status, expected, "{what}: {}", response.text());
        }
        let after = counts(&world);
        assert_eq!(
            before[..4],
            after[..4],
            "no release, grab or event row for a request that is not ours"
        );
        assert_eq!(world.downloads_seen(), 0);
    }

    #[tokio::test]
    async fn a_good_token_with_the_wrong_key_is_410_and_writes_nothing() {
        let world = World::start("grab-revoked", Opts::default()).await;
        let link = link_of(&world, 0).await;
        let (path, query) = link.split_once('?').unwrap();
        let token = World::link_param(&format!("x?{query}"), "link");
        let before = counts(&world);
        for key in ["nope", &world.stack.serve.key("nzb_key")] {
            let response = world
                .stack
                .serve
                .get(&format!("{path}?apikey={key}&link={token}"))
                .await;
            assert_eq!(response.status, 410, "{key}");
            assert_eq!(error_code(&response.text()), "300");
        }
        assert_eq!(counts(&world), before);
        assert_eq!(world.downloads_seen(), 0);
    }

    #[tokio::test]
    async fn after_the_feed_key_is_changed_an_old_link_is_410() {
        let world = World::start("grab-rotate", Opts::default()).await;
        let link = link_of(&world, 0).await;
        let serve = &world.stack.serve;
        assert_eq!(serve.get(&link).await.status, 200);
        let old = world.feed_key();
        let text = std::fs::read_to_string(&serve.config).unwrap();
        std::fs::write(
            &serve.config,
            text.replace(&old, "0123456789abcdef0123456789abcdef"),
        )
        .unwrap();
        assert_eq!(serve.reload().await.status, 200);
        serve.forget_keys();
        let revoked = serve.get(&link).await;
        assert_eq!(revoked.status, 410, "{}", revoked.text());
        assert!(!revoked.text().contains(&old));
        let fresh = world.items("t=tvsearch&cat=5000").await;
        let renewed = World::local(&fresh.items[0].download_url);
        assert_eq!(
            serve.get(&renewed).await.status,
            200,
            "a new feed carries links that work"
        );
    }

    #[tokio::test]
    async fn the_full_key_downloads_too_and_the_link_never_carries_it() {
        let world = World::start("grab-full", Opts::default()).await;
        let link = link_of(&world, 0).await;
        let (path, query) = link.split_once('?').unwrap();
        let token = World::link_param(&format!("x?{query}"), "link");
        let response = world
            .stack
            .serve
            .get(&format!("{path}?apikey={}&link={token}", world.full_key()))
            .await;
        assert_eq!(response.status, 200);
        let by_header = world
            .stack
            .serve
            .send(&Req::get(&format!("{path}?link={token}")).header("X-Api-Key", &world.feed_key()))
            .await;
        assert_eq!(by_header.status, 200);
    }

    #[tokio::test]
    async fn a_link_for_an_indexer_that_is_off_is_410() {
        let world = World::start("grab-off", Opts::default()).await;
        let link = link_of(&world, 0).await;
        let serve = &world.stack.serve;
        let text = std::fs::read_to_string(&serve.config).unwrap();
        std::fs::write(&serve.config, format!("{text}\n")).unwrap();
        let edited = text.replace(
            "allow_private = true",
            "allow_private = true\nenabled = false",
        );
        std::fs::write(&serve.config, edited).unwrap();
        assert_eq!(serve.reload().await.status, 200);
        assert_eq!(serve.get(&link).await.status, 410);
    }

    #[tokio::test]
    async fn redirect_mode_sends_the_app_to_the_indexer_and_records_the_grab() {
        let world = World::start(
            "grab-redirect",
            Opts {
                indexer_config: "download = \"redirect\"".into(),
                ..Opts::default()
            },
        )
        .await;
        let link = link_of(&world, 0).await;
        let response = world.stack.serve.get(&link).await;
        assert_eq!(response.status, 301, "{}", response.text());
        let location = response.header("location").unwrap();
        assert!(location.starts_with(&world.indexer.url()), "{location}");
        assert!(
            location.contains(INDEXER_KEY),
            "redirect mode is the opt-in that shows the key"
        );
        assert_eq!(world.downloads_seen(), 0, "fusenet fetched nothing");
        assert_eq!(world.rows("grab"), 1);
    }
}
