//! `POST /api/v1/indexer/testall` against the running binary with fake indexers behind it: what
//! Homarr's "test all indexers" calls and reads only the status of. As in Prowlarr, every enabled
//! indexer is tested, the answer lists each with whether it is valid and why not, and it is 400
//! with the same list when any is not. A test asks for the caps, counts against no limit, and
//! lifts the hold on an indexer that works again.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::time::{Duration, Instant};

use fusenet_testserver::{IndexerFaults, SeenKind};
use serde_json::{Value, json};
use support::fleet::{Fleet, Spec};
use support::prowlarr::{
    assert_shape, down, epoch, get, json_of, now, post, read, refuses_the_key,
};
use support::serve::{Opts, Req, Serve};

const PATH: &str = "/api/v1/indexer/testall";

fn three() -> Vec<Spec> {
    vec![
        Spec::new(1, "Alpha", 1001),
        Spec::new(2, "Beta", 1002),
        Spec::new(3, "Gamma", 1003).config("enabled = false"),
    ]
}

fn caps_asked(fleet: &Fleet, id: u16) -> usize {
    fleet
        .indexer(id)
        .requests()
        .iter()
        .filter(|seen| seen.kind == SeenKind::Caps)
        .count()
}

/// Both enabled indexers answer, so each has given its caps and nothing is held.
async fn ask_everyone(fleet: &Fleet) {
    assert_eq!(
        fleet
            .search("query=&type=tvsearch&categories=5000")
            .await
            .len(),
        10
    );
}

#[tokio::test]
async fn every_enabled_indexer_is_tested_and_valid_ones_are_a_200() {
    let fleet = Fleet::start("prowlarr-testall-valid", three()).await;
    let response = post(&fleet.stack.serve, PATH).await;
    let body = json_of(&response);
    assert_shape("POST", PATH, &body);
    assert_eq!(
        body,
        json!([
            {"id": 1, "isValid": true, "validationFailures": []},
            {"id": 2, "isValid": true, "validationFailures": []},
        ]),
        "the indexer that is switched off is not tested"
    );
    assert_eq!(caps_asked(&fleet, 1), 1);
    assert_eq!(caps_asked(&fleet, 2), 1);
    assert!(
        fleet.indexer(3).requests().is_empty(),
        "nothing went to the indexer that is switched off"
    );
}

#[tokio::test]
async fn it_asks_for_the_caps_again_each_time_and_gives_the_old_ones_no_credit() {
    let fleet = Fleet::start("prowlarr-testall-again", three()).await;
    ask_everyone(&fleet).await;
    assert_eq!(caps_asked(&fleet, 1), 1);
    assert_eq!(post(&fleet.stack.serve, PATH).await.status, 200);
    assert_eq!(
        caps_asked(&fleet, 1),
        2,
        "caps under a day old are asked for again"
    );
    assert_eq!(post(&fleet.stack.serve, PATH).await.status, 200);
    assert_eq!(caps_asked(&fleet, 1), 3);
}

#[tokio::test]
async fn an_indexer_that_does_not_answer_makes_it_a_400_with_the_same_list_and_its_reason() {
    let fleet = Fleet::start("prowlarr-testall-down", three()).await;
    fleet.indexer(2).set_faults(down());
    let response = post(&fleet.stack.serve, PATH).await;
    assert_eq!(response.status, 400, "{}", response.text());
    let body: Value = serde_json::from_slice(&response.body).unwrap();
    assert_shape("POST", PATH, &body);
    assert_eq!(
        body[0],
        json!({"id": 1, "isValid": true, "validationFailures": []})
    );
    assert_eq!(body[1]["id"], 2);
    assert_eq!(body[1]["isValid"], false);
    assert_eq!(
        body[1]["validationFailures"],
        json!([{
            "propertyName": "",
            "errorMessage": "The indexer is not answering",
            "severity": "error",
        }])
    );
    assert_eq!(body.as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn a_refused_key_is_the_reason_and_holds_the_indexer() {
    let fleet = Fleet::start("prowlarr-testall-refused", three()).await;
    fleet.indexer(1).set_faults(refuses_the_key());
    let response = post(&fleet.stack.serve, PATH).await;
    assert_eq!(response.status, 400);
    let body: Value = serde_json::from_slice(&response.body).unwrap();
    assert_eq!(
        body[0]["validationFailures"][0]["errorMessage"],
        "Incorrect user credentials"
    );
    let status = read(&fleet.stack.serve, "/api/v1/indexerstatus").await;
    assert_eq!(status[0]["indexerId"], 1);
    assert_eq!(status[0]["disabledTill"], "9999-12-31T23:59:59Z");
}

#[tokio::test]
async fn an_indexer_that_still_fails_is_held_again_from_now() {
    let fleet = Fleet::start("prowlarr-testall-fails-again", three()).await;
    ask_everyone(&fleet).await;
    fleet.indexer(2).set_faults(down());
    fleet.search("query=beta&type=search").await;
    let serve = &fleet.stack.serve;
    let first = read(serve, "/api/v1/indexerstatus").await;
    assert_eq!(first.as_array().unwrap().len(), 1);
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let before = now();
    assert_eq!(post(serve, PATH).await.status, 400);
    let after = now();
    let again = read(serve, "/api/v1/indexerstatus").await;
    assert_eq!(again.as_array().unwrap().len(), 1);
    let till = epoch(again[0]["disabledTill"].as_str().unwrap());
    assert!(
        (before + 300 - 1..=after + 300 + 1).contains(&till),
        "held for five minutes from the test, not from the first failure: {till}"
    );
    assert!(till > epoch(first[0]["disabledTill"].as_str().unwrap()));
}

#[tokio::test]
async fn a_test_lifts_the_hold_of_an_indexer_that_works_again_and_the_lift_outlasts_a_restart() {
    let mut fleet = Fleet::start("prowlarr-testall-lift", three()).await;
    ask_everyone(&fleet).await;
    fleet.indexer(2).set_faults(down());
    fleet.search("query=beta&type=search").await;
    assert_eq!(
        read(&fleet.stack.serve, "/api/v1/indexerstatus")
            .await
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        read(&fleet.stack.serve, "/api/v1/health")
            .await
            .as_array()
            .unwrap()
            .len(),
        1
    );

    fleet.indexer(2).set_faults(IndexerFaults::default());
    let response = post(&fleet.stack.serve, PATH).await;
    assert_eq!(response.status, 200, "{}", response.text());
    assert_eq!(
        read(&fleet.stack.serve, "/api/v1/indexerstatus").await,
        json!([])
    );
    assert_eq!(read(&fleet.stack.serve, "/api/v1/health").await, json!([]));
    let list = read(&fleet.stack.serve, "/api/v1/indexer").await;
    assert_eq!(list[1]["status"], Value::Null);
    assert_eq!(
        fleet.search("query=s01e01&type=search").await.len(),
        2,
        "both indexers are asked, the second not held for the rest of its five minutes"
    );

    fleet.stack.serve.stop().await;
    fleet.stack.serve.restart().await;
    assert_eq!(
        read(&fleet.stack.serve, "/api/v1/indexerstatus").await,
        json!([])
    );
}

#[tokio::test]
async fn a_hold_is_lifted_only_for_the_indexer_that_passes() {
    let fleet = Fleet::start("prowlarr-testall-partial", three()).await;
    ask_everyone(&fleet).await;
    fleet.indexer(1).set_faults(down());
    fleet.indexer(2).set_faults(down());
    fleet.search("query=beta&type=search").await;
    assert_eq!(
        read(&fleet.stack.serve, "/api/v1/indexerstatus")
            .await
            .as_array()
            .unwrap()
            .len(),
        2
    );
    fleet.indexer(1).set_faults(IndexerFaults::default());
    assert_eq!(post(&fleet.stack.serve, PATH).await.status, 400);
    let status = read(&fleet.stack.serve, "/api/v1/indexerstatus").await;
    let ids: Vec<u64> = status
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["indexerId"].as_u64().unwrap())
        .collect();
    assert_eq!(ids, [2]);
}

#[tokio::test]
async fn a_tests_one_search_counts_against_the_limit_and_the_test_is_an_auth_query_in_the_history()
{
    let fleet = Fleet::start(
        "prowlarr-testall-limits",
        vec![
            Spec::new(1, "Alpha", 1001).config("query_limit = 1"),
            Spec::new(2, "Beta", 1002),
        ],
    )
    .await;
    let serve = &fleet.stack.serve;
    assert_eq!(post(serve, PATH).await.status, 200);
    for _ in 0..2 {
        let response = post(serve, PATH).await;
        assert_eq!(response.status, 400, "{}", response.text());
        let body: Value = serde_json::from_slice(&response.body).unwrap();
        assert_eq!(
            body,
            json!([
                {"id": 1, "isValid": false, "validationFailures": [
                    {"propertyName": "", "errorMessage": "Request limit reached", "severity": "error"}
                ]},
                {"id": 2, "isValid": true, "validationFailures": []},
            ]),
            "the key was not tried, which is no pass"
        );
    }
    assert_eq!(
        fleet
            .search("query=&type=tvsearch&categories=5000")
            .await
            .len(),
        5,
        "the first test's search took the query limit of 1, so Alpha is not asked"
    );
    assert_eq!(
        fleet.searches(1).len(),
        1,
        "the two tests after the first sent no search the limit does not allow"
    );
    let auth = read(serve, "/api/v1/history?eventType=4&pageSize=100").await;
    assert_eq!(
        auth["totalRecords"], 6,
        "a test of two indexers, three times"
    );
    assert!(
        auth["records"]
            .as_array()
            .unwrap()
            .iter()
            .all(|record| record["successful"] == true)
    );
}

#[tokio::test]
async fn an_indexer_whose_caps_offer_no_plain_search_is_valid() {
    let mut caps = fusenet_testserver::full_caps();
    caps.searching.search.available = false;
    let fleet = Fleet::start(
        "prowlarr-testall-no-search",
        vec![Spec::new(1, "Alpha", 1001).caps(caps)],
    )
    .await;
    let response = post(&fleet.stack.serve, PATH).await;
    assert_eq!(response.status, 200, "{}", response.text());
    assert_eq!(
        json_of(&response),
        json!([{"id": 1, "isValid": true, "validationFailures": []}])
    );
    assert!(
        fleet
            .searches(1)
            .iter()
            .all(|seen| seen.kind == SeenKind::Search(fusenet_newznab::Function::TvSearch)),
        "{:?}",
        fleet.searches(1)
    );
}

#[tokio::test]
async fn the_indexers_are_tested_at_once_and_not_one_after_the_other() {
    let fleet = Fleet::start(
        "prowlarr-testall-parallel",
        vec![
            Spec::new(1, "Alpha", 1001),
            Spec::new(2, "Beta", 1002),
            Spec::new(3, "Gamma", 1003),
        ],
    )
    .await;
    // Each indexer holds what it is asked until the test lets it go. A test of one indexer after
    // the other asks the second only once the first has answered, or once its 30 s read timeout
    // has given up on it, so only a test of all at once reaches all three within 25 s.
    let held = IndexerFaults {
        hold_api: true,
        ..IndexerFaults::default()
    };
    let before: Vec<usize> = fleet
        .indexers
        .iter()
        .map(|indexer| {
            indexer.set_faults(held.clone());
            indexer.requests().len()
        })
        .collect();
    let all_asked = async {
        let started = Instant::now();
        while fleet
            .indexers
            .iter()
            .zip(&before)
            .any(|(indexer, before)| indexer.requests().len() == *before)
        {
            assert!(
                started.elapsed() < Duration::from_secs(25),
                "not every indexer was asked while the others held their answers"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        for indexer in &fleet.indexers {
            indexer.set_faults(IndexerFaults::default());
        }
    };
    let (response, ()) = tokio::join!(post(&fleet.stack.serve, PATH), all_asked);
    assert_eq!(response.status, 200, "{}", response.text());
}

#[tokio::test]
async fn with_no_enabled_indexer_it_is_a_200_and_an_empty_list() {
    let serve = Serve::start("prowlarr-testall-none", Opts::default()).await;
    let response = post(&serve, PATH).await;
    assert_eq!(json_of(&response), json!([]));
}

#[tokio::test]
async fn only_the_full_key_may_test_and_only_with_a_post() {
    let fleet = Fleet::start("prowlarr-testall-access", three()).await;
    let serve = &fleet.stack.serve;
    for key in [
        None,
        Some("wrong".to_owned()),
        Some(serve.key("feed_key")),
        Some(serve.key("nzb_key")),
    ] {
        let mut request = Req::post(PATH);
        if let Some(key) = &key {
            request = request.header("X-Api-Key", key);
        }
        let response = serve.send(&request).await;
        assert_eq!(response.status, 401, "{key:?}");
        assert!(response.body.is_empty());
    }
    assert_eq!(
        caps_asked(&fleet, 1) + caps_asked(&fleet, 2),
        0,
        "a refused request tests nothing"
    );
    let by_get = get(serve, PATH).await;
    assert_eq!(by_get.status, 405);
    assert_eq!(by_get.header("allow"), Some("POST"));
    let in_query = serve
        .send(&Req::post(&format!(
            "{PATH}?apikey={}",
            serve.key("api_key")
        )))
        .await;
    assert_eq!(in_query.status, 200, "{}", in_query.text());
}

#[tokio::test]
async fn no_key_is_in_the_answer() {
    let fleet = Fleet::start("prowlarr-testall-secrets", three()).await;
    fleet.indexer(2).set_faults(refuses_the_key());
    let response = post(&fleet.stack.serve, PATH).await;
    assert_eq!(response.status, 400);
    let everything = response.everything();
    for spec in &fleet.specs {
        assert!(!everything.contains(&spec.key()), "an indexer key");
    }
    for name in ["api_key", "feed_key", "nzb_key"] {
        assert!(!everything.contains(&fleet.stack.serve.key(name)), "{name}");
    }
}
