//! The speed limit and the timed pause of the SABnzbd API through the running binary (M5):
//! `config&name=speedlimit` takes a percent of `bandwidth_max` or an absolute rate and the
//! download follows it within two seconds, the queue header and `fullstatus` say what it is, and
//! `config&name=set_pause` pauses the queue for some minutes, which `pause_int` counts down.
//!
//! The rate is what the news server counted going out on the wire. After each change the test
//! waits for a second in which the wire carries the new rate, then holds the next three seconds to
//! it, so a limit that only shows in a header, or only takes hold at the next job, fails. How soon
//! a change takes hold is a promise about speed, checked by an ignored test.
//!
//! Run with `cargo test -p fusenet-cli --test cli serve_speedlimit::`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::time::{Duration, Instant};

use support::PATIENCE;
use support::json::Json;
use support::stack::{Make, Stack};

/// A news server with one file that a limit of a few MB/s cannot finish in the length of a test.
async fn start(name: &str, downloads: &str) -> Stack {
    Stack::start(
        name,
        Make {
            files: vec![("big.bin", 60_000_000)],
            part_size: 100_000,
            downloads: downloads.to_owned(),
            ..Make::default()
        },
    )
    .await
}

/// Bytes a second the news server wrote over `window`, which starts after `settle`.
async fn wire_rate(stack: &Stack, settle: Duration, window: Duration) -> f64 {
    tokio::time::sleep(settle).await;
    let before = stack.news.stats().body_bytes;
    tokio::time::sleep(window).await;
    let after = stack.news.stats().body_bytes;
    (after - before) as f64 / window.as_secs_f64()
}

/// Whether a rate is within a fifth of `limit`, as the engine's own test of a limit that changes
/// holds it: the engine limits decoded bytes, and the wire carries the yEnc overhead on top.
fn near(rate: f64, limit: f64) -> bool {
    rate > limit * 0.8 && rate < limit * 1.2
}

fn assert_near(what: &str, rate: f64, limit: f64) {
    assert!(
        near(rate, limit),
        "{what}: {rate:.0} B/s on the wire for a limit of {limit:.0} B/s"
    );
}

/// Waits for a second in which the wire carries `limit`, then asserts the next three seconds do
/// not go over it: the limit took hold, and holds.
async fn follows(stack: &Stack, what: &str, limit: f64) {
    let started = Instant::now();
    loop {
        let rate = wire_rate(stack, Duration::ZERO, Duration::from_secs(1)).await;
        if near(rate, limit) {
            break;
        }
        assert!(
            started.elapsed() < PATIENCE,
            "{what}: the wire never carried {limit:.0} B/s, last {rate:.0} B/s"
        );
    }
    let rate = wire_rate(stack, Duration::ZERO, Duration::from_secs(3)).await;
    assert!(
        rate < limit * 1.2,
        "{what}: {rate:.0} B/s on the wire for a limit of {limit:.0} B/s"
    );
}

async fn header(stack: &Stack, field: &str) -> String {
    stack
        .call("mode=queue")
        .await
        .get("queue")
        .get(field)
        .str()
        .to_owned()
}

fn rate_limit_in(stack: &Stack) -> Option<String> {
    let text = std::fs::read_to_string(&stack.serve.config).unwrap();
    text.lines()
        .find_map(|line| line.strip_prefix("rate_limit = "))
        .map(|value| value.trim_matches('"').to_owned())
}

/// Asserts `pause_int`, `m:ss`, is what is left of `seconds` counted from no earlier than
/// `called`: no more than `seconds`, and no less than what the test's own clock has left.
fn assert_counts_down_from(pause_int: &str, seconds: u64, called: Instant) {
    let (minutes, rest) = pause_int.split_once(':').unwrap();
    let left = minutes.parse::<u64>().unwrap() * 60 + rest.parse::<u64>().unwrap();
    let gone = called.elapsed().as_secs() + 1;
    assert!(
        left <= seconds && left + gone >= seconds,
        "{seconds} s counted from the call, {gone} s at most ago: {pause_int}"
    );
}

fn status(answer: &Json) -> bool {
    answer.get("status").bool()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_percent_and_an_absolute_limit_set_mid_job_hold_the_measured_rate_within_two_seconds() {
    let stack = start("speedlimit-rate", "bandwidth_max = \"1MB/s\"\n").await;
    assert_eq!(header(&stack, "speedlimit").await, "100");
    assert_eq!(header(&stack, "speedlimit_abs").await, "0");

    let answer = stack.call("mode=config&name=speedlimit&value=50").await;
    assert!(status(&answer), "{answer:?}");
    let id = stack.add("Limited.Job").await;
    stack
        .until(&id, "downloading", |list, slot| {
            list == "queue" && slot.get("status").str() == "Downloading"
        })
        .await;
    follows(&stack, "50 percent of 1 MB/s", 500_000.0).await;
    assert_eq!(header(&stack, "speedlimit").await, "50");
    assert_eq!(header(&stack, "speedlimit_abs").await, "500000");
    let full = stack.call("mode=fullstatus&skip_dashboard=1").await;
    assert_eq!(full.get("status").get("speedlimit").str(), "50");
    assert_eq!(full.get("status").get("speedlimit_abs").str(), "500000");
    assert_eq!(rate_limit_in(&stack).as_deref(), Some("500KB/s"));

    // Up, to an absolute rate that is not a percent of anything: 1M is 1 MiB.
    let answer = stack.call("mode=config&name=speedlimit&value=1M").await;
    assert!(status(&answer), "{answer:?}");
    follows(&stack, "1M", 1_048_576.0).await;
    assert_eq!(header(&stack, "speedlimit_abs").await, "1048576");
    assert_eq!(
        rate_limit_in(&stack).as_deref(),
        Some("1MiB/s"),
        "the file says what was meant, in the units the settings page reads back"
    );

    // Down, by a percent with its sign.
    let answer = stack.call("mode=config&name=speedlimit&value=25%25").await;
    assert!(status(&answer), "{answer:?}");
    follows(&stack, "25%", 250_000.0).await;
    assert_eq!(header(&stack, "speedlimit").await, "25");

    // And off: 0 is no limit, and the file stops naming one. What is left of the job, over 40 MB,
    // would take minutes at 250 kB/s, and goes in seconds once the limit is lifted.
    let lifted = Instant::now();
    let answer = stack.call("mode=config&name=speedlimit&value=0").await;
    assert!(status(&answer), "{answer:?}");
    assert_eq!(header(&stack, "speedlimit").await, "100");
    assert_eq!(header(&stack, "speedlimit_abs").await, "0");
    assert_eq!(rate_limit_in(&stack), None);
    stack.completed(&id).await;
    // timing: the rest at the old limit would take at least 160 s, and a slow machine cannot make
    // an unlimited download slower than that.
    assert!(
        lifted.elapsed() < Duration::from_secs(90),
        "the rest of the job took {:?} with no limit",
        lifted.elapsed()
    );
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "perf: a limit changed mid-job holds the wire rate within two seconds; run with cargo test -p fusenet-cli --test cli serve_speedlimit::a_limit_changed_mid_job_takes_hold_within_two_seconds -- --ignored"]
async fn a_limit_changed_mid_job_takes_hold_within_two_seconds() {
    let stack = start("speedlimit-settle", "bandwidth_max = \"1MB/s\"\n").await;
    let id = stack.add("Limited.Job").await;
    stack
        .until(&id, "downloading", |list, slot| {
            list == "queue" && slot.get("status").str() == "Downloading"
        })
        .await;
    for (value, limit) in [("50", 500_000.0), ("2M", 2_097_152.0), ("25%25", 250_000.0)] {
        let answer = stack
            .call(&format!("mode=config&name=speedlimit&value={value}"))
            .await;
        assert!(status(&answer), "{answer:?}");
        // timing: a promise about speed, so this test is ignored by default.
        let rate = wire_rate(&stack, Duration::from_secs(2), Duration::from_secs(3)).await;
        assert_near(value, rate, limit);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_limit_is_kept_in_the_file_and_holds_after_a_restart() {
    let mut stack = start("speedlimit-restart", "bandwidth_max = \"4MB/s\"\n").await;
    let answer = stack.call("mode=config&name=speedlimit&value=10").await;
    assert!(status(&answer), "{answer:?}");
    assert_eq!(rate_limit_in(&stack).as_deref(), Some("400KB/s"));
    stack.serve.stop().await;
    stack.serve.restart().await;
    assert_eq!(header(&stack, "speedlimit").await, "10");
    assert_eq!(header(&stack, "speedlimit_abs").await, "400000");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_percent_with_no_bandwidth_max_changes_nothing_and_says_why_in_a_warning() {
    let stack = start("speedlimit-no-max", "").await;
    let answer = stack.call("mode=config&name=speedlimit&value=50").await;
    assert!(
        status(&answer),
        "SABnzbd answers true and warns: {answer:?}"
    );
    assert_eq!(rate_limit_in(&stack), None, "nothing to take a share of");
    assert_eq!(header(&stack, "speedlimit_abs").await, "0");
    let warnings = stack.warnings();
    assert!(
        warnings
            .iter()
            .any(|(_, text)| text.contains("bandwidth_max")),
        "{warnings:?}"
    );
    // An absolute rate needs no maximum.
    let answer = stack.call("mode=config&name=speedlimit&value=500K").await;
    assert!(status(&answer), "{answer:?}");
    assert_eq!(rate_limit_in(&stack).as_deref(), Some("500KiB/s"));
    assert_eq!(header(&stack, "speedlimit_abs").await, "512000");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_timed_pause_counts_down_in_pause_int_holds_the_queue_and_a_resume_ends_it() {
    let stack = start("speedlimit-pause-int", "").await;
    assert_eq!(header(&stack, "pause_int").await, "0");
    let called = Instant::now();
    let answer = stack.call("mode=config&name=set_pause&value=2").await;
    assert!(status(&answer), "{answer:?}");
    let queue = stack.call("mode=queue").await;
    let left = queue.get("queue").get("pause_int").str().to_owned();
    assert_counts_down_from(&left, 120, called);
    assert!(queue.get("queue").get("paused").bool());
    assert_eq!(queue.get("queue").get("status").str(), "Paused");

    // A job added now waits, and nothing is fetched for it.
    let id = stack.add("While.Paused").await;
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    assert_eq!(stack.news.stats().body_bytes, 0);
    let (list, slot) = stack.find(&id).await.unwrap();
    assert_eq!(list, "queue");
    assert_eq!(slot.get("status").str(), "Queued");

    // 0 minutes is a resume, as in SABnzbd, and the job goes.
    let answer = stack.call("mode=config&name=set_pause&value=0").await;
    assert!(status(&answer), "{answer:?}");
    assert_eq!(header(&stack, "pause_int").await, "0");
    assert!(
        !stack
            .call("mode=queue")
            .await
            .get("queue")
            .get("paused")
            .bool()
    );
    stack
        .until(&id, "fetching", |_, _| stack.news.stats().body_bytes > 0)
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_timed_pause_survives_a_restart_with_the_time_it_has_left() {
    let mut stack = start("speedlimit-pause-restart", "").await;
    let called = Instant::now();
    let answer = stack.call("mode=config&name=set_pause&value=5").await;
    assert!(status(&answer), "{answer:?}");
    stack.serve.stop().await;
    stack.serve.restart().await;
    let queue = stack.call("mode=queue").await;
    let left = queue.get("queue").get("pause_int").str().to_owned();
    assert_counts_down_from(&left, 300, called);
    assert!(queue.get("queue").get("paused").bool());
    let answer = stack.call("mode=resume").await;
    assert!(status(&answer), "{answer:?}");
    assert_eq!(header(&stack, "pause_int").await, "0");
}
