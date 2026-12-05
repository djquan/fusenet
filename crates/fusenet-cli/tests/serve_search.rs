//! `fusenet serve`'s `GET /api/v1/search`, run as a process against fake indexers: a search is a
//! list of Prowlarr's `ReleaseResource` over every indexer, merged as the aggregate feed merges
//! them, with the link of fusenet's own as its `downloadUrl` (M7 of `docs/web-server/plan.md`).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use fusenet_testserver::IndexerFaults;
use serde_json::{Value, json};
use support::fleet::{Fleet, Spec};
use support::indexers::{NEWEST, World};
use support::serve::Req;

/// The keys of a `ReleaseResource` in Prowlarr's OpenAPI.
const RESOURCE_KEYS: [&str; 32] = [
    "id",
    "guid",
    "age",
    "ageHours",
    "ageMinutes",
    "size",
    "files",
    "grabs",
    "indexerId",
    "indexer",
    "subGroup",
    "releaseHash",
    "title",
    "sortTitle",
    "imdbId",
    "tmdbId",
    "tvdbId",
    "tvMazeId",
    "publishDate",
    "commentUrl",
    "downloadUrl",
    "infoUrl",
    "posterUrl",
    "indexerFlags",
    "categories",
    "magnetUrl",
    "infoHash",
    "seeders",
    "leechers",
    "protocol",
    "fileName",
    "downloadClientId",
];

fn two() -> Vec<Spec> {
    vec![Spec::new(1, "Alpha", 1001), Spec::new(2, "Beta", 1002)]
}

fn titles(list: &[Value]) -> Vec<String> {
    list.iter()
        .map(|release| release["title"].as_str().unwrap().to_owned())
        .collect()
}

fn message(response: &support::serve::Resp) -> String {
    let body: Value = serde_json::from_slice(&response.body).unwrap();
    body["message"].as_str().unwrap().to_owned()
}

mod get {
    use super::*;

    #[tokio::test]
    async fn only_the_full_key_may_search() {
        let fleet = Fleet::start("search-keys", two()).await;
        let serve = &fleet.stack.serve;
        let path = "/api/v1/search?query=&type=tvsearch";
        for key in [
            "",
            "&apikey=wrong",
            &format!("&apikey={}", fleet.feed_key()),
        ] {
            let response = serve.get(&format!("{path}{key}")).await;
            assert_eq!(response.status, 401, "{key}: {}", response.text());
            assert!(response.body.is_empty());
        }
        let nzb = serve.key("nzb_key");
        assert_eq!(serve.get(&format!("{path}&apikey={nzb}")).await.status, 401);
        for response in [
            serve
                .get(&format!("{path}&apikey={}", fleet.full_key()))
                .await,
            fleet.api(path).await,
            serve
                .send(
                    &Req::get(path)
                        .header("Authorization", &format!("Bearer {}", fleet.full_key())),
                )
                .await,
        ] {
            assert_eq!(response.status, 200, "{}", response.text());
            assert_eq!(response.header("content-type"), Some("application/json"));
        }
        assert_eq!(fleet.indexer(1).requests().len(), 2, "caps and one search");
    }

    #[tokio::test]
    async fn a_release_has_every_field_of_prowlarrs_release_resource() {
        let fleet = Fleet::start("search-resource", two()).await;
        let list = fleet.search("query=&type=tvsearch&categories=5000").await;
        assert_eq!(list.len(), 10);
        let first = list[0].as_object().unwrap();
        let mut keys: Vec<&str> = first.keys().map(String::as_str).collect();
        keys.sort_unstable();
        let mut expected: Vec<&str> = RESOURCE_KEYS.to_vec();
        expected.sort_unstable();
        assert_eq!(keys, expected);
    }

    #[tokio::test]
    async fn the_fields_have_prowlarrs_types_and_this_releases_values() {
        let fleet = Fleet::start("search-fields", two()).await;
        let list = fleet.search("query=&type=tvsearch&categories=5000").await;
        let release = &list[0];
        assert_eq!(release["id"], fleet.release_id(1, "tvdb1001s1e1"));
        assert_eq!(release["guid"], "tvdb1001s1e1");
        assert_eq!(release["indexerId"], 1);
        assert_eq!(release["indexer"], "Fake 1");
        assert_eq!(release["title"], "Alpha.S01E01.1080p.WEB.h264-FUSE");
        assert_eq!(release["sortTitle"], "alphas01e011080pwebh264fuse");
        assert_eq!(release["fileName"], "Alpha.S01E01.1080p.WEB.h264-FUSE.nzb");
        assert_eq!(release["size"], 1_500_000_000u64);
        assert_eq!(
            (release["files"].clone(), release["grabs"].clone()),
            (json!(5), json!(0))
        );
        assert_eq!(release["tvdbId"], 1001);
        for zero in ["imdbId", "tmdbId", "tvMazeId"] {
            assert_eq!(
                release[zero], 0,
                "{zero}: an int, 0 for none, as Prowlarr has it"
            );
        }
        assert_eq!(release["publishDate"], "2023-11-14T22:13:20Z");
        assert!(release["age"].is_i64() && release["age"].as_i64().unwrap() > 365);
        assert!(release["ageHours"].is_f64() && release["ageMinutes"].is_f64());
        assert_eq!(release["protocol"], "usenet");
        assert_eq!(release["indexerFlags"], json!([]));
        for null in [
            "subGroup",
            "releaseHash",
            "magnetUrl",
            "infoHash",
            "seeders",
            "leechers",
            "downloadClientId",
            "posterUrl",
        ] {
            assert!(release[null].is_null(), "{null}");
        }
        assert_eq!(
            release["categories"],
            json!([
                {"id": 5000, "name": fusenet_newznab::category_name(5000), "description": null, "subCategories": []},
                {"id": 5040, "name": fusenet_newznab::category_name(5040), "description": null, "subCategories": []},
            ])
        );
    }

    #[tokio::test]
    async fn the_download_url_is_fusenets_link_with_the_feed_key_and_it_downloads() {
        let fleet = Fleet::start("search-link", vec![Spec::new(4, "Alpha", 1001)]).await;
        let list = fleet.search("query=&type=tvsearch").await;
        let link = list[1]["downloadUrl"].as_str().unwrap();
        let origin = format!("http://{}", fleet.stack.serve.addr);
        assert!(link.starts_with(&format!("{origin}/4/download?")), "{link}");
        assert_eq!(World::link_param(link, "apikey"), fleet.feed_key());
        assert_eq!(World::link_param(link, "link").len(), 38);
        assert!(!link.contains(&fleet.full_key()));
        let response = fleet.stack.serve.get(&World::local(link)).await;
        assert_eq!(response.status, 200, "{}", response.text());
        assert_eq!(response.body, fleet.stack.nzb.as_bytes());
    }

    #[tokio::test]
    async fn the_releases_of_every_indexer_come_newest_first_and_name_their_indexer() {
        let a = Spec::new(1, "Alpha", 1001);
        let b = Spec::new(2, "Beta", 1002).dates(5, NEWEST - 1800, 3600);
        let fleet = Fleet::start("search-order", vec![a.clone(), b.clone()]).await;
        let list = fleet.search("query=&type=tvsearch").await;
        assert_eq!(
            titles(&list)[..4],
            [a.title(1), b.title(1), a.title(2), b.title(2)]
        );
        for release in &list {
            let name = release["indexer"].as_str().unwrap();
            let id = release["indexerId"].as_u64().unwrap();
            assert_eq!(name, format!("Fake {id}"));
            assert!(release["title"].as_str().unwrap().starts_with(if id == 1 {
                "Alpha"
            } else {
                "Beta"
            }));
        }
    }

    #[tokio::test]
    async fn indexer_ids_pick_the_indexers_and_minus_one_is_all_of_them() {
        let fleet = Fleet::start(
            "search-ids",
            vec![
                Spec::new(1, "Alpha", 1001),
                Spec::new(2, "Beta", 1002),
                Spec::new(3, "Gamma", 1003),
            ],
        )
        .await;
        let from = |list: &[Value]| {
            let mut ids: Vec<u64> = list
                .iter()
                .map(|release| release["indexerId"].as_u64().unwrap())
                .collect();
            ids.sort_unstable();
            ids.dedup();
            ids
        };
        assert_eq!(from(&fleet.search("query=&indexerIds=2").await), [2]);
        assert_eq!(
            from(&fleet.search("query=&indexerIds=3&indexerIds=1").await),
            [1, 3]
        );
        assert_eq!(from(&fleet.search("query=&indexerIds=1,2").await), [1, 2]);
        assert_eq!(from(&fleet.search("query=&indexerIds=-1").await), [1, 2, 3]);
        assert_eq!(from(&fleet.search("query=").await), [1, 2, 3]);
        assert!(
            fleet.search("query=&indexerIds=-2").await.is_empty(),
            "-2 is torrents"
        );
        assert!(fleet.search("query=&indexerIds=99").await.is_empty());
    }

    #[tokio::test]
    async fn type_query_categories_limit_and_offset_are_the_searches_and_its_page() {
        let fleet = Fleet::start("search-params", two()).await;
        let by_title = fleet.search("query=beta&type=tvsearch").await;
        assert_eq!(by_title.len(), 5);
        assert!(
            titles(&by_title)
                .iter()
                .all(|title| title.starts_with("Beta"))
        );
        let plain = fleet.search("query=alpha.s01e02&type=search").await;
        assert_eq!(titles(&plain), ["Alpha.S01E02.1080p.WEB.h264-FUSE"]);
        assert!(
            fleet
                .search("query=&type=tvsearch&categories=2000")
                .await
                .is_empty()
        );
        let both = fleet.search("query=&categories=5000&categories=5040").await;
        assert_eq!(both.len(), 10);
        let all = titles(&fleet.search("query=&type=tvsearch").await);
        let page = titles(&fleet.search("query=&type=tvsearch&limit=3&offset=2").await);
        assert_eq!(page, all[2..5]);
        let rest = titles(
            &fleet
                .search("query=&type=tvsearch&limit=100&offset=8")
                .await,
        );
        assert_eq!(rest, all[8..]);
        let limited = fleet.search("query=&type=tvsearch&limit=1000").await;
        assert_eq!(limited.len(), 10, "a limit is at most 100");
    }

    #[tokio::test]
    async fn an_empty_query_is_the_search_organizr_tests_with_and_reaches_every_indexer() {
        let fleet = Fleet::start("search-organizr", two()).await;
        let list = fleet.search("").await;
        assert_eq!(list.len(), 10);
        for id in [1, 2] {
            assert_eq!(fleet.searches(id).len(), 1, "indexer {id}");
        }
    }

    #[tokio::test]
    async fn a_type_or_a_number_that_is_not_one_is_400_with_a_message() {
        let fleet = Fleet::start("search-bad", two()).await;
        for query in [
            "type=nonsense",
            "type=caps",
            "categories=tv",
            "indexerIds=abc",
            "indexerIds=-3",
            "limit=-1",
            "offset=x",
        ] {
            let response = fleet.api(&format!("/api/v1/search?{query}")).await;
            assert_eq!(response.status, 400, "{query}: {}", response.text());
            assert!(!message(&response).is_empty());
        }
        assert!(fleet.indexer(1).requests().is_empty(), "none went upstream");
    }

    #[tokio::test]
    async fn no_indexer_key_is_in_an_answer_the_log_or_the_database() {
        let fleet = Fleet::start("search-secrets", two()).await;
        let list = fleet.api("/api/v1/search?query=&type=tvsearch").await;
        let stored = fleet.everything_stored();
        for spec in &fleet.specs {
            assert!(!list.text().contains(&spec.key()), "indexer {}", spec.id);
            assert!(!stored.contains(&spec.key()), "indexer {}", spec.id);
        }
    }

    #[tokio::test]
    async fn an_indexer_that_fails_is_left_out_and_when_all_fail_the_list_is_empty_as_prowlarrs_is()
    {
        let down = IndexerFaults {
            malformed: Some(fusenet_testserver::Malformed::Html),
            ..IndexerFaults::default()
        };
        let one_down = Fleet::start(
            "search-one-down",
            vec![
                Spec::new(1, "Alpha", 1001),
                Spec::new(2, "Beta", 1002).faults(down.clone()),
            ],
        )
        .await;
        assert_eq!(one_down.search("query=").await.len(), 5);
        let all_down = Fleet::start(
            "search-all-down",
            vec![Spec::new(1, "Alpha", 1001).faults(down)],
        )
        .await;
        let response = all_down.api("/api/v1/search?query=").await;
        assert_eq!(response.status, 200, "{}", response.text());
        assert_eq!(response.text(), "[]");
    }
}
