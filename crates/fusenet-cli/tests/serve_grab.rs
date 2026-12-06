//! `fusenet serve`'s `POST /api/v1/search` and `/api/v1/search/bulk`, run as a process against
//! fake indexers and a news server: a grab goes through the add path with the release linked to
//! its job, and its category comes from the release's Newznab number (M7 of
//! `docs/web-server/plan.md`, HP13).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use fusenet_testserver::{IndexerFaults, Release, Takedown};
use serde_json::{Value, json};
use sha2::Digest;
use support::fleet::{Fleet, Spec};
use support::indexers::NEWEST;
use support::serve::Req;

fn two() -> Vec<Spec> {
    vec![Spec::new(1, "Alpha", 1001), Spec::new(2, "Beta", 1002)]
}

fn message(response: &support::serve::Resp) -> String {
    let body: Value = serde_json::from_slice(&response.body).unwrap();
    body["message"].as_str().unwrap().to_owned()
}

mod grab {
    use super::*;

    /// The job that names a release, and its slot in the SABnzbd history once it completed.
    async fn finished(fleet: &Fleet, title: &str) -> (String, support::json::Json) {
        let ids = fleet.jobs_named(title);
        assert_eq!(ids.len(), 1, "one job names {title}: {ids:?}");
        let slot = fleet.stack.completed(&ids[0]).await;
        (ids[0].clone(), slot)
    }

    #[tokio::test]
    async fn a_grab_completes_and_its_history_row_names_the_release() {
        let fleet = Fleet::start("grab-complete", two()).await;
        fleet.search("query=&type=tvsearch").await;
        let response = fleet.grab(2, "tvdb1002s1e2").await;
        assert_eq!(response.status, 200, "{}", response.text());
        let resource: Value = serde_json::from_slice(&response.body).unwrap();
        assert_eq!(resource["guid"], "tvdb1002s1e2");
        assert_eq!(resource["title"], "Beta.S01E02.1080p.WEB.h264-FUSE");
        assert_eq!(resource["indexerId"], 2);
        let title = "Beta.S01E02.1080p.WEB.h264-FUSE";
        let (id, slot) = finished(&fleet, title).await;
        assert_eq!(slot.get("name").str(), title);
        assert_eq!(
            slot.get("category").str(),
            "tv",
            "5000 and 5040 go to the category that lists 5000"
        );
        let folder = fleet.stack.folder(title);
        assert_eq!(slot.get("storage").str(), folder.to_str().unwrap());
        let bytes = std::fs::read(folder.join("a.bin")).unwrap();
        assert_eq!(
            support::hex(&sha2::Sha256::digest(&bytes)),
            support::hex(&fleet.stack.source.expected_sha256(0).unwrap()),
            "the files are the release's, byte for byte"
        );
        let row: (i64, String, String, String, String, String, String) = fleet
            .db()
            .query_row(
                "SELECT release_id, release_indexer, release_title, source, grab_origin, phase, \
                 outcome FROM job WHERE nzo_id = ?1",
                [&id],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                        row.get(6)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(
            row,
            (
                fleet.release_id(2, "tvdb1002s1e2"),
                "Fake 2".to_owned(),
                title.to_owned(),
                "grab".to_owned(),
                "api_v1".to_owned(),
                "finished".to_owned(),
                "completed".to_owned()
            )
        );
        assert_eq!(fleet.downloads(2), 1);
        assert_eq!(
            fleet.downloads(1),
            0,
            "the other indexer was not asked for anything to grab"
        );
    }

    #[tokio::test]
    async fn a_grab_writes_down_the_grab_and_what_it_served() {
        let fleet = Fleet::start("grab-rows", two()).await;
        fleet.search("query=&type=tvsearch").await;
        fleet.grab(1, "tvdb1001s1e1").await;
        let (origin, ok, from_cache, content): (String, i64, i64, Vec<u8>) = fleet
            .db()
            .query_row(
                "SELECT origin, ok, from_cache, content FROM grab",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .unwrap();
        assert_eq!((origin.as_str(), ok, from_cache), ("api_v1", 1, 0));
        assert_eq!(
            content,
            sha2::Sha256::digest(fleet.stack.nzb.as_bytes()).to_vec()
        );
        let kinds: Vec<String> = fleet
            .db()
            .prepare("SELECT kind FROM indexer_event WHERE indexer_id = 1 ORDER BY id")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(kinds, ["caps", "rss", "grab"]);
    }

    #[tokio::test]
    async fn the_second_grab_of_a_release_within_a_day_is_served_from_disk() {
        let fleet = Fleet::start("grab-twice", two()).await;
        fleet.search("query=&type=tvsearch").await;
        for _ in 0..2 {
            assert_eq!(fleet.grab(1, "tvdb1001s1e3").await.status, 200);
        }
        assert_eq!(fleet.downloads(1), 1, "the indexer sent the NZB once");
        assert_eq!(
            fleet.jobs_named("Alpha.S01E03.1080p.WEB.h264-FUSE").len(),
            2
        );
        let from_cache: Vec<i64> = fleet
            .db()
            .prepare("SELECT from_cache FROM grab ORDER BY id")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(from_cache, [0, 1]);
    }

    /// Releases of one indexer, each in the Newznab categories given.
    fn releases(fleet: &Fleet, categories: &[&[u32]]) -> Vec<Release> {
        categories
            .iter()
            .enumerate()
            .map(|(n, categories)| {
                let mut release = Release::new(
                    &format!("Thing.{n}.1080p-FUSE"),
                    &format!("thing{n}"),
                    NEWEST - i64::try_from(n).unwrap() * 100,
                    1_000_000,
                    fleet.stack.nzb.as_bytes(),
                );
                release.item.categories = categories.to_vec();
                release
            })
            .collect()
    }

    #[tokio::test]
    async fn the_category_is_the_one_that_lists_the_releases_number_else_the_one_that_lists_its_thousand()
     {
        let make = support::stack::Make {
            downloads: "\n[[category]]\nname = \"anime\"\ndir = \"anime\"\nnewznab = [5070]\n"
                .to_owned(),
            ..support::stack::Make::default()
        };
        let fleet =
            Fleet::start_with("grab-categories", vec![Spec::new(1, "Alpha", 1001)], make).await;
        let catalog = releases(
            &fleet,
            &[&[5040], &[5070], &[2045], &[3010], &[7020], &[5000, 5040]],
        );
        fleet.indexer(1).set_releases(catalog);
        fleet.search("query=").await;
        for (n, category) in ["tv", "anime", "movies", "music", "*", "tv"]
            .iter()
            .enumerate()
        {
            let response = fleet.grab(1, &format!("thing{n}")).await;
            assert_eq!(response.status, 200, "thing{n}: {}", response.text());
            let (_, slot) = finished(&fleet, &format!("Thing.{n}.1080p-FUSE")).await;
            assert_eq!(slot.get("category").str(), *category, "thing{n}");
        }
        let (_, other) = finished(&fleet, "Thing.4.1080p-FUSE").await;
        assert_eq!(
            other.get("storage").str(),
            fleet
                .stack
                .complete
                .join("Thing.4.1080p-FUSE")
                .to_str()
                .unwrap(),
            "the default category has no folder of its own"
        );
        let (_, anime) = finished(&fleet, "Thing.1.1080p-FUSE").await;
        assert_eq!(
            anime.get("storage").str(),
            fleet
                .stack
                .complete
                .join("anime/Thing.1.1080p-FUSE")
                .to_str()
                .unwrap()
        );
    }

    #[tokio::test]
    async fn a_release_nobody_listed_is_404_and_nothing_is_asked_of_an_indexer() {
        let fleet = Fleet::start("grab-unknown", two()).await;
        let before_any_search = fleet.grab(1, "tvdb1001s1e1").await;
        assert_eq!(
            before_any_search.status,
            404,
            "{}",
            before_any_search.text()
        );
        assert!(!message(&before_any_search).is_empty());
        fleet.search("query=&type=tvsearch").await;
        assert_eq!(fleet.grab(1, "no-such-guid").await.status, 404);
        assert_eq!(fleet.grab(99, "tvdb1001s1e1").await.status, 404);
        assert_eq!(
            fleet.grab(1, "tvdb1002s1e1").await.status,
            404,
            "the guid is Beta's, not Alpha's"
        );
        assert_eq!(fleet.downloads(1) + fleet.downloads(2), 0);
        assert_eq!(fleet.jobs(), 0);
    }

    #[tokio::test]
    async fn a_release_the_indexer_has_taken_down_is_409_and_no_job_is_added() {
        let fleet = Fleet::start("grab-takedown", two()).await;
        fleet.search("query=&type=tvsearch").await;
        fleet.indexer(1).set_faults(IndexerFaults {
            takedowns: [("tvdb1001s1e1".to_owned(), Takedown::NotFound)].into(),
            non_nzb: ["tvdb1001s1e2".to_owned()].into(),
            ..IndexerFaults::default()
        });
        for guid in ["tvdb1001s1e1", "tvdb1001s1e2"] {
            let response = fleet.grab(1, guid).await;
            assert_eq!(response.status, 409, "{guid}: {}", response.text());
            assert!(!message(&response).is_empty());
        }
        assert_eq!(fleet.jobs(), 0);
        let failed: i64 = fleet
            .db()
            .query_row(
                "SELECT COUNT(*) FROM grab WHERE ok = 0 AND error IS NOT NULL",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(failed, 2);
        assert_eq!(
            fleet.grab(1, "tvdb1001s1e3").await.status,
            200,
            "a release taken down does not hold the indexer back"
        );
    }

    #[tokio::test]
    async fn an_indexer_over_its_grab_limit_or_held_back_is_409() {
        let fleet = Fleet::start(
            "grab-limit",
            vec![
                Spec::new(1, "Alpha", 1001).config("grab_limit = 1"),
                Spec::new(2, "Beta", 1002),
            ],
        )
        .await;
        fleet.search("query=&type=tvsearch").await;
        assert_eq!(fleet.grab(1, "tvdb1001s1e1").await.status, 200);
        let over = fleet.grab(1, "tvdb1001s1e2").await;
        assert_eq!(over.status, 409, "{}", over.text());
        assert_eq!(fleet.downloads(1), 1);
        fleet.indexer(2).set_faults(IndexerFaults {
            rate_limit: Some(60),
            ..IndexerFaults::default()
        });
        assert_eq!(fleet.grab(2, "tvdb1002s1e1").await.status, 409);
        fleet.indexer(2).set_faults(IndexerFaults::default());
        assert_eq!(
            fleet.grab(2, "tvdb1002s1e2").await.status,
            409,
            "the indexer said wait, and is not asked until then"
        );
        assert_eq!(fleet.jobs(), 1);
    }

    #[tokio::test]
    async fn an_indexer_that_is_no_longer_there_is_409() {
        let fleet = Fleet::start(
            "grab-gone",
            vec![Spec::new(1, "Alpha", 1001), Spec::new(2, "Beta", 1002)],
        )
        .await;
        fleet.search("query=&type=tvsearch").await;
        let text = std::fs::read_to_string(&fleet.stack.serve.config).unwrap();
        let off = text.replacen("name = \"Fake 2\"", "name = \"Fake 2\"\nenabled = false", 1);
        std::fs::write(&fleet.stack.serve.config, off).unwrap();
        assert_eq!(fleet.stack.serve.reload().await.status, 200);
        assert_eq!(fleet.grab(2, "tvdb1002s1e1").await.status, 409);
        assert_eq!(fleet.grab(1, "tvdb1001s1e1").await.status, 200);
    }

    #[tokio::test]
    async fn a_body_that_is_not_a_grab_is_400_and_a_method_that_is_not_get_or_post_is_405() {
        let fleet = Fleet::start("grab-bad", two()).await;
        fleet.search("query=").await;
        for body in [
            "",
            "not json",
            "[]",
            "{}",
            r#"{"guid": "x"}"#,
            r#"{"indexerId": 1}"#,
            r#"{"guid": 5, "indexerId": 1}"#,
            r#"{"guid": "x", "indexerId": "one"}"#,
            r#"{"guid": "x", "indexerId": "-1"}"#,
            r#"{"guid": "x", "indexerId": "1.5"}"#,
            r#"{"guid": "x", "indexerId": ""}"#,
            r#"{"guid": "x", "indexerId": 1.5}"#,
            r#"{"guid": "x", "indexerId": -1}"#,
        ] {
            let response = fleet.post("/api/v1/search", body).await;
            assert_eq!(response.status, 400, "{body:?}: {}", response.text());
            assert!(!message(&response).is_empty());
        }
        for method in ["PUT", "DELETE", "PATCH"] {
            let mut request = Req::get("/api/v1/search").header("X-Api-Key", &fleet.full_key());
            request = request.method(method);
            let response = fleet.stack.serve.send(&request).await;
            assert_eq!(response.status, 405, "{method}");
            assert!(response.header("allow").unwrap().contains("POST"));
        }
        assert_eq!(fleet.jobs(), 0);
    }

    #[tokio::test]
    async fn a_body_over_a_megabyte_is_413() {
        let fleet = Fleet::start("grab-big", two()).await;
        let response = fleet
            .post("/api/v1/search/bulk", &format!("[{}]", " ".repeat(1 << 20)))
            .await;
        assert_eq!(response.status, 413);
    }

    #[tokio::test]
    async fn only_the_full_key_may_grab() {
        let fleet = Fleet::start("grab-keys", two()).await;
        fleet.search("query=").await;
        let body = r#"{"guid":"tvdb1001s1e1","indexerId":1}"#;
        let serve = &fleet.stack.serve;
        for key in [String::new(), fleet.feed_key(), serve.key("nzb_key")] {
            let request = Req::post(&format!("/api/v1/search?apikey={key}"))
                .header("Content-Type", "application/json")
                .body(body.as_bytes().to_vec());
            assert_eq!(serve.send(&request).await.status, 401, "{key:?}");
        }
        assert_eq!(fleet.jobs(), 0);
    }
}

mod bulk {
    use super::*;

    #[tokio::test]
    async fn bulk_grabs_what_it_can_and_skips_the_rest() {
        let fleet = Fleet::start("bulk", two()).await;
        fleet.search("query=&type=tvsearch").await;
        fleet.indexer(2).set_faults(IndexerFaults {
            takedowns: [("tvdb1002s1e2".to_owned(), Takedown::Gone)].into(),
            ..IndexerFaults::default()
        });
        let body = json!([
            {"guid": "tvdb1001s1e1", "indexerId": 1},
            {"guid": "unknown", "indexerId": 1},
            {"guid": "tvdb1002s1e2", "indexerId": 2},
            {"guid": "tvdb1002s1e1", "indexerId": 2},
            {"guid": "tvdb1001s1e1", "indexerId": 99},
        ]);
        let response = fleet.post("/api/v1/search/bulk", &body.to_string()).await;
        assert_eq!(response.status, 200, "{}", response.text());
        let grabbed: Vec<Value> = serde_json::from_slice(&response.body).unwrap();
        assert_eq!(
            grabbed
                .iter()
                .map(|r| r["guid"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["tvdb1001s1e1", "tvdb1002s1e1"],
            "in the order asked, with the failures left out"
        );
        assert_eq!(fleet.jobs(), 2);
        for title in [
            "Alpha.S01E01.1080p.WEB.h264-FUSE",
            "Beta.S01E01.1080p.WEB.h264-FUSE",
        ] {
            let jobs = fleet.jobs_named(title);
            assert_eq!(jobs.len(), 1, "{title}");
            fleet.stack.completed(&jobs[0]).await;
        }
    }

    #[tokio::test]
    async fn bulk_takes_a_list_and_an_empty_one_grabs_nothing() {
        let fleet = Fleet::start("bulk-bad", two()).await;
        let empty = fleet.post("/api/v1/search/bulk", "[]").await;
        assert_eq!(empty.status, 200);
        assert_eq!(empty.text(), "[]");
        for body in [
            "",
            "{}",
            r#"{"guid":"x","indexerId":1}"#,
            "[1]",
            r#"[{"guid":"x"}]"#,
        ] {
            let response = fleet.post("/api/v1/search/bulk", body).await;
            assert_eq!(response.status, 400, "{body:?}: {}", response.text());
        }
    }

    #[tokio::test]
    async fn bulk_needs_the_full_key() {
        let fleet = Fleet::start("bulk-keys", two()).await;
        let response = fleet
            .stack
            .serve
            .send(
                &Req::post(&format!("/api/v1/search/bulk?apikey={}", fleet.feed_key()))
                    .body(b"[]".to_vec()),
            )
            .await;
        assert_eq!(response.status, 401);
    }
}
