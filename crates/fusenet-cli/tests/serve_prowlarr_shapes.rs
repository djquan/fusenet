//! Every Tier 2 answer of the running binary held to Prowlarr's field lists
//! (`fusenet-server/tests/shapes/prowlarr-v1.toml`, written from Prowlarr's OpenAPI at commit
//! a5cc0a70c556): each endpoint of the file, answered with data in it: indexers that work and
//! one that fails, caps, releases found and grabbed, requests in the history. The test ends by
//! checking that it checked every endpoint of the file, so an endpoint added to the file with no
//! answer to hold to it fails here.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::BTreeSet;

use fusenet_testserver::{ErrorReply, IndexerFaults};
use serde_json::Value;
use support::fleet::{Fleet, Spec};
use support::prowlarr::{assert_shape, get, post, shapes};
use support::serve::{Req, Resp};

/// The endpoints that were held to the file, by method and path.
#[derive(Default)]
struct Held(BTreeSet<(String, String)>);

impl Held {
    /// Holds `answer` to the shape of `method path`, and notes that it did.
    fn check(&mut self, method: &str, path: &str, answer: &Resp, status: u16) -> Value {
        assert_eq!(answer.status, status, "{method} {path}: {}", answer.text());
        let value: Value = serde_json::from_slice(&answer.body)
            .unwrap_or_else(|error| panic!("{method} {path}: {error}: {}", answer.text()));
        assert!(
            answer
                .header("content-type")
                .is_some_and(|kind| kind.starts_with("application/json")),
            "{method} {path}: {:?}",
            answer.header("content-type")
        );
        assert_shape(method, path, &value);
        self.0.insert((method.to_owned(), path.to_owned()));
        value
    }
}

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

#[tokio::test]
async fn every_answer_of_tier_2_is_what_prowlarrs_openapi_says_and_every_endpoint_was_asked() {
    let fleet = Fleet::start(
        "prowlarr-shapes",
        vec![
            Spec::new(1, "Alpha", 1001),
            Spec::new(2, "Beta", 1002),
            Spec::new(3, "Gamma", 1003).config("enabled = false"),
        ],
    )
    .await;
    let serve = &fleet.stack.serve;
    let mut held = Held::default();

    // What there is to see: releases found, two grabbed, an indexer that fails.
    let found = fleet
        .api("/api/v1/search?query=&type=tvsearch&categories=5000")
        .await;
    let found = held.check("GET", "/api/v1/search", &found, 200);
    assert_eq!(found.as_array().unwrap().len(), 10);
    let grabbed = fleet.grab(1, &fleet.spec(1).guid(1)).await;
    held.check("POST", "/api/v1/search", &grabbed, 200);
    let bulk = fleet
        .post(
            "/api/v1/search/bulk",
            &serde_json::json!([
                {"guid": fleet.spec(1).guid(2), "indexerId": 1},
                {"guid": fleet.spec(2).guid(1), "indexerId": 2},
            ])
            .to_string(),
        )
        .await;
    let bulk = held.check("POST", "/api/v1/search/bulk", &bulk, 200);
    assert_eq!(bulk.as_array().unwrap().len(), 2);
    fleet.indexer(2).set_faults(down());
    fleet.search("query=beta&type=search").await;

    // The meta row and the ping, as the dashboards send them.
    let meta = serve
        .send(&Req::get("/api").header("X-Api-Key", &serve.key("api_key")))
        .await;
    held.check("GET", "/api", &meta, 200);
    held.check("GET", "/ping", &serve.get("/ping").await, 200);

    // The reads.
    for path in [
        "/api/v1/system/status",
        "/api/v1/indexer",
        "/api/v1/indexer/categories",
        "/api/v1/indexerstatus",
        "/api/v1/indexerstats",
        "/api/v1/health",
        "/api/v1/history",
        "/api/v1/tag",
    ] {
        let answer = get(serve, path).await;
        let value = held.check("GET", path, &answer, 200);
        match path {
            "/api/v1/indexer" => {
                assert_eq!(value.as_array().unwrap().len(), 3);
                assert!(
                    value[1]["status"].is_object(),
                    "the one that fails has a status"
                );
                assert!(
                    value[0]["capabilities"]["categories"]
                        .as_array()
                        .unwrap()
                        .len()
                        > 5
                );
            }
            "/api/v1/indexerstatus" | "/api/v1/health" => {
                assert_eq!(value.as_array().unwrap().len(), 1, "{path}");
            }
            "/api/v1/indexerstats" => {
                assert_eq!(value["indexers"].as_array().unwrap().len(), 2);
                assert!(!value["userAgents"].as_array().unwrap().is_empty());
            }
            "/api/v1/history" => assert!(value["totalRecords"].as_u64().unwrap() >= 8),
            _ => {}
        }
    }
    let failures = get(serve, "/api/v1/history?successful=false&pageSize=1000").await;
    let failures = held.check("GET", "/api/v1/history", &failures, 200);
    assert!(!failures["records"].as_array().unwrap().is_empty());
    assert!(failures["records"][0]["data"]["error"].is_string());

    // The test of every indexer, as 200 and as 400.
    let failing = post(serve, "/api/v1/indexer/testall").await;
    let tested = held.check("POST", "/api/v1/indexer/testall", &failing, 400);
    assert_eq!(tested[1]["isValid"], false);
    fleet.indexer(2).set_faults(IndexerFaults::default());
    let passing = post(serve, "/api/v1/indexer/testall").await;
    let tested = held.check("POST", "/api/v1/indexer/testall", &passing, 200);
    assert_eq!(tested[1]["isValid"], true);

    let wanted: BTreeSet<(String, String)> = shapes()
        .endpoints
        .iter()
        .map(|endpoint| (endpoint.method.clone(), endpoint.path.clone()))
        .collect();
    assert_eq!(
        held.0, wanted,
        "an endpoint of the shape file was never asked"
    );
}
