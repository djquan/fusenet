//! LunaSea (archived upstream, best effort) against the running binary, as its Dart client sends
//! its requests (`lunasea/lib/api/sabnzbd/api.dart`: the URL is `<host>/api/` with the key and
//! `output=json` in the query, and a JSON content type even on a GET) and decodes the answers
//! (`lib/api/sabnzbd/models/`: `as String` and `as int` casts, so a null or a number where a
//! string is read throws and the whole screen fails). nzb360 is closed source and is treated as
//! LunaSea (`docs/web-server/research/sabnzbd-api.md` 2.1).
//!
//! The server has a news server behind it, a job that completed, one that failed, and a busy
//! queue: one job downloading at a few KB/s, one behind it and a link that is fetched again.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use support::clients::{World, decimal, expect_kinds, ids, kind, slot_in, whole};
use support::json::Json;
use support::serve::Req;

/// A call as LunaSea's Dio sends it.
async fn call(world: &World, query: &str) -> Json {
    let path = format!("/api/?{query}&apikey={}&output=json", world.key());
    let request = Req::get(&path).header("Content-Type", "application/json");
    let response = world.serve().send(&request).await;
    assert_eq!(response.status, 200, "{query}: {}", response.text());
    response.json()
}

/// What `SABnzbdActionResult` reads: a `status` that is a bool.
fn action_result(what: &str, answer: &Json) {
    assert_eq!(
        answer.get("status"),
        &Json::Bool(true),
        "{what}: {answer:?}"
    );
}

fn names(queue: &Json) -> Vec<String> {
    queue
        .get("queue")
        .get("slots")
        .arr()
        .iter()
        .map(|slot| slot.get("filename").str().to_owned())
        .collect()
}

fn index_of(queue: &Json, id: &str) -> usize {
    ids(queue, "queue")
        .iter()
        .position(|have| have == id)
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn lunasea_decodes_the_status_the_server_stats_the_categories_the_queue_and_the_history() {
    let world = World::start("lunasea-reads").await;
    let live = world.go_live().await;

    let version = call(&world, "mode=version").await;
    assert_eq!(kind(version.get("version")), "string");

    // `getStatus` is `mode=status` with no name, which is `fullstatus`.
    for query in ["mode=status", "mode=fullstatus"] {
        let answer = call(&world, query).await;
        let status = answer.get("status");
        expect_kinds(
            query,
            status,
            &[
                ("uptime", "string"),
                ("version", "string"),
                ("paused", "bool"),
                ("diskspace1", "string"),
                ("diskspace2", "string"),
                ("speedlimit_abs", "string"),
                ("speedlimit", "string"),
            ],
        );
        decimal(status.get("diskspace1").str());
        decimal(status.get("diskspace2").str());
        whole(status.get("speedlimit").str());
        whole(status.get("speedlimit_abs").str());
    }

    let stats = call(&world, "mode=server_stats").await;
    let whole_numbers = |what: &str, object: &Json| {
        for field in ["day", "week", "month", "total"] {
            assert_eq!(kind(object.get(field)), "number", "{what}.{field}");
            assert_eq!(
                object.get(field).num().fract(),
                0.0,
                "{what}.{field} is an int"
            );
        }
    };
    whole_numbers("server_stats", &stats);
    let Json::Obj(servers) = stats.get("servers") else {
        panic!("{stats:?}")
    };
    assert_eq!(servers.len(), 1);
    whole_numbers(&servers[0].0, &servers[0].1);

    let cats = call(&world, "mode=get_cats").await;
    assert!(
        cats.get("categories")
            .arr()
            .iter()
            .all(|name| kind(name) == "string")
    );

    let queue = call(&world, "mode=queue&limit=100").await;
    let header = queue.get("queue");
    expect_kinds(
        "queue",
        header,
        &[
            ("status", "string"),
            ("paused", "bool"),
            ("kbpersec", "string"),
            ("timeleft", "string"),
            ("mb", "string"),
            ("mbleft", "string"),
            ("slots", "array"),
        ],
    );
    assert_eq!(header.get("slots").arr().len(), 3);
    for slot in header.get("slots").arr() {
        let strings = [
            "filename", "status", "script", "priority", "nzo_id", "mb", "mbleft", "timeleft", "cat",
        ];
        expect_kinds("queue slot", slot, &strings.map(|field| (field, "string")));
    }
    assert_eq!(
        slot_in(&queue, "queue", &live.link).get("status").str(),
        "Grabbing"
    );

    let history = call(&world, "mode=history&limit=200").await;
    let header = history.get("history");
    expect_kinds(
        "history",
        header,
        &[
            ("day_size", "string"),
            ("week_size", "string"),
            ("month_size", "string"),
            ("total_size", "string"),
            ("slots", "array"),
        ],
    );
    assert_eq!(header.get("slots").arr().len(), 2);
    for slot in header.get("slots").arr() {
        expect_kinds(
            "history slot",
            slot,
            &[
                ("name", "string"),
                ("status", "string"),
                ("script", "string"),
                ("category", "string"),
                ("storage", "string"),
                ("completed", "number"),
                ("nzo_id", "string"),
                ("bytes", "number"),
                ("fail_message", "string"),
                ("action_line", "string"),
                ("download_time", "number"),
                ("stage_log", "array"),
            ],
        );
        for field in ["completed", "bytes", "download_time"] {
            assert_eq!(slot.get(field).num().fract(), 0.0, "{field} is an int");
        }
        assert!(
            !slot.get("stage_log").arr().is_empty(),
            "a job that ran says what it did: {slot:?}"
        );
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
    assert_eq!(
        slot_in(&history, "history", &world.failed)
            .get("status")
            .str(),
        "Failed"
    );

    // Its filters: the category, `failed_only=1`, a search and an id.
    for (query, want) in [
        (
            "mode=history&cat=tv&limit=200",
            vec![&world.failed, &world.done],
        ),
        ("mode=history&failed_only=1&limit=200", vec![&world.failed]),
        ("mode=history&search=ok&limit=200", vec![&world.done]),
        (
            &format!("mode=history&nzo_ids={}", world.done),
            vec![&world.done],
        ),
    ] {
        let answer = call(&world, query).await;
        let mut found = ids(&answer, "history");
        found.sort();
        let mut want: Vec<String> = want.into_iter().cloned().collect();
        want.sort();
        assert_eq!(found, want, "{query}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn lunasea_writes_decode_as_action_results_and_each_edit_shows_in_the_queue() {
    let world = World::start("lunasea-writes").await;
    let live = world.go_live().await;
    let second = &live.queued;

    let renamed = call(
        &world,
        &format!("mode=queue&name=rename&value={second}&value2=Second.Renamed&value3="),
    )
    .await;
    action_result("rename", &renamed);
    let moved = call(
        &world,
        &format!("mode=change_cat&value={second}&value2=books"),
    )
    .await;
    action_result("change_cat", &moved);
    let opts = call(&world, &format!("mode=change_opts&value={second}&value2=2")).await;
    action_result("change_opts", &opts);
    let queue = call(&world, "mode=queue").await;
    let slot = slot_in(&queue, "queue", second);
    assert_eq!(slot.get("filename").str(), "Second.Renamed");
    assert_eq!(slot.get("cat").str(), "books");
    assert_eq!(slot.get("unpackopts").str(), "2");

    // `priority` answers the place the job took, and `switch` the place and the priority.
    let place = call(
        &world,
        &format!("mode=queue&name=priority&value={second}&value2=1"),
    )
    .await;
    assert_eq!(kind(place.get("position")), "number", "{place:?}");
    let queue = call(&world, "mode=queue").await;
    assert_eq!(
        slot_in(&queue, "queue", second).get("priority").str(),
        "High"
    );
    assert_eq!(
        place.get("position").num() as usize,
        index_of(&queue, second)
    );

    let switched = call(&world, &format!("mode=switch&value={}&value2=0", live.big)).await;
    expect_kinds(
        "switch",
        switched.get("result"),
        &[("position", "number"), ("priority", "number")],
    );
    assert_eq!(switched.get("result").get("position").num(), 0.0);
    let queue = call(&world, "mode=queue").await;
    assert_eq!(index_of(&queue, &live.big), 0);

    // `sort` by name, both ways, moves the two named jobs past each other.
    action_result(
        "sort",
        &call(&world, "mode=queue&name=sort&sort=name&dir=asc").await,
    );
    let queue = call(&world, "mode=queue").await;
    assert!(
        index_of(&queue, &live.big) < index_of(&queue, second),
        "{:?}",
        names(&queue)
    );
    action_result(
        "sort",
        &call(&world, "mode=queue&name=sort&sort=name&dir=desc").await,
    );
    let queue = call(&world, "mode=queue").await;
    assert!(
        index_of(&queue, second) < index_of(&queue, &live.big),
        "{:?}",
        names(&queue)
    );

    action_result(
        "change_complete_action",
        &call(&world, "mode=queue&name=change_complete_action&value=none").await,
    );

    // A pause for some minutes counts down in `pause_int` as `M:SS`, and a resume ends it.
    action_result(
        "set_pause",
        &call(&world, "mode=config&name=set_pause&value=5").await,
    );
    let queue = call(&world, "mode=queue").await;
    let header = queue.get("queue");
    assert!(header.get("paused").bool());
    let (minutes, seconds) = header.get("pause_int").str().split_once(':').unwrap();
    assert!(whole(minutes) <= 5 && seconds.len() == 2 && whole(seconds) < 60);
    action_result("resume", &call(&world, "mode=resume").await);
    let queue = call(&world, "mode=queue").await;
    assert_eq!(queue.get("queue").get("pause_int").str(), "0");
    assert!(!queue.get("queue").get("paused").bool());

    let limit = call(&world, "mode=config&name=speedlimit&value=25").await;
    action_result("speedlimit", &limit);
    let queue = call(&world, "mode=queue").await;
    assert_eq!(queue.get("queue").get("speedlimit").str(), "25");

    // A failed job is retried under a new id, and the old one is gone.
    let retried = call(&world, &format!("mode=retry&value={}", world.failed)).await;
    action_result("retry", &retried);
    let new = retried.get("nzo_id").str().to_owned();
    assert_ne!(new, world.failed);
    assert!(world.stack.find(&new).await.is_some());
    assert!(world.stack.find(&world.failed).await.is_none());

    // Its removals, of a job in the queue and of one in the history.
    let deleted = call(
        &world,
        &format!("mode=queue&name=delete&value={second}&del_files=1"),
    )
    .await;
    action_result("deleteJob", &deleted);
    let deleted = call(
        &world,
        &format!("mode=history&name=delete&value={}&del_files=0", world.done),
    )
    .await;
    action_result("deleteHistory", &deleted);

    // The pause and the resume of one job, and of the whole queue.
    let big = &live.big;
    action_result(
        "pauseJob",
        &call(&world, &format!("mode=queue&name=pause&value={big}")).await,
    );
    action_result(
        "resumeJob",
        &call(&world, &format!("mode=queue&name=resume&value={big}")).await,
    );
    action_result("pauseQueue", &call(&world, "mode=pause").await);
    action_result("resumeQueue", &call(&world, "mode=resume").await);
}
