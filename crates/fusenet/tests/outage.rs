//! What a job says when the servers failed it and not the post: a server that logs in and then
//! fails every body must not read as a post whose articles are gone.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::HashSet;
use std::path::Path;
use std::time::Duration;

use fusenet::{
    FailureKind, JobError, JobOptions, JobReport, MissingReason, PostProcess, ServerFailure,
    ServerId, Tuning,
};
use fusenet_testserver::{ArticleSource, Faults};
use support::*;

const SEGMENTS: u32 = 10;

/// One file in ten articles, with no PAR2 data to cover a loss.
fn plain_post() -> ArticleSource {
    files_source(&[("a.bin", 300_000)], 30_000)
}

fn ids(source: &ArticleSource) -> Vec<String> {
    (1..=source.part_count(0).unwrap())
        .map(|part| source.message_id(0, part))
        .collect()
}

fn set(ids: impl IntoIterator<Item = String>) -> HashSet<String> {
    ids.into_iter().collect()
}

/// `Tuning::quick()` with a penalty short enough that a server that fails every article is given up on
/// by the segments in a second or two. The read-idle timeout is 5 s: every failure here is a
/// hang-up, and an answer a starved runner delays by 400 ms would otherwise be one more.
fn hurried() -> Tuning {
    let mut tuning = Tuning::quick();
    tuning.penalty = Duration::from_millis(100);
    tuning.read_idle_timeout = Duration::from_secs(5);
    tuning
}

fn unpacking(farm: &Farm) -> JobOptions {
    JobOptions {
        post_process: PostProcess::Unpack,
        ..farm.options()
    }
}

async fn run(farm: &Farm) -> Result<JobReport, JobError> {
    let handle = farm
        .engine
        .submit(farm.nzb(), unpacking(farm))
        .await
        .unwrap();
    patiently(handle.wait()).await
}

#[tokio::test]
async fn a_server_that_logs_in_and_drops_every_body_fails_the_job_servers_failed_not_incomplete() {
    let source = plain_post();
    let farm = Farm::start(
        source.clone(),
        vec![Faults {
            disconnect_mid_body: set(ids(&source)),
            ..Faults::default()
        }],
        2,
        hurried(),
    )
    .await;
    let error = run(&farm).await.unwrap_err();
    assert!(error.is_server_failure(), "{error}");
    assert_eq!(error.kind(), FailureKind::ServerFailure);
    assert!(error.is_transient());
    let JobError::ServersFailed {
        lost_segments,
        failures,
        verdict,
    } = error
    else {
        panic!("{error}");
    };
    assert_eq!(lost_segments, SEGMENTS);
    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0].0, ServerId::new(0));
    assert!(
        matches!(failures[0].1, ServerFailure::Unreachable(_)),
        "{:?}",
        failures[0].1
    );
    let JobError::Incomplete {
        missing_segments,
        total_segments,
        work_dir,
    } = *verdict
    else {
        panic!("{verdict}");
    };
    assert_eq!((missing_segments, total_segments), (SEGMENTS, SEGMENTS));
    assert!(work_dir.is_dir(), "the work directory stays");
}

#[tokio::test]
async fn a_job_that_failed_servers_failed_asks_only_for_what_was_lost_when_it_is_run_again() {
    let source = plain_post();
    let ids = ids(&source);
    let lost = ids[3..6].to_vec();
    let farm = Farm::start(
        source,
        vec![Faults {
            disconnect_mid_body: set(lost.clone()),
            ..Faults::default()
        }],
        2,
        hurried(),
    )
    .await;
    let error = run(&farm).await.unwrap_err();
    let JobError::ServersFailed {
        lost_segments,
        verdict,
        ..
    } = error
    else {
        panic!("{error}");
    };
    assert_eq!(lost_segments, 3);
    assert!(
        matches!(
            *verdict,
            JobError::Incomplete {
                missing_segments: 3,
                total_segments: SEGMENTS,
                ..
            }
        ),
        "{verdict}"
    );

    farm.servers[0].set_faults(Faults::default());
    let report = run(&farm).await.unwrap();
    assert!(report.missing.is_empty(), "{:?}", report.missing);
    assert_eq!(report.resumed_segments, 7);
    for id in &ids {
        let asked = if lost.contains(id) { 4 + 1 } else { 1 };
        assert_eq!(
            farm.asked(0, id),
            asked,
            "{id}: a lost article had one try and three retries, then one more; the rest none"
        );
    }
    farm.assert_identical();
}

#[tokio::test]
async fn a_post_whose_articles_are_gone_still_fails_incomplete_and_is_no_server_failure() {
    let source = plain_post();
    let farm = Farm::start(
        source.clone(),
        vec![Faults {
            missing: set(ids(&source)),
            ..Faults::default()
        }],
        2,
        hurried(),
    )
    .await;
    let error = run(&farm).await.unwrap_err();
    assert!(
        matches!(
            error,
            JobError::Incomplete {
                missing_segments: SEGMENTS,
                total_segments: SEGMENTS,
                ..
            }
        ),
        "{error}"
    );
    assert!(!error.is_server_failure());
    assert_eq!(error.kind(), FailureKind::Incomplete);
    assert!(!error.is_transient());
}

#[tokio::test]
async fn a_post_that_par2_cannot_repair_still_fails_unrepairable_and_is_no_server_failure() {
    let source = fixture("dod2-repair", &[]);
    let alpha_and_beta = (0..2)
        .flat_map(|file| {
            let source = &source;
            (1..=source.part_count(file).unwrap()).map(move |part| source.message_id(file, part))
        })
        .collect::<Vec<_>>();
    let farm = Farm::start(
        source,
        vec![Faults {
            missing: set(alpha_and_beta),
            ..Faults::default()
        }],
        2,
        hurried(),
    )
    .await;
    let error = run(&farm).await.unwrap_err();
    assert!(
        matches!(error, JobError::Unrepairable { .. }),
        "28 slices lost, 15 blocks posted: {error}"
    );
    assert!(!error.is_server_failure());
    assert_eq!(error.kind(), FailureKind::Unrepairable);
}

#[tokio::test]
async fn a_mix_of_430s_and_transport_losses_is_servers_failed_and_counts_only_the_transport_losses()
{
    let source = plain_post();
    let ids = ids(&source);
    let farm = Farm::start(
        source,
        vec![Faults {
            missing: set(ids.iter().step_by(2).cloned()),
            disconnect_mid_body: set(ids.iter().skip(1).step_by(2).cloned()),
            ..Faults::default()
        }],
        2,
        hurried(),
    )
    .await;
    let error = run(&farm).await.unwrap_err();
    let JobError::ServersFailed {
        lost_segments,
        verdict,
        ..
    } = error
    else {
        panic!("{error}");
    };
    assert_eq!(lost_segments, 5, "the five the server failed to deliver");
    assert!(
        matches!(
            *verdict,
            JobError::Incomplete {
                missing_segments: SEGMENTS,
                total_segments: SEGMENTS,
                ..
            }
        ),
        "the verdict counts the articles the server lacks as well: {verdict}"
    );
}

#[tokio::test]
async fn a_job_that_par2_completes_despite_transport_losses_stays_ok() {
    let source = fixture("dod2-repair", &[]);
    let lost = [
        source.message_id(0, 3),
        source.message_id(0, 8),
        source.message_id(1, 2),
    ];
    let farm = Farm::start(
        source,
        vec![Faults {
            disconnect_mid_body: set(lost),
            ..Faults::default()
        }],
        2,
        hurried(),
    )
    .await;
    let report = run(&farm).await.unwrap();
    assert!(report.repair.is_some(), "PAR2 rebuilt what the server lost");
    assert_eq!(report.missing.len(), 3);
    assert!(
        report
            .missing
            .iter()
            .all(|missing| missing.reason == MissingReason::ServerFailed),
        "{:?}",
        report.missing
    );
    for name in ["alpha.bin", "beta.bin", "gamma.txt"] {
        let posted = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/e2e/dod2-repair")
            .join(name);
        assert_eq!(
            sha256_file(&farm.output(name)),
            sha256_file(&posted),
            "{name}"
        );
    }
}
