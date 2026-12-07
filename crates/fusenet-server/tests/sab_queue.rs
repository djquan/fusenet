//! `mode=queue` as pure mapping (plan HP3, T1 to T6, and the Tier 1 filters): the status of every
//! job, the JSON type of every field, the filters of `nzbqueue.queue_info`, and the header's sums.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::sab_rows;
use crate::sab_support;

use std::time::Duration;

use axum::http::StatusCode;
use fusenet_server::domain::{Hold, JobRow, LiveStage, Priority, Timestamp};
use fusenet_server::http::body::Params;
use fusenet_server::http::sab::slot::{Listed, Status, classify};
use fusenet_server::http::sab::{
    LiveProgress, QueueQuery, QueueView, SabParams, queue as queue_answer,
};
use sab_rows::*;
use sab_support::World;
use serde_json::{Value, json};

/// The 16 names Sonarr's decoder knows, and no others (`SabnzbdQueueItem` and the history's).
const SONARR_NAMES: [&str; 16] = [
    "Grabbing",
    "Queued",
    "Paused",
    "Checking",
    "Downloading",
    "QuickCheck",
    "Verifying",
    "Repairing",
    "Fetching",
    "Extracting",
    "Moving",
    "Running",
    "Completed",
    "Failed",
    "Deleted",
    "Propagating",
];

fn query(text: &str) -> QueueQuery {
    QueueQuery::parse(&SabParams::new(&Params::from_query(Some(text))))
}

fn ask(world: &World, text: &str, rows: &[JobRow], live: &LiveProgress) -> Value {
    let answer = queue_answer::answer(
        &world.facts(),
        &query(text),
        &QueueView {
            rows,
            live,
            now: at(10),
        },
    );
    assert_eq!(answer.status(), StatusCode::OK);
    assert_eq!(answer.content_type(), "application/json;charset=UTF-8");
    serde_json::from_slice(answer.body()).unwrap()
}

fn queue_of(rows: &[JobRow]) -> Value {
    ask(&World::default(), "", rows, &live(true, 0, &[]))["queue"].clone()
}

fn slots(queue: &Value) -> &Vec<Value> {
    queue["slots"].as_array().unwrap()
}

fn ids(queue: &Value) -> Vec<String> {
    slots(queue)
        .iter()
        .map(|slot| slot["nzo_id"].as_str().unwrap().to_owned())
        .collect()
}

fn nzo(n: u32) -> String {
    id(n).to_string()
}

mod statuses {
    use super::*;

    fn status_of(row: &JobRow, live: &LiveProgress, global: bool) -> Listed {
        classify(row, live, global)
    }

    #[test]
    fn every_status_a_job_can_show_is_one_of_sonarrs_16_names() {
        let holds = [
            Hold::Servers {
                since: at(0),
                next_probe: at(60),
            },
            Hold::Disk {
                needed: 1,
                path: "/d".into(),
                since: at(0),
            },
            Hold::Busy {
                since: at(0),
                next_try: at(60),
            },
        ];
        let stages = [
            LiveStage::Submitted,
            LiveStage::Downloading,
            LiveStage::Fetching,
            LiveStage::PausedInPlace,
            LiveStage::Waiting,
            LiveStage::Verifying,
            LiveStage::Repairing,
            LiveStage::Extracting,
            LiveStage::Moving,
            LiveStage::Running,
        ];
        let mut rows = vec![
            waiting(1),
            grabbing(2, 0, at(0)),
            moving(3),
            completed(4, "Done"),
            failed(5, "x"),
            failed_fetch(6),
            active(7),
        ];
        rows.extend(
            holds
                .into_iter()
                .enumerate()
                .map(|(n, hold)| held(10 + n as u32, hold)),
        );
        let mut combinations = 0;
        for base in &rows {
            for paused in [false, true] {
                for priority in [
                    Priority::Low,
                    Priority::Normal,
                    Priority::High,
                    Priority::Force,
                ] {
                    for global in [false, true] {
                        let mut row = base.clone();
                        row.paused = paused;
                        row.priority = priority;
                        let mut lives = vec![live(true, 0, &[]), live(false, 0, &[])];
                        for stage in stages {
                            lives.push(live(true, 1000, &[(base_n(base), stage, 5)]));
                        }
                        for live in &lives {
                            let (Listed::Queue(status) | Listed::History(status)) =
                                status_of(&row, live, global);
                            assert!(
                                SONARR_NAMES.contains(&status.as_str()),
                                "{status:?} for {:?}",
                                row.kind()
                            );
                            combinations += 1;
                        }
                    }
                }
            }
        }
        assert_eq!(combinations, 1920);
    }

    fn base_n(row: &JobRow) -> u32 {
        row.nzo_id.as_str()[12..].parse().unwrap()
    }

    #[test]
    fn the_status_of_each_stage_is_the_one_hp3_gives_it() {
        let none = live(true, 0, &[]);
        let q = |status| Listed::Queue(status);
        let h = |status| Listed::History(status);
        assert_eq!(
            status_of(&grabbing(1, 0, at(0)), &none, false),
            q(Status::Grabbing)
        );
        assert_eq!(status_of(&waiting(1), &none, false), q(Status::Queued));
        let mut paused = waiting(1);
        paused.paused = true;
        assert_eq!(status_of(&paused, &none, false), q(Status::Paused));
        assert_eq!(
            status_of(
                &held(
                    1,
                    Hold::Busy {
                        since: at(0),
                        next_try: at(1)
                    }
                ),
                &none,
                false
            ),
            q(Status::Queued)
        );
        for (stage, expected) in [
            (LiveStage::Submitted, q(Status::Queued)),
            (LiveStage::Downloading, q(Status::Downloading)),
            (LiveStage::Fetching, q(Status::Fetching)),
            (LiveStage::PausedInPlace, q(Status::Paused)),
            (LiveStage::Waiting, h(Status::Queued)),
            (LiveStage::Verifying, h(Status::Verifying)),
            (LiveStage::Repairing, h(Status::Repairing)),
            (LiveStage::Extracting, h(Status::Extracting)),
            (LiveStage::Moving, h(Status::Moving)),
            (LiveStage::Running, h(Status::Running)),
        ] {
            let live = live(true, 0, &[(1, stage, 0)]);
            assert_eq!(status_of(&active(1), &live, false), expected, "{stage:?}");
        }
        assert_eq!(status_of(&active(1), &none, false), q(Status::Queued));
        assert_eq!(status_of(&moving(1), &none, false), h(Status::Moving));
        assert_eq!(
            status_of(&completed(1, "A"), &none, false),
            h(Status::Completed)
        );
        assert_eq!(status_of(&failed(1, "x"), &none, false), h(Status::Failed));
        assert_eq!(status_of(&failed_fetch(1), &none, false), h(Status::Failed));
    }

    #[test]
    fn a_global_pause_leaves_a_job_queued_or_paused_and_only_force_shows_downloading() {
        let none = live(true, 0, &[]);
        let mut force = waiting(1);
        force.priority = Priority::Force;
        assert_eq!(
            classify(&force, &none, true),
            Listed::Queue(Status::Downloading)
        );
        assert_eq!(
            classify(&force, &none, false),
            Listed::Queue(Status::Queued)
        );
        assert_eq!(
            classify(&waiting(2), &none, true),
            Listed::Queue(Status::Queued)
        );
        let mut paused_force = force.clone();
        paused_force.paused = true;
        assert_eq!(
            classify(&paused_force, &none, true),
            Listed::Queue(Status::Paused)
        );
    }
}

mod shapes {
    use super::*;

    const HEADER_STRINGS: [&str; 23] = [
        "version",
        "pause_int",
        "diskspace1",
        "diskspace2",
        "diskspacetotal1",
        "diskspacetotal2",
        "diskspace1_norm",
        "diskspace2_norm",
        "speedlimit",
        "speedlimit_abs",
        "have_warnings",
        "quota",
        "left_quota",
        "cache_art",
        "cache_size",
        "kbpersec",
        "speed",
        "mbleft",
        "mb",
        "sizeleft",
        "size",
        "status",
        "timeleft",
    ];
    const HEADER_NUMBERS: [&str; 5] = ["noofslots_total", "noofslots", "start", "limit", "finish"];
    const HEADER_BOOLS: [&str; 3] = ["paused", "paused_all", "have_quota"];
    const SLOT_STRINGS: [&str; 15] = [
        "nzo_id",
        "unpackopts",
        "priority",
        "script",
        "filename",
        "password",
        "cat",
        "mbleft",
        "mb",
        "size",
        "sizeleft",
        "percentage",
        "mbmissing",
        "status",
        "timeleft",
    ];

    /// What clients that decode strictly need (T1): every number-looking field quoted, and the
    /// four numbers, the three booleans and the two nulls as they are.
    #[test]
    fn every_field_has_the_json_type_clients_validate() {
        let rows = [
            waiting(1),
            grabbing(2, 1, at(30)),
            held(
                3,
                Hold::Servers {
                    since: at(0),
                    next_probe: at(9),
                },
            ),
        ];
        let queue = queue_of(&rows);
        for key in HEADER_STRINGS {
            assert!(queue[key].is_string(), "{key}: {}", queue[key]);
        }
        for key in HEADER_NUMBERS {
            assert!(queue[key].is_u64(), "{key}: {}", queue[key]);
        }
        for key in HEADER_BOOLS {
            assert!(queue[key].is_boolean(), "{key}: {}", queue[key]);
        }
        assert!(queue["finishaction"].is_null());
        assert_eq!(queue["slots"].as_array().unwrap().len(), 3);
        for slot in slots(&queue) {
            for key in SLOT_STRINGS {
                assert!(slot[key].is_string(), "{key}: {}", slot[key]);
            }
            assert!(slot["index"].is_u64() && slot["time_added"].is_i64());
            assert!(slot["direct_unpack"].is_null());
            let labels = slot["labels"].as_array().unwrap();
            assert!(labels.iter().all(Value::is_string));
            assert_eq!(slot.as_object().unwrap().len(), 20, "{slot}");
        }
        assert_eq!(queue.as_object().unwrap().len(), 33);
    }

    #[test]
    fn the_priority_of_a_grabbing_slot_is_a_string_and_so_is_every_other() {
        let mut rows = vec![grabbing(1, 0, at(0))];
        for (n, priority) in [
            Priority::Low,
            Priority::Normal,
            Priority::High,
            Priority::Force,
        ]
        .into_iter()
        .enumerate()
        {
            let mut row = waiting(10 + n as u32);
            row.priority = priority;
            rows.push(row);
        }
        let queue = queue_of(&rows);
        let names: Vec<&str> = slots(&queue)
            .iter()
            .map(|slot| slot["priority"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["Normal", "Low", "Normal", "High", "Force"]);
    }

    #[test]
    fn the_numbers_and_sizes_are_written_as_sabnzbd_writes_them() {
        let mut row = waiting(1);
        row.bytes_total = 300_000;
        row.bytes_done = 100_000;
        let world = World::default();
        let queue = ask(&world, "", &[row], &live(true, 0, &[]))["queue"].clone();
        let slot = &slots(&queue)[0];
        assert_eq!(slot["mb"], "0.29");
        assert_eq!(slot["mbleft"], "0.19");
        assert_eq!(slot["size"], "293 KB");
        assert_eq!(slot["sizeleft"], "195 KB");
        assert_eq!(slot["percentage"], "33");
        assert_eq!(slot["mbmissing"], "0.00");
        assert_eq!(slot["unpackopts"], "3");
        assert_eq!(slot["script"], "None");
        assert_eq!(slot["avg_age"], "-");
        assert_eq!(slot["time_added"], 1_800_000_001);
        assert_eq!(slot["index"], 0);
        assert_eq!(queue["version"], "4.5.0");
        assert_eq!(queue["speedlimit"], "25", "25 MB/s of 100 MB/s");
        assert!(
            queue["speedlimit_abs"]
                .as_str()
                .unwrap()
                .parse::<u64>()
                .unwrap()
                > 0
        );
        assert_eq!(queue["have_warnings"], "2");
        assert_eq!(queue["quota"], "0 B");
        assert_eq!(queue["cache_size"], "0 B");
        assert_eq!(queue["kbpersec"], "0.00");
        assert_eq!(queue["speed"], "0");
        assert_eq!(queue["diskspace1"], "44.49");
        assert_eq!(queue["diskspace1_norm"], "44.5 G");
        assert_eq!(queue["diskspacetotal1"], "45.67");
        assert_eq!(queue["diskspace2_norm"], "600 K");
    }

    #[test]
    fn a_password_is_shown_in_the_queue_and_a_job_with_none_shows_an_empty_one() {
        let mut with = waiting(1);
        with.passwords = vec!["hunter2".to_owned(), "second".to_owned()];
        let queue = queue_of(&[with, waiting(2)]);
        assert_eq!(slots(&queue)[0]["password"], "hunter2");
        assert_eq!(slots(&queue)[1]["password"], "");
    }
}

mod filters {
    use super::*;

    fn rows() -> Vec<JobRow> {
        let mut a = waiting(1);
        a.name = "Alpha.Show".into();
        let mut b = waiting(2);
        b.name = "beta.show".into();
        b.category = fusenet_server::domain::CategoryName::new("movies").unwrap();
        b.priority = Priority::Force;
        let mut c = waiting(3);
        c.name = "Gamma".into();
        c.category = fusenet_server::domain::CategoryName::none();
        c.paused = true;
        let mut d = grabbing(4, 0, at(0));
        d.category = fusenet_server::domain::CategoryName::none();
        vec![a, b, c, d]
    }

    fn found(text: &str) -> (Vec<String>, u64) {
        let queue = ask(&World::default(), text, &rows(), &live(true, 0, &[]))["queue"].clone();
        (ids(&queue), queue["noofslots"].as_u64().unwrap())
    }

    fn all(of: &[u32]) -> Vec<String> {
        of.iter().map(|n| nzo(*n)).collect()
    }

    #[test]
    fn nothing_filtered_lists_every_job_in_the_order_given() {
        assert_eq!(found(""), (all(&[1, 2, 3, 4]), 4));
    }

    #[test]
    fn search_matches_a_part_of_the_name_in_any_case_and_counts_what_it_matched() {
        assert_eq!(found("search=SHOW"), (all(&[1, 2]), 2));
        assert_eq!(found("search=gam"), (all(&[3]), 1));
        assert_eq!(found("search=nothing"), (all(&[]), 0));
        assert_eq!(
            found("search=%20show"),
            (all(&[]), 0),
            "a space is part of it"
        );
    }

    #[test]
    fn nzo_ids_pick_those_jobs_and_count_them() {
        let text = format!("nzo_ids={},{},SABnzbd_nzo_99999999,junk", nzo(3), nzo(1));
        assert_eq!(found(&text), (all(&[1, 3]), 2));
        assert_eq!(found("nzo_ids=nope"), (all(&[]), 0));
    }

    #[test]
    fn category_priority_and_status_filter_the_slots_and_leave_the_count_alone() {
        assert_eq!(found("cat=movies"), (all(&[2]), 4));
        assert_eq!(found("category=tv"), (all(&[1]), 4));
        assert_eq!(found("cat=tv,movies"), (all(&[1, 2]), 4));
        assert_eq!(found("cat=*"), (all(&[3, 4]), 4));
        assert_eq!(
            found("cat=TV"),
            (all(&[]), 4),
            "a category is matched exactly"
        );
        assert_eq!(found("priority=2"), (all(&[2]), 4));
        assert_eq!(found("priority=0,2"), (all(&[1, 2, 3, 4]), 4));
        assert_eq!(found("priority=-1"), (all(&[]), 4));
        assert_eq!(found("status=Paused"), (all(&[3]), 4));
        assert_eq!(found("status=Queued,Grabbing"), (all(&[1, 2, 4]), 4));
        assert_eq!(found("status=Downloading"), (all(&[]), 4));
    }

    #[test]
    fn the_filters_together_are_all_of_them() {
        assert_eq!(
            found("search=show&cat=movies&priority=2&status=Queued"),
            (all(&[2]), 1)
        );
        assert_eq!(found("search=show&cat=tv&priority=2"), (all(&[]), 0));
    }

    #[test]
    fn start_and_limit_page_the_matches_and_finish_is_their_sum() {
        let ask_page = |text: &str| {
            let queue = ask(&World::default(), text, &rows(), &live(true, 0, &[]))["queue"].clone();
            (
                ids(&queue),
                queue["noofslots"].as_u64().unwrap(),
                queue["start"].as_u64().unwrap(),
                queue["limit"].as_u64().unwrap(),
                queue["finish"].as_u64().unwrap(),
                slots(&queue)
                    .iter()
                    .map(|slot| slot["index"].as_u64().unwrap())
                    .collect::<Vec<_>>(),
            )
        };
        assert_eq!(
            ask_page("start=1&limit=2"),
            (all(&[2, 3]), 4, 1, 2, 3, vec![1, 2])
        );
        assert_eq!(
            ask_page("start=3&limit=5"),
            (all(&[4]), 4, 3, 5, 8, vec![3])
        );
        assert_eq!(ask_page("start=9&limit=1"), (all(&[]), 4, 9, 1, 10, vec![]));
        assert_eq!(ask_page("limit=1"), (all(&[1]), 4, 0, 1, 1, vec![0]));
        assert_eq!(
            ask_page("start=2"),
            (all(&[1, 2, 3, 4]), 4, 2, 0, 2, vec![0, 1, 2, 3])
        );
        assert_eq!(
            ask_page("start=x&limit=-4"),
            (all(&[1, 2, 3, 4]), 4, 0, 0, 0, vec![0, 1, 2, 3])
        );
        let (page, noof, ..) = ask_page("search=show&start=1&limit=1");
        assert_eq!((page, noof), (all(&[2]), 2));
    }

    #[test]
    fn a_job_that_is_in_history_is_not_in_the_queue_and_not_counted() {
        let mut rows = rows();
        rows.push(active(5));
        rows.push(moving(6));
        let live = live(true, 0, &[(5, LiveStage::Extracting, 10)]);
        let queue = ask(&World::default(), "", &rows, &live)["queue"].clone();
        assert_eq!(ids(&queue), all(&[1, 2, 3, 4]));
        assert_eq!(queue["noofslots"], 4);
    }
}

mod header {
    use super::*;

    #[test]
    fn only_jobs_that_are_not_paused_or_are_forced_count_toward_the_totals() {
        let mut paused = waiting(1);
        paused.paused = true;
        let mut forced_pause = waiting(2);
        forced_pause.paused = true;
        forced_pause.priority = Priority::Force;
        let mut small = waiting(3);
        small.bytes_total = 500_000;
        small.bytes_done = 200_000;
        let queue = queue_of(&[paused, forced_pause, small, grabbing(4, 0, at(0))]);
        assert_eq!(queue["noofslots"], 4);
        assert_eq!(queue["noofslots_total"], 3);
        assert_eq!(queue["mb"], "1.91");
        assert_eq!(queue["mbleft"], "1.72");
        assert_eq!(queue["size"], "1.9 MB");
        assert_eq!(queue["sizeleft"], "1.7 MB");
    }

    #[test]
    fn an_empty_queue_is_idle_with_zero_everywhere() {
        let queue = queue_of(&[]);
        assert_eq!(queue["status"], "Idle");
        assert_eq!(queue["noofslots"], 0);
        assert_eq!(queue["noofslots_total"], 0);
        assert_eq!(queue["mb"], "0.00");
        assert_eq!(queue["size"], "0 B");
        assert_eq!(queue["timeleft"], "0:00:00");
        assert!(slots(&queue).is_empty());
    }

    #[test]
    fn the_status_follows_the_users_pause_and_a_job_downloading_and_nothing_else() {
        let rows = [
            waiting(1),
            held(
                2,
                Hold::Servers {
                    since: at(0),
                    next_probe: at(1),
                },
            ),
        ];
        let mut world = World::default();
        let downloading = live(true, 2048, &[(1, LiveStage::Downloading, 100)]);
        let mut rows_active = rows.to_vec();
        rows_active[0] = active(1);
        for (paused, live, status) in [
            (false, live(true, 0, &[]), "Idle"),
            (false, live(false, 0, &[]), "Idle"),
            (false, downloading.clone(), "Downloading"),
            (true, downloading, "Paused"),
            (true, live(true, 0, &[]), "Paused"),
        ] {
            world.status.paused = paused;
            let queue = ask(&world, "", &rows_active, &live)["queue"].clone();
            assert_eq!(queue["status"], status, "paused {paused}");
            assert_eq!(queue["paused"], paused);
            assert_eq!(queue["paused_all"], false);
        }
    }

    #[test]
    fn a_disk_pause_a_held_job_and_the_lack_of_a_server_do_not_make_the_queue_paused() {
        let world = World::default();
        let rows = [
            held(
                1,
                Hold::Disk {
                    needed: 1,
                    path: "/d".into(),
                    since: at(0),
                },
            ),
            waiting(2),
        ];
        let queue = ask(&world, "", &rows, &live(false, 0, &[]))["queue"].clone();
        assert_eq!(queue["paused"], false);
        assert_eq!(queue["status"], "Idle");
        for slot in slots(&queue) {
            assert_eq!(slot["status"], "Queued");
        }
    }

    #[test]
    fn a_timed_pause_shows_the_minutes_and_seconds_it_has_left() {
        let mut world = World::default();
        world.status.paused = true;
        for (left, shown) in [
            (None, "0"),
            (Some(Duration::ZERO), "0"),
            (Some(Duration::from_secs(5)), "0:05"),
            (Some(Duration::from_secs(125)), "2:05"),
            (Some(Duration::from_secs(3600)), "60:00"),
        ] {
            world.status.pause_left = left;
            let queue = ask(&world, "", &[], &live(true, 0, &[]))["queue"].clone();
            assert_eq!(queue["pause_int"], shown, "{left:?}");
        }
    }

    #[test]
    fn the_speed_and_the_time_left_come_from_the_engine() {
        let mut row = active(1);
        row.bytes_total = 10_485_760;
        row.bytes_done = 0;
        let live = live(true, 1_048_576, &[(1, LiveStage::Downloading, 5_242_880)]);
        let queue = ask(&World::default(), "", &[row], &live)["queue"].clone();
        assert_eq!(queue["speed"], "1.0 M");
        assert_eq!(queue["kbpersec"], "1024.00");
        assert_eq!(queue["status"], "Downloading");
        assert_eq!(queue["timeleft"], "0:00:05");
        let slot = &slots(&queue)[0];
        assert_eq!(slot["status"], "Downloading");
        assert_eq!(slot["timeleft"], "0:00:05");
        assert_eq!(slot["percentage"], "50");
        assert_eq!(slot["mbleft"], "5.00");
        assert_eq!(slot["mb"], "10.00");
    }

    #[test]
    fn the_time_left_is_zero_unless_the_job_downloads_and_has_the_day_form_past_a_day() {
        let mut row = active(1);
        row.bytes_total = 1 << 40;
        let slow = live(true, 1000, &[(1, LiveStage::Downloading, 0)]);
        let queue = ask(&World::default(), "", &[row.clone()], &slow)["queue"].clone();
        assert_eq!(slots(&queue)[0]["timeleft"], "12725:19:53:47");
        let still = live(true, 0, &[(1, LiveStage::Downloading, 0)]);
        let queue = ask(&World::default(), "", &[row.clone()], &still)["queue"].clone();
        assert_eq!(slots(&queue)[0]["timeleft"], "0:00:00");
        let waiting_job = ask(&World::default(), "", &[waiting(2)], &slow)["queue"].clone();
        assert_eq!(slots(&waiting_job)[0]["timeleft"], "0:00:00");
        let paused_in_place = live(true, 1000, &[(1, LiveStage::PausedInPlace, 0)]);
        let queue = ask(&World::default(), "", &[row], &paused_in_place)["queue"].clone();
        assert_eq!(slots(&queue)[0]["timeleft"], "0:00:00");
    }

    #[test]
    fn a_job_that_is_not_running_keeps_the_bytes_it_had_and_a_running_one_never_goes_back() {
        let mut stopped = waiting(1);
        stopped.bytes_done = 750_000;
        let mut running = active(2);
        running.bytes_done = 750_000;
        let live = live(true, 0, &[(2, LiveStage::Downloading, 100)]);
        let queue = ask(&World::default(), "", &[stopped, running], &live)["queue"].clone();
        assert_eq!(slots(&queue)[0]["percentage"], "50");
        assert_eq!(
            slots(&queue)[1]["percentage"],
            "50",
            "the stored bytes are the floor"
        );
    }

    #[test]
    fn a_job_with_no_size_is_zero_percent_and_one_with_too_many_bytes_is_a_hundred() {
        let mut none = waiting(1);
        none.bytes_total = 0;
        let mut over = waiting(2);
        over.bytes_done = 9_999_999;
        let queue = queue_of(&[none, over]);
        assert_eq!(slots(&queue)[0]["percentage"], "0");
        assert_eq!(slots(&queue)[1]["percentage"], "100");
        assert_eq!(slots(&queue)[1]["mbleft"], "0.00");
    }
}

mod labels {
    use super::*;

    fn labels_of(row: JobRow, engine: bool) -> Vec<String> {
        let queue = ask(&World::default(), "", &[row], &live(engine, 0, &[]))["queue"].clone();
        slots(&queue)[0]["labels"]
            .as_array()
            .unwrap()
            .iter()
            .map(|label| label.as_str().unwrap().to_owned())
            .collect()
    }

    #[test]
    fn a_waiting_job_with_no_engine_says_there_is_no_news_server() {
        assert_eq!(
            labels_of(waiting(1), false),
            ["HELD: no news server configured"]
        );
        assert!(labels_of(waiting(1), true).is_empty());
        let mut paused = waiting(1);
        paused.paused = true;
        assert!(labels_of(paused, false).is_empty());
    }

    #[test]
    fn a_held_job_says_what_it_waits_for_and_each_cause_says_something_else() {
        let causes = [
            Hold::Servers {
                since: at(0),
                next_probe: at(9),
            },
            Hold::Disk {
                needed: 5,
                path: "/data".into(),
                since: at(0),
            },
            Hold::Busy {
                since: at(0),
                next_try: at(9),
            },
        ];
        let mut seen = Vec::new();
        for hold in causes {
            let labels = labels_of(held(1, hold), true);
            assert_eq!(labels.len(), 1);
            assert!(labels[0].starts_with("HELD: "), "{labels:?}");
            seen.push(labels[0].clone());
        }
        seen.sort();
        seen.dedup();
        assert_eq!(seen.len(), 3);
    }

    #[test]
    fn a_held_job_has_no_time_left_and_a_status_clients_read_as_queued() {
        let queue = queue_of(&[held(
            1,
            Hold::Servers {
                since: at(0),
                next_probe: at(9),
            },
        )]);
        assert_eq!(slots(&queue)[0]["status"], "Queued");
        assert_eq!(slots(&queue)[0]["timeleft"], "0:00:00");
    }

    #[test]
    fn a_grabbing_job_shows_its_link_and_says_how_long_it_waits_between_tries() {
        let row = grabbing(1, 2, at(10 + 56));
        let queue = ask(&World::default(), "", &[row], &live(true, 0, &[]))["queue"].clone();
        let slot = &slots(&queue)[0];
        assert_eq!(slot["status"], "Grabbing");
        assert_eq!(
            slot["filename"],
            "Trying to fetch NZB from http://indexer.test/get/1?apikey="
        );
        assert!(!slot.to_string().contains("SECRET"));
        assert_eq!(slot["labels"], json!(["WAIT 56 sec"]));
        assert_eq!(slot["size"], "0 B");
        assert_eq!(slot["mb"], "0.00");
        assert_eq!(slot["cat"], "tv");
        assert_eq!(slot["timeleft"], "0:00:00");
        assert_eq!(slot["avg_age"], "-");
    }

    #[test]
    fn a_grabbing_job_that_has_not_failed_yet_or_is_due_says_nothing_of_a_wait() {
        let fresh = grabbing(1, 0, at(10 + 56));
        let due = grabbing(2, 3, at(10));
        let past = grabbing(3, 3, at(0));
        for row in [fresh, due, past] {
            assert!(labels_of(row, true).is_empty());
        }
    }
}

#[test]
fn the_time_of_the_request_is_a_timestamp_and_the_answer_does_not_read_a_clock() {
    let world = World::default();
    let rows = [grabbing(1, 1, at(1_000))];
    let early = ask(&world, "", &rows, &live(true, 0, &[]));
    let queue_early = queue_answer::answer(
        &world.facts(),
        &query(""),
        &QueueView {
            rows: &rows,
            live: &live(true, 0, &[]),
            now: Timestamp::from_secs(1_800_000_990),
        },
    );
    let later: Value = serde_json::from_slice(queue_early.body()).unwrap();
    assert_eq!(slots(&early["queue"])[0]["labels"], json!(["WAIT 990 sec"]));
    assert_eq!(slots(&later["queue"])[0]["labels"], json!(["WAIT 10 sec"]));
}
