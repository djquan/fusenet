//! What Prowlarr's Tier 2 says of the indexers, against the running binary with fake indexers
//! behind it: `GET /api/v1/indexer` (an `IndexerResource` for each `[[indexer]]`, with the caps
//! it has given), `GET /api/v1/indexer/categories`, `GET /api/v1/indexerstatus` (only the
//! indexers that are held, with their dates) and `GET /api/v1/health` (what Prowlarr says of
//! failing indexers). Each answer is held to `fusenet-server/tests/shapes/prowlarr-v1.toml`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use fusenet_newznab::CapsCategory;
use fusenet_testserver::{ErrorReply, IndexerFaults};
use serde_json::{Value, json};
use support::fleet::{Fleet, Spec};
use support::prowlarr::{assert_reads_need_the_full_key, epoch, get, now, read};
use support::serve::{Opts, Serve, config_text};

const NEVER: &str = "9999-12-31T23:59:59Z";

/// Three indexers: a plain one, one that is asked first, and one that is switched off.
fn three() -> Vec<Spec> {
    vec![
        Spec::new(1, "Alpha", 1001),
        Spec::new(2, "Beta", 1002).priority(10),
        Spec::new(3, "Gamma", 1003).config("enabled = false"),
    ]
}

/// An indexer that answers 503, which backs it off for five minutes.
fn down() -> IndexerFaults {
    IndexerFaults {
        error: Some(ErrorReply {
            status: 503,
            code: 900,
            description: "down".into(),
        }),
        ..IndexerFaults::default()
    }
}

/// An indexer that refuses the key, which holds it until it is edited.
fn refuses_the_key() -> IndexerFaults {
    IndexerFaults {
        error: Some(ErrorReply {
            status: 200,
            code: 100,
            description: "Incorrect user credentials".into(),
        }),
        ..IndexerFaults::default()
    }
}

/// Every enabled indexer is asked once, so each has given its caps.
async fn ask_everyone(fleet: &Fleet) {
    assert_eq!(
        fleet
            .search("query=&type=tvsearch&categories=5000")
            .await
            .len(),
        10
    );
}

mod list {
    use super::*;

    #[tokio::test]
    async fn has_a_resource_for_each_configured_indexer_in_the_order_of_their_ids() {
        let fleet = Fleet::start("prowlarr-indexers-list", three()).await;
        let list = read(&fleet.stack.serve, "/api/v1/indexer").await;
        let list = list.as_array().unwrap();
        assert_eq!(list.len(), 3);
        for (entry, spec) in list.iter().zip(&fleet.specs) {
            let who = format!("indexer {}", spec.id);
            assert_eq!(entry["id"], spec.id, "{who}");
            assert_eq!(entry["name"], spec.name().as_str(), "{who}");
            assert_eq!(
                entry["sortName"],
                spec.name().to_lowercase().as_str(),
                "{who}"
            );
            assert_eq!(entry["enable"], spec.id != 3, "{who}");
            assert_eq!(entry["priority"], spec.priority, "{who}");
            assert_eq!(
                entry["indexerUrls"],
                json!([fleet.indexer(spec.id).url()]),
                "{who}"
            );
            assert_eq!(entry["protocol"], "usenet", "{who}");
            assert_eq!(entry["privacy"], "private", "{who}");
            assert_eq!(entry["implementation"], "Newznab", "{who}");
            assert_eq!(entry["implementationName"], "Newznab", "{who}");
            assert_eq!(entry["configContract"], "NewznabSettings", "{who}");
            for empty in ["fields", "tags", "presets", "legacyUrls"] {
                assert_eq!(entry[empty], json!([]), "{who} {empty}");
            }
            for yes in ["supportsRss", "supportsSearch", "supportsPagination"] {
                assert_eq!(entry[yes], true, "{who} {yes}");
            }
            for no in ["supportsRedirect", "redirect"] {
                assert_eq!(entry[no], false, "{who} {no}");
            }
            assert_eq!(entry["message"], Value::Null, "{who}");
            assert_eq!(entry["status"], Value::Null, "{who}: nothing is failing");
        }
    }

    #[tokio::test]
    async fn has_no_capabilities_until_the_indexer_has_given_its_caps_and_then_its_own() {
        let fleet = Fleet::start("prowlarr-indexers-caps", three()).await;
        let serve = &fleet.stack.serve;
        let before = read(serve, "/api/v1/indexer").await;
        let none = &before[0]["capabilities"];
        assert_eq!(none["limitsMax"], Value::Null);
        assert_eq!(none["limitsDefault"], Value::Null);
        assert_eq!(none["categories"], json!([]));
        assert_eq!(none["supportsRawSearch"], false);
        for list in ["searchParams", "tvSearchParams", "movieSearchParams"] {
            assert_eq!(none[list], json!([]), "{list}");
        }
        ask_everyone(&fleet).await;
        let after = read(serve, "/api/v1/indexer").await;
        let caps = &after[0]["capabilities"];
        assert_eq!(caps["limitsMax"], 100);
        assert_eq!(caps["limitsDefault"], 100);
        assert_eq!(caps["supportsRawSearch"], true);
        assert_eq!(caps["searchParams"], json!(["q"]));
        assert_eq!(
            caps["tvSearchParams"],
            json!([
                "q", "season", "ep", "tvdbId", "rId", "tvMazeId", "imdbId", "tmdbId"
            ])
        );
        assert_eq!(caps["movieSearchParams"], json!(["q", "imdbId", "tmdbId"]));
        assert_eq!(
            caps["musicSearchParams"],
            json!([]),
            "the fake indexer offers no music search"
        );
        assert_eq!(caps["bookSearchParams"], json!([]));
        let tree = CapsCategory::standard_tree();
        let tv = &caps["categories"]
            .as_array()
            .unwrap()
            .iter()
            .find(|category| category["id"] == 5000)
            .unwrap()
            .clone();
        let want = tree.iter().find(|category| category.id == 5000).unwrap();
        assert_eq!(tv["name"], want.name.as_str());
        assert_eq!(
            tv["subCategories"]
                .as_array()
                .unwrap()
                .iter()
                .map(|sub| (sub["id"].as_u64().unwrap(), sub["name"].as_str().unwrap()))
                .collect::<Vec<_>>(),
            want.subcategories
                .iter()
                .map(|sub| (u64::from(sub.id), sub.name.as_str()))
                .collect::<Vec<_>>()
        );
        assert_eq!(
            after[2]["capabilities"]["limitsMax"],
            Value::Null,
            "an indexer that is switched off is never asked"
        );
        assert_eq!(after[1]["capabilities"]["limitsMax"], 100);
    }

    #[tokio::test]
    async fn shows_the_indexers_address_with_a_key_that_is_in_its_path_masked() {
        let key = "SECRETKEYVALUE0123";
        let serve = Serve::start(
            "prowlarr-indexers-keyed",
            Opts {
                config: Some(config_text(&format!(
                    "\n[[indexer]]\nid = 1\nname = \"Keyed\"\nurl = \"http://127.0.0.1:9/fetch/{key}\"\napi_key = \"{key}\"\n"
                ))),
                ..Opts::default()
            },
        )
        .await;
        let list = read(&serve, "/api/v1/indexer").await;
        assert_eq!(
            list[0]["indexerUrls"],
            json!(["http://127.0.0.1:9/fetch/***"])
        );
        let everything = get(&serve, "/api/v1/indexer").await.everything();
        assert!(!everything.contains(key));
    }

    #[tokio::test]
    async fn is_empty_when_there_are_no_indexers() {
        let serve = Serve::start("prowlarr-indexers-none", Opts::default()).await;
        assert_eq!(read(&serve, "/api/v1/indexer").await, json!([]));
        assert_eq!(read(&serve, "/api/v1/indexerstatus").await, json!([]));
        assert_eq!(read(&serve, "/api/v1/health").await, json!([]));
    }
}

mod categories {
    use super::*;

    #[tokio::test]
    async fn are_the_standard_tree_with_their_sub_categories() {
        let serve = Serve::start("prowlarr-indexers-categories", Opts::default()).await;
        let tree = read(&serve, "/api/v1/indexer/categories").await;
        let tree = tree.as_array().unwrap();
        let want = CapsCategory::standard_tree();
        assert_eq!(tree.len(), want.len());
        for (got, want) in tree.iter().zip(&want) {
            assert_eq!(got["id"], want.id);
            assert_eq!(got["name"], want.name.as_str());
            let subs: Vec<(u64, &str)> = got["subCategories"]
                .as_array()
                .unwrap()
                .iter()
                .map(|sub| (sub["id"].as_u64().unwrap(), sub["name"].as_str().unwrap()))
                .collect();
            let wanted: Vec<(u64, &str)> = want
                .subcategories
                .iter()
                .map(|sub| (u64::from(sub.id), sub.name.as_str()))
                .collect();
            assert_eq!(subs, wanted, "{}", want.name);
        }
        let ids: Vec<u64> = tree.iter().map(|c| c["id"].as_u64().unwrap()).collect();
        assert!(ids.contains(&2000) && ids.contains(&5000) && ids.contains(&7000));
    }
}

mod failing {
    use super::*;

    #[tokio::test]
    async fn an_indexer_that_is_backed_off_is_in_the_status_list_the_resource_and_the_health_list()
    {
        let fleet = Fleet::start("prowlarr-indexers-down", three()).await;
        let serve = &fleet.stack.serve;
        assert_eq!(read(serve, "/api/v1/indexerstatus").await, json!([]));
        assert_eq!(read(serve, "/api/v1/health").await, json!([]));
        ask_everyone(&fleet).await;
        assert_eq!(read(serve, "/api/v1/indexerstatus").await, json!([]));
        fleet.indexer(2).set_faults(down());
        let before = now();
        fleet.search("query=beta&type=search").await;
        let after = now();

        let status = read(serve, "/api/v1/indexerstatus").await;
        let status = status.as_array().unwrap();
        assert_eq!(status.len(), 1, "{status:?}");
        let held = &status[0];
        assert_eq!(held["indexerId"], 2);
        assert_eq!(held["id"], 2);
        let till = epoch(held["disabledTill"].as_str().unwrap());
        assert!(
            (before + 300 - 1..=after + 300 + 1).contains(&till),
            "held until {till}, a five minute backoff from {before} to {after}"
        );
        for date in ["initialFailure", "mostRecentFailure"] {
            let at = epoch(held[date].as_str().unwrap());
            assert!(
                (before - 1..=after + 1).contains(&at),
                "{date} {at}, the failure was between {before} and {after}"
            );
        }
        assert_eq!(
            held["initialFailure"], held["mostRecentFailure"],
            "one failure"
        );

        let list = read(serve, "/api/v1/indexer").await;
        assert_eq!(list[0]["status"], Value::Null);
        assert_eq!(list[1]["status"], *held);
        assert_eq!(list[2]["status"], Value::Null);

        let health = read(serve, "/api/v1/health").await;
        assert_eq!(
            health,
            json!([{
                "id": 1,
                "source": "IndexerStatusCheck",
                "type": "warning",
                "message": "Indexers unavailable due to failures: Fake 2",
                "wikiUrl": null,
            }])
        );
    }

    #[tokio::test]
    async fn every_enabled_indexer_failing_is_an_error_and_a_switched_off_one_is_not_counted() {
        let fleet = Fleet::start("prowlarr-indexers-all-down", three()).await;
        let serve = &fleet.stack.serve;
        ask_everyone(&fleet).await;
        fleet.indexer(1).set_faults(down());
        fleet.indexer(2).set_faults(down());
        fleet.search("query=beta&type=search").await;
        let status = read(serve, "/api/v1/indexerstatus").await;
        let ids: Vec<u64> = status
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["indexerId"].as_u64().unwrap())
            .collect();
        assert_eq!(ids, [1, 2]);
        let health = read(serve, "/api/v1/health").await;
        assert_eq!(
            health,
            json!([{
                "id": 1,
                "source": "IndexerStatusCheck",
                "type": "error",
                "message": "All indexers are unavailable due to failures",
                "wikiUrl": null,
            }])
        );
    }

    #[tokio::test]
    async fn a_refused_key_holds_the_indexer_until_it_is_edited() {
        let fleet = Fleet::start("prowlarr-indexers-refused", three()).await;
        let serve = &fleet.stack.serve;
        ask_everyone(&fleet).await;
        fleet.indexer(1).set_faults(refuses_the_key());
        fleet.search("query=alpha&type=search").await;
        let status = read(serve, "/api/v1/indexerstatus").await;
        assert_eq!(status.as_array().unwrap().len(), 1);
        assert_eq!(status[0]["indexerId"], 1);
        assert_eq!(status[0]["disabledTill"], NEVER);
        assert!(status[0]["mostRecentFailure"].is_string());
    }

    #[tokio::test]
    async fn a_backoff_is_still_there_after_a_restart_before_anyone_asks_the_indexer() {
        let mut fleet = Fleet::start("prowlarr-indexers-restart", three()).await;
        ask_everyone(&fleet).await;
        fleet.indexer(2).set_faults(down());
        fleet.search("query=beta&type=search").await;
        let status = read(&fleet.stack.serve, "/api/v1/indexerstatus").await;
        assert_eq!(status.as_array().unwrap().len(), 1);
        fleet.stack.serve.stop().await;
        fleet.stack.serve.restart().await;
        let after = read(&fleet.stack.serve, "/api/v1/indexerstatus").await;
        assert_eq!(after, status);
        let list = read(&fleet.stack.serve, "/api/v1/indexer").await;
        assert_eq!(list[1]["status"], status[0]);
    }
}

#[tokio::test]
async fn no_key_of_an_indexer_or_of_the_server_is_in_any_answer() {
    let fleet = Fleet::start("prowlarr-indexers-secrets", three()).await;
    let serve = &fleet.stack.serve;
    ask_everyone(&fleet).await;
    fleet.indexer(2).set_faults(down());
    fleet.search("query=beta&type=search").await;
    for path in [
        "/api/v1/indexer",
        "/api/v1/indexer/categories",
        "/api/v1/indexerstatus",
        "/api/v1/health",
    ] {
        let response = get(serve, path).await;
        assert_eq!(response.status, 200, "{path}");
        let everything = response.everything();
        for spec in &fleet.specs {
            assert!(!everything.contains(&spec.key()), "{path}: an indexer key");
        }
        for name in ["api_key", "feed_key", "nzb_key"] {
            assert!(!everything.contains(&serve.key(name)), "{path}: {name}");
        }
    }
}

#[tokio::test]
async fn the_reads_answer_the_full_key_alone_and_take_a_get_alone() {
    let fleet = Fleet::start("prowlarr-indexers-access", three()).await;
    assert_reads_need_the_full_key(
        &fleet.stack.serve,
        &[
            "/api/v1/indexer",
            "/api/v1/indexer/categories",
            "/api/v1/indexerstatus",
            "/api/v1/health",
        ],
    )
    .await;
}
