//! How the engine behaves toward a server that keeps failing: the backoff between connection
//! attempts, the penalty box, the connection limit, and giving up. Timings are read from the
//! server's own record of when sessions began, and only ever as floors: what must not happen
//! sooner. What must not take longer is set up so that it would take minutes, and a slow
//! machine cannot be mistaken for it.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use fusenet::{
    Config, Credentials, Engine, JobError, JobEvent, JobOptions, JobReport, JobWarning,
    MissingReason, PostProcess, ServerConfig, ServerFailure, TlsMode, Tuning,
};
use fusenet_testserver::{ArticleSource, Faults, ServerConfig as ServerSetup, TestServer};
use support::*;
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream};

fn gaps(times: &[Duration]) -> Vec<Duration> {
    times.windows(2).map(|pair| pair[1] - pair[0]).collect()
}

/// Whether `gap` is at least the shortest jittered backoff of `nominal`.
fn waited(gap: Duration, nominal: Duration) -> bool {
    // timing: a floor the engine's own backoff sets, between session stamps; load only adds.
    gap.as_secs_f64() >= nominal.as_secs_f64() * 0.8 - 0.005
}

/// [`Tuning::quick`] with a read-idle timeout no starved runner reaches: no test here is about
/// it, and an answer late by more than 400 ms would otherwise cost a retry.
fn steady() -> Tuning {
    let mut tuning = Tuning::quick();
    tuning.read_idle_timeout = Duration::from_secs(5);
    tuning
}

fn tuning(initial: u64, max: u64) -> Tuning {
    let mut tuning = steady();
    tuning.backoff_initial = Duration::from_millis(initial);
    tuning.backoff_max = Duration::from_millis(max);
    tuning.penalty_after = 1000;
    tuning
}

fn small_post(parts: usize) -> ArticleSource {
    files_source(&[("a.bin", parts * 10_000)], 10_000)
}

/// Each wait is at least its backoff, which doubles from 40 ms to the cap of 320 ms. Without the
/// cap, the eleventh wait alone would be 41 s and the waits 82 s in all: the job would end on its
/// 50 s stall limit with an error instead of a report.
#[tokio::test]
async fn reconnecting_waits_longer_after_every_failure_in_a_row_up_to_a_cap() {
    let mut capped = tuning(40, 320);
    capped.stall_limit = Duration::from_secs(50);
    let farm = Farm::start(
        small_post(3),
        vec![Faults {
            transient_400_every: Some(1),
            ..Faults::default()
        }],
        1,
        capped,
    )
    .await;
    let (result, _) = farm.run().await;
    let report = result.expect("the waits were not capped");
    assert_eq!(report.missing.len(), 3, "every request fails");
    assert!(
        report
            .missing
            .iter()
            .all(|missing| missing.reason == MissingReason::ServerFailed)
    );
    let stats = farm.servers[0].stats();
    assert_eq!(stats.connections_opened, 12, "four tries for each article");
    let waits = gaps(&stats.connection_times);
    let nominal = [40, 80, 160, 320, 320, 320, 320, 320, 320, 320, 320];
    assert_eq!(waits.len(), nominal.len());
    for (at, (wait, nominal)) in waits.iter().zip(nominal).enumerate() {
        // timing: a floor the engine's own backoff sets, between session stamps; load only adds.
        assert!(
            waited(*wait, Duration::from_millis(nominal)),
            "wait {at} was {wait:?}, shorter than a backoff of {nominal} ms"
        );
    }
}

/// Every third request fails, so an article comes back between any two failures. A backoff that
/// went on doubling from 10 ms would add up to 82 s by the thirteenth failure, past PATIENCE;
/// started over each time, it is 10 ms.
#[tokio::test]
async fn the_backoff_starts_over_once_an_article_comes_back() {
    let mut growing = tuning(10, 3_600_000);
    growing.stall_limit = 2 * PATIENCE;
    let farm = Farm::start(
        small_post(36),
        vec![Faults {
            transient_400_every: Some(3),
            ..Faults::default()
        }],
        1,
        growing,
    )
    .await;
    let report = farm.run().await.0.unwrap();
    assert!(report.missing.is_empty());
    farm.assert_identical();
    let reconnects = farm.servers[0].stats().connections_opened - 1;
    assert!(
        reconnects >= 13,
        "{reconnects} reconnects, too few for a growing backoff to outlast PATIENCE"
    );
}

#[tokio::test]
async fn five_failures_in_a_row_leave_a_server_that_has_answered_alone_for_the_penalty() {
    let mut penalised = steady();
    penalised.penalty = Duration::from_millis(500);
    penalised.stall_limit = Duration::from_secs(30);
    let farm = Farm::start(
        small_post(20),
        vec![Faults {
            transient_400_every: Some(1),
            ..Faults::default()
        }],
        1,
        penalised,
    )
    .await;
    let handle = farm
        .engine
        .submit(farm.nzb(), farm.options())
        .await
        .unwrap();
    let events = handle.events();
    let server = &farm.servers[0];
    until("the penalty", || server.stats().connections_opened >= 5).await;
    until("the sixth connection", || {
        server.stats().connections_opened >= 6
    })
    .await;
    let times = server.stats().connection_times;
    let pause = times[5] - times[4];
    // timing: a floor the engine's own penalty sets, between session stamps; load only adds.
    assert!(
        pause >= Duration::from_millis(480),
        "{pause:?} between the fifth and the sixth connection is no penalty; a backoff is at most 192 ms"
    );
    server.set_faults(Faults::default());
    let report = patiently(handle.wait()).await.unwrap();
    let lost: Vec<_> = report.missing.iter().map(|m| m.segment.get()).collect();
    assert_eq!(
        lost,
        [0],
        "the first article ran out of retries during the outage"
    );
    let penalised = warnings(&drain(events).await)
        .into_iter()
        .filter(|warning| matches!(warning, JobWarning::ServerPenalised { .. }))
        .count();
    assert!(penalised >= 1);
}

/// The engine shares this thread, so blocking it makes the end of a penalty and the progress
/// tick fall due together, whichever the engine then serves first.
#[tokio::test]
async fn a_server_leaves_the_penalty_box_even_when_the_engine_is_late_to_notice() {
    let mut tuning = steady();
    tuning.backoff_initial = Duration::from_millis(1);
    tuning.backoff_max = Duration::from_millis(1);
    tuning.penalty = Duration::from_millis(100);
    tuning.stall_limit = Duration::from_secs(30);
    let farm = Farm::start(
        small_post(20),
        vec![Faults {
            transient_400_every: Some(1),
            ..Faults::default()
        }],
        1,
        tuning,
    )
    .await;
    let handle = farm
        .engine
        .submit(farm.nzb(), farm.options())
        .await
        .unwrap();
    let mut events = handle.events();
    let server = &farm.servers[0];
    for penalty in 1..=3 {
        while !matches!(
            patiently(events.recv()).await,
            Some(JobEvent::Warning(JobWarning::ServerPenalised { .. }))
        ) {}
        tokio::time::sleep(Duration::from_millis(20)).await;
        let opened = server.stats().connections_opened;
        std::thread::sleep(Duration::from_millis(350));
        until(
            &format!("a connection after penalty {penalty} ran out"),
            || server.stats().connections_opened > opened,
        )
        .await;
    }
    server.set_faults(Faults::default());
    patiently(handle.wait()).await.unwrap();
}

/// The penalty outlasts PATIENCE, so a job that waited it out instead of using the backup would
/// never end in time.
#[tokio::test]
async fn a_penalised_primary_hands_the_work_to_the_backup_and_nothing_is_lost() {
    let mut penalised = steady();
    penalised.penalty = 2 * PATIENCE;
    let farm = Farm::start(
        small_post(60),
        vec![
            Faults {
                transient_400_every: Some(1),
                ..Faults::default()
            },
            Faults::default(),
        ],
        2,
        penalised,
    )
    .await;
    let (result, events) = farm.run().await;
    let report = result.unwrap();
    assert!(report.missing.is_empty(), "{:?}", report.missing);
    farm.assert_identical();
    assert!(
        warnings(&events)
            .iter()
            .any(|w| matches!(w, JobWarning::ServerPenalised { .. })),
        "the primary was never penalised"
    );
    assert_eq!(report.servers[0].articles_fetched, 0);
    assert_eq!(report.servers[1].articles_fetched, 60);
    assert_eq!(report.servers[0].unavailable, None);
}

#[tokio::test]
async fn a_server_that_fails_every_request_for_too_long_fails_the_job_instead_of_looping() {
    let mut stalled = steady();
    stalled.stall_limit = Duration::from_millis(1500);
    stalled.penalty = Duration::from_millis(300);
    let farm = Farm::start(
        small_post(200),
        vec![Faults {
            transient_400_every: Some(1),
            ..Faults::default()
        }],
        2,
        stalled,
    )
    .await;
    let started = std::time::Instant::now();
    let (result, _) = farm.run().await;
    match result.unwrap_err() {
        JobError::AllServersFailed { failures } => {
            assert_eq!(failures.len(), 1);
            assert!(matches!(failures[0].1, ServerFailure::Unreachable(_)));
        }
        other => panic!("{other:?}"),
    }
    let took = started.elapsed();
    // timing: a floor the engine's own stall limit sets, from before the submit; load only adds.
    // A job that looped instead would never end, and patiently fails it.
    assert!(took >= Duration::from_millis(1400), "{took:?}");
}

#[tokio::test]
async fn a_full_server_costs_one_connection_per_refusal_and_never_the_last_one() {
    let source = files_source(&[("a.bin", 1_200_000)], 50_000);
    let mut tuning = steady();
    tuning.penalty = 2 * PATIENCE;
    let farm = Farm::start_limited(source, vec![(Faults::default(), Some(2))], 6, tuning).await;
    let (result, events) = farm.run().await;
    let report = result.unwrap();
    assert!(report.missing.is_empty());
    farm.assert_identical();
    let stats = farm.servers[0].stats();
    assert_eq!(stats.peak_connections, 2);
    let mut limits: Vec<u16> = warnings(&events)
        .into_iter()
        .filter_map(|warning| match warning {
            JobWarning::ConnectionLimit { connections, .. } => Some(connections),
            _ => None,
        })
        .collect();
    limits.sort_unstable();
    assert_eq!(limits, [2, 3, 4, 5]);
    assert_eq!(stats.connections_refused, 4);
    assert_eq!(report.servers[0].unavailable, None);
}

/// The server is full for a moment, as when it still counts the sessions of the job before. The
/// connections that cost the job come back: its last four articles, which the server holds, are
/// all asked for at once.
#[tokio::test]
async fn a_server_that_was_full_for_a_moment_gets_every_connection_back() {
    let source = files_source(&[("a.bin", 600_000)], 50_000);
    let ids: Vec<String> = (1..=12).map(|part| source.message_id(0, part)).collect();
    let faults = Faults {
        hold: ids[8..].iter().cloned().collect(),
        ..Faults::default()
    };
    let mut tuning = holding();
    tuning.stall_limit = 2 * PATIENCE;
    tuning.penalty = Duration::from_millis(50);
    let farm = Farm::start_limited(source, vec![(faults, Some(4))], 4, tuning).await;
    let mut others = Vec::new();
    for _ in 0..3 {
        others.push(
            tokio::net::TcpStream::connect(farm.servers[0].addr())
                .await
                .unwrap(),
        );
    }
    until("the other sessions", || {
        farm.servers[0].open_sessions() == 3
    })
    .await;
    let handle = farm
        .engine
        .submit(farm.nzb(), farm.options())
        .await
        .unwrap();
    until("the refusals", || {
        farm.servers[0].stats().connections_refused >= 3
    })
    .await;
    drop(others);
    until("four articles held at once", || {
        farm.servers[0].stats().bodies_read == 12
    })
    .await;
    farm.servers[0].set_faults(Faults::default());
    let report = patiently(handle.wait()).await.unwrap();
    assert!(report.missing.is_empty(), "{:?}", report.missing);
    farm.assert_identical();
}

#[tokio::test]
async fn a_server_that_allows_no_connection_at_all_is_given_up_not_waited_for() {
    let farm = Farm::start(
        small_post(10),
        vec![Faults {
            too_many_connections_after: Some(0),
            ..Faults::default()
        }],
        3,
        steady(),
    )
    .await;
    let (result, _) = farm.run().await;
    match result.unwrap_err() {
        JobError::AllServersFailed { failures } => {
            assert!(
                matches!(failures[0].1, ServerFailure::ConnectionLimit(_)),
                "{failures:?}"
            );
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn an_article_that_drips_past_its_deadline_is_cut_off_even_though_bytes_keep_coming() {
    let source = files_source(&[("a.bin", 60_000)], 20_000);
    let drip = || Faults {
        slow_bytes_per_sec: Some(15_000),
        ..Faults::default()
    };
    let mut strict = tuning(10, 40);
    strict.read_idle_timeout = Duration::from_secs(5);
    strict.article_deadline_floor = Duration::from_millis(400);
    let farm = Farm::start(source.clone(), vec![drip()], 3, strict).await;
    let report = farm.run().await.0.unwrap();
    assert_eq!(report.missing.len(), 3);
    assert!(
        report
            .missing
            .iter()
            .all(|missing| missing.reason == MissingReason::ServerFailed)
    );
    for id in farm.every_id() {
        assert_eq!(
            farm.asked(0, &id),
            4,
            "{id}: cut off at the deadline each time"
        );
    }

    let mut lenient = tuning(10, 40);
    lenient.read_idle_timeout = Duration::from_secs(5);
    lenient.article_deadline_floor = Duration::from_secs(30);
    let farm = Farm::start(source, vec![drip()], 3, lenient).await;
    let report = farm.run().await.0.unwrap();
    assert!(report.missing.is_empty());
    farm.assert_identical();
}

/// The primary lacks the first article and holds back the last, so the job is still downloading
/// from it when the backup has served the one article it was needed for. The default tuning, so
/// the held article is not taken for a dead connection.
#[tokio::test]
async fn a_backup_hangs_up_when_the_job_has_nothing_more_for_it_and_the_primary_goes_on() {
    let source = files_source(&[("a.bin", 2_400_000)], 40_000);
    let first = source.message_id(0, 1);
    let last = source.message_id(0, source.part_count(0).unwrap());
    let lacking = Faults {
        missing: [first].into(),
        ..Faults::default()
    };
    let mut impatient = Tuning::default();
    impatient.backup_idle_hangup = Duration::from_millis(300);
    let farm = Farm::start(
        source,
        vec![
            Faults {
                hold: [last].into(),
                ..lacking.clone()
            },
            Faults::default(),
        ],
        2,
        impatient,
    )
    .await;
    let handle = farm
        .engine
        .submit(farm.nzb(), farm.options())
        .await
        .unwrap();
    let backup = &farm.servers[1];
    until("the backup to hang up", || backup.stats().quits >= 1).await;
    assert_eq!(
        handle.progress().borrow().state,
        fusenet::JobState::Downloading
    );
    farm.servers[0].set_faults(lacking);
    let report = patiently(handle.wait()).await.unwrap();
    assert!(report.missing.is_empty());
    farm.assert_identical();
    assert_eq!(backup.stats().connections_opened, 1);
}

/// A port in front of `upstream` that greets its first `refuse` sessions with a `400` and
/// hangs up, and passes every later one through.
async fn busy_at_first(upstream: std::net::SocketAddr, refuse: u32) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(AtomicU32::new(0));
    tokio::spawn(async move {
        loop {
            let Ok((mut client, _)) = listener.accept().await else {
                return;
            };
            let n = seen.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                if n < refuse {
                    let _ = client
                        .write_all(b"400 Service temporarily unavailable\r\n")
                        .await;
                    let _ = client.shutdown().await;
                    return;
                }
                let mut server = TcpStream::connect(upstream).await.unwrap();
                let _ = tokio::io::copy_bidirectional(&mut client, &mut server).await;
            });
        }
    });
    port
}

/// Runs `source` from one server with ten connections, behind [`busy_at_first`].
async fn run_behind_busy_front(
    source: &ArticleSource,
    refuse: u32,
    tuning: Tuning,
) -> Result<JobReport, JobError> {
    let server = TestServer::start(ServerSetup {
        credentials: Some((USER.into(), PASSWORD.into())),
        ..ServerSetup::new(source.clone())
    })
    .await
    .unwrap();
    let port = busy_at_first(server.addr(), refuse).await;
    let scratch = Scratch::new("busy-front");
    let mut setup = ServerConfig::new("127.0.0.1", port);
    setup.tls = TlsMode::None;
    setup.credentials = Some(Credentials::new(USER, PASSWORD));
    setup.max_connections = 10;
    let mut config = Config::new(vec![setup], scratch.work());
    config.tuning = tuning;
    let engine = Engine::new(config).unwrap();
    let options = JobOptions {
        name: Some("job".into()),
        post_process: PostProcess::DownloadOnly,
        ..JobOptions::new(scratch.out())
    };
    let handle = engine
        .submit(source.nzb("news.test").into_bytes(), options)
        .await
        .unwrap();
    patiently(handle.wait()).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_burst_of_busy_answers_at_the_start_does_not_give_up_a_working_server() {
    let source = files_source(&[("a.bin", 2_000_000)], 100_000);
    for round in 0..4 {
        let report = run_behind_busy_front(&source, 5, steady())
            .await
            .unwrap_or_else(|error| panic!("round {round}: five busy answers in one burst gave up a working server: {error:?}"));
        assert!(report.missing.is_empty(), "round {round}");
    }
}

/// The stall limit outlasts PATIENCE, so a job that waited for it would never end in time.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_only_ever_says_it_is_busy_ends_the_job_long_before_the_stall_limit() {
    let mut tuning = steady();
    tuning.stall_limit = 2 * PATIENCE;
    match run_behind_busy_front(&small_post(3), u32::MAX, tuning).await {
        Err(JobError::AllServersFailed { failures }) => assert!(
            matches!(failures[..], [(_, ServerFailure::Unreachable(_))]),
            "{failures:?}"
        ),
        other => panic!("{other:?}"),
    }
}

/// Nothing listens at the address: no backoff could change that, so the job does not wait one
/// out before it fails. The backoff outlasts PATIENCE, so a job that waited one out would never
/// end in time.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_whose_port_refuses_every_connection_fails_the_job_without_waiting_out_a_backoff()
{
    // The local end of a connection this test holds: no other test's listener can be given its
    // port, and a connection to it is refused.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let held = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let port = held.local_addr().unwrap().port();
    let scratch = Scratch::new("refused");
    let mut setup = ServerConfig::new("127.0.0.1", port);
    setup.tls = TlsMode::None;
    setup.max_connections = 5;
    let mut config = Config::new(vec![setup], scratch.work());
    config.tuning = steady();
    config.tuning.backoff_initial = 2 * PATIENCE;
    config.tuning.backoff_max = 2 * PATIENCE;
    let engine = Engine::new(config).unwrap();
    let options = JobOptions {
        name: Some("job".into()),
        post_process: PostProcess::DownloadOnly,
        ..JobOptions::new(scratch.out())
    };
    let handle = engine
        .submit(small_post(5).nzb("news.test").into_bytes(), options)
        .await
        .unwrap();
    match patiently(handle.wait()).await {
        Err(JobError::AllServersFailed { failures }) => assert!(
            matches!(failures[..], [(_, ServerFailure::Unreachable(_))]),
            "{failures:?}"
        ),
        other => panic!("{other:?}"),
    }
}
