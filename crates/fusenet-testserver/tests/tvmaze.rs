//! The fake TVmaze, spoken to over a real socket with a hand-written HTTP client. Its JSON has
//! TVmaze's own field names, and every fault has a test.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::time::Duration;

use fusenet_testserver::{FakeShow, TvmazeConfig, TvmazeFaults, TvmazeServer};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const WAIT: Duration = Duration::from_secs(20);

/// 2013-09-25T00:00:00Z.
const ALPHA_PILOT: i64 = 1_380_067_200;
const DAY: i64 = 86_400;

struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Reply {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(known, _)| known.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    fn json(&self) -> Value {
        serde_json::from_slice(&self.body)
            .unwrap_or_else(|error| panic!("{error}: {:?}", String::from_utf8_lossy(&self.body)))
    }
}

async fn send(addr: SocketAddr, method: &str, target: &str) -> Reply {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let request =
        format!("{method} {target} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    tokio::time::timeout(WAIT, stream.read_to_end(&mut raw))
        .await
        .expect("no answer")
        .unwrap();
    let split = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .unwrap_or_else(|| panic!("no header end in {:?}", String::from_utf8_lossy(&raw)));
    let head = String::from_utf8(raw[..split].to_vec()).unwrap();
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .unwrap()
        .split(' ')
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let headers = lines
        .map(|line| {
            let (name, value) = line.split_once(':').unwrap();
            (name.trim().to_owned(), value.trim().to_owned())
        })
        .collect();
    Reply {
        status,
        headers,
        body: decode_chunks(&raw[split + 4..], &head),
    }
}

/// The body, with chunked transfer coding undone if the head says it is used.
fn decode_chunks(body: &[u8], head: &str) -> Vec<u8> {
    if !head
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked")
    {
        return body.to_vec();
    }
    let mut out = Vec::new();
    let mut rest = body;
    loop {
        let line_end = rest.windows(2).position(|w| w == b"\r\n").unwrap();
        let size =
            usize::from_str_radix(std::str::from_utf8(&rest[..line_end]).unwrap().trim(), 16)
                .unwrap();
        rest = &rest[line_end + 2..];
        if size == 0 {
            return out;
        }
        out.extend_from_slice(&rest[..size]);
        rest = &rest[size + 2..];
    }
}

async fn get(server: &TvmazeServer, target: &str) -> Reply {
    send(server.addr(), "GET", target).await
}

fn names(search: &Value) -> Vec<&str> {
    search
        .as_array()
        .unwrap()
        .iter()
        .map(|hit| hit["show"]["name"].as_str().unwrap())
        .collect()
}

fn keys(value: &Value) -> BTreeSet<&str> {
    value
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect()
}

fn catalog() -> Vec<FakeShow> {
    vec![
        FakeShow::new(1001, "Alpha", Some("2013-09-24"))
            .tvdb(81189)
            .network("NBC")
            .episode(1, 1, "Pilot", Some(ALPHA_PILOT))
            .episode(1, 2, "Second", Some(ALPHA_PILOT + 7 * DAY))
            .episode(2, 1, "Return", None)
            .special(1, "Behind the Scenes", Some(ALPHA_PILOT + DAY)),
        FakeShow::new(1002, "Alpha Squad", Some("2020-02-29"))
            .tvdb(300_200)
            .status("Ended")
            .ended("2021-03-01")
            .episode(1, 1, "Squad Pilot", Some(951_782_400)),
        FakeShow::new(1003, "Beta", None).web_channel("Netflix"),
        FakeShow::new(1004, "The Beta Alpha Story", Some("2001-01-01")),
    ]
}

async fn start() -> TvmazeServer {
    TvmazeServer::start(TvmazeConfig::new(catalog()))
        .await
        .unwrap()
}

fn faults(change: impl FnOnce(&mut TvmazeFaults)) -> TvmazeFaults {
    let mut faults = TvmazeFaults::default();
    change(&mut faults);
    faults
}

#[tokio::test]
async fn a_search_finds_the_shows_whose_name_has_every_word_in_any_case() {
    let server = start().await;
    let alpha = get(&server, "/search/shows?q=alpha").await;
    assert_eq!(alpha.status, 200);
    assert!(
        alpha
            .header("content-type")
            .unwrap()
            .starts_with("application/json")
    );
    let found = alpha.json();
    let mut got = names(&found);
    got.sort_unstable();
    assert_eq!(got, ["Alpha", "Alpha Squad", "The Beta Alpha Story"]);

    let words = get(&server, "/search/shows?q=ALPHA%20beta").await.json();
    assert_eq!(names(&words), ["The Beta Alpha Story"]);
    let plus = get(&server, "/search/shows?q=squad+alpha").await.json();
    assert_eq!(names(&plus), ["Alpha Squad"]);
    let half = get(&server, "/search/shows?q=alp").await.json();
    assert_eq!(
        names(&half).len(),
        3,
        "a word is part of a name, as a substring"
    );
    server.shutdown().await;
}

#[tokio::test]
async fn a_search_answers_scored_hits_best_first_and_nothing_for_no_match() {
    let server = start().await;
    let found = get(&server, "/search/shows?q=alpha").await.json();
    let hits = found.as_array().unwrap();
    for hit in hits {
        assert_eq!(keys(hit), BTreeSet::from(["score", "show"]));
        assert!(hit["score"].is_f64(), "{hit}");
    }
    assert_eq!(
        hits[0]["show"]["name"], "Alpha",
        "the exact name scores best"
    );
    let scores: Vec<f64> = hits
        .iter()
        .map(|hit| hit["score"].as_f64().unwrap())
        .collect();
    assert!(
        scores.windows(2).all(|pair| pair[0] >= pair[1]),
        "{scores:?}"
    );
    assert!(scores[0] > scores[2], "{scores:?}");

    assert_eq!(
        get(&server, "/search/shows?q=nothing").await.json(),
        Value::Array(Vec::new())
    );
    assert_eq!(
        get(&server, "/search/shows?q=").await.json(),
        Value::Array(Vec::new())
    );
    server.shutdown().await;
}

#[tokio::test]
async fn a_search_with_no_q_is_a_bad_request() {
    let server = start().await;
    let reply = get(&server, "/search/shows").await;
    assert_eq!(reply.status, 400);
    assert_eq!(reply.json()["status"], 400);
    server.shutdown().await;
}

#[tokio::test]
async fn a_show_has_the_fields_tvmaze_gives_it() {
    let server = start().await;
    let show = get(&server, "/shows/1001").await.json();
    for key in [
        "id",
        "url",
        "name",
        "type",
        "language",
        "status",
        "premiered",
        "ended",
        "network",
        "webChannel",
        "externals",
        "image",
        "summary",
        "updated",
    ] {
        assert!(show.get(key).is_some(), "no `{key}` in {show}");
    }
    assert_eq!(show["id"], 1001);
    assert_eq!(show["name"], "Alpha");
    assert!(
        show["url"]
            .as_str()
            .unwrap()
            .starts_with("https://www.tvmaze.com/shows/1001/")
    );
    assert_eq!(show["type"], "Scripted");
    assert_eq!(show["language"], "English");
    assert_eq!(show["status"], "Running");
    assert_eq!(show["premiered"], "2013-09-24");
    assert_eq!(show["ended"], Value::Null);
    assert_eq!(
        keys(&show["network"]),
        BTreeSet::from(["country", "id", "name", "officialSite"])
    );
    assert_eq!(show["network"]["name"], "NBC");
    assert_eq!(
        keys(&show["network"]["country"]),
        BTreeSet::from(["code", "name", "timezone"])
    );
    assert_eq!(show["webChannel"], Value::Null);
    assert_eq!(
        keys(&show["externals"]),
        BTreeSet::from(["imdb", "thetvdb", "tvrage"])
    );
    assert_eq!(show["externals"]["thetvdb"], 81189);
    assert_eq!(show["image"], Value::Null);
    assert!(show["summary"].is_string());
    assert!(show["updated"].is_i64());
    assert!(
        show.get("_embedded").is_none(),
        "episodes come only when asked for"
    );
    server.shutdown().await;
}

#[tokio::test]
async fn an_ended_show_a_web_channel_and_a_show_with_no_premiere_are_as_tvmaze_has_them() {
    let server = start().await;
    let squad = get(&server, "/shows/1002").await.json();
    assert_eq!(squad["status"], "Ended");
    assert_eq!(squad["ended"], "2021-03-01");
    assert_eq!(squad["network"], Value::Null);
    assert_eq!(squad["externals"]["thetvdb"], 300_200);

    let beta = get(&server, "/shows/1003").await.json();
    assert_eq!(beta["premiered"], Value::Null);
    assert_eq!(beta["network"], Value::Null);
    assert_eq!(beta["webChannel"]["name"], "Netflix");
    assert_eq!(beta["externals"]["thetvdb"], Value::Null);
    server.shutdown().await;
}

/// TVmaze's answer of `/shows/335/episodes?specials=1`, Sherlock's episodes with its specials.
fn real_episodes() -> Vec<Value> {
    let path = format!(
        "{}/../../fixtures/tv/show-sherlock-specials/episodes.json",
        env!("CARGO_MANIFEST_DIR")
    );
    let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let Value::Array(episodes) = serde_json::from_slice(&bytes).unwrap() else {
        panic!("{path} is not a list");
    };
    episodes
}

#[tokio::test]
async fn an_episode_has_the_fields_of_a_real_one_and_a_special_is_shaped_as_tvmaze_shapes_one() {
    let server = start().await;
    let real = real_episodes();
    let real_special = real
        .iter()
        .find(|episode| episode["type"] == "significant_special")
        .unwrap();
    assert_eq!(real_special["number"], Value::Null);
    assert!(real_special["season"].is_u64());
    let listed = get(&server, "/shows/1001/episodes?specials=1").await.json();
    let listed = listed.as_array().unwrap();
    assert_eq!(listed.len(), 4);
    for episode in listed {
        assert_eq!(keys(episode), keys(&real[0]), "{episode}");
        assert_eq!(
            keys(&episode["_links"]["show"]),
            keys(&real[0]["_links"]["show"])
        );
    }
    let special = &listed[3];
    assert_eq!(special["type"], real_special["type"]);
    assert_eq!(special["number"], Value::Null);
    assert_eq!(special["season"], 1);
    assert_eq!(special["airdate"], "2013-09-26");
    server.shutdown().await;
}

#[tokio::test]
async fn a_special_is_listed_only_when_the_episodes_are_asked_for_with_specials_as_on_tvmaze() {
    let server = start().await;
    let names = |episodes: &Value| -> Vec<String> {
        episodes
            .as_array()
            .unwrap()
            .iter()
            .map(|episode| episode["name"].as_str().unwrap().to_owned())
            .collect()
    };
    let regular = ["Pilot", "Second", "Return"];
    let embedded = get(&server, "/shows/1001?embed=episodes").await.json();
    assert_eq!(names(&embedded["_embedded"]["episodes"]), regular);
    let embedded = get(&server, "/shows/1001?embed=episodes&specials=1")
        .await
        .json();
    assert_eq!(
        names(&embedded["_embedded"]["episodes"]),
        regular,
        "TVmaze embeds no special whatever else is asked"
    );
    assert_eq!(
        names(&get(&server, "/shows/1001/episodes").await.json()),
        regular
    );
    let all = get(&server, "/shows/1001/episodes?specials=1").await.json();
    assert_eq!(
        names(&all),
        ["Pilot", "Second", "Return", "Behind the Scenes"]
    );
    let ids = |episodes: &Value| -> Vec<u64> {
        episodes
            .as_array()
            .unwrap()
            .iter()
            .map(|episode| episode["id"].as_u64().unwrap())
            .collect()
    };
    assert_eq!(
        ids(&embedded["_embedded"]["episodes"]),
        ids(&all)[..3],
        "an episode has one id in every list"
    );
    server.shutdown().await;
}

#[tokio::test]
async fn a_show_embeds_its_episodes_with_tvmazes_field_names() {
    let server = start().await;
    let show = get(&server, "/shows/1001?embed=episodes").await.json();
    let episodes = show["_embedded"]["episodes"].as_array().unwrap();
    assert_eq!(episodes.len(), 3);
    for episode in episodes {
        assert_eq!(keys(episode), keys(&real_episodes()[0]), "{episode}");
    }
    let pilot = &episodes[0];
    assert_eq!(pilot["name"], "Pilot");
    assert_eq!(
        (pilot["season"].as_u64(), pilot["number"].as_u64()),
        (Some(1), Some(1))
    );
    assert_eq!(pilot["type"], "regular");
    assert_eq!(pilot["airdate"], "2013-09-25");
    assert_eq!(pilot["airtime"], "00:00");
    assert_eq!(pilot["airstamp"], "2013-09-25T00:00:00+00:00");
    assert!(pilot["runtime"].is_u64());
    assert!(
        pilot["url"]
            .as_str()
            .unwrap()
            .starts_with("https://www.tvmaze.com/episodes/")
    );

    let second = &episodes[1];
    assert_eq!(second["airstamp"], "2013-10-02T00:00:00+00:00");
    assert_eq!(second["airdate"], "2013-10-02");

    let unscheduled = &episodes[2];
    assert_eq!(unscheduled["number"], 1);
    assert_eq!(unscheduled["airdate"], "");
    assert_eq!(unscheduled["airtime"], "");
    assert_eq!(unscheduled["airstamp"], Value::Null);
    server.shutdown().await;
}

#[tokio::test]
async fn an_airstamp_is_written_in_utc_to_the_second_across_a_leap_day() {
    let server = TvmazeServer::start(TvmazeConfig::new(vec![
        FakeShow::new(7, "Clock", Some("2000-01-01"))
            .episode(1, 1, "Leap", Some(951_782_400 + 23 * 3600 + 59 * 60 + 59))
            .episode(1, 2, "Epoch", Some(0))
            .episode(1, 3, "Later", Some(1_700_000_000)),
    ]))
    .await
    .unwrap();
    let show = get(&server, "/shows/7?embed=episodes").await.json();
    let episodes = show["_embedded"]["episodes"].as_array().unwrap();
    let stamps: Vec<(&str, &str, &str)> = episodes
        .iter()
        .map(|episode| {
            (
                episode["airdate"].as_str().unwrap(),
                episode["airtime"].as_str().unwrap(),
                episode["airstamp"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        stamps,
        [
            ("2000-02-29", "23:59", "2000-02-29T23:59:59+00:00"),
            ("1970-01-01", "00:00", "1970-01-01T00:00:00+00:00"),
            ("2023-11-14", "22:13", "2023-11-14T22:13:20+00:00"),
        ]
    );
    server.shutdown().await;
}

#[tokio::test]
async fn every_episode_has_an_id_no_other_episode_of_any_show_has() {
    let server = start().await;
    let mut ids = BTreeSet::new();
    let mut count = 0;
    for id in [1001, 1002, 1003, 1004] {
        let episodes = get(&server, &format!("/shows/{id}/episodes?specials=1"))
            .await
            .json();
        for episode in episodes.as_array().unwrap() {
            ids.insert(episode["id"].as_u64().unwrap());
            count += 1;
        }
    }
    assert_eq!(count, 5);
    assert_eq!(ids.len(), count);
    server.shutdown().await;
}

#[tokio::test]
async fn an_unknown_show_a_bad_id_and_an_unknown_path_are_404() {
    let server = start().await;
    for target in [
        "/shows/9999",
        "/shows/9999?embed=episodes",
        "/shows/abc",
        "/shows/",
        "/shows/9999/episodes",
        "/shows/1001/seasons",
        "/shows/1001/episodes/1",
        "/shows/1001/",
        "/people/1",
        "/",
    ] {
        let reply = get(&server, target).await;
        assert_eq!(reply.status, 404, "{target}");
        assert_eq!(reply.json()["status"], 404, "{target}");
    }
    server.shutdown().await;
}

#[tokio::test]
async fn a_request_that_is_not_a_get_is_405() {
    let server = start().await;
    for method in ["POST", "PUT", "DELETE"] {
        assert_eq!(send(server.addr(), method, "/shows/1001").await.status, 405);
    }
    server.shutdown().await;
}

#[tokio::test]
async fn a_lookup_by_tvdb_id_redirects_permanently_to_the_show() {
    let server = start().await;
    let reply = get(&server, "/lookup/shows?thetvdb=81189").await;
    assert_eq!(reply.status, 301);
    let location = reply.header("location").unwrap();
    assert_eq!(location, format!("{}/shows/1001", server.url()));
    let followed = get(&server, location.strip_prefix(&server.url()).unwrap()).await;
    assert_eq!(followed.status, 200);
    assert_eq!(followed.json()["name"], "Alpha");

    assert_eq!(get(&server, "/lookup/shows?thetvdb=1").await.status, 404);
    assert_eq!(get(&server, "/lookup/shows?thetvdb=x").await.status, 404);
    assert_eq!(get(&server, "/lookup/shows").await.status, 404);
    assert_eq!(
        get(&server, "/lookup/shows?imdb=tt0000001").await.status,
        404,
        "only the TheTVDB id is looked up"
    );
    server.shutdown().await;
}

#[tokio::test]
async fn the_requests_seen_are_the_paths_and_queries_in_order_whatever_they_were_answered() {
    let server = start().await;
    assert!(server.requests().is_empty());
    get(&server, "/search/shows?q=alpha").await;
    get(&server, "/shows/9999").await;
    get(&server, "/shows/1001?embed=episodes").await;
    server.set_faults(faults(|f| f.error = true));
    get(&server, "/lookup/shows?thetvdb=81189").await;
    assert_eq!(
        server.requests(),
        [
            "/search/shows?q=alpha",
            "/shows/9999",
            "/shows/1001?embed=episodes",
            "/lookup/shows?thetvdb=81189",
        ]
    );
    server.shutdown().await;
}

#[tokio::test]
async fn the_catalog_can_change_while_the_server_runs() {
    let server = start().await;
    assert_eq!(
        get(&server, "/shows/1001").await.json()["status"],
        "Running"
    );
    server.set_shows(vec![
        FakeShow::new(1001, "Alpha", Some("2013-09-24"))
            .status("Ended")
            .updated(1_800_000_000)
            .episode(1, 1, "Pilot", Some(ALPHA_PILOT))
            .episode(1, 2, "New", Some(ALPHA_PILOT + 7 * DAY)),
        FakeShow::new(2001, "Gamma", Some("2024-01-01")),
    ]);
    let changed = get(&server, "/shows/1001?embed=episodes").await.json();
    assert_eq!(changed["status"], "Ended");
    assert_eq!(changed["updated"], 1_800_000_000);
    assert_eq!(
        changed["_embedded"]["episodes"].as_array().unwrap().len(),
        2
    );
    assert_eq!(get(&server, "/shows/1002").await.status, 404);
    assert_eq!(
        names(&get(&server, "/search/shows?q=gamma").await.json()),
        ["Gamma"]
    );
    server.shutdown().await;
}

#[tokio::test]
async fn too_many_makes_the_next_n_requests_429_and_then_none() {
    let server = start().await;
    server.set_faults(faults(|f| f.too_many = 2));
    for _ in 0..2 {
        let reply = get(&server, "/shows/1001").await;
        assert_eq!(reply.status, 429);
        assert_eq!(reply.json()["status"], 429);
    }
    assert_eq!(get(&server, "/shows/1001").await.status, 200);
    assert_eq!(get(&server, "/search/shows?q=alpha").await.status, 200);
    assert_eq!(
        server.requests().len(),
        4,
        "a refused request is still seen"
    );

    server.set_faults(faults(|f| f.too_many = 1));
    assert_eq!(get(&server, "/search/shows?q=alpha").await.status, 429);
    assert_eq!(get(&server, "/search/shows?q=alpha").await.status, 200);
    server.shutdown().await;
}

#[tokio::test]
async fn an_error_fault_answers_500_until_it_is_cleared() {
    let server = start().await;
    server.set_faults(faults(|f| f.error = true));
    for target in [
        "/shows/1001",
        "/search/shows?q=alpha",
        "/lookup/shows?thetvdb=81189",
    ] {
        assert_eq!(get(&server, target).await.status, 500, "{target}");
    }
    server.set_faults(TvmazeFaults::default());
    assert_eq!(get(&server, "/shows/1001").await.status, 200);
    server.shutdown().await;
}

#[tokio::test]
async fn too_many_is_answered_before_an_error() {
    let server = start().await;
    server.set_faults(faults(|f| {
        f.too_many = 1;
        f.error = true;
    }));
    assert_eq!(get(&server, "/shows/1001").await.status, 429);
    assert_eq!(get(&server, "/shows/1001").await.status, 500);
    server.shutdown().await;
}

/// Waits until the server has seen `count` requests.
async fn seen(server: &TvmazeServer, count: usize) {
    tokio::time::timeout(WAIT, async {
        while server.requests().len() < count {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the request never arrived");
}

#[tokio::test]
async fn a_held_request_is_seen_and_answered_only_when_the_hold_is_lifted() {
    let server = start().await;
    server.set_faults(faults(|f| f.hold = true));
    let addr = server.addr();
    let waiting = tokio::spawn(async move { send(addr, "GET", "/shows/1001").await });
    seen(&server, 1).await;
    assert!(!waiting.is_finished(), "answered while held");
    assert_eq!(server.requests(), ["/shows/1001"]);

    server.set_faults(TvmazeFaults::default());
    let reply = tokio::time::timeout(WAIT, waiting).await.unwrap().unwrap();
    assert_eq!(reply.status, 200);
    assert_eq!(reply.json()["name"], "Alpha");
    server.shutdown().await;
}

#[tokio::test]
async fn shutdown_releases_a_held_request() {
    let server = start().await;
    server.set_faults(faults(|f| f.hold = true));
    let addr = server.addr();
    let waiting = tokio::spawn(async move {
        let mut stream = TcpStream::connect(addr).await.unwrap();
        stream
            .write_all(b"GET /shows/1001 HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let mut raw = Vec::new();
        let _ = stream.read_to_end(&mut raw).await;
    });
    seen(&server, 1).await;
    tokio::time::timeout(WAIT, server.shutdown())
        .await
        .expect("shutdown waited for the held request");
    tokio::time::timeout(WAIT, waiting).await.unwrap().unwrap();
}

#[tokio::test]
async fn two_servers_run_at_once_on_their_own_ports_with_their_own_shows() {
    let first = start().await;
    let second = TvmazeServer::start(TvmazeConfig::new(vec![FakeShow::new(
        5,
        "Other",
        Some("2010-01-01"),
    )]))
    .await
    .unwrap();
    assert_ne!(first.addr(), second.addr());
    assert!(first.url().starts_with("http://127.0.0.1:"));
    assert_eq!(first.url(), format!("http://{}", first.addr()));
    assert_eq!(get(&first, "/shows/5").await.status, 404);
    assert_eq!(get(&second, "/shows/5").await.status, 200);
    assert_eq!(get(&second, "/shows/1001").await.status, 404);
    assert_eq!(second.requests(), ["/shows/5", "/shows/1001"]);
    assert_eq!(first.requests(), ["/shows/5"]);
    first.shutdown().await;
    second.shutdown().await;
}

#[tokio::test]
async fn config_starts_with_the_faults_it_carries() {
    let mut config = TvmazeConfig::new(catalog());
    config.faults = faults(|f| f.error = true);
    let server = TvmazeServer::start(config).await.unwrap();
    assert_eq!(get(&server, "/shows/1001").await.status, 500);
    server.shutdown().await;
}
