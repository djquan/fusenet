//! An NZB that lists an absurd size for one article, here a petabyte, while the article itself
//! is ordinary. The size is a hint: it must not stretch the article's deadline, its charge
//! against the speed limit, or the progress total.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::time::{Duration, Instant};

use fusenet::{ByteRate, Config, Engine, MissingReason, Tuning};
use fusenet_testserver::{ArticleSource, Faults};
use support::*;

const ABSURD: u64 = 1_000_000_000_000_000;

const MIB: usize = 1024 * 1024;

/// The NZB with `bytes` of the segment whose message-id is `id` replaced.
fn listing(nzb: &[u8], id: &str, bytes: u64) -> Vec<u8> {
    let text = String::from_utf8(nzb.to_vec()).unwrap();
    let line = text
        .lines()
        .find(|line| line.contains("<segment ") && line.contains(&format!(">{id}<")))
        .unwrap();
    let start = line.find("bytes=\"").unwrap() + "bytes=\"".len();
    let end = start + line[start..].find('"').unwrap();
    let absurd = format!("{}{bytes}{}", &line[..start], &line[end..]);
    text.replacen(line, &absurd, 1).into_bytes()
}

async fn run_nzb(farm: &Farm, nzb: Vec<u8>) -> Outcome {
    let handle = farm.engine.submit(nzb, farm.options()).await.unwrap();
    let events = handle.events();
    let result = patiently(handle.wait()).await;
    (result, drain(events).await)
}

/// The limiter charges an article when it starts, so while one charged a petabyte is in flight no
/// other connection is given work.
#[tokio::test]
async fn an_absurd_listed_size_does_not_hold_up_a_rate_limited_job() {
    let source = files_source(&[("a.bin", 4 * MIB)], 512 * 1024);
    let paced = Faults {
        slow_bytes_per_sec: Some(256 * 1024),
        ..Faults::default()
    };
    let mut farm = Farm::start(source, vec![paced], 8, Tuning::quick()).await;
    let mut server = fusenet::ServerConfig::new("127.0.0.1", farm.servers[0].addr().port());
    server.tls = fusenet::TlsMode::None;
    server.credentials = Some(fusenet::Credentials::new(USER, PASSWORD));
    server.max_connections = 8;
    let mut config = Config::new(vec![server], farm.scratch.work());
    config.rate_limit = ByteRate::new(4 * MIB as u64);
    config.tuning = Tuning::quick();
    farm.engine = Engine::new(config).unwrap();

    let first = farm.ids_of(0)[0].clone();
    let started = Instant::now();
    let report = run_nzb(&farm, listing(&farm.nzb(), &first, ABSURD))
        .await
        .0
        .unwrap();
    let took = started.elapsed();
    let stats = farm.servers[0].stats();
    assert_eq!(stats.body_order[0], first);
    let held = stats.body_times[1] - stats.body_times[0];
    println!("rate limited, absurd first article: second asked {held:?} after it, job {took:?}");
    assert!(report.missing.is_empty());
    farm.assert_identical();
    assert!(
        held < Duration::from_millis(500),
        "the second article waited {held:?} for the first, a 2 s fetch"
    );
}

#[tokio::test]
async fn an_article_listed_absurdly_large_is_still_cut_off_at_an_ordinary_deadline() {
    let source = files_source(&[("a.bin", 60_000)], 20_000);
    let drip = Faults {
        slow_bytes_per_sec: Some(500),
        ..Faults::default()
    };
    let mut strict = Tuning::quick();
    strict.backoff_initial = Duration::from_millis(10);
    strict.backoff_max = Duration::from_millis(40);
    strict.penalty_after = 1000;
    strict.read_idle_timeout = Duration::from_secs(5);
    strict.article_deadline_floor = Duration::from_millis(400);
    strict.stall_limit = Duration::from_secs(120);
    let farm = Farm::start(source, vec![drip], 3, strict).await;
    let stretched = farm.ids_of(0)[1].clone();

    let started = Instant::now();
    let result = run_nzb(&farm, listing(&farm.nzb(), &stretched, ABSURD))
        .await
        .0;
    let took = started.elapsed();
    println!("dripping server, absurd article: {took:?}, {result:?}");
    let report = result.unwrap();
    assert_eq!(report.missing.len(), 3, "{:?}", report.missing);
    assert!(
        report
            .missing
            .iter()
            .all(|missing| missing.reason == MissingReason::ServerFailed)
    );
    assert_eq!(
        farm.asked(0, &stretched),
        4,
        "cut off at the deadline each time"
    );
    assert!(took < Duration::from_secs(10), "{took:?}");
}

#[tokio::test]
async fn the_progress_total_is_never_inflated_by_an_absurd_listed_size() {
    let source: ArticleSource = files_source(&[("a.bin", 400_000), ("b.bin", 80_000)], 40_000);
    let slow = Faults {
        slow_bytes_per_sec: Some(400_000),
        ..Faults::default()
    };
    let farm = Farm::start(source, vec![slow], 1, Tuning::quick()).await;
    let late = farm.ids_of(1)[0].clone();
    let real = 480_000u64;

    let handle = farm
        .engine
        .submit(listing(&farm.nzb(), &late, ABSURD), farm.options())
        .await
        .unwrap();
    let mut progress = handle.progress();
    let events = handle.events();
    let started = Instant::now();
    let mut worst = progress.borrow().bytes_total;
    let mut inflated_for = Duration::ZERO;
    let ended = patiently(async {
        loop {
            let total = progress.borrow_and_update().bytes_total;
            worst = worst.max(total);
            if total > 2 * real {
                inflated_for = started.elapsed();
            }
            if progress.changed().await.is_err() {
                break;
            }
        }
    });
    let (_, result) = tokio::join!(ended, patiently(handle.wait()));
    drain(events).await;
    println!("progress total: worst {worst}, inflated for {inflated_for:?}");
    assert!(result.unwrap().missing.is_empty());
    farm.assert_identical();
    assert!(
        worst <= 2 * real,
        "the total reached {worst} for {real} bytes and stayed there {inflated_for:?}"
    );
}
