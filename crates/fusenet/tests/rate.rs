//! The speed limit, held against the clock.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::time::{Duration, Instant};

use fusenet::{ByteRate, Config, Engine, JobOptions, JobState, PostProcess, Tuning};
use fusenet_testserver::{ArticleSource, Faults};
use support::*;

const MIB: u64 = 1024 * 1024;

fn post(megabytes: usize) -> ArticleSource {
    files_source(&[("a.bin", megabytes * MIB as usize)], 512 * 1024)
}

async fn limited(source: ArticleSource, rate: u64, connections: u16) -> Farm {
    let mut farm = Farm::start(
        source,
        vec![Faults::default()],
        connections,
        Tuning::quick(),
    )
    .await;
    let mut config = Config::new(vec![farm_server(&farm)], farm.scratch.work());
    config.rate_limit = ByteRate::new(rate);
    config.tuning = Tuning::quick();
    farm.engine = Engine::new(config).unwrap();
    farm
}

fn farm_server(farm: &Farm) -> fusenet::ServerConfig {
    let mut server = fusenet::ServerConfig::new("127.0.0.1", farm.servers[0].addr().port());
    server.tls = fusenet::TlsMode::None;
    server.credentials = Some(fusenet::Credentials::new(USER, PASSWORD));
    server.max_connections = 8;
    server
}

#[tokio::test]
async fn ten_megabytes_at_two_megabytes_a_second_take_about_five_seconds() {
    let farm = limited(post(10), 2 * MIB, 8).await;
    let started = Instant::now();
    let report = farm.run().await.0.unwrap();
    let took = started.elapsed();
    farm.assert_identical();
    let wire = report.servers[0].bytes_fetched as f64;
    let average = wire / report.timings.download.as_secs_f64();
    let limit = (2 * MIB) as f64;
    println!("rate test: {wire} bytes in {took:?}, {average:.0} B/s against a limit of {limit}");
    assert!(took >= Duration::from_millis(4500), "{took:?} is too fast");
    assert!(
        average <= limit * 1.15 && average >= limit * 0.85,
        "{average} B/s is not within 15 percent of {limit}"
    );
}

#[tokio::test]
async fn a_limit_above_what_the_link_gives_changes_nothing() {
    let farm = limited(post(4), 500 * MIB, 4).await;
    let started = Instant::now();
    farm.run().await.0.unwrap();
    farm.assert_identical();
    assert!(started.elapsed() < Duration::from_secs(3));
}

#[tokio::test]
async fn a_paused_job_does_not_save_up_a_burst_beyond_a_second_of_the_rate() {
    let farm = limited(post(8), MIB, 4).await;
    let handle = farm
        .engine
        .submit(farm.nzb(), farm.options())
        .await
        .unwrap();
    let progress = handle.progress();
    tokio::time::sleep(Duration::from_millis(1200)).await;
    handle.pause().await;
    assert_eq!(progress.borrow().state, JobState::Paused);
    tokio::time::sleep(Duration::from_millis(2500)).await;
    let before = progress.borrow().bytes_done;
    handle.resume().await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let burst = progress.borrow().bytes_done - before;
    assert!(
        burst <= 2 * MIB,
        "{burst} bytes arrived in half a second after resuming a 1 MiB/s job"
    );
    handle.cancel().await;
    let _ = patiently(handle.wait()).await;
}

#[tokio::test]
async fn cancelling_during_the_wait_for_the_limit_returns_at_once() {
    let farm = limited(post(8), MIB / 4, 4).await;
    let options = JobOptions {
        post_process: PostProcess::DownloadOnly,
        ..farm.options()
    };
    let handle = farm.engine.submit(farm.nzb(), options).await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let started = Instant::now();
    handle.cancel().await;
    let result = patiently(handle.wait()).await;
    assert!(matches!(result, Err(fusenet::JobError::Cancelled)));
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
}

/// Decoded bytes per second over the next `window`.
async fn rate_over(
    progress: &tokio::sync::watch::Receiver<fusenet::Progress>,
    window: Duration,
) -> f64 {
    let (started, before) = (Instant::now(), progress.borrow().bytes_done);
    tokio::time::sleep(window).await;
    (progress.borrow().bytes_done - before) as f64 / started.elapsed().as_secs_f64()
}

fn near(measured: f64, limit: u64, slack: f64) -> bool {
    let limit = limit as f64;
    measured >= limit * (1.0 - slack) && measured <= limit * (1.0 + slack)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_limit_changed_mid_job_holds_within_two_seconds_and_later_jobs_take_it() {
    let farm = limited(post(32), MIB, 8).await;
    let handle = farm
        .engine
        .submit(farm.nzb(), farm.options())
        .await
        .unwrap();
    let progress = handle.progress();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let first = rate_over(&progress, Duration::from_secs(2)).await;
    assert!(near(first, MIB, 0.2), "{first} B/s under 1 MiB/s");

    for limit in [4 * MIB, MIB / 2] {
        farm.engine.set_rate_limit(ByteRate::new(limit));
        assert_eq!(farm.engine.rate_limit(), ByteRate::new(limit));
        tokio::time::sleep(Duration::from_secs(2)).await;
        let measured = rate_over(&progress, Duration::from_secs(2)).await;
        println!("rate change test: {measured:.0} B/s two seconds after the limit became {limit}");
        assert!(
            near(measured, limit, 0.2),
            "{measured} B/s under {limit} B/s"
        );
    }

    farm.engine.set_rate_limit(None);
    assert_eq!(farm.engine.rate_limit(), None);
    let started = Instant::now();
    patiently(handle.wait()).await.unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "the rest of the job ran at {:?} with no limit",
        started.elapsed()
    );
    farm.assert_identical();

    farm.engine.set_rate_limit(ByteRate::new(2 * MIB));
    let options = JobOptions {
        name: Some("second".into()),
        ..farm.options()
    };
    let mut nzb = farm.nzb();
    nzb.extend_from_slice(b"\n<!-- second -->\n");
    let handle = farm.engine.submit(nzb, options).await.unwrap();
    let progress = handle.progress();
    tokio::time::sleep(Duration::from_millis(1000)).await;
    let second = rate_over(&progress, Duration::from_secs(2)).await;
    assert!(near(second, 2 * MIB, 0.2), "{second} B/s under 2 MiB/s");
    handle.cancel().await;
    let _ = patiently(handle.wait()).await;
}
