//! The speed limit. The bucket's arithmetic is pinned in `limiter.rs` against a clock the tests
//! move by hand; these tests check that the limit reaches the jobs. They use limits so far apart
//! that what a job does next tells them apart, or bounds that a slow machine can only loosen.
//! How close the average comes to the limit is a performance claim, checked by the ignored tests.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::time::{Duration, Instant};

use fusenet::{ByteRate, Config, Engine, JobOptions, JobState, PostProcess, Tuning};
use fusenet_testserver::{ArticleSource, Faults};
use support::*;

const MIB: u64 = 1024 * 1024;

/// The size of each article of [`post`].
const ARTICLE: u64 = 512 * 1024;

/// So slow that the article after the first is two minutes away, beyond [`PATIENCE`]: a job
/// under it that goes on was given a faster limit, and one that stops was not.
const CRAWL: u64 = 4 * 1024;

fn post(megabytes: u64) -> ArticleSource {
    files_source(&[("a.bin", (megabytes * MIB) as usize)], ARTICLE as usize)
}

/// A farm whose engine has `connections` connections and a limit of `rate`. The default tuning:
/// no server here fails, and a short read-idle timeout could take a starved runner for one that
/// did.
async fn limited(source: ArticleSource, rate: u64, connections: u16) -> Farm {
    let mut farm = Farm::start(
        source,
        vec![Faults::default()],
        connections,
        Tuning::default(),
    )
    .await;
    let mut server = fusenet::ServerConfig::new("127.0.0.1", farm.servers[0].addr().port());
    server.tls = fusenet::TlsMode::None;
    server.credentials = Some(fusenet::Credentials::new(USER, PASSWORD));
    server.max_connections = connections;
    let mut config = Config::new(vec![server], farm.scratch.work());
    config.rate_limit = ByteRate::new(rate);
    farm.engine = Engine::new(config).unwrap();
    farm
}

/// Runs 10 MiB at 2 MiB/s and returns the wall time from before the submit, the bytes read off
/// the wire, and the engine's own download time.
async fn ten_megabytes_at_two_a_second() -> (Duration, u64, Duration) {
    let farm = limited(post(10), 2 * MIB, 8).await;
    let started = Instant::now();
    let report = farm.run().await.0.unwrap();
    let took = started.elapsed();
    farm.assert_identical();
    let wire = report.servers[0].bytes_fetched;
    let download = report.timings.download;
    println!("rate test: {wire} bytes in {took:?}, downloading for {download:?}");
    (took, wire, download)
}

#[tokio::test]
async fn ten_megabytes_at_two_megabytes_a_second_take_about_five_seconds() {
    let (took, wire, download) = ten_megabytes_at_two_a_second().await;
    // timing: a floor the limiter's own waits set, timed from before the submit; load only adds.
    assert!(took >= Duration::from_millis(4500), "{took:?} is too fast");
    // The bucket holds a second of the rate at most, and one article may overdraw it.
    let allowed = 2.0 * MIB as f64 * (download.as_secs_f64() + 1.0) + ARTICLE as f64 * 1.1;
    assert!(
        wire as f64 <= allowed,
        "{wire} bytes in {download:?} at 2 MiB/s is more than the limit lets through"
    );
}

#[tokio::test]
#[ignore = "perf: on an idle machine the average is within 15% of the limit; run with cargo test -p fusenet --test rate -- --ignored"]
async fn ten_megabytes_at_two_megabytes_a_second_average_within_fifteen_percent_of_it() {
    let (_, wire, download) = ten_megabytes_at_two_a_second().await;
    let average = wire as f64 / download.as_secs_f64();
    let limit = (2 * MIB) as f64;
    assert!(
        average <= limit * 1.15 && average >= limit * 0.85,
        "{average} B/s is not within 15 percent of {limit}"
    );
}

#[tokio::test]
#[ignore = "perf: a limit far above what the link gives costs no time; run with cargo test -p fusenet --test rate -- --ignored"]
async fn a_limit_above_what_the_link_gives_changes_nothing() {
    let farm = limited(post(4), 500 * MIB, 4).await;
    let started = Instant::now();
    farm.run().await.0.unwrap();
    farm.assert_identical();
    // timing: an ignored performance test, for an idle machine.
    assert!(started.elapsed() < Duration::from_secs(3));
}

#[tokio::test]
async fn a_paused_job_does_not_save_up_a_burst_beyond_a_second_of_the_rate() {
    const SMALL: u64 = 64 * 1024;
    let source = files_source(&[("a.bin", (8 * MIB) as usize)], SMALL as usize);
    // One connection, so at most one article is on its way when the pause lands.
    let farm = limited(source, MIB, 1).await;
    let server = &farm.servers[0];
    let handle = farm
        .engine
        .submit(farm.nzb(), farm.options())
        .await
        .unwrap();
    let progress = handle.progress();
    until("the first article", || progress.borrow().segments_done > 0).await;
    handle.pause().await;
    assert_eq!(progress.borrow().state, JobState::Paused);
    until("the article on its way when the pause landed", || {
        let stats = server.stats();
        stats.bodies_read == stats.bodies_finished
    })
    .await;
    let paused = Instant::now();
    tokio::time::sleep(Duration::from_secs(3)).await;
    let before = progress.borrow().server_bytes[0];
    let resumed = Instant::now();
    handle.resume().await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let burst = progress.borrow().server_bytes[0] - before;
    let (paused, resumed) = (resumed - paused, resumed.elapsed());
    // A second of the rate saved, the rate since the resume, the article that may overdraw the
    // bucket, and one the connection may have been handed just before the pause. A bucket that
    // saved the whole pause would let three seconds of the rate through at once.
    let allowed = MIB as f64 * (1.0 + resumed.as_secs_f64()) + 2.2 * SMALL as f64;
    assert!(
        burst as f64 <= allowed,
        "{burst} bytes arrived in the {resumed:?} after resuming a 1 MiB/s job paused for {paused:?}"
    );
    handle.cancel().await;
    let _ = patiently(handle.wait()).await;
}

#[tokio::test]
async fn cancelling_during_the_wait_for_the_limit_returns_at_once() {
    let farm = limited(post(8), CRAWL, 4).await;
    let options = JobOptions {
        post_process: PostProcess::DownloadOnly,
        ..farm.options()
    };
    let handle = farm.engine.submit(farm.nzb(), options).await.unwrap();
    let progress = handle.progress();
    until("the first article", || progress.borrow().segments_done >= 1).await;
    // The next article is two minutes away: the job is waiting for the limit.
    handle.cancel().await;
    let result = tokio::time::timeout(PATIENCE, handle.wait())
        .await
        .expect("the cancel waited for the limit");
    assert!(matches!(result, Err(fusenet::JobError::Cancelled)));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_limit_changed_mid_job_reaches_it_and_the_jobs_after_it() {
    let farm = limited(post(32), CRAWL, 1).await;
    let server = &farm.servers[0];
    let handle = farm
        .engine
        .submit(farm.nzb(), farm.options())
        .await
        .unwrap();
    let progress = handle.progress();
    until("the first article", || progress.borrow().segments_done >= 1).await;
    assert_eq!(
        server.stats().total_bodies(),
        1,
        "the crawl lets one article go"
    );

    farm.engine.set_rate_limit(ByteRate::new(4 * MIB));
    assert_eq!(farm.engine.rate_limit(), ByteRate::new(4 * MIB));
    until("articles under the raised limit", || {
        progress.borrow().segments_done >= 4
    })
    .await;

    // Lowered again: the article on its way lands, and at most one more starts before the
    // bucket owes two minutes. At the old limit, eight more would start each second.
    let asked = server.stats().total_bodies();
    farm.engine.set_rate_limit(ByteRate::new(CRAWL));
    assert_eq!(farm.engine.rate_limit(), ByteRate::new(CRAWL));
    tokio::time::sleep(Duration::from_secs(1)).await;
    let after = server.stats().total_bodies();
    assert!(
        after <= asked + 2,
        "{} articles were asked for in the second after the limit fell to {CRAWL} B/s",
        after - asked
    );

    farm.engine.set_rate_limit(None);
    assert_eq!(farm.engine.rate_limit(), None);
    let report = tokio::time::timeout(PATIENCE, handle.wait())
        .await
        .expect("the job kept the crawl after the limit was lifted")
        .unwrap();
    assert!(report.missing.is_empty());
    farm.assert_identical();

    farm.engine.set_rate_limit(ByteRate::new(CRAWL));
    let options = JobOptions {
        name: Some("second".into()),
        ..farm.options()
    };
    let mut nzb = farm.nzb();
    nzb.extend_from_slice(b"\n<!-- second -->\n");
    let first_job = server.stats().total_bodies();
    let handle = farm.engine.submit(nzb, options).await.unwrap();
    let progress = handle.progress();
    until("the second job's first article", || {
        progress.borrow().segments_done >= 1
    })
    .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        server.stats().total_bodies() - first_job,
        1,
        "the second job took the crawl it was started under"
    );
    handle.cancel().await;
    let _ = patiently(handle.wait()).await;
}

#[tokio::test]
async fn a_queued_job_takes_the_current_limit_before_filling_its_connections() {
    let source = files_source(
        &[("a.bin", 100_000), ("b.bin", 100_000), ("c.bin", 100_000)],
        100_000,
    );
    let held = Faults {
        hold: (0..3).map(|file| source.message_id(file, 1)).collect(),
        ..Faults::default()
    };
    let farm = Farm::start(source, vec![held], 3, Tuning::default()).await;
    let first = farm
        .engine
        .submit(farm.nzb(), farm.options())
        .await
        .unwrap();
    let server = &farm.servers[0];
    until("all three articles held", || {
        server.stats().bodies_read == 3
    })
    .await;
    let mut another = farm.nzb();
    another.extend_from_slice(b"\n<!-- next -->\n");
    let second = farm
        .engine
        .submit(
            another,
            JobOptions {
                name: Some("next".into()),
                ..farm.options()
            },
        )
        .await
        .unwrap();
    assert_eq!(second.progress().borrow().state, JobState::Queued);
    farm.engine.set_rate_limit(ByteRate::new(1));
    first.cancel().await;
    let _ = patiently(first.wait()).await;
    until("the second job's first article", || {
        server.stats().bodies_read > 3
    })
    .await;
    let files = second.files().await.unwrap();
    assert_eq!(
        files
            .iter()
            .filter(|file| file.stage == fusenet::FileStage::Downloading)
            .count(),
        1
    );
    second.cancel().await;
    let _ = patiently(second.wait()).await;
}

#[tokio::test]
async fn a_new_limit_does_not_correct_an_article_it_never_charged() {
    let source = files_source(&[("a.bin", 100_000), ("b.bin", 100_000)], 100_000);
    let held = Faults {
        hold: (0..2).map(|file| source.message_id(file, 1)).collect(),
        ..Faults::default()
    };
    let farm = Farm::start(source, vec![held], 1, Tuning::default()).await;
    let server = &farm.servers[0];
    // The first article cost far more than the NZB said. It was handed out
    // before the limit, so its correction cannot leave the new bucket in debt.
    let job = farm
        .engine
        .submit(with_listed_size(&farm.nzb(), 1), farm.options())
        .await
        .unwrap();
    until("an article in flight", || server.stats().bodies_read == 1).await;
    farm.engine.set_rate_limit(ByteRate::new(1));
    job.pause().await;
    server.set_faults(Faults::default());
    let progress = job.progress();
    until("the first article landed", || {
        progress.borrow().segments_done == 1
    })
    .await;
    assert_eq!(progress.borrow().state, JobState::Paused);
    job.resume().await;
    if let Some(files) = job.files().await {
        assert!(
            files
                .iter()
                .all(|file| file.stage != fusenet::FileStage::Queued),
            "{files:?}"
        );
    }
    patiently(job.wait()).await.unwrap();
    farm.assert_identical();
}
