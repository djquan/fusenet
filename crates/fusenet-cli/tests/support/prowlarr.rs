//! What the tests of Prowlarr's Tier 2 share: a request as its clients send it, the answer as
//! JSON, and the shape file the answers are held to.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use fusenet_newznab::days_from_civil;
use fusenet_testserver::{ErrorReply, IndexerFaults};
use serde_json::{Value, json};

use super::fleet::Fleet;
use super::serve::{Req, Resp, Serve};

/// The comparator of `fusenet-server/tests/support`, which that crate's own tests use.
#[path = "../../../fusenet-server/tests/support/prowlarr_shape.rs"]
pub mod shape;

/// `tests/shapes/prowlarr-v1.toml`, read once.
pub fn shapes() -> &'static shape::Shapes {
    static SHAPES: OnceLock<shape::Shapes> = OnceLock::new();
    SHAPES.get_or_init(shape::Shapes::load)
}

/// Fails the test with every field of `value` that is not what Prowlarr's `method path` has.
pub fn assert_shape(method: &str, path: &str, value: &Value) {
    let found = shapes().check(method, path, value);
    assert!(
        found.is_empty(),
        "{method} {path} is not what Prowlarr answers:\n{}\n{value:#}",
        found
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    );
}

/// A GET with the full key as `X-Api-Key`, which is how Homarr and Prowlarr's own UI send it.
pub async fn get(serve: &Serve, path: &str) -> Resp {
    serve
        .send(&Req::get(path).header("X-Api-Key", &serve.key("api_key")))
        .await
}

/// A POST with no body and the full key as `X-Api-Key`.
pub async fn post(serve: &Serve, path: &str) -> Resp {
    serve
        .send(&Req::post(path).header("X-Api-Key", &serve.key("api_key")))
        .await
}

/// The body of a 200 as JSON, after its content type was held to `application/json`.
pub fn json_of(response: &Resp) -> Value {
    assert_eq!(response.status, 200, "{}", response.text());
    assert!(
        response
            .header("content-type")
            .is_some_and(|kind| kind.starts_with("application/json")),
        "{:?}: {}",
        response.header("content-type"),
        response.text()
    );
    serde_json::from_slice(&response.body).unwrap()
}

/// `GET path` with the full key, answered 200 as JSON, and held to Prowlarr's shape for it.
pub async fn read(serve: &Serve, path: &str) -> Value {
    let value = json_of(&get(serve, path).await);
    let route = path.split('?').next().unwrap();
    assert_shape("GET", route, &value);
    value
}

/// Seconds since the epoch of a date .NET writes: `2023-11-14T22:13:20Z`, with a fraction of a
/// second allowed.
pub fn epoch(text: &str) -> i64 {
    let year: i32 = text[0..4].parse().unwrap();
    let month: u32 = text[5..7].parse().unwrap();
    let day: u32 = text[8..10].parse().unwrap();
    let hour: i64 = text[11..13].parse().unwrap();
    let minute: i64 = text[14..16].parse().unwrap();
    let second: i64 = text[17..19].parse().unwrap();
    assert!(text.ends_with('Z'), "{text}");
    days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second
}

/// Seconds since the epoch, now.
pub fn now() -> i64 {
    i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs(),
    )
    .unwrap()
}

/// Each of `paths` is a read for the full key alone: no key, a wrong key, the feed key and the
/// NZB key are 401 with no body, the full key in the query works as well as in the header, and
/// a POST is 405 with `Allow: GET, HEAD`.
pub async fn assert_reads_need_the_full_key(serve: &Serve, paths: &[&str]) {
    for path in paths {
        for key in [
            None,
            Some("wrong".to_owned()),
            Some(serve.key("feed_key")),
            Some(serve.key("nzb_key")),
        ] {
            let mut request = Req::get(path);
            if let Some(key) = &key {
                request = request.header("X-Api-Key", key);
            }
            let response = serve.send(&request).await;
            assert_eq!(response.status, 401, "{path} {key:?}");
            assert!(response.body.is_empty(), "{path} {key:?}");
        }
        let joiner = if path.contains('?') { '&' } else { '?' };
        let in_query = serve
            .get(&format!("{path}{joiner}apikey={}", serve.key("api_key")))
            .await;
        assert_eq!(in_query.status, 200, "{path}: {}", in_query.text());
        let posted = post(serve, path).await;
        assert_eq!(posted.status, 405, "{path}: {}", posted.text());
        assert_eq!(posted.header("allow"), Some("GET, HEAD"), "{path}");
        let body: Value = serde_json::from_slice(&posted.body).unwrap();
        assert!(body["message"].as_str().is_some_and(|m| !m.is_empty()));
    }
}

/// An indexer that answers 503, which backs it off for five minutes.
pub fn down() -> IndexerFaults {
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
pub fn refuses_the_key() -> IndexerFaults {
    IndexerFaults {
        error: Some(ErrorReply {
            status: 200,
            code: 100,
            description: "Incorrect user credentials".into(),
        }),
        ..IndexerFaults::default()
    }
}

/// A request to a feed of the aggregate, as the app called `agent` sends it.
pub async fn feed_as(fleet: &Fleet, agent: &str, query: &str) {
    let path = format!("/newznab/api?{query}&apikey={}", fleet.feed_key());
    let response = fleet
        .stack
        .serve
        .send(&Req::get(&path).header("User-Agent", agent))
        .await;
    assert_eq!(response.status, 200, "{}", response.text());
}

/// A grab of one release, as the app called `agent` sends it.
pub async fn grab_as(fleet: &Fleet, agent: &str, indexer: u16, guid: &str) {
    let body = json!({"guid": guid, "indexerId": indexer}).to_string();
    let response = fleet
        .stack
        .serve
        .send(
            &Req::post("/api/v1/search")
                .header("X-Api-Key", &fleet.full_key())
                .header("Content-Type", "application/json")
                .header("User-Agent", agent)
                .body(body.into_bytes()),
        )
        .await;
    assert_eq!(response.status, 200, "{}", response.text());
}
