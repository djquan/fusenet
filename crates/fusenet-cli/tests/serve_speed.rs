//! The speed the queue header reports (`kbpersec`), which the page, the SABnzbd API and the
//! metrics all read, through the running binary against a news server that paces what it sends.
//!
//! Each test asserts what it can count: the news server sends each session at most
//! [`PACE`] bytes a second, so the engine cannot fetch faster than [`CONNECTIONS`] times that, and
//! a speed above it is a wrong figure on any machine. A slow machine only fetches slower.
//!
//! Run with `cargo test -p fusenet-cli --test cli serve_speed::`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::time::{Duration, Instant};

use fusenet_testserver::Faults;
use support::PATIENCE;
use support::stack::{Make, Stack};

/// What the news server sends each session in a second.
const PACE: u64 = 100_000;
/// The connections the stack's server table gives the engine.
const CONNECTIONS: u64 = 4;
/// The size of an article. At [`PACE`] one takes a second to arrive, so the four connections land
/// their articles together, once a second.
const PART: usize = 100_000;
/// The length of the engine-wide window the header speed is measured over. An article lands whole
/// when its last byte comes, so the bytes counted in the window can hold one article per
/// connection that began before it.
const WINDOW_SECS: u64 = 10;

async fn start(name: &str, files: Vec<(&'static str, usize)>) -> Stack {
    Stack::start(
        name,
        Make {
            files,
            part_size: PART,
            faults: Faults {
                slow_bytes_per_sec: Some(PACE),
                ..Faults::default()
            },
            ..Make::default()
        },
    )
    .await
}

/// The header speed, in bytes a second.
async fn header_speed(stack: &Stack) -> f64 {
    let kib: f64 = stack
        .call("mode=queue")
        .await
        .get("queue")
        .get("kbpersec")
        .str()
        .parse()
        .unwrap();
    kib * 1024.0
}

#[tokio::test(flavor = "multi_thread")]
async fn the_header_speed_never_reads_above_what_the_news_server_can_send() {
    // 24 articles: six rounds of four, so about six seconds.
    let stack = start("speed-cap", vec![("paced.bin", 24 * PART)]).await;
    let id = stack.add("Paced.Job").await;
    let ceiling = CONNECTIONS * PACE + CONNECTIONS * PART as u64 / WINDOW_SECS;
    let started = Instant::now();
    let mut readings = Vec::new();
    while stack
        .find(&id)
        .await
        .is_some_and(|(list, _)| list == "queue")
    {
        readings.push(header_speed(&stack).await);
        assert!(
            started.elapsed() < PATIENCE,
            "the job never finished: {readings:?}"
        );
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    stack.completed(&id).await;
    assert!(
        readings.iter().any(|&speed| speed > 0.0),
        "the header never showed a speed: {readings:?}"
    );
    for speed in &readings {
        assert!(
            *speed <= ceiling as f64,
            "{speed:.0} B/s in the header, and the news server sends at most {} B/s: {readings:?}",
            CONNECTIONS * PACE
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_header_speed_does_not_drop_to_nothing_while_the_next_job_starts() {
    // Three rounds of articles for the first job, longer than the meter's warm-up, and a second
    // job whose articles the news server holds back: it has the slot and its connections, and
    // nothing to show for them yet.
    let stack = start(
        "speed-next-job",
        vec![("first.bin", 12 * PART), ("second.bin", 4 * PART)],
    )
    .await;
    let held: Vec<String> = (1..=stack.source.part_count(1).unwrap())
        .map(|part| stack.source.message_id(1, part))
        .collect();
    stack.news.set_faults(Faults {
        slow_bytes_per_sec: Some(PACE),
        hold: held.iter().cloned().collect(),
        ..Faults::default()
    });
    let first = stack.add_nzb("First.Job", &stack.nzb_of(0), "").await;
    let second = stack.add_nzb("Second.Job", &stack.nzb_of(1), "").await;
    let asked = || held.iter().any(|id| stack.news.stats().body_count(id) > 0);
    let started = Instant::now();
    while !asked() {
        assert!(
            started.elapsed() < PATIENCE,
            "the second job never asked for an article"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // The first job's bytes came moments ago, far inside the window, so the engine is still
    // fetching at that speed, as far as anyone can tell.
    let speed = header_speed(&stack).await;
    assert!(
        speed > 0.0,
        "the header reads {speed} B/s while the second job starts"
    );
    let (list, slot) = stack.find(&second).await.unwrap();
    assert_eq!((list, slot.get("status").str()), ("queue", "Downloading"));

    stack.news.set_faults(Faults {
        slow_bytes_per_sec: Some(PACE),
        ..Faults::default()
    });
    stack.completed(&first).await;
    stack.completed(&second).await;
}
