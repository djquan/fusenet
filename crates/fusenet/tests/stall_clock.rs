//! The job's stall limit ends a job that makes no progress. Bytes still arriving are progress:
//! an article that drips in for longer than the limit is waited for, and a connection that
//! goes silent mid-article still ends the job once the limit has passed since its last byte.
//! Every clock read here is a floor the engine's own timers set; what must not take long is set
//! up to take minutes instead.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::time::{Duration, Instant};

use fusenet::{JobError, JobEvent, JobReport, MissingReason, Tuning};
use fusenet_testserver::{ArticleSource, Faults};
use support::*;

/// One article of 60 kB, which the server drips at 10 kB/s: about six seconds of steady bytes,
/// three times the stall limit.
const ARTICLE: usize = 60_000;
const DRIP: u64 = 10_000;

/// Long enough that a runner too loaded to drip for this long is not a case worth testing.
const STALL: Duration = Duration::from_secs(2);

fn article() -> ArticleSource {
    files_source(&[("a.bin", ARTICLE)], ARTICLE)
}

fn dripping() -> Faults {
    Faults {
        slow_bytes_per_sec: Some(DRIP),
        ..Faults::default()
    }
}

/// Drips half the article, then keeps the connection open and sends nothing more.
fn dripping_then_silent() -> Faults {
    Faults {
        stall: [article().message_id(0, 1)].into(),
        ..dripping()
    }
}

fn patient_but_stall_aware(read_idle: Duration) -> Tuning {
    let mut tuning = Tuning::quick();
    tuning.stall_limit = STALL;
    tuning.read_idle_timeout = read_idle;
    tuning.article_deadline_floor = Duration::from_secs(30);
    tuning
}

/// Runs the job and says when, after it was submitted, a server was first given up on: the
/// moment the stall limit fired. The job itself ends later, once its connections have had
/// their chance to say goodbye.
async fn run_timed(farm: &Farm) -> (Result<JobReport, JobError>, Option<Duration>) {
    let handle = farm
        .engine
        .submit(farm.nzb(), farm.options())
        .await
        .unwrap();
    let started = Instant::now();
    let mut events = handle.events();
    let given_up = tokio::spawn(async move {
        while let Some(event) = patiently(events.recv()).await {
            if matches!(event, JobEvent::ServerUnavailable { .. }) {
                return Some(started.elapsed());
            }
        }
        None
    });
    let result = patiently(handle.wait()).await;
    (result, given_up.await.unwrap())
}

#[tokio::test]
async fn an_article_that_keeps_arriving_outlasts_the_stall_limit() {
    let tuning = patient_but_stall_aware(Duration::from_secs(5));
    let farm = Farm::start(article(), vec![dripping()], 1, tuning).await;
    let id = farm.ids_of(0)[0].clone();

    let (result, given_up) = run_timed(&farm).await;
    println!("dripping article, {STALL:?} stall limit: given up at {given_up:?}, {result:?}");
    assert_eq!(given_up, None, "the server was given up on while it sent");
    let report = result.unwrap();
    assert!(report.missing.is_empty(), "{:?}", report.missing);
    farm.assert_identical();
    assert_eq!(farm.asked(0, &id), 1, "fetched in one go, never cut");
    // timing: a floor the server's own pacing sets; load only lengthens the drip.
    assert!(
        report.timings.download > 2 * STALL,
        "the drip took {:?}",
        report.timings.download
    );
}

#[tokio::test]
async fn a_connection_that_goes_silent_mid_article_ends_the_job_a_stall_limit_after_its_last_byte()
{
    // A read-idle timeout past PATIENCE: a job held until it fired would never end in time.
    let tuning = patient_but_stall_aware(2 * PATIENCE);
    let farm = Farm::start(article(), vec![dripping_then_silent()], 1, tuning).await;

    let (result, given_up) = run_timed(&farm).await;
    println!(
        "half an article, then silence, {STALL:?} stall limit: given up at {given_up:?}, {result:?}"
    );
    let Err(JobError::AllServersFailed { failures }) = &result else {
        panic!("{result:?}");
    };
    assert_eq!(
        failures
            .iter()
            .map(|(_, failure)| failure.to_string())
            .collect::<Vec<_>>(),
        ["unreachable: nothing arrived"],
        "the error says what the event said, not that no connection was made"
    );
    let took = given_up.expect("the job failed without giving up on its server");
    let last_byte = Duration::from_secs_f64(ARTICLE as f64 / 2.0 / DRIP as f64);
    // timing: the server's pacing and the engine's stall limit set this floor, less the fifth
    // of a second the limit is checked on, timed from before the submit; load only adds.
    assert!(
        took >= last_byte + STALL - Duration::from_millis(200),
        "ended {took:?} in, before a stall limit had passed since the last byte at {last_byte:?}"
    );
}

#[tokio::test]
async fn a_connection_that_goes_silent_mid_article_is_cut_at_the_read_idle_timeout() {
    let mut tuning = Tuning::quick();
    tuning.read_idle_timeout = Duration::from_millis(300);
    // Only the read-idle timeout can end the article before PATIENCE: the deadline and the stall
    // limit are past it.
    tuning.article_deadline_floor = 2 * PATIENCE;
    tuning.stall_limit = 2 * PATIENCE;
    tuning.transient_retries = 0;
    let farm = Farm::start(article(), vec![dripping_then_silent()], 1, tuning).await;
    let id = farm.ids_of(0)[0].clone();

    let (result, _) = farm.run().await;
    println!("half an article, then silence, 300 ms read idle: {result:?}");
    let report = result.unwrap();
    assert_eq!(report.missing.len(), 1);
    assert_eq!(report.missing[0].reason, MissingReason::ServerFailed);
    assert_eq!(farm.asked(0, &id), 1);
}
