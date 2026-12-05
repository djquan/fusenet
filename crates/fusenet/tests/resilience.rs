//! How the engine behaves toward a server that keeps failing: the backoff between connection
//! attempts, the penalty box, the connection limit, and giving up. Timings are read from the
//! server's own record of when sessions began.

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

fn within(gap: Duration, nominal: Duration) -> bool {
    let nominal = nominal.as_secs_f64();
    let gap = gap.as_secs_f64();
    gap >= nominal * 0.8 - 0.005 && gap <= nominal * 1.2 + 0.15
}

fn tuning(initial: u64, max: u64) -> Tuning {
    let mut tuning = Tuning::quick();
    tuning.backoff_initial = Duration::from_millis(initial);
    tuning.backoff_max = Duration::from_millis(max);
    tuning.penalty_after = 1000;
    tuning
}

fn small_post(parts: usize) -> ArticleSource {
    files_source(&[("a.bin", parts * 10_000)], 10_000)
}

#[tokio::test]
async fn reconnecting_waits_longer_after_every_failure_in_a_row_up_to_a_cap() {
    let farm = Farm::start(
        small_post(2),
        vec![Faults {
            transient_400_every: Some(1),
            ..Faults::default()
        }],
        1,
        tuning(40, 320),
    )
    .await;
    let (result, _) = farm.run().await;
    let report = result.unwrap();
    assert_eq!(report.missing.len(), 2, "every request fails");
    assert!(
        report
            .missing
            .iter()
            .all(|missing| missing.reason == MissingReason::ServerFailed)
    );
    let stats = farm.servers[0].stats();
    assert_eq!(stats.connections_opened, 8, "four tries for each article");
    let waits = gaps(&stats.connection_times);
    let nominal = [40, 80, 160, 320, 320, 320, 320];
    assert_eq!(waits.len(), nominal.len());
    for (at, (wait, nominal)) in waits.iter().zip(nominal).enumerate() {
        assert!(
            within(*wait, Duration::from_millis(nominal)),
            "wait {at} was {wait:?}, expected about {nominal} ms"
        );
    }
}

#[tokio::test]
async fn the_backoff_starts_over_once_an_article_comes_back() {
    let farm = Farm::start(
        small_post(18),
        vec![Faults {
            transient_400_every: Some(3),
            ..Faults::default()
        }],
        1,
        tuning(40, 640),
    )
    .await;
    let report = farm.run().await.0.unwrap();
    assert!(report.missing.is_empty());
    farm.assert_identical();
    let waits = gaps(&farm.servers[0].stats().connection_times);
    assert!(waits.len() >= 5, "{} reconnects", waits.len());
    for wait in &waits {
        assert!(
            within(*wait, Duration::from_millis(40)),
            "{wait:?} is not the first backoff"
        );
    }
}

#[tokio::test]
async fn five_failures_in_a_row_leave_a_server_that_has_answered_alone_for_the_penalty() {
    let mut penalised = Tuning::quick();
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
    let mut tuning = Tuning::quick();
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
        tokio::time::timeout(
            Duration::from_secs(2),
            until("a connection", || {
                server.stats().connections_opened > opened
            }),
        )
        .await
        .unwrap_or_else(|_| panic!("no connection after penalty {penalty} ran out"));
    }
    server.set_faults(Faults::default());
    patiently(handle.wait()).await.unwrap();
}

async fn until(what: &str, mut condition: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while !condition() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[tokio::test]
async fn a_penalised_primary_hands_the_work_to_the_backup_and_nothing_is_lost() {
    let mut penalised = Tuning::quick();
    penalised.penalty = Duration::from_secs(3);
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
    assert!(
        report.timings.download < Duration::from_secs(3),
        "the backup worked while the primary sat out its penalty: {:?}",
        report.timings.download
    );
}

#[tokio::test]
async fn a_server_that_fails_every_request_for_too_long_fails_the_job_instead_of_looping() {
    let mut stalled = Tuning::quick();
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
    assert!(
        took >= Duration::from_millis(1400) && took < Duration::from_secs(6),
        "{took:?}"
    );
}

#[tokio::test]
async fn a_full_server_costs_one_connection_per_refusal_and_never_the_last_one() {
    let source = files_source(&[("a.bin", 1_200_000)], 50_000);
    let farm = Farm::start_limited(
        source,
        vec![(Faults::default(), Some(2))],
        6,
        Tuning::quick(),
    )
    .await;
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

#[tokio::test]
async fn a_server_that_allows_no_connection_at_all_is_given_up_not_waited_for() {
    let farm = Farm::start(
        small_post(10),
        vec![Faults {
            too_many_connections_after: Some(0),
            ..Faults::default()
        }],
        3,
        Tuning::quick(),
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

#[tokio::test]
async fn a_backup_hangs_up_when_the_job_has_nothing_more_for_it_and_the_primary_goes_on() {
    let source = files_source(&[("a.bin", 2_400_000)], 40_000);
    let probe = Farm::start(source.clone(), vec![Faults::default()], 1, Tuning::quick()).await;
    let first = probe.every_id()[0].clone();
    drop(probe);
    let mut impatient = Tuning::quick();
    impatient.backup_idle_hangup = Duration::from_millis(300);
    let farm = Farm::start(
        source,
        vec![
            Faults {
                missing: [first].into(),
                slow_bytes_per_sec: Some(300_000),
                ..Faults::default()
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
    let started = std::time::Instant::now();
    loop {
        if backup.stats().quits >= 1 {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the backup never hung up"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        handle.progress().borrow().state,
        fusenet::JobState::Downloading
    );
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
async fn run_behind_busy_front(source: &ArticleSource, refuse: u32) -> Result<JobReport, JobError> {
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
    config.tuning = Tuning::quick();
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
        let report = run_behind_busy_front(&source, 5)
            .await
            .unwrap_or_else(|error| panic!("round {round}: five busy answers in one burst gave up a working server: {error:?}"));
        assert!(report.missing.is_empty(), "round {round}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_only_ever_says_it_is_busy_ends_the_job_long_before_the_stall_limit() {
    let started = std::time::Instant::now();
    match run_behind_busy_front(&small_post(3), u32::MAX).await {
        Err(JobError::AllServersFailed { failures }) => assert!(
            matches!(failures[..], [(_, ServerFailure::Unreachable(_))]),
            "{failures:?}"
        ),
        other => panic!("{other:?}"),
    }
    let elapsed = started.elapsed();
    assert!(elapsed < Tuning::quick().stall_limit / 2, "{elapsed:?}");
}

/// Nothing listens at the address: no backoff could change that, so the job does not wait one
/// out before it fails.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_whose_port_refuses_every_connection_fails_the_job_without_waiting_out_a_backoff()
{
    let closed = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = closed.local_addr().unwrap().port();
    drop(closed);
    let scratch = Scratch::new("refused");
    let mut setup = ServerConfig::new("127.0.0.1", port);
    setup.tls = TlsMode::None;
    setup.max_connections = 5;
    let mut config = Config::new(vec![setup], scratch.work());
    config.tuning = Tuning::quick();
    config.tuning.backoff_initial = Duration::from_secs(5);
    config.tuning.backoff_max = Duration::from_secs(5);
    let engine = Engine::new(config).unwrap();
    let options = JobOptions {
        name: Some("job".into()),
        post_process: PostProcess::DownloadOnly,
        ..JobOptions::new(scratch.out())
    };
    let started = std::time::Instant::now();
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
    let elapsed = started.elapsed();
    assert!(elapsed < Duration::from_secs(2), "{elapsed:?}");
}
