//! Pipelining through the whole engine at depths 1, 2, 4 and 8, against a test server with a
//! simulated round trip so the pipeline really fills: the bytes are the source's, the server
//! holds as many requests as the depth and never more, and a fault in the middle of a pipeline
//! costs exactly what it costs without one. Each answer is followed by the request that takes its
//! place while the next answer is still awaited, so the pipeline never drains to refill. The
//! fault matrix (`matrix.rs`) covers every fault at depth 4 as well.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::HashSet;
use std::time::Duration;

use fusenet::{Engine, JobError, MissingReason, Tuning};
use fusenet_testserver::{ArticleSource, Faults};
use support::*;

const DEPTHS: [u8; 4] = [1, 2, 4, 8];

const CONNECTIONS: u16 = 2;

const ROUND_TRIP: Duration = Duration::from_millis(40);

fn post() -> ArticleSource {
    files_source(&[("a.bin", 1_500_000), ("b.bin", 420_000)], 60_000)
}

fn over_a_link(faults: Faults) -> Faults {
    Faults {
        latency: Some(ROUND_TRIP),
        ..faults
    }
}

async fn farm(faults: Faults, depth: u8, tuning: Tuning) -> Farm {
    Farm::start_pipelined(
        post(),
        vec![(over_a_link(faults), None)],
        CONNECTIONS,
        depth,
        tuning,
    )
    .await
}

/// [`Tuning::quick`] with a read-idle timeout of 5 s, for every test whose fault is not silence:
/// an answer a starved runner delays by 400 ms would otherwise be one more request.
fn steady() -> Tuning {
    let mut tuning = Tuning::quick();
    tuning.read_idle_timeout = Duration::from_secs(5);
    tuning
}

fn total_asked(farm: &Farm) -> u64 {
    farm.servers[0].stats().total_bodies()
}

#[tokio::test]
async fn every_depth_downloads_the_source_and_fills_the_pipeline_to_its_depth() {
    for depth in DEPTHS {
        let farm = farm(Faults::default(), depth, steady()).await;
        let (result, _) = farm.run().await;
        let report = result.unwrap();
        assert!(report.missing.is_empty(), "depth {depth}");
        farm.assert_identical();
        let stats = farm.servers[0].stats();
        assert_eq!(
            stats.total_bodies(),
            farm.every_id().len() as u64,
            "depth {depth}: each article asked for once"
        );
        assert_eq!(
            stats.peak_unanswered,
            u64::from(depth),
            "depth {depth}: the server held exactly the depth"
        );
        assert_eq!(report.servers[0].retries, 0);
    }
}

#[tokio::test]
async fn each_answer_is_followed_by_a_request_before_the_pipeline_drains() {
    for depth in [2, 4, 8] {
        let source = files_source(&[("a.bin", 1_200_000)], 60_000);
        let every: HashSet<String> = (1..=source.part_count(0).unwrap())
            .map(|part| source.message_id(0, part))
            .collect();
        let held_but = |answered: &str| Faults {
            hold: every.iter().filter(|id| *id != answered).cloned().collect(),
            ..Faults::default()
        };
        // The default patience, so an article held for as long as the test needs is not taken
        // for a dead connection.
        let farm = Farm::start_pipelined(
            source,
            vec![(held_but(""), None)],
            1,
            depth,
            Tuning::default(),
        )
        .await;
        let handle = farm
            .engine
            .submit(farm.nzb(), farm.options())
            .await
            .unwrap();
        let server = &farm.servers[0];
        let depth = u64::from(depth);
        until("a full pipeline", || {
            let stats = server.stats();
            stats.bodies_read == depth && stats.body_order.len() == 1
        })
        .await;

        // One answer, and every other article still held: a pipeline that is refilled as each
        // answer arrives asks for one more, and one that waits until it drains asks for none.
        let first = server.stats().body_order[0].clone();
        server.set_faults(held_but(&first));
        until("the request that takes the answered one's place", || {
            server.stats().bodies_read == depth + 1
        })
        .await;

        server.set_faults(Faults::default());
        let report = patiently(handle.wait()).await.unwrap();
        assert!(report.missing.is_empty(), "depth {depth}");
        farm.assert_identical();
        let stats = server.stats();
        assert_eq!(stats.peak_unanswered, depth, "depth {depth}");
        assert_eq!(stats.total_bodies(), every.len() as u64, "depth {depth}");
    }
}

#[tokio::test]
async fn a_connection_dropped_in_the_middle_of_a_pipeline_costs_one_more_request() {
    for depth in DEPTHS {
        let source = post();
        let dropped = source.message_id(0, 6);
        let farm = farm(
            Faults {
                drop_first_bodies: [(dropped.clone(), 1)].into(),
                ..Faults::default()
            },
            depth,
            steady(),
        )
        .await;
        let (result, _) = farm.run().await;
        let report = result.unwrap();
        assert!(report.missing.is_empty(), "depth {depth}");
        farm.assert_identical();
        assert_eq!(farm.asked(0, &dropped), 2, "depth {depth}");
        assert_eq!(
            total_asked(&farm),
            farm.every_id().len() as u64 + 1,
            "depth {depth}: the requests behind it were never answered, so they are asked once"
        );
        assert_eq!(report.servers[0].retries, 1, "depth {depth}");
    }
}

#[tokio::test]
async fn a_missing_article_in_the_middle_of_a_pipeline_is_missing_and_nothing_else_is() {
    for depth in DEPTHS {
        let source = post();
        let gone = source.message_id(0, 4);
        let farm = farm(
            Faults {
                missing: [gone.clone()].into(),
                ..Faults::default()
            },
            depth,
            steady(),
        )
        .await;
        let (result, _) = farm.run().await;
        let report = result.unwrap();
        let lost: Vec<_> = report
            .missing
            .iter()
            .map(|missing| (missing.file.get(), missing.segment.get(), missing.reason))
            .collect();
        assert_eq!(
            lost,
            [(0, 3, MissingReason::ArticleNotFound)],
            "depth {depth}"
        );
        assert_eq!(total_asked(&farm), farm.every_id().len() as u64);
        assert_eq!(
            sha256_file(&farm.output("b.bin")),
            farm.source.expected_sha256(1).unwrap()
        );
    }
}

#[tokio::test]
async fn an_article_that_stalls_in_the_middle_of_a_pipeline_is_given_up_after_its_retries() {
    // Short enough to cut the stalled article four times in seconds, and longer than a starved
    // runner delays an answer that is on its way.
    let mut cutting = Tuning::quick();
    cutting.read_idle_timeout = Duration::from_secs(1);
    for depth in [2, 8] {
        let source = post();
        let stuck = source.message_id(0, 5);
        let farm = farm(
            Faults {
                stall: [stuck.clone()].into(),
                ..Faults::default()
            },
            depth,
            cutting.clone(),
        )
        .await;
        let (result, _) = farm.run().await;
        let report = result.unwrap();
        let lost: Vec<_> = report
            .missing
            .iter()
            .map(|missing| (missing.segment.get(), missing.reason))
            .collect();
        assert_eq!(lost, [(4, MissingReason::ServerFailed)], "depth {depth}");
        assert_eq!(
            farm.asked(0, &stuck),
            4,
            "depth {depth}: one try, three retries"
        );
        assert_eq!(
            total_asked(&farm),
            farm.every_id().len() as u64 + 3,
            "depth {depth}: only the stalled article is asked again"
        );
    }
}

#[tokio::test]
async fn a_server_that_wants_a_group_gets_one_in_the_middle_of_a_pipeline() {
    for depth in DEPTHS {
        let farm = farm(
            Faults {
                require_group: Some(fusenet_testserver::GROUP.to_owned()),
                ..Faults::default()
            },
            depth,
            steady(),
        )
        .await;
        let (result, _) = farm.run().await;
        assert!(result.unwrap().missing.is_empty(), "depth {depth}");
        farm.assert_identical();
        let stats = farm.servers[0].stats();
        assert!(
            stats.group_commands >= 1 && stats.group_commands <= u64::from(CONNECTIONS),
            "depth {depth}: one GROUP per connection at most, saw {}",
            stats.group_commands
        );
    }
}

/// The server holds every article from the 30th on, so each connection's pipeline fills with
/// eight requests that will not be answered until the job is gone. Nothing gives up on a held
/// article before PATIENCE, so a cancel that waited for the answers would never return in time.
#[tokio::test]
async fn cancelling_with_full_pipelines_stops_at_once_and_removes_the_work() {
    const DEPTH: u8 = 8;
    const ANSWERED: u32 = 29;
    let source = files_source(&[("a.bin", 6_000_000)], 60_000);
    let parts = source.part_count(0).unwrap();
    let held = Faults {
        hold: (ANSWERED + 1..=parts)
            .map(|part| source.message_id(0, part))
            .collect(),
        ..Faults::default()
    };
    let mut patient = Tuning::quick();
    patient.read_idle_timeout = 2 * PATIENCE;
    patient.article_deadline_floor = 2 * PATIENCE;
    patient.stall_limit = 2 * PATIENCE;
    let farm = Farm::start_pipelined(source, vec![(held, None)], CONNECTIONS, DEPTH, patient).await;
    let handle = farm
        .engine
        .submit(farm.nzb(), farm.options())
        .await
        .unwrap();
    let server = &farm.servers[0];
    let full = u64::from(ANSWERED) + u64::from(CONNECTIONS) * u64::from(DEPTH);
    until("both pipelines full of held articles", || {
        let stats = server.stats();
        stats.bodies_finished == u64::from(ANSWERED) && stats.bodies_read == full
    })
    .await;
    let work = farm.scratch.work().join(handle.id().to_string());
    handle.cancel().await;
    assert!(matches!(
        patiently(handle.wait()).await,
        Err(JobError::Cancelled)
    ));
    assert!(!work.exists());
    assert_eq!(
        server.stats().bodies_read,
        full,
        "nothing is asked for after the cancel"
    );
}

#[tokio::test]
async fn a_pipelined_job_shut_down_midway_resumes_without_fetching_what_it_wrote() {
    let source = files_source(&[("a.bin", 4_200_000)], 60_000);
    let farm = Farm::start_pipelined(
        source,
        vec![(
            Faults {
                latency: Some(Duration::from_millis(60)),
                ..Faults::default()
            },
            None,
        )],
        CONNECTIONS,
        8,
        steady(),
    )
    .await;
    let handle = farm
        .engine
        .submit(farm.nzb(), farm.options())
        .await
        .unwrap();
    let progress = handle.progress();
    let deadline = tokio::time::Instant::now() + PATIENCE;
    while progress.borrow().segments_done < 20 {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    farm.engine.clone().shutdown().await;
    assert!(matches!(
        patiently(handle.wait()).await,
        Err(JobError::Interrupted { .. })
    ));
    let first = farm.servers[0].stats();

    let mut config = engine_config(&farm.servers[0], false, farm.scratch.work(), CONNECTIONS);
    config.servers[0].pipeline_depth = 8;
    config.tuning = steady();
    let engine = Engine::new(config).unwrap();
    let report = patiently(
        engine
            .submit(farm.nzb(), farm.options())
            .await
            .unwrap()
            .wait(),
    )
    .await
    .unwrap();
    assert!(report.missing.is_empty());
    farm.assert_identical();
    let ids = farm.every_id();
    let second = farm.servers[0].stats();
    let again = ids
        .iter()
        .filter(|id| first.body_count(id) > 0 && second.body_count(id) > first.body_count(id))
        .count();
    assert_eq!(
        report.resumed_segments as usize
            + ids
                .iter()
                .filter(|id| second.body_count(id) > first.body_count(id))
                .count(),
        ids.len(),
        "every segment is restored or fetched, and none is both"
    );
    assert!(
        again <= usize::from(CONNECTIONS) * 8 + 2 * usize::from(CONNECTIONS),
        "{again} segments fetched in both runs; only those in flight or queued for the writer may be"
    );
}

#[tokio::test]
async fn a_connection_that_fails_waits_out_its_backoff_before_it_asks_again() {
    let source = files_source(&[("a.bin", 1_200_000)], 30_000);
    let dropped: Vec<_> = (1..=40)
        .step_by(8)
        .map(|part| (source.message_id(0, part + 3), 1))
        .collect();
    let backoff = Duration::from_millis(400);
    let mut tuning = steady();
    tuning.backoff_initial = backoff;
    tuning.backoff_max = backoff;
    let farm = Farm::start_pipelined(
        source,
        vec![(
            Faults {
                latency: Some(Duration::from_millis(15)),
                drop_first_bodies: dropped.iter().cloned().collect(),
                ..Faults::default()
            },
            None,
        )],
        1,
        8,
        tuning,
    )
    .await;
    let (result, _) = farm.run().await;
    assert!(result.unwrap().missing.is_empty());
    farm.assert_identical();
    let starts = farm.servers[0].stats().connection_times;
    assert_eq!(
        starts.len(),
        dropped.len() + 1,
        "one session per failure, and the first"
    );
    for pair in starts.windows(2) {
        // timing: a floor the engine's own backoff sets, between session stamps; load only adds.
        assert!(
            pair[1] - pair[0] >= backoff.mul_f64(0.8),
            "a session began {:?} after the one before it failed",
            pair[1] - pair[0]
        );
    }
}
