//! The dashboards that poll the SABnzbd API (Tier 2), played against the running binary the way
//! each of them sends its requests, with the checks of what each of them breaks on
//! (`docs/web-server/research/sabnzbd-api.md` 2.3 and the traps of section 3):
//!
//! - Home Assistant (`pysabnzbd`): every reply is JSON by its content type, `queue.version` is
//!   there, the sensors parse as numbers, `have_warnings` is a string, the history sizes carry
//!   a unit letter, and no answer to a write has a top-level `status: false`.
//! - Homepage: `/api/` with a trailing slash, a top-level `queue`, `speed` as `<number> <unit>`,
//!   `noofslots` a number, `timeleft` as `H:MM:SS`.
//! - Homarr: a wrong key is not a 2xx, the Zod types of the queue and of the history, and its
//!   writes.
//! - Organizr, Dashy, Heimdall: `limit=100` reads, the pause of one job, Dashy's `/sabnzbd/api`.
//! - nzb360 (closed source, played as LunaSea reads): reads need the full key.
//!
//! The server has a news server behind it, a job that completed, one that failed, and, once the
//! queue is busy, one downloading at a few KB/s, one behind it and a link that is fetched again.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::time::{Duration, Instant};

use support::PATIENCE;
use support::clients::{
    World, decimal, expect_kinds, ids, is_json, kind, letter_size, raw, slot_in, time_left, whole,
};
use support::corpus::{RECORDED_KEY, entry};
use support::json::Json;
use support::serve::Req;

const QUEUE_NUMBERS: [&str; 8] = [
    "kbpersec",
    "mb",
    "mbleft",
    "diskspace1",
    "diskspace2",
    "diskspacetotal1",
    "diskspacetotal2",
    "speedlimit",
];

async fn is_paused(world: &World) -> bool {
    world
        .call("mode=queue")
        .await
        .get("queue")
        .get("paused")
        .bool()
}

fn no_failure(what: &str, answer: &Json) {
    if answer.has("status") {
        assert!(answer.get("status").bool(), "{what}: {answer:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn home_assistant_reads_a_json_queue_and_history_and_none_of_its_calls_answers_status_false()
{
    let world = World::start("dash-ha").await;
    let live = world.go_live().await;

    // pysabnzbd reads every reply with aiohttp's `.json()`, which refuses any other content
    // type, and raises on a top-level `status: false`.
    for query in [
        "mode=version",
        "mode=queue",
        "mode=queue&limit=10",
        "mode=history&limit=1",
        "mode=pause",
        "mode=resume",
        "mode=config&name=speedlimit&value=50",
        "mode=config&name=speedlimit&value=100",
        "mode=config&name=speedlimit&value=0",
    ] {
        let response = world.raw(query).await;
        assert_eq!(response.status, 200, "{query}: {}", response.text());
        assert!(
            is_json(&response),
            "{query}: {:?}",
            response.header("content-type")
        );
        no_failure(query, &response.json());
    }
    let unknown = world.raw("mode=nosuchmode").await;
    assert!(is_json(&unknown), "an error is JSON too");
    assert!(!unknown.json().get("status").bool());

    // A pause drops the speed the board measured (D19), so the resumed job is measured again
    // before the queue is read.
    world.until_speed(|speed| speed != "0").await;
    let queue = world.call("mode=queue&limit=10").await;
    let queue = queue.get("queue");
    assert!(
        !queue.get("version").str().is_empty(),
        "queue.version is a KeyError when it is missing"
    );
    assert_eq!(queue.get("status").str(), "Downloading");
    for field in QUEUE_NUMBERS {
        decimal(queue.get(field).str());
    }
    assert!(decimal(queue.get("kbpersec").str()) > 0.0);
    assert!(decimal(queue.get("diskspace1").str()) <= decimal(queue.get("diskspacetotal1").str()));
    assert_eq!(
        queue.get("noofslots_total").num(),
        3.0,
        "the downloading job, the one behind it and the link, a number"
    );
    assert_eq!(
        queue.get("have_warnings").str(),
        "0",
        "a string that HA compares with \"0\""
    );

    // The history sizes are read by the letter after the number.
    let history = world.call("mode=history&limit=1").await;
    let history = history.get("history");
    let sizes: Vec<f64> = ["day_size", "week_size", "month_size", "total_size"]
        .iter()
        .map(|field| letter_size(history.get(field).str()))
        .collect();
    assert!(sizes[0] > 0.0, "{sizes:?}: the news server sent bytes");
    assert!(
        sizes.windows(2).all(|pair| pair[0] <= pair[1]),
        "a day is inside a week, a week inside a month, a month inside the total: {sizes:?}"
    );

    // Its writes.
    let paused = world.call("mode=pause").await;
    assert_eq!(paused, Json::parse(r#"{"status":true}"#));
    assert!(is_paused(&world).await);
    let resumed = world.call("mode=resume").await;
    assert_eq!(resumed, Json::parse(r#"{"status":true}"#));
    assert!(!is_paused(&world).await);
    for (value, shown) in [("50", "50"), ("100", "100"), ("0", "100")] {
        let answer = world
            .call(&format!("mode=config&name=speedlimit&value={value}"))
            .await;
        assert_eq!(answer, Json::parse(r#"{"status":true}"#), "{value}");
        let queue = world.call("mode=queue").await;
        assert_eq!(
            queue.get("queue").get("speedlimit").str(),
            shown,
            "the percent HA set, as the text it reads"
        );
    }

    // `noofslots_total` leaves out a job that is paused, and `noofslots` does not.
    let paused = world
        .call(&format!("mode=queue&name=pause&value={}", live.queued))
        .await;
    assert!(paused.get("status").bool());
    let queue = world.call("mode=queue").await;
    assert_eq!(queue.get("queue").get("noofslots_total").num(), 2.0);
    assert_eq!(queue.get("queue").get("noofslots").num(), 3.0);
    let resumed = world
        .call(&format!("mode=queue&name=resume&value={}", live.queued))
        .await;
    assert!(resumed.get("status").bool());

    // `have_warnings` counts what `warnings` lists: a request that comes without a key is one.
    assert_eq!(
        world
            .serve()
            .get("/api?mode=queue&output=json")
            .await
            .status,
        403
    );
    let started = Instant::now();
    let listed = loop {
        let warnings = world.call("mode=warnings").await;
        let listed = warnings.get("warnings").arr().len();
        if listed > 0 {
            break listed;
        }
        assert!(started.elapsed() < PATIENCE, "no warning was written");
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let queue = world.call("mode=queue").await;
    assert_eq!(
        queue.get("queue").get("have_warnings").str(),
        listed.to_string()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn home_assistant_needs_the_queue_version_and_the_sizes_of_an_idle_server_too() {
    let world = World::start("dash-ha-idle").await;
    let queue = world.call("mode=queue&limit=10").await;
    let queue = queue.get("queue");
    assert!(!queue.get("version").str().is_empty());
    assert_eq!(queue.get("status").str(), "Idle");
    assert_eq!(queue.get("noofslots_total").num(), 0.0);
    assert_eq!(queue.get("kbpersec").str(), "0.00");
    let history = world.call("mode=history&limit=1").await;
    for field in ["day_size", "week_size", "month_size", "total_size"] {
        let text = history.get("history").get(field).str();
        assert!(
            !text.ends_with('B'),
            "{field}: the history sizes have no B, as the letter is what HA reads: {text:?}"
        );
        letter_size(text);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn homepage_reads_the_url_with_the_trailing_slash_and_speed_as_a_number_and_a_unit() {
    let world = World::start("dash-homepage").await;
    let sent = |path: &str| {
        let mut request = entry("homepage-sabnzbd").replace(RECORDED_KEY, &world.key());
        request.path = request.path.replace("/api/?", path);
        request.request()
    };

    // An idle server: `speed` is a bare 0, which `to_units` writes, and nothing is left.
    let response = world.serve().send(&sent("/api/?")).await;
    assert_eq!(response.status, 200, "{}", response.text());
    assert!(is_json(&response));
    let idle = response.json();
    let queue = idle.get("queue");
    assert_eq!(queue.get("speed").str(), "0");
    assert_eq!(queue.get("noofslots").num(), 0.0);
    assert_eq!(queue.get("timeleft").str(), "0:00:00");

    let live = world.go_live().await;
    let busy = world.serve().send(&sent("/api/?")).await.json();
    let queue = busy.get("queue");
    let speed = queue.get("speed").str();
    let parts: Vec<&str> = speed.split(' ').collect();
    assert_eq!(parts.len(), 2, "<number> <unit>: {speed:?}");
    decimal(parts[0]);
    assert!(letter_size(speed) > 0.0, "{speed:?}");
    assert_eq!(kind(queue.get("noofslots")), "number");
    assert_eq!(
        queue.get("noofslots").num() as usize,
        queue.get("slots").arr().len()
    );
    time_left(queue.get("timeleft").str());
    assert!(
        ids(&busy, "queue").contains(&live.big),
        "the top-level queue lists the jobs"
    );

    // Its optional basic auth is a header the API leaves alone.
    let basic = sent("/api/?").header("Authorization", "Basic dXNlcjpwYXNz");
    let answer = world.serve().send(&basic).await;
    assert_eq!(answer.status, 200, "{}", answer.text());
    assert!(answer.json().has("queue"));

    // Without the slash it is the same request.
    let plain = world.serve().send(&sent("/api?")).await.json();
    let keys = |answer: &Json| -> Vec<String> {
        match answer.get("queue") {
            Json::Obj(fields) => fields.iter().map(|(name, _)| name.clone()).collect(),
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(keys(&plain), keys(&busy));
}

#[tokio::test(flavor = "multi_thread")]
async fn homarr_tests_with_translate_ping_and_decodes_the_queue_and_history_by_its_zod_types() {
    let world = World::start("dash-homarr").await;
    let live = world.go_live().await;

    // Its test passes on any 2xx JSON, so a wrong key, no key and the add-only key must not be one.
    let ping = world.raw("mode=translate&value=ping").await;
    assert_eq!(ping.status, 200);
    assert!(is_json(&ping));
    for (what, key) in [
        ("a wrong key", "0123456789abcdef0123456789abcdef".to_owned()),
        ("the NZB key", world.serve().key("nzb_key")),
    ] {
        let refused = raw(world.serve(), "mode=translate&value=ping", &key).await;
        assert_eq!(refused.status, 403, "{what}");
        assert_eq!(refused.text(), "API Key Incorrect", "{what}");
    }
    let none = world
        .serve()
        .get("/api?mode=translate&value=ping&output=json")
        .await;
    assert_eq!(
        (none.status, none.text()),
        (403, "API Key Required".to_owned())
    );

    // The queue schema.
    let queue = world.call("mode=queue").await;
    let header = queue.get("queue");
    expect_kinds(
        "queue",
        header,
        &[("paused", "bool"), ("kbpersec", "string")],
    );
    let slots = header.get("slots").arr();
    assert_eq!(slots.len(), 3);
    for slot in slots {
        expect_kinds(
            "queue slot",
            slot,
            &[
                ("index", "number"),
                ("nzo_id", "string"),
                ("filename", "string"),
                ("status", "string"),
                ("timeleft", "string"),
                ("mb", "string"),
                ("mbleft", "string"),
                ("percentage", "string"),
                ("size", "string"),
                ("sizeleft", "string"),
                ("priority", "string"),
                ("cat", "string"),
            ],
        );
        whole(slot.get("percentage").str());
        decimal(slot.get("mb").str());
    }

    // The history schema, for a job that completed and one that failed, and the archive view.
    let history = world.call("mode=history&start=0&limit=50").await;
    assert_eq!(ids(&history, "history").len(), 2);
    for slot in history.get("history").get("slots").arr() {
        expect_kinds(
            "history slot",
            slot,
            &[
                ("download_time", "number"),
                ("completed", "number"),
                ("postproc_time", "number"),
                ("bytes", "number"),
                ("name", "string"),
                ("status", "string"),
                ("nzo_id", "string"),
            ],
        );
    }
    let gone = world
        .call(&format!("mode=history&name=delete&value={}", world.failed))
        .await;
    assert!(gone.get("status").bool());
    let archive = world.call("mode=history&archive=1&start=0&limit=50").await;
    let archived = slot_in(&archive, "history", &world.failed);
    expect_kinds(
        "archived slot",
        archived,
        &[
            ("download_time", "number"),
            ("completed", "number"),
            ("postproc_time", "number"),
            ("bytes", "number"),
        ],
    );
    assert!(archived.get("archive").bool());
    assert!(!ids(&world.call("mode=history&limit=50").await, "history").contains(&world.failed));

    // Its writes.
    let paused = world.call("mode=pause").await;
    assert!(paused.get("status").bool());
    assert!(is_paused(&world).await);
    assert!(world.call("mode=resume").await.get("status").bool());
    assert!(!is_paused(&world).await);
    pause_and_resume_one(&world, &live.queued).await;
    let deleted = world
        .call(&format!(
            "mode=queue&name=delete&value={}&del_files=1",
            live.queued
        ))
        .await;
    assert!(deleted.get("status").bool());
    let removed: Vec<&str> = deleted.get("nzo_ids").arr().iter().map(Json::str).collect();
    assert_eq!(removed, [live.queued.as_str()]);
}

/// The pause and the resume of one job (`queue&name=pause|resume&value=<id>`), which Homarr and
/// Organizr send.
async fn pause_and_resume_one(world: &World, id: &str) {
    let paused = world
        .call(&format!("mode=queue&name=pause&value={id}"))
        .await;
    assert!(paused.get("status").bool(), "{paused:?}");
    let queue = world.call("mode=queue").await;
    assert_eq!(slot_in(&queue, "queue", id).get("status").str(), "Paused");
    let resumed = world
        .call(&format!("mode=queue&name=resume&value={id}"))
        .await;
    assert!(resumed.get("status").bool(), "{resumed:?}");
    let queue = world.call("mode=queue").await;
    assert_eq!(slot_in(&queue, "queue", id).get("status").str(), "Queued");
}

#[tokio::test(flavor = "multi_thread")]
async fn organizr_heimdall_and_dashy_read_the_queue_and_history_with_limit_100_and_pause_one_job() {
    let world = World::start("dash-organizr").await;
    let live = world.go_live().await;

    let queue = world.call("mode=queue&limit=100").await;
    let header = queue.get("queue");
    assert_eq!(header.get("limit").num(), 100.0);
    assert_eq!(header.get("start").num(), 0.0);
    assert_eq!(
        header.get("noofslots").num() as usize,
        header.get("slots").arr().len()
    );
    let history = world.call("mode=history&limit=100").await;
    let header = history.get("history");
    assert_eq!(
        header.get("noofslots").num() as usize,
        header.get("slots").arr().len()
    );

    pause_and_resume_one(&world, &live.queued).await;
    assert!(world.call("mode=pause").await.get("status").bool());
    assert!(world.call("mode=resume").await.get("status").bool());
}

#[tokio::test(flavor = "multi_thread")]
async fn dashy_with_its_default_sabnzbd_prefix_gets_the_answers_of_api() {
    let world = World::start("dash-dashy").await;
    let key = world.key();
    for mode in ["queue", "history", "version"] {
        let prefixed = world
            .serve()
            .get(&format!(
                "/sabnzbd/api?mode={mode}&apikey={key}&output=json"
            ))
            .await;
        let plain = world.raw(&format!("mode={mode}")).await;
        assert_eq!(prefixed.status, 200, "{mode}");
        assert_eq!(
            prefixed.header("content-type"),
            plain.header("content-type")
        );
        let shape = |answer: &Json| format!("{:?}", kind(answer.get(mode)));
        assert_eq!(shape(&prefixed.json()), shape(&plain.json()), "{mode}");
    }
    let wrong = world
        .serve()
        .get("/sabnzbd/api?mode=queue&apikey=0123456789abcdef0123456789abcdef&output=json")
        .await;
    assert_eq!(
        (wrong.status, wrong.text()),
        (403, "API Key Incorrect".to_owned())
    );
    let posted = world
        .serve()
        .send(&Req::post(&format!(
            "/sabnzbd/api?mode=queue&apikey={key}&output=json"
        )))
        .await;
    assert_eq!(posted.status, 200, "{}", posted.text());
}

#[tokio::test(flavor = "multi_thread")]
async fn nzb360_reads_as_lunasea_does_and_the_add_only_key_reads_nothing() {
    let world = World::start("dash-nzb360").await;
    let reads = [
        "mode=version",
        "mode=queue&limit=100",
        "mode=history&limit=200",
        "mode=get_cats",
        "mode=status",
        "mode=fullstatus",
        "mode=server_stats",
    ];
    let add_only = world.serve().key("nzb_key");
    for query in reads {
        let answer = world.raw(query).await;
        assert_eq!(answer.status, 200, "{query}: {}", answer.text());
        assert!(is_json(&answer), "{query}");
        let refused = raw(world.serve(), query, &add_only).await;
        if query == "mode=version" {
            assert_eq!(refused.status, 200, "the version needs no key");
        } else {
            assert_eq!(refused.status, 403, "{query}");
            assert_eq!(refused.text(), "API Key Incorrect", "{query}");
        }
    }
}
