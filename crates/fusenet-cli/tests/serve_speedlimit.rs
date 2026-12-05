//! The speed limit and the timed pause of the SABnzbd API through the running binary (M5):
//! `config&name=speedlimit` takes a percent of `bandwidth_max` or an absolute rate and the
//! download follows it within two seconds, the queue header and `fullstatus` say what it is, and
//! `config&name=set_pause` pauses the queue for some minutes, which `pause_int` counts down.
//!
//! The rate is what the news server counted going out on the wire, over a window that starts two
//! seconds after the change, so a limit that only shows in a header, or only takes hold at the
//! next job, fails.
//!
//! Run with `cargo test -p fusenet-cli --test cli serve_speedlimit::`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::time::{Duration, Instant};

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

/// Asserts a rate is within a fifth of `limit`, as the engine's own test of a limit that changes
/// holds it: the engine limits decoded bytes, and the wire carries the yEnc overhead on top.
fn assert_near(what: &str, rate: f64, limit: f64) {
    assert!(
        rate > limit * 0.8 && rate < limit * 1.2,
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
    assert_near(
        "50 percent of 1 MB/s",
        wire_rate(&stack, Duration::from_secs(2), Duration::from_secs(3)).await,
        500_000.0,
    );
    assert_eq!(header(&stack, "speedlimit").await, "50");
    assert_eq!(header(&stack, "speedlimit_abs").await, "500000");
    let full = stack.call("mode=fullstatus&skip_dashboard=1").await;
    assert_eq!(full.get("status").get("speedlimit").str(), "50");
    assert_eq!(full.get("status").get("speedlimit_abs").str(), "500000");
    assert_eq!(rate_limit_in(&stack).as_deref(), Some("500000"));

    // Up, to an absolute rate that is not a percent of anything: 2M is 2 MiB.
    let answer = stack.call("mode=config&name=speedlimit&value=2M").await;
    assert!(status(&answer), "{answer:?}");
    assert_near(
        "2M",
        wire_rate(&stack, Duration::from_secs(2), Duration::from_secs(3)).await,
        2_097_152.0,
    );
    assert_eq!(header(&stack, "speedlimit_abs").await, "2097152");

    // Down, by a percent with its sign.
    let answer = stack.call("mode=config&name=speedlimit&value=25%25").await;
    assert!(status(&answer), "{answer:?}");
    assert_near(
        "25%",
        wire_rate(&stack, Duration::from_secs(2), Duration::from_secs(3)).await,
        250_000.0,
    );
    assert_eq!(header(&stack, "speedlimit").await, "25");

    // And off: 0 is no limit, and the file stops naming one. What is left of the job would take
    // minutes at 250 kB/s, and goes in seconds once the limit is lifted.
    let lifted = Instant::now();
    let answer = stack.call("mode=config&name=speedlimit&value=0").await;
    assert!(status(&answer), "{answer:?}");
    assert_eq!(header(&stack, "speedlimit").await, "100");
    assert_eq!(header(&stack, "speedlimit_abs").await, "0");
    assert_eq!(rate_limit_in(&stack), None);
    stack.completed(&id).await;
    assert!(
        lifted.elapsed() < Duration::from_secs(30),
        "the rest of the job took {:?} with no limit",
        lifted.elapsed()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_limit_is_kept_in_the_file_and_holds_after_a_restart() {
    let mut stack = start("speedlimit-restart", "bandwidth_max = \"4MB/s\"\n").await;
    let answer = stack.call("mode=config&name=speedlimit&value=10").await;
    assert!(status(&answer), "{answer:?}");
    assert_eq!(rate_limit_in(&stack).as_deref(), Some("400000"));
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
    assert_eq!(rate_limit_in(&stack).as_deref(), Some("512000"));
    assert_eq!(header(&stack, "speedlimit_abs").await, "512000");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_timed_pause_counts_down_in_pause_int_holds_the_queue_and_a_resume_ends_it() {
    let stack = start("speedlimit-pause-int", "").await;
    assert_eq!(header(&stack, "pause_int").await, "0");
    let answer = stack.call("mode=config&name=set_pause&value=2").await;
    assert!(status(&answer), "{answer:?}");
    let queue = stack.call("mode=queue").await;
    let left = queue.get("queue").get("pause_int").str().to_owned();
    assert!(
        left == "2:00" || left == "1:59",
        "two minutes, counted from the call: {left}"
    );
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
    let answer = stack.call("mode=config&name=set_pause&value=5").await;
    assert!(status(&answer), "{answer:?}");
    stack.serve.stop().await;
    stack.serve.restart().await;
    let queue = stack.call("mode=queue").await;
    let left = queue.get("queue").get("pause_int").str().to_owned();
    assert!(
        left.starts_with("4:5") || left == "5:00",
        "five minutes minus the restart: {left}"
    );
    assert!(queue.get("queue").get("paused").bool());
    let answer = stack.call("mode=resume").await;
    assert!(status(&answer), "{answer:?}");
    assert_eq!(header(&stack, "pause_int").await, "0");
}
