//! `/metrics` as pure functions (M9): the stage a job is counted in, the queue's numbers, and the
//! text of Prometheus exposition format 0.0.4 that plain numbers become. The text is read back by
//! a strict reader (`tests/support/prometheus.rs`), which these tests first hold to what the
//! format forbids, so that a document it passes is one a Prometheus server scrapes.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::sab_rows;

#[path = "support/prometheus.rs"]
mod prometheus;

use std::collections::BTreeMap;
use std::time::Duration;

use fusenet_server::domain::LiveStage;
use fusenet_server::domain::stats::DayCount;
use fusenet_server::domain::{Hold, Priority};
use fusenet_server::http::metrics::{
    CONTENT_TYPE, DAYS, IndexerGrabs, Numbers, Queue, Stage, render, stage_of,
};
use fusenet_server::indexers::CachedBytes;
use prometheus::Exposition;
use sab_rows::{active, completed, failed, grabbing, held, live, moving, waiting};

mod the_reader {
    use super::*;

    const GOOD: &str = "# HELP a_total Things.\n# TYPE a_total counter\na_total{x=\"1\"} 2\na_total{x=\"2\"} 3\n# HELP b A gauge.\n# TYPE b gauge\nb 1.5\n";

    #[test]
    fn it_takes_a_document_that_follows_the_format() {
        let found = Exposition::parse(GOOD).unwrap();
        assert_eq!(found.names(), ["a_total", "b"]);
        assert_eq!(found.value("a_total", &[("x", "2")]), Some(3.0));
        assert_eq!(found.value("b", &[]), Some(1.5));
        assert_eq!(found.value("b", &[("x", "1")]), None);
    }

    #[test]
    fn it_reads_the_three_escapes_of_a_label_value_and_no_other() {
        let text = "# HELP m Help.\n# TYPE m gauge\nm{v=\"a\\\\b\\\"c\\nd\"} 1\n";
        let found = Exposition::parse(text).unwrap();
        assert_eq!(found.label_values("m", "v"), ["a\\b\"c\nd"]);
        for bad in ["\\t", "\\x", "\\", "\\u00e9"] {
            let text = format!("# HELP m Help.\n# TYPE m gauge\nm{{v=\"a{bad}b\"}} 1\n");
            assert!(Exposition::parse(&text).is_err(), "{bad}");
        }
    }

    /// Each document breaks one rule, and the reader says it does.
    #[test]
    fn it_refuses_a_document_that_breaks_a_rule_of_the_format_or_of_this_server() {
        let head = "# HELP m Help.\n# TYPE m gauge\n";
        let cases: Vec<(&str, String)> = vec![
            ("no final newline", format!("{head}m 1")),
            ("a blank line", format!("{head}\nm 1\n")),
            ("a sample before its TYPE", "m 1\n".to_owned()),
            ("no HELP", "# TYPE m gauge\nm 1\n".to_owned()),
            ("a HELP with no TYPE", "# HELP m Help.\n".to_owned()),
            (
                "two TYPE lines",
                format!("{head}m 1\n# HELP n Help.\n# TYPE m gauge\n"),
            ),
            ("two HELP lines", format!("{head}# HELP m Again.\nm 1\n")),
            (
                "an unknown type",
                "# HELP m Help.\n# TYPE m bogus\n".to_owned(),
            ),
            (
                "a counter not ending in _total",
                "# HELP m Help.\n# TYPE m counter\nm 1\n".to_owned(),
            ),
            (
                "a bad metric name",
                "# HELP 1m Help.\n# TYPE 1m gauge\n1m 1\n".to_owned(),
            ),
            ("a bad label name", format!("{head}m{{1x=\"a\"}} 1\n")),
            ("a reserved label name", format!("{head}m{{__x=\"a\"}} 1\n")),
            ("a label twice", format!("{head}m{{x=\"a\",x=\"b\"}} 1\n")),
            ("a value with no quotes", format!("{head}m{{x=a}} 1\n")),
            ("an unended value", format!("{head}m{{x=\"a}} 1\n")),
            (
                "a raw newline in a value",
                format!("{head}m{{x=\"a\nb\"}} 1\n"),
            ),
            (
                "no comma between labels",
                format!("{head}m{{x=\"a\"y=\"b\"}} 1\n"),
            ),
            ("NaN", format!("{head}m NaN\n")),
            ("an infinity", format!("{head}m +Inf\n")),
            ("text for a value", format!("{head}m one\n")),
            ("a timestamp", format!("{head}m 1 1700000000\n")),
            ("no value", format!("{head}m\n")),
            (
                "the same series twice",
                format!("{head}m{{x=\"a\"}} 1\nm{{x=\"a\"}} 2\n"),
            ),
            (
                "the same series with its labels in another order",
                format!("{head}m{{x=\"a\",y=\"b\"}} 1\nm{{y=\"b\",x=\"a\"}} 2\n"),
            ),
            (
                "a family split in two",
                format!(
                    "{head}m{{x=\"a\"}} 1\n# HELP n Help.\n# TYPE n gauge\nn 1\nm{{x=\"b\"}} 1\n"
                ),
            ),
            (
                "a comment that is neither",
                format!("{head}# a note\nm 1\n"),
            ),
        ];
        for (what, text) in cases {
            assert!(Exposition::parse(&text).is_err(), "{what}: {text:?}");
        }
    }
}

fn day(server: &str, day: &str, bytes: u64, tried: u64, ok: u64) -> DayCount {
    DayCount {
        server: server.to_owned(),
        day: day.to_owned(),
        bytes,
        tried,
        ok,
        contribution: Default::default(),
    }
}

fn numbers() -> Numbers {
    Numbers {
        version: "1.2.3",
        uptime: Duration::from_millis(12_500),
        queue: Queue::default(),
        completed: 0,
        failed: 0,
        servers: Vec::new(),
        days: Vec::new(),
        indexers: Vec::new(),
        cached: CachedBytes::default(),
    }
}

fn exposition(numbers: &Numbers) -> Exposition {
    let text = render(numbers);
    Exposition::parse(&text).unwrap_or_else(|why| panic!("{why}\n{text}"))
}

mod stages {
    use super::*;

    #[test]
    fn a_job_is_counted_where_the_queue_lists_it() {
        let none = live(true, 0, &[]);
        let at = |row, live: &_, paused| stage_of(&row, live, paused);
        assert_eq!(
            at(grabbing(1, 0, sab_rows::at(0)), &none, false),
            Some(Stage::Grabbing)
        );
        assert_eq!(at(waiting(2), &none, false), Some(Stage::Queued));
        assert_eq!(
            at(waiting(3), &none, true),
            Some(Stage::Queued),
            "the queue's pause is not the job's"
        );
        assert_eq!(
            at(
                held(
                    4,
                    Hold::Disk {
                        needed: 1,
                        path: "/d".into(),
                        since: sab_rows::at(0)
                    }
                ),
                &none,
                false
            ),
            Some(Stage::Held)
        );
        let mut paused = waiting(5);
        paused.paused = true;
        assert_eq!(at(paused, &none, false), Some(Stage::Paused));
        let mut forced = waiting(6);
        forced.priority = Priority::Force;
        assert_eq!(
            at(forced, &none, true),
            Some(Stage::Downloading),
            "Force goes on through a pause"
        );
        assert_eq!(
            at(active(7), &none, false),
            Some(Stage::Queued),
            "the engine has not got it yet"
        );
    }

    #[test]
    fn what_the_engine_says_of_an_active_job_decides_its_stage() {
        for (stage, expected) in [
            (LiveStage::Submitted, Stage::Queued),
            (LiveStage::Downloading, Stage::Downloading),
            (LiveStage::Fetching, Stage::Downloading),
            (LiveStage::PausedInPlace, Stage::Paused),
            (LiveStage::Waiting, Stage::PostProcessing),
            (LiveStage::Verifying, Stage::PostProcessing),
            (LiveStage::Repairing, Stage::PostProcessing),
            (LiveStage::Extracting, Stage::PostProcessing),
            (LiveStage::Moving, Stage::PostProcessing),
            (LiveStage::Running, Stage::PostProcessing),
        ] {
            let progress = live(true, 1, &[(1, stage, 10)]);
            assert_eq!(
                stage_of(&active(1), &progress, false),
                Some(expected),
                "{stage:?}"
            );
        }
    }

    #[test]
    fn a_job_in_its_server_step_is_post_processing_whether_or_not_the_engine_has_it() {
        let none = live(true, 0, &[]);
        assert_eq!(
            stage_of(&moving(1), &none, false),
            Some(Stage::PostProcessing)
        );
    }

    #[test]
    fn a_finished_job_is_in_no_stage() {
        let none = live(true, 0, &[]);
        assert_eq!(stage_of(&completed(1, "A"), &none, false), None);
        assert_eq!(stage_of(&failed(2, "gone"), &none, false), None);
    }

    #[test]
    fn every_stage_has_one_label_and_they_are_the_six_a_client_can_tell_apart() {
        let labels: Vec<&str> = Stage::ALL.iter().map(|stage| stage.label()).collect();
        assert_eq!(
            labels,
            [
                "grabbing",
                "queued",
                "held",
                "downloading",
                "post-processing",
                "paused"
            ]
        );
    }
}

mod the_queue {
    use super::*;

    #[test]
    fn the_jobs_are_counted_by_stage_and_the_bytes_left_are_those_the_queues_totals_count() {
        let mut paused = waiting(3);
        paused.paused = true;
        let mut forced_paused = waiting(4);
        forced_paused.paused = true;
        forced_paused.priority = Priority::Force;
        let rows = vec![
            active(1),
            waiting(2),
            paused,
            forced_paused,
            held(
                5,
                Hold::Servers {
                    since: sab_rows::at(0),
                    next_probe: sab_rows::at(60),
                },
            ),
            grabbing(6, 0, sab_rows::at(0)),
            moving(7),
        ];
        let progress = live(true, 250_000, &[(1, LiveStage::Downloading, 500_000)]);
        let queue = Queue::of(&rows, &progress, false);
        assert_eq!(queue.jobs.get(&Stage::Downloading), Some(&1));
        assert_eq!(queue.jobs.get(&Stage::Queued), Some(&1));
        assert_eq!(queue.jobs.get(&Stage::Paused), Some(&2));
        assert_eq!(queue.jobs.get(&Stage::Held), Some(&1));
        assert_eq!(queue.jobs.get(&Stage::Grabbing), Some(&1));
        assert_eq!(queue.jobs.get(&Stage::PostProcessing), Some(&1));
        assert_eq!(queue.speed, 250_000);
        assert!(!queue.paused);
        // Each job is 1,500,000 bytes. Counted: the running job with 500,000 done, the waiting
        // one, the held one, and the paused one that is Force; not the one that is only paused,
        // not the link being fetched (it has no size), not the job in its server step (it is in
        // history's list).
        assert_eq!(
            queue.bytes_remaining,
            1_000_000 + 1_500_000 + 1_500_000 + 1_500_000
        );
    }

    #[test]
    fn the_queues_pause_is_carried_and_changes_no_count_of_a_waiting_job() {
        let rows = vec![waiting(1), waiting(2)];
        let queue = Queue::of(&rows, &live(true, 0, &[]), true);
        assert!(queue.paused);
        assert_eq!(queue.jobs.get(&Stage::Queued), Some(&2));
    }

    #[test]
    fn no_job_is_no_count_and_no_bytes() {
        let queue = Queue::of(&[], &live(false, 0, &[]), false);
        assert!(queue.jobs.values().all(|count| *count == 0));
        assert_eq!(queue.bytes_remaining, 0);
    }

    #[test]
    fn a_job_that_ran_and_stopped_keeps_the_bytes_it_had_and_the_total_never_goes_negative() {
        let mut row = waiting(1);
        row.bytes_done = 2_000_000;
        let queue = Queue::of(&[row], &live(true, 0, &[]), false);
        assert_eq!(queue.bytes_remaining, 0);
    }
}

mod the_text {
    use super::*;

    /// The metrics a scrape has, in order, and what each is.
    const FAMILIES: [(&str, &str); 12] = [
        ("fusenet_build_info", "gauge"),
        ("fusenet_uptime_seconds", "gauge"),
        ("fusenet_queue_jobs", "gauge"),
        ("fusenet_queue_paused", "gauge"),
        ("fusenet_download_speed_bytes_per_second", "gauge"),
        ("fusenet_queue_bytes_remaining", "gauge"),
        ("fusenet_history_jobs", "gauge"),
        ("fusenet_server_bytes_total", "counter"),
        ("fusenet_server_articles_total", "counter"),
        ("fusenet_server_day_bytes", "gauge"),
        ("fusenet_indexer_grabs_total", "counter"),
        ("fusenet_indexer_cache_bytes", "gauge"),
    ];

    #[test]
    fn the_content_type_is_the_one_of_format_0_0_4() {
        assert_eq!(CONTENT_TYPE, "text/plain; version=0.0.4; charset=utf-8");
    }

    #[test]
    fn a_server_with_nothing_to_say_still_declares_every_metric_once_with_help_and_type() {
        let found = exposition(&numbers());
        let families: Vec<(&str, &str)> = found
            .families
            .iter()
            .map(|family| (family.name.as_str(), family.kind.as_str()))
            .collect();
        assert_eq!(families, FAMILIES);
        for family in &found.families {
            assert!(family.help.len() > 10, "{family:?}");
            assert!(!family.help.contains('\n'), "{family:?}");
        }
    }

    #[test]
    fn the_numbers_without_labels_are_the_numbers_given() {
        let mut given = numbers();
        given.queue.paused = true;
        given.queue.speed = 7_654_321;
        given.queue.bytes_remaining = 987_654_321_000;
        let found = exposition(&given);
        assert_eq!(
            found.value("fusenet_build_info", &[("version", "1.2.3")]),
            Some(1.0)
        );
        assert_eq!(found.value("fusenet_uptime_seconds", &[]), Some(12.5));
        assert_eq!(found.value("fusenet_queue_paused", &[]), Some(1.0));
        assert_eq!(
            found.value("fusenet_download_speed_bytes_per_second", &[]),
            Some(7_654_321.0)
        );
        assert_eq!(
            found.value("fusenet_queue_bytes_remaining", &[]),
            Some(987_654_321_000.0)
        );
        given.queue.paused = false;
        assert_eq!(
            exposition(&given).value("fusenet_queue_paused", &[]),
            Some(0.0)
        );
    }

    #[test]
    fn the_indexer_caches_are_one_series_each_with_the_bytes_given() {
        let mut given = numbers();
        let found = exposition(&given);
        assert_eq!(
            found.label_values("fusenet_indexer_cache_bytes", "cache"),
            ["responses", "searches"]
        );
        given.cached = CachedBytes {
            responses: 8 << 20,
            searches: 123_456,
        };
        let found = exposition(&given);
        assert_eq!(
            found.value("fusenet_indexer_cache_bytes", &[("cache", "responses")]),
            Some(8_388_608.0)
        );
        assert_eq!(
            found.value("fusenet_indexer_cache_bytes", &[("cache", "searches")]),
            Some(123_456.0)
        );
    }

    #[test]
    fn every_stage_has_a_series_even_at_zero_and_history_has_both_outcomes() {
        let mut given = numbers();
        given.queue.jobs = BTreeMap::from([(Stage::Queued, 4), (Stage::Held, 1)]);
        given.completed = 11;
        given.failed = 2;
        let found = exposition(&given);
        let states = found.label_values("fusenet_queue_jobs", "state");
        assert_eq!(
            states,
            [
                "grabbing",
                "queued",
                "held",
                "downloading",
                "post-processing",
                "paused"
            ]
        );
        for (state, count) in [
            ("queued", 4.0),
            ("held", 1.0),
            ("paused", 0.0),
            ("downloading", 0.0),
        ] {
            assert_eq!(
                found.value("fusenet_queue_jobs", &[("state", state)]),
                Some(count),
                "{state}"
            );
        }
        assert_eq!(
            found.value("fusenet_history_jobs", &[("outcome", "completed")]),
            Some(11.0)
        );
        assert_eq!(
            found.value("fusenet_history_jobs", &[("outcome", "failed")]),
            Some(2.0)
        );
        assert_eq!(found.series("fusenet_history_jobs").len(), 2);
    }

    #[test]
    fn the_counters_of_a_server_are_the_sums_of_its_days_and_the_two_article_counts_are_tried_and_ok()
     {
        let mut given = numbers();
        given.days = vec![
            day("news", "2026-12-01", 1_000, 10, 9),
            day("news", "2026-12-02", 2_000, 20, 15),
            day("backup", "2026-12-02", 500, 5, 5),
        ];
        let found = exposition(&given);
        assert_eq!(
            found.value("fusenet_server_bytes_total", &[("server", "news")]),
            Some(3_000.0)
        );
        assert_eq!(
            found.value("fusenet_server_bytes_total", &[("server", "backup")]),
            Some(500.0)
        );
        let articles = |server, result| {
            found.value(
                "fusenet_server_articles_total",
                &[("server", server), ("result", result)],
            )
        };
        assert_eq!(articles("news", "requested"), Some(30.0));
        assert_eq!(articles("news", "received"), Some(24.0));
        assert_eq!(articles("backup", "requested"), Some(5.0));
        assert_eq!(articles("backup", "received"), Some(5.0));
        assert_eq!(found.series("fusenet_server_articles_total").len(), 4);
    }

    #[test]
    fn a_configured_server_that_has_sent_nothing_is_at_zero_and_one_the_settings_no_longer_name_still_counts()
     {
        let mut given = numbers();
        given.servers = vec!["news".to_owned(), "quiet".to_owned()];
        given.days = vec![
            day("news", "2026-12-01", 100, 2, 1),
            day("removed", "2026-11-30", 40, 1, 1),
        ];
        let found = exposition(&given);
        assert_eq!(
            found.value("fusenet_server_bytes_total", &[("server", "quiet")]),
            Some(0.0)
        );
        assert_eq!(
            found.value("fusenet_server_bytes_total", &[("server", "removed")]),
            Some(40.0)
        );
        assert_eq!(
            found.value(
                "fusenet_server_articles_total",
                &[("server", "quiet"), ("result", "received")]
            ),
            Some(0.0)
        );
        assert_eq!(
            found.series("fusenet_server_day_bytes").len(),
            2,
            "a day series only where there is a row"
        );
    }

    #[test]
    fn two_servers_with_one_name_are_one_series_with_the_sum() {
        let mut given = numbers();
        given.servers = vec!["news".to_owned(), "news".to_owned()];
        given.days = vec![day("news", "2026-12-01", 100, 2, 1)];
        given.indexers = vec![
            IndexerGrabs {
                name: "Same".into(),
                grabs: 2,
            },
            IndexerGrabs {
                name: "Same".into(),
                grabs: 3,
            },
        ];
        let found = exposition(&given);
        assert_eq!(found.series("fusenet_server_bytes_total").len(), 1);
        assert_eq!(
            found.value("fusenet_server_bytes_total", &[("server", "news")]),
            Some(100.0)
        );
        assert_eq!(found.series("fusenet_indexer_grabs_total").len(), 1);
        assert_eq!(
            found.value("fusenet_indexer_grabs_total", &[("indexer", "Same")]),
            Some(5.0)
        );
    }

    #[test]
    fn the_day_series_are_the_seven_newest_days_that_have_a_row_and_never_more() {
        let mut given = numbers();
        // Ten days, with a gap: the 3rd and the 4th have no row for either server.
        let days = [
            "2026-11-20",
            "2026-11-21",
            "2026-11-24",
            "2026-11-25",
            "2026-11-26",
            "2026-11-27",
            "2026-11-28",
            "2026-11-29",
            "2026-11-30",
            "2026-12-01",
        ];
        for (n, d) in days.iter().enumerate() {
            given.days.push(day("news", d, 100 + n as u64, 1, 1));
            if n % 2 == 0 {
                given.days.push(day("backup", d, 10 + n as u64, 1, 1));
            }
        }
        let found = exposition(&given);
        let mut seen: Vec<String> = found.label_values("fusenet_server_day_bytes", "day");
        seen.sort();
        seen.dedup();
        assert_eq!(seen, &days[3..], "the seven newest");
        assert_eq!(seen.len(), DAYS);
        assert_eq!(
            found.value(
                "fusenet_server_day_bytes",
                &[("server", "news"), ("day", "2026-12-01")]
            ),
            Some(109.0)
        );
        assert_eq!(
            found.value(
                "fusenet_server_day_bytes",
                &[("server", "backup"), ("day", "2026-11-29")]
            ),
            None,
            "backup has no row that day"
        );
        assert_eq!(
            found.value(
                "fusenet_server_day_bytes",
                &[("server", "backup"), ("day", "2026-11-28")]
            ),
            Some(16.0)
        );
        // The counters still count every day.
        let all: u64 = (0..10).map(|n| 100 + n).sum();
        assert_eq!(
            found.value("fusenet_server_bytes_total", &[("server", "news")]),
            Some(all as f64)
        );
    }

    #[test]
    fn the_series_are_bounded_by_seven_days_times_servers_whatever_the_history() {
        let mut given = numbers();
        for server in 0..40 {
            for d in 1..=30 {
                given.days.push(day(
                    &format!("server-{server}"),
                    &format!("2026-11-{d:02}"),
                    1,
                    1,
                    1,
                ));
            }
        }
        let found = exposition(&given);
        assert_eq!(found.series("fusenet_server_day_bytes").len(), 40 * DAYS);
        assert_eq!(found.series("fusenet_server_bytes_total").len(), 40);
        assert_eq!(found.series("fusenet_server_articles_total").len(), 80);
    }

    #[test]
    fn an_indexer_listed_with_no_grab_is_at_zero() {
        let mut given = numbers();
        given.indexers = vec![
            IndexerGrabs {
                name: "Fake".into(),
                grabs: 0,
            },
            IndexerGrabs {
                name: "Other".into(),
                grabs: 9,
            },
        ];
        let found = exposition(&given);
        assert_eq!(
            found.value("fusenet_indexer_grabs_total", &[("indexer", "Fake")]),
            Some(0.0)
        );
        assert_eq!(
            found.value("fusenet_indexer_grabs_total", &[("indexer", "Other")]),
            Some(9.0)
        );
    }

    #[test]
    fn a_count_that_is_too_big_for_a_float_is_written_in_full_and_a_sum_stops_at_the_largest_count()
    {
        let mut given = numbers();
        given.queue.bytes_remaining = 9_007_199_254_740_993;
        given.days = vec![
            day("big", "2026-12-01", u64::MAX, u64::MAX, u64::MAX),
            day("big", "2026-12-02", u64::MAX, 1, 1),
        ];
        let text = render(&given);
        assert!(
            text.contains("fusenet_queue_bytes_remaining 9007199254740993\n"),
            "{text}"
        );
        assert!(
            text.contains("fusenet_server_bytes_total{server=\"big\"} 18446744073709551615\n"),
            "{text}"
        );
        Exposition::parse(&text).unwrap();
    }

    #[test]
    fn the_uptime_is_a_finite_number_of_seconds_with_millisecond_precision() {
        let mut given = numbers();
        for (uptime, text) in [
            (Duration::ZERO, "fusenet_uptime_seconds 0.000\n"),
            (Duration::from_millis(1), "fusenet_uptime_seconds 0.001\n"),
            (
                Duration::from_secs(86_400 * 400),
                "fusenet_uptime_seconds 34560000.000\n",
            ),
            (
                Duration::MAX,
                "fusenet_uptime_seconds 18446744073709551616.000\n",
            ),
        ] {
            given.uptime = uptime;
            let rendered = render(&given);
            assert!(rendered.contains(text), "{uptime:?}: {rendered}");
            Exposition::parse(&rendered).unwrap();
        }
    }

    #[test]
    fn the_same_numbers_are_the_same_text_whatever_order_they_came_in() {
        let mut one = numbers();
        one.servers = vec!["b".into(), "a".into()];
        one.days = vec![
            day("b", "2026-12-01", 1, 1, 1),
            day("a", "2026-12-02", 2, 2, 2),
        ];
        one.indexers = vec![
            IndexerGrabs {
                name: "y".into(),
                grabs: 1,
            },
            IndexerGrabs {
                name: "x".into(),
                grabs: 2,
            },
        ];
        let mut two = one.clone();
        two.servers.reverse();
        two.days.reverse();
        two.indexers.reverse();
        assert_eq!(render(&one), render(&two));
        assert_eq!(render(&one), render(&one));
    }
}

mod hostile_names {
    use super::*;

    /// A name is text from a file the operator wrote and a UI will edit. None of these may end a
    /// line, close a label, or write a series of its own.
    const NAMES: [&str; 16] = [
        "plain",
        "with space",
        "quo\"te",
        "back\\slash",
        "new\nline",
        "trail\\",
        "\\\"\n",
        "\"} 1\nfusenet_evil 1\n# TYPE evil gauge\n",
        "} {",
        "a,b=c",
        "# HELP x y",
        "ünïcödé 日本語 🚀",
        "\u{202e}rtl",
        "tab\there",
        "carriage\rreturn",
        "",
    ];

    fn loaded(names: &[&str]) -> Numbers {
        let mut given = numbers();
        given.servers = names.iter().map(|name| (*name).to_owned()).collect();
        given.days = names
            .iter()
            .map(|name| day(name, "2026-12-01", 7, 3, 2))
            .collect();
        given.indexers = names
            .iter()
            .map(|name| IndexerGrabs {
                name: (*name).to_owned(),
                grabs: 4,
            })
            .collect();
        given
    }

    #[test]
    fn every_name_comes_back_from_the_strict_reader_exactly_as_it_went_in() {
        let given = loaded(&NAMES);
        let found = exposition(&given);
        let mut expected: Vec<String> = NAMES.iter().map(|name| (*name).to_owned()).collect();
        expected.sort();
        for (metric, label) in [
            ("fusenet_server_bytes_total", "server"),
            ("fusenet_server_day_bytes", "server"),
            ("fusenet_indexer_grabs_total", "indexer"),
        ] {
            let mut got = found.label_values(metric, label);
            got.sort();
            assert_eq!(got, expected, "{metric}");
        }
    }

    #[test]
    fn a_name_cannot_add_a_metric_a_series_or_a_line_of_its_own() {
        let given = loaded(&NAMES);
        let text = render(&given);
        let found = Exposition::parse(&text).unwrap();
        let names: Vec<&str> = found.names();
        assert_eq!(names.len(), 12);
        assert!(names.iter().all(|name| name.starts_with("fusenet_")));
        assert!(!text.lines().any(|line| line.starts_with("fusenet_evil")));
        assert!(!text.lines().any(|line| line.starts_with("# TYPE evil")));
        // Every sample line of the server counter is one line, however many newlines its name had.
        let lines = text
            .lines()
            .filter(|line| line.starts_with("fusenet_server_bytes_total{"))
            .count();
        assert_eq!(lines, NAMES.len());
    }

    #[test]
    fn a_very_long_name_is_one_series_and_does_not_break_the_line() {
        let long = "x\"\\\n".repeat(20_000);
        let given = loaded(&[long.as_str()]);
        let found = exposition(&given);
        assert_eq!(
            found.label_values("fusenet_server_bytes_total", "server"),
            std::slice::from_ref(&long)
        );
    }

    #[test]
    fn the_version_is_a_label_too_and_is_escaped_the_same_way() {
        let mut given = numbers();
        given.version = "1.0\"-\\rc\n1";
        let found = exposition(&given);
        assert_eq!(
            found.label_values("fusenet_build_info", "version"),
            ["1.0\"-\\rc\n1"]
        );
    }

    #[test]
    fn nothing_but_names_and_numbers_is_in_the_text() {
        // No path, no key, no job name: the numbers in a scrape have no field that holds one.
        let text = render(&loaded(&["news"]));
        for forbidden in ["/", "apikey", "password", "SABnzbd_nzo_"] {
            assert!(
                !text
                    .lines()
                    .filter(|l| !l.starts_with('#'))
                    .any(|l| l.contains(forbidden)),
                "{forbidden}: {text}"
            );
        }
    }
}
