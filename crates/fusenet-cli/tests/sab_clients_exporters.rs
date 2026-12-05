//! The clients that decode the SABnzbd API into typed structures (Tier 2), played against the
//! running binary: a wrong JSON type, a size without a known unit or a missing field makes them
//! drop the whole answer (`docs/web-server/research/sabnzbd-api.md` 2.3, trap T1).
//!
//! - Notifiarr (Go): `diskspace*`, `speedlimit`, `kbpersec`, `mb`, `mbleft` and `cache_max` are
//!   `,string` fields, so a JSON number in them is a decode error. Its sizes carry a known unit,
//!   a slot's `priority` is a string even for a link that is still being fetched, and it reads
//!   the history with `archive=1`.
//! - exportarr and sabnzbd_exporter (Go): a queue field is a string, except `paused`,
//!   `paused_all` and `have_quota` (bools) and the slot counts (numbers). Their other call is
//!   `server_stats`, with `total` and `servers.<name>.total` and the daily maps.
//!
//! The server has a job that completed, one that failed, one downloading at a few KB/s, one
//! behind it, and a link that is fetched again, so no list is empty.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use support::clients::{World, b_size, decimal, expect_kinds, kind, letter_size, slot_in, whole};
use support::json::Json;

const GO_STRINGS: [&str; 8] = [
    "diskspace1",
    "diskspace2",
    "diskspacetotal1",
    "diskspacetotal2",
    "speedlimit",
    "kbpersec",
    "mb",
    "mbleft",
];

fn fields(object: &Json) -> &[(String, Json)] {
    match object {
        Json::Obj(fields) => fields,
        other => panic!("{other:?} is not an object"),
    }
}

/// The type of a key of the queue header for a decoder that is told `paused`, `paused_all` and
/// `have_quota` are bools, the slot counts are numbers and every other field is a string.
fn header_kind(key: &str) -> &'static str {
    match key {
        "paused" | "paused_all" | "have_quota" => "bool",
        "noofslots_total" | "noofslots" | "start" | "limit" | "finish" => "number",
        "slots" => "array",
        _ => "string",
    }
}

fn assert_header_types(header: &Json) {
    for (key, value) in fields(header) {
        if key == "finishaction" {
            assert!(
                matches!(value, Json::Null | Json::Str(_)),
                "{key}: {value:?}"
            );
        } else {
            assert_eq!(kind(value), header_kind(key), "queue.{key}: {value:?}");
        }
    }
    for required in ["paused", "paused_all", "have_quota", "noofslots_total"] {
        assert!(header.has(required), "{required} is missing");
    }
}

fn assert_slot_types(slot: &Json) {
    for (key, value) in fields(slot) {
        match key.as_str() {
            "index" | "time_added" => assert_eq!(kind(value), "number", "{key}"),
            "labels" => {
                assert_eq!(kind(value), "array", "{key}");
                assert!(value.arr().iter().all(|label| kind(label) == "string"));
            }
            "direct_unpack" => assert!(matches!(value, Json::Null | Json::Str(_)), "{key}"),
            _ => assert_eq!(kind(value), "string", "slot.{key} in {slot:?}"),
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn notifiarr_decodes_the_quoted_numbers_the_sizes_with_a_unit_and_a_priority_that_is_a_string()
 {
    let world = World::start("exp-notifiarr").await;
    let live = world.go_live().await;
    let queue = world.call("mode=queue").await;
    let header = queue.get("queue");

    for field in GO_STRINGS {
        assert_eq!(
            kind(header.get(field)),
            "string",
            "{field} is a Go `,string` field"
        );
        decimal(header.get(field).str());
    }
    if header.has("cache_max") {
        assert_eq!(kind(header.get("cache_max")), "string");
    }
    for field in ["size", "sizeleft", "quota", "left_quota", "cache_size"] {
        b_size(header.get(field).str());
    }
    for field in ["diskspace1_norm", "diskspace2_norm", "speed"] {
        letter_size(header.get(field).str());
    }
    assert!(b_size(header.get("size").str()) >= b_size(header.get("sizeleft").str()));

    let slots = header.get("slots").arr();
    assert_eq!(slots.len(), 3);
    for slot in slots {
        assert_eq!(
            kind(slot.get("priority")),
            "string",
            "a slot's priority is a string in every state: {slot:?}"
        );
        for field in ["size", "sizeleft"] {
            b_size(slot.get(field).str());
        }
        for field in ["mb", "mbleft", "mbmissing"] {
            decimal(slot.get(field).str());
        }
        whole(slot.get("percentage").str());
        whole(slot.get("unpackopts").str());
    }
    let grabbing = slot_in(&queue, "queue", &live.link);
    assert_eq!(grabbing.get("status").str(), "Grabbing");
    assert_eq!(
        grabbing.get("priority").str(),
        "Normal",
        "the placeholder of a link: SABnzbd writes an int here, which Notifiarr cannot read"
    );
    assert!(!header.has("eta") && !slot_in(&queue, "queue", &live.big).has("eta"));

    // A paused queue and a timed pause keep every field of the same type.
    assert!(world.call("mode=pause").await.get("status").bool());
    let paused = world.call("mode=queue").await;
    assert_header_types(paused.get("queue"));
    for field in GO_STRINGS {
        decimal(paused.get("queue").get(field).str());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn notifiarr_reads_the_history_with_archive_1_and_every_slot_has_its_types() {
    let world = World::start("exp-notifiarr-history").await;
    let gone = world
        .call(&format!("mode=history&name=delete&value={}", world.done))
        .await;
    assert!(gone.get("status").bool());

    let archive = world.call("mode=history&archive=1&limit=100").await;
    let header = archive.get("history");
    expect_kinds(
        "history",
        header,
        &[
            ("noofslots", "number"),
            ("ppslots", "number"),
            ("last_history_update", "number"),
            ("version", "string"),
            ("slots", "array"),
            ("day_size", "string"),
            ("week_size", "string"),
            ("month_size", "string"),
            ("total_size", "string"),
        ],
    );
    for field in ["day_size", "week_size", "month_size", "total_size"] {
        letter_size(header.get(field).str());
    }
    let slot = slot_in(&archive, "history", &world.done);
    assert!(slot.get("archive").bool());
    assert_eq!(header.get("slots").arr().len(), 1, "only what was archived");

    // Both rows, the archived and the live one, decode with the same types.
    let both = [
        slot.clone(),
        slot_in(
            &world.call("mode=history&limit=100").await,
            "history",
            &world.failed,
        )
        .clone(),
    ];
    for slot in &both {
        expect_kinds(
            "history slot",
            slot,
            &[
                ("completed", "number"),
                ("download_time", "number"),
                ("postproc_time", "number"),
                ("downloaded", "number"),
                ("bytes", "number"),
                ("time_added", "number"),
                ("name", "string"),
                ("nzb_name", "string"),
                ("category", "string"),
                ("pp", "string"),
                ("script", "string"),
                ("report", "string"),
                ("status", "string"),
                ("nzo_id", "string"),
                ("storage", "string"),
                ("path", "string"),
                ("script_line", "string"),
                ("fail_message", "string"),
                ("url_info", "string"),
                ("md5sum", "string"),
                ("size", "string"),
                ("action_line", "string"),
                ("archive", "bool"),
                ("loaded", "bool"),
                ("retry", "bool"),
                ("stage_log", "array"),
            ],
        );
        b_size(slot.get("size").str());
        for stage in slot.get("stage_log").arr() {
            expect_kinds("stage", stage, &[("name", "string"), ("actions", "array")]);
            assert!(
                stage
                    .get("actions")
                    .arr()
                    .iter()
                    .all(|a| kind(a) == "string")
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn exportarr_decodes_every_queue_field_as_a_string_but_the_bools_and_the_slot_counts() {
    let world = World::start("exp-exportarr").await;
    let idle = world.call("mode=queue").await;
    assert_header_types(idle.get("queue"));

    let live = world.go_live().await;
    let queue = world.call("mode=queue").await;
    assert_header_types(queue.get("queue"));
    assert_eq!(queue.get("queue").get("noofslots_total").num(), 3.0);
    for slot in queue.get("queue").get("slots").arr() {
        assert_slot_types(slot);
    }
    let grabbing = slot_in(&queue, "queue", &live.link);
    assert_slot_types(grabbing);
    assert!(
        !grabbing.get("labels").arr().is_empty(),
        "a link that is fetched again says when: {grabbing:?}"
    );

    // The same call with filters has the same types.
    for query in [
        format!("mode=queue&nzo_ids={}", live.big),
        "mode=queue&limit=1&start=1".to_owned(),
        "mode=queue&search=second".to_owned(),
        "mode=queue&category=tv".to_owned(),
    ] {
        let answer = world.call(&query).await;
        assert_header_types(answer.get("queue"));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn exportarr_and_sabnzbd_exporter_read_server_stats_with_totals_per_server_and_per_day() {
    let world = World::start("exp-server-stats").await;
    let stats = world.call("mode=server_stats").await;
    expect_kinds(
        "server_stats",
        &stats,
        &[
            ("total", "number"),
            ("month", "number"),
            ("week", "number"),
            ("day", "number"),
            ("servers", "object"),
        ],
    );
    let servers = fields(stats.get("servers"));
    assert_eq!(servers.len(), 1, "{stats:?}");
    assert_eq!(servers[0].0, "news", "the server's own name");
    let news = &servers[0].1;
    expect_kinds(
        "servers.news",
        news,
        &[
            ("total", "number"),
            ("month", "number"),
            ("week", "number"),
            ("day", "number"),
            ("daily", "object"),
            ("articles_tried", "object"),
            ("articles_success", "object"),
        ],
    );
    assert!(stats.get("total").num() > 0.0, "the two jobs fetched bytes");
    assert_eq!(
        stats.get("total"),
        news.get("total"),
        "one server: its total is the total"
    );

    let sum = |map: &str| -> f64 {
        fields(news.get(map))
            .iter()
            .map(|(day, count)| {
                let parts: Vec<&str> = day.split('-').collect();
                assert!(
                    parts.len() == 3
                        && [4, 2, 2]
                            .iter()
                            .zip(&parts)
                            .all(|(len, part)| part.len() == *len && whole(part) < 10_000),
                    "{map}: {day:?} is not YYYY-MM-DD"
                );
                assert_eq!(kind(count), "number", "{map}.{day}");
                count.num()
            })
            .sum()
    };
    assert_eq!(sum("daily"), news.get("total").num());
    let tried = sum("articles_tried");
    let success = sum("articles_success");
    assert_eq!(
        (tried, success),
        (6.0, 5.0),
        "two files of three articles each, and one article the news server does not have"
    );
}
