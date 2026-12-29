//! A post fetched from several servers: what the primary lacks comes from the backup, what
//! fails is retried where it failed first, and a server that cannot be used is given up.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::HashSet;
use std::time::Duration;

use fusenet::{
    ConfigError, CorruptReason, JobError, JobEvent, JobWarning, MissingReason, ServerFailure,
    ServerId, SubmitError, Tuning,
};
use fusenet_testserver::{ArticleSource, DeadAddress, Faults};
use support::*;

fn post() -> ArticleSource {
    files_source(
        &[("a.bin", 900_000), ("b.bin", 450_000), ("c.nfo", 3_000)],
        100_000,
    )
}

/// [`Tuning::quick`] with a read-idle timeout of 5 s: no fault here is silence, and an answer a
/// starved runner delays by 400 ms would otherwise be one more retry.
fn steady() -> Tuning {
    let mut tuning = Tuning::quick();
    tuning.read_idle_timeout = Duration::from_secs(5);
    tuning
}

/// [`Tuning::quick`] with every limit on a silent article past PATIENCE, for a test that holds an
/// article until it stops the job.
fn holding() -> Tuning {
    let mut tuning = Tuning::quick();
    tuning.read_idle_timeout = 2 * PATIENCE;
    tuning.article_deadline_floor = 2 * PATIENCE;
    tuning.stall_limit = 2 * PATIENCE;
    tuning
}

fn set(ids: impl IntoIterator<Item = String>) -> HashSet<String> {
    ids.into_iter().collect()
}

fn unavailable(events: &[JobEvent]) -> Vec<(ServerId, ServerFailure)> {
    events
        .iter()
        .filter_map(|event| match event {
            JobEvent::ServerUnavailable { server, reason } => Some((*server, reason.clone())),
            _ => None,
        })
        .collect()
}

fn missing_events(events: &[JobEvent]) -> usize {
    events
        .iter()
        .filter(|event| matches!(event, JobEvent::SegmentMissing { .. }))
        .count()
}

#[tokio::test]
async fn the_backup_serves_exactly_what_the_primary_lacks() {
    let source = post();
    let probe = Farm::start(source.clone(), vec![Faults::default()], 3, steady()).await;
    let lacking = set(probe.every_id().into_iter().step_by(3));
    drop(probe);
    let farm = Farm::start(
        source,
        vec![
            Faults {
                missing: lacking.clone(),
                ..Faults::default()
            },
            Faults::default(),
        ],
        3,
        steady(),
    )
    .await;
    let (result, events) = farm.run().await;
    let report = result.unwrap();
    assert!(report.missing.is_empty());
    assert_eq!(missing_events(&events), 0);
    farm.assert_identical();
    for id in farm.every_id() {
        assert_eq!(farm.asked(0, &id), 1, "the primary is asked once for {id}");
        let wanted = u64::from(lacking.contains(&id));
        assert_eq!(farm.asked(1, &id), wanted, "the backup for {id}");
    }
    assert_eq!(report.servers.len(), 2);
    assert_eq!(report.servers[0].articles_missing as usize, lacking.len());
    assert_eq!(report.servers[1].articles_fetched as usize, lacking.len());
    assert_eq!(report.servers[1].articles_missing, 0);
    assert_eq!(
        report.servers[0].articles_fetched as usize + lacking.len(),
        farm.every_id().len()
    );
}

#[tokio::test]
async fn a_backup_that_is_never_needed_is_never_connected_to() {
    let farm = Farm::start(
        post(),
        vec![Faults::default(), Faults::default()],
        3,
        steady(),
    )
    .await;
    let report = farm.run().await.0.unwrap();
    farm.assert_identical();
    assert_eq!(farm.servers[1].stats().connections_opened, 0);
    assert_eq!(farm.servers[1].stats().total_bodies(), 0);
    assert_eq!(report.servers[1].articles_fetched, 0);
}

#[tokio::test]
async fn a_job_submitted_to_servers_the_caller_names_connects_to_those_alone() {
    // The engine's list has a server that refuses the login; the caller leaves it out of the job.
    let farm = Farm::start(
        post(),
        vec![
            Faults {
                auth_fail: true,
                ..Faults::default()
            },
            Faults::default(),
        ],
        3,
        steady(),
    )
    .await;
    let handle = farm
        .engine
        .submit_to(
            vec![farm.config.servers[1].clone()],
            farm.nzb(),
            farm.options(),
        )
        .await
        .unwrap();
    let ports: Vec<u16> = handle.servers().iter().map(|server| server.port).collect();
    assert_eq!(ports, [farm.config.servers[1].port]);
    patiently(handle.wait()).await.unwrap();
    farm.assert_identical();
    assert_eq!(farm.servers[0].stats().connections_opened, 0);

    let refused = farm
        .engine
        .submit_to(Vec::new(), farm.nzb(), farm.options())
        .await
        .unwrap_err();
    assert!(
        matches!(refused, SubmitError::Servers(ConfigError::NoServers)),
        "{refused}"
    );
}

#[tokio::test]
async fn a_backup_opens_only_as_many_connections_as_it_has_articles_to_fetch_at_once() {
    let source = post();
    let probe = Farm::start(source.clone(), vec![Faults::default()], 3, steady()).await;
    let ids = probe.every_id();
    drop(probe);
    let farm = Farm::start(
        source,
        vec![
            Faults {
                missing: set([ids[2].clone()]),
                ..Faults::default()
            },
            Faults::default(),
        ],
        6,
        steady(),
    )
    .await;
    farm.run().await.0.unwrap();
    farm.assert_identical();
    assert_eq!(farm.servers[1].stats().connections_opened, 1);
    assert_eq!(farm.asked(1, &ids[2]), 1);
}

#[tokio::test]
async fn a_segment_missing_everywhere_is_reported_once_with_the_last_servers_reason() {
    let source = post();
    let probe = Farm::start(source.clone(), vec![Faults::default()], 3, steady()).await;
    let ids = probe.every_id();
    drop(probe);
    let (gone_then_corrupt, corrupt_then_gone) = (ids[1].clone(), ids[4].clone());
    let farm = Farm::start(
        source,
        vec![
            Faults {
                missing: set([gone_then_corrupt.clone()]),
                corrupt: set([corrupt_then_gone.clone()]),
                ..Faults::default()
            },
            Faults {
                corrupt: set([gone_then_corrupt.clone()]),
                missing: set([corrupt_then_gone.clone()]),
                ..Faults::default()
            },
        ],
        3,
        steady(),
    )
    .await;
    let (result, events) = farm.run().await;
    let report = result.unwrap();
    assert_eq!(report.missing.len(), 2);
    assert_eq!(
        report.missing[0].reason,
        MissingReason::Corrupt(CorruptReason::CrcMismatch)
    );
    assert_eq!(report.missing[1].reason, MissingReason::ArticleNotFound);
    assert_eq!(
        missing_events(&events),
        2,
        "a segment is missing once every server has been asked, and not before"
    );
    for id in [&gone_then_corrupt, &corrupt_then_gone] {
        assert_eq!((farm.asked(0, id), farm.asked(1, id)), (1, 1), "{id}");
    }
    assert_eq!(report.servers[0].articles_missing, 2);
    assert_eq!(report.servers[1].articles_missing, 2);
}

/// Several providers answer `451` for an article taken down after a notice. A post of them on one
/// server is a post whose articles are gone there, not a server that fails.
#[tokio::test]
async fn an_article_answered_451_is_missing_there_and_no_fault_of_the_server() {
    let source = post();
    let probe = Farm::start(source.clone(), vec![Faults::default()], 3, steady()).await;
    let ids = probe.every_id();
    drop(probe);
    let taken_down = |ids: &[String]| Faults {
        respond_with: ids
            .iter()
            .map(|id| (id.clone(), (451, "Article removed".to_owned())))
            .collect(),
        ..Faults::default()
    };
    let farm = Farm::start(
        source,
        vec![taken_down(&ids), taken_down(&ids[..1])],
        3,
        steady(),
    )
    .await;
    let (result, events) = farm.run().await;
    let report = result.unwrap();
    let missing: Vec<MissingReason> = report.missing.iter().map(|lost| lost.reason).collect();
    assert_eq!(missing, [MissingReason::ArticleNotFound]);
    for id in &ids {
        assert_eq!((farm.asked(0, id), farm.asked(1, id)), (1, 1), "{id}");
    }
    assert_eq!(report.servers[0].articles_missing as usize, ids.len());
    assert!(
        !events.iter().any(|event| matches!(
            event,
            JobEvent::Warning(
                JobWarning::ConnectionLost { .. } | JobWarning::ServerPenalised { .. }
            )
        )),
        "{events:?}"
    );
}

#[tokio::test]
async fn a_failure_that_passes_is_retried_on_the_same_server_and_the_backup_never_hears_of_it() {
    let source = post();
    let probe = Farm::start(source.clone(), vec![Faults::default()], 3, steady()).await;
    let id = probe.every_id()[3].clone();
    drop(probe);
    let farm = Farm::start(
        source,
        vec![
            Faults {
                drop_first_bodies: [(id.clone(), 2)].into(),
                ..Faults::default()
            },
            Faults::default(),
        ],
        3,
        steady(),
    )
    .await;
    let report = farm.run().await.0.unwrap();
    assert!(report.missing.is_empty());
    farm.assert_identical();
    assert_eq!(farm.asked(0, &id), 3);
    assert_eq!(farm.asked(1, &id), 0);
    assert_eq!(report.servers[0].retries, 2);
    assert_eq!(report.servers[1].articles_fetched, 0);
}

#[tokio::test]
async fn an_article_that_always_fails_is_tried_four_times_on_the_primary_and_then_the_backup() {
    let source = post();
    let probe = Farm::start(source.clone(), vec![Faults::default()], 3, steady()).await;
    let id = probe.every_id()[5].clone();
    drop(probe);
    let farm = Farm::start(
        source,
        vec![
            Faults {
                disconnect_mid_body: set([id.clone()]),
                ..Faults::default()
            },
            Faults::default(),
        ],
        3,
        steady(),
    )
    .await;
    let (result, events) = farm.run().await;
    let report = result.unwrap();
    assert!(report.missing.is_empty());
    farm.assert_identical();
    assert_eq!(farm.asked(0, &id), 4, "one try and three retries");
    assert_eq!(farm.asked(1, &id), 1);
    assert_eq!(report.servers[0].retries, 3);
    assert_eq!(report.servers[0].unavailable, None);
    assert_eq!(missing_events(&events), 0);
}

/// Articles many times the size of the buffers they stream through fail on the primary after
/// some of their bytes are on disk: one fails its CRC, one is cut off mid-body. The bytes they
/// left are overwritten by the backup's copies.
#[tokio::test]
async fn articles_that_fail_halfway_to_disk_leave_nothing_once_fetched_again() {
    let source = files_source(&[("a.bin", 2_000_000), ("b.bin", 900_000)], 400_000);
    let probe = Farm::start(source.clone(), vec![Faults::default()], 1, steady()).await;
    let ids = probe.every_id();
    drop(probe);
    let (damaged, cut) = (ids[1].clone(), ids[6].clone());
    let farm = Farm::start(
        source,
        vec![
            Faults {
                corrupt: set([damaged.clone()]),
                disconnect_mid_body: set([cut.clone()]),
                ..Faults::default()
            },
            Faults::default(),
        ],
        3,
        steady(),
    )
    .await;
    let (result, events) = farm.run().await;
    let report = result.unwrap();
    assert!(report.missing.is_empty());
    assert_eq!(missing_events(&events), 0);
    farm.assert_identical();
    assert_eq!((farm.asked(1, &damaged), farm.asked(1, &cut)), (1, 1));
}

/// a.bin in three parts of 700 KB, and b.bin, whose first part is as long as a.bin's and holds
/// other bytes. Returns a.bin's message-ids and then b.bin's first.
fn three_parts() -> (ArticleSource, Vec<String>) {
    let source = files_source(&[("a.bin", 2_100_000), ("b.bin", 1_000_000)], 700_000);
    let ids = (1..=3)
        .map(|part| source.message_id(0, part))
        .chain([source.message_id(1, 1)])
        .collect();
    (source, ids)
}

/// The primary answers part 2 of a.bin with the article of `served`, which begins at the
/// file's first byte, and is cut off after a few hundred KB of it: the server whose index
/// points at the wrong article.
fn misplaced_and_cut(ids: &[String], served: &str) -> Faults {
    Faults {
        serve_instead: [(ids[1].clone(), served.to_owned())].into(),
        disconnect_mid_body: set([ids[1].clone()]),
        ..Faults::default()
    }
}

/// The wrong articles: a.bin's own part 1, the reviewer's case, and b.bin's, whose bytes would
/// show if any of them reached the file.
fn wrong_articles(ids: &[String]) -> [(&'static str, String); 2] {
    [
        ("its own part 1", ids[0].clone()),
        ("another file's part 1", ids[3].clone()),
    ]
}

/// Part 1 is in its file when the wrong article for part 2 starts to arrive over the same
/// bytes. That article never ends, and the bytes part 1 put there stay part 1's.
#[tokio::test]
async fn a_wrong_article_cut_off_halfway_leaves_the_article_already_in_its_place_untouched() {
    let (source, ids) = three_parts();
    for (case, served) in wrong_articles(&ids) {
        let farm = Farm::start(
            source.clone(),
            vec![misplaced_and_cut(&ids, &served), Faults::default()],
            1,
            steady(),
        )
        .await;
        let (result, events) = farm.run().await;
        let report = result.unwrap();
        assert!(report.missing.is_empty(), "{case}");
        assert_eq!(missing_events(&events), 0, "{case}");
        let asked = farm.servers[0].stats().body_order;
        assert_eq!(
            asked[..2],
            ids[..2],
            "{case}: part 1 was in before part 2 was asked for"
        );
        assert_eq!(farm.asked(1, &ids[1]), 1, "{case}");
        farm.assert_identical();
    }
}

/// The same, after a restart: part 1 was written by the run before, so this run knows it only
/// from the journal.
#[tokio::test]
async fn a_wrong_article_cut_off_halfway_leaves_an_article_an_earlier_run_wrote_untouched() {
    let (source, ids) = three_parts();
    for (case, served) in wrong_articles(&ids) {
        let farm = Farm::start(
            source.clone(),
            vec![
                Faults {
                    hold: set([ids[1].clone()]),
                    ..Faults::default()
                },
                Faults::default(),
            ],
            1,
            holding(),
        )
        .await;
        let handle = farm
            .engine
            .submit(farm.nzb(), farm.options())
            .await
            .unwrap();
        let progress = handle.progress();
        until(&format!("{case}: part 1"), || {
            progress.borrow().bytes_done >= 700_000
        })
        .await;
        farm.engine.clone().shutdown().await;
        assert!(matches!(
            patiently(handle.wait()).await,
            Err(JobError::Interrupted { .. })
        ));
        assert_eq!(farm.asked(0, &ids[0]), 1, "{case}");

        let stalled = farm.asked(0, &ids[1]);
        farm.servers[0].set_faults(misplaced_and_cut(&ids, &served));
        let engine = fusenet::Engine::new(farm.config.clone()).unwrap();
        let handle = engine.submit(farm.nzb(), farm.options()).await.unwrap();
        let events = handle.events();
        let report = patiently(handle.wait()).await.unwrap();
        let events = drain(events).await;
        assert!(report.missing.is_empty(), "{case}");
        assert_eq!(report.resumed_segments, 1, "{case}");
        assert_eq!(
            report
                .servers
                .iter()
                .map(|row| row.segments_supplied)
                .sum::<u32>()
                + report.resumed_segments,
            farm.every_id().len() as u32,
            "{case}: no provider gets credit again for the restored segment"
        );
        assert_eq!(missing_events(&events), 0, "{case}");
        assert_eq!(
            farm.asked(0, &ids[0]),
            1,
            "{case}: part 1 is not fetched again"
        );
        assert!(
            farm.asked(0, &ids[1]) > stalled,
            "{case}: the wrong article was sent"
        );
        farm.assert_identical();
    }
}

/// The bytes of file `file` of `source`.
fn posted(source: &ArticleSource, file: usize) -> Vec<u8> {
    let ArticleSource::Files { files, .. } = source else {
        panic!("not a post of files");
    };
    files[file].1.clone()
}

/// The primary answers part 2 of a.bin with b.bin's part 1, whole and intact, which claims
/// a.bin's first 700 KB, the bytes part 1 already put there. A backup, if there is one, has
/// the right article.
fn wrong_and_whole(ids: &[String], backup: bool) -> Vec<Faults> {
    let wrong = Faults {
        serve_instead: [(ids[1].clone(), ids[3].clone())].into(),
        ..Faults::default()
    };
    if backup {
        vec![wrong, Faults::default()]
    } else {
        vec![wrong]
    }
}

/// The scheduler rejects the wrong article once the file's other articles outvote it, after it
/// arrived. Its bytes never get to part 1's: with a backup the file is whole, and without one
/// part 2 is missing and part 1 is still a.bin's own.
#[tokio::test]
async fn a_wrong_article_that_arrives_whole_over_an_article_in_its_place_never_reaches_its_bytes() {
    let (source, ids) = three_parts();
    let a_bin = posted(&source, 0);
    for backup in [true, false] {
        let farm = Farm::start(source.clone(), wrong_and_whole(&ids, backup), 1, steady()).await;
        let (result, events) = farm.run().await;
        let report = result.unwrap();
        let asked = farm.servers[0].stats().body_order;
        assert_eq!(
            asked[..2],
            ids[..2],
            "part 1 was in before part 2 was asked for"
        );
        if backup {
            assert!(report.missing.is_empty(), "{:?}", report.missing);
            assert_eq!(missing_events(&events), 0);
            assert_eq!(farm.asked(1, &ids[1]), 1);
            farm.assert_identical();
            continue;
        }
        let missing: Vec<_> = report
            .missing
            .iter()
            .map(|m| (m.segment.get(), m.reason))
            .collect();
        assert_eq!(missing, [(1, MissingReason::Outlier)]);
        let output = std::fs::read(farm.output("a.bin")).unwrap();
        assert_eq!(output.len(), a_bin.len());
        assert!(output[..700_000] == a_bin[..700_000], "part 1 is a.bin's");
        assert!(
            output[1_400_000..] == a_bin[1_400_000..],
            "part 3 is a.bin's"
        );
    }
}

/// The same, after a restart: part 1 was written by the run before, so this run knows it only
/// from the journal.
#[tokio::test]
async fn a_wrong_article_that_arrives_whole_never_reaches_an_article_an_earlier_run_wrote() {
    let (source, ids) = three_parts();
    let farm = Farm::start(
        source.clone(),
        vec![
            Faults {
                hold: set([ids[1].clone()]),
                ..Faults::default()
            },
            Faults::default(),
        ],
        1,
        holding(),
    )
    .await;
    let handle = farm
        .engine
        .submit(farm.nzb(), farm.options())
        .await
        .unwrap();
    let progress = handle.progress();
    until("part 1", || progress.borrow().bytes_done >= 700_000).await;
    farm.engine.clone().shutdown().await;
    assert!(matches!(
        patiently(handle.wait()).await,
        Err(JobError::Interrupted { .. })
    ));
    for (server, faults) in farm.servers.iter().zip(wrong_and_whole(&ids, true)) {
        server.set_faults(faults);
    }
    let engine = fusenet::Engine::new(farm.config.clone()).unwrap();
    let handle = engine.submit(farm.nzb(), farm.options()).await.unwrap();
    let report = patiently(handle.wait()).await.unwrap();
    assert!(report.missing.is_empty(), "{:?}", report.missing);
    assert_eq!(report.resumed_segments, 1);
    assert_eq!(farm.asked(0, &ids[0]), 1, "part 1 is not fetched again");
    assert_eq!(farm.asked(1, &ids[1]), 1);
    farm.assert_identical();
}

/// The other order: the primary answers part 1 of a.bin with b.bin's part 2, which claims
/// bytes of a.bin's part 2 and is in the file before part 2 arrives. Part 2 is fetched again
/// once the wrong article is rejected, so its bytes are its own; only part 1 can be missing.
#[tokio::test]
async fn an_article_that_a_wrong_one_got_to_first_is_fetched_again_once_that_one_is_rejected() {
    let (source, ids) = three_parts();
    let a_bin = posted(&source, 0);
    let wrong = Faults {
        serve_instead: [(ids[0].clone(), source.message_id(1, 2))].into(),
        ..Faults::default()
    };
    for backup in [true, false] {
        let servers = if backup {
            vec![wrong.clone(), Faults::default()]
        } else {
            vec![wrong.clone()]
        };
        let farm = Farm::start(source.clone(), servers, 1, steady()).await;
        let (result, events) = farm.run().await;
        let report = result.unwrap();
        if backup {
            assert!(report.missing.is_empty(), "{:?}", report.missing);
            assert_eq!(missing_events(&events), 0);
            assert_eq!(farm.asked(1, &ids[0]), 1);
            farm.assert_identical();
            continue;
        }
        let missing: Vec<_> = report
            .missing
            .iter()
            .map(|m| (m.segment.get(), m.reason))
            .collect();
        assert_eq!(missing, [(0, MissingReason::Outlier)]);
        let output = std::fs::read(farm.output("a.bin")).unwrap();
        assert!(
            output[700_000..] == a_bin[700_000..],
            "parts 2 and 3 are a.bin's"
        );
    }
}

/// The other order again, stopped once part 2 is in its place for good and while the backup
/// still holds the right part 1. The rerun asks the primary for part 1 first, which sends the
/// wrong article again, over part 2's bytes: they stay part 2's, because nothing tells the rerun
/// that the wrong article's bytes from before were ever the file's.
#[tokio::test]
async fn a_rerun_after_a_wrong_article_was_rejected_never_trusts_its_bytes() {
    let (source, ids) = three_parts();
    let wrong = Faults {
        serve_instead: [(ids[0].clone(), source.message_id(1, 2))].into(),
        ..Faults::default()
    };
    let farm = Farm::start(
        source.clone(),
        vec![
            wrong,
            Faults {
                hold: set([ids[0].clone()]),
                ..Faults::default()
            },
        ],
        1,
        holding(),
    )
    .await;
    let handle = farm
        .engine
        .submit(farm.nzb(), farm.options())
        .await
        .unwrap();
    let progress = handle.progress();
    until("parts 2 and 3, with part 1 held on the backup", || {
        farm.asked(1, &ids[0]) > 0 && progress.borrow().bytes_done >= 1_400_000
    })
    .await;
    farm.engine.clone().shutdown().await;
    assert!(matches!(
        patiently(handle.wait()).await,
        Err(JobError::Interrupted { .. })
    ));
    farm.servers[1].set_faults(Faults::default());
    let engine = fusenet::Engine::new(farm.config.clone()).unwrap();
    let handle = engine.submit(farm.nzb(), farm.options()).await.unwrap();
    let report = patiently(handle.wait()).await.unwrap();
    assert!(report.missing.is_empty(), "{:?}", report.missing);
    farm.assert_identical();
}

/// The wrong article of the first test in a post with PAR2 files and no backup: repair
/// rebuilds what a missing part 2 costs and nothing more, because part 1 was never damaged.
#[tokio::test]
async fn with_par2_a_wrong_article_that_arrives_whole_costs_only_the_part_it_stands_for() {
    let source = fixture("dod2-repair", &[]);
    let (part_2, others) = (source.message_id(0, 2), source.message_id(1, 1));
    let mut rebuilt = Vec::new();
    for faults in [
        Faults {
            missing: set([part_2.clone()]),
            ..Faults::default()
        },
        Faults {
            serve_instead: [(part_2.clone(), others)].into(),
            ..Faults::default()
        },
    ] {
        let farm = Farm::start(source.clone(), vec![faults], 1, steady()).await;
        let options = fusenet::JobOptions {
            post_process: fusenet::PostProcess::Repair,
            ..farm.options()
        };
        let handle = farm.engine.submit(farm.nzb(), options).await.unwrap();
        let report = patiently(handle.wait()).await.unwrap();
        for name in ["alpha.bin", "beta.bin", "gamma.txt"] {
            let expected = std::fs::read(
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../fixtures/e2e/dod2-repair")
                    .join(name),
            )
            .unwrap();
            assert_eq!(sha256_file(&farm.output(name)), sha256(&expected), "{name}");
        }
        rebuilt.push(report.repair.unwrap().slices_rebuilt);
    }
    assert_eq!(
        rebuilt[1], rebuilt[0],
        "slices rebuilt: missing, then wrong"
    );
}

/// Every article fails on the primary until it is penalised; the backup drops each one once.
/// The backup has its own retries, so its second ask serves what the primary never will.
#[tokio::test(flavor = "multi_thread")]
async fn a_backup_gets_its_own_retries_after_the_primary_is_penalised() {
    for (connections, penalty_after) in [(1u16, 3u32), (2, 5), (2, 5), (2, 5), (2, 5), (2, 5)] {
        let mut tuning = steady();
        tuning.penalty_after = penalty_after;
        let source = files_source(&[("a.bin", 400_000)], 50_000);
        let probe = Farm::start(source.clone(), vec![Faults::default()], 1, steady()).await;
        let ids = probe.every_id();
        drop(probe);
        let drop_each = |times: u32| Faults {
            drop_first_bodies: ids.iter().map(|id| (id.clone(), times)).collect(),
            ..Faults::default()
        };
        let farm = Farm::start(
            source,
            vec![drop_each(1_000), drop_each(1)],
            connections,
            tuning,
        )
        .await;
        let report = farm.run().await.0.unwrap();
        let lost: Vec<(u32, u64, u64)> = report
            .missing
            .iter()
            .map(|m| {
                let id = &ids[m.segment.get() as usize];
                (m.segment.get(), farm.asked(0, id), farm.asked(1, id))
            })
            .collect();
        assert!(
            lost.is_empty(),
            "{connections} connections, penalty after {penalty_after}; lost (segment, primary \
             asks, backup asks): {lost:?}"
        );
        farm.assert_identical();
    }
}

#[tokio::test]
async fn a_primary_that_refuses_the_login_is_given_up_and_the_backup_does_all_of_it() {
    let farm = Farm::start(
        post(),
        vec![
            Faults {
                auth_fail: true,
                ..Faults::default()
            },
            Faults::default(),
        ],
        3,
        steady(),
    )
    .await;
    let (result, events) = farm.run().await;
    let report = result.unwrap();
    assert!(report.missing.is_empty());
    farm.assert_identical();
    let gone = unavailable(&events);
    assert_eq!(gone.len(), 1, "{gone:?}");
    assert_eq!(gone[0].0, ServerId::new(0));
    assert!(matches!(gone[0].1, ServerFailure::AuthFailed(_)));
    assert!(matches!(
        report.servers[0].unavailable,
        Some(ServerFailure::AuthFailed(_))
    ));
    assert_eq!(report.servers[1].unavailable, None);
    assert_eq!(farm.servers[0].stats().total_bodies(), 0);
    assert_eq!(
        report.servers[1].articles_fetched as usize,
        farm.every_id().len()
    );
}

#[tokio::test]
async fn when_every_server_refuses_the_login_the_job_fails_naming_each_server() {
    let refusing = || Faults {
        auth_fail: true,
        ..Faults::default()
    };
    let farm = Farm::start(post(), vec![refusing(), refusing()], 3, steady()).await;
    let (result, events) = farm.run().await;
    match result.unwrap_err() {
        JobError::AllServersFailed { failures } => {
            let ids: Vec<u32> = failures.iter().map(|(server, _)| server.get()).collect();
            assert_eq!(ids, [0, 1]);
            assert!(
                failures
                    .iter()
                    .all(|(_, failure)| matches!(failure, ServerFailure::AuthFailed(_))),
                "{failures:?}"
            );
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(unavailable(&events).len(), 2);
    assert_eq!(farm.servers[0].stats().total_bodies(), 0);
    assert_eq!(farm.servers[1].stats().total_bodies(), 0);
}

#[tokio::test]
async fn a_primary_that_never_answers_is_given_up_once_a_connection_fails_five_times_and_the_backup_takes_over()
 {
    let farm = Farm::start(
        post(),
        vec![
            Faults {
                close_new_sessions: true,
                ..Faults::default()
            },
            Faults::default(),
        ],
        3,
        steady(),
    )
    .await;
    let (result, events) = farm.run().await;
    let report = result.unwrap();
    assert!(report.missing.is_empty());
    farm.assert_identical();
    let gone = unavailable(&events);
    assert_eq!(gone.len(), 1, "{gone:?}");
    assert!(
        matches!(gone[0].1, ServerFailure::Unreachable(_)),
        "{gone:?}"
    );
    let tried = farm.servers[0].stats().connections_opened;
    assert!(
        (5..=15).contains(&tried),
        "{tried} attempts on the primary: five at most on each of three connections"
    );
    assert_eq!(farm.servers[0].stats().total_bodies(), 0);
    let lost = warnings(&events)
        .iter()
        .filter(|w| matches!(w, JobWarning::ConnectionLost { .. }))
        .count();
    assert_eq!(lost, 1, "one warning for the run of failures");
}

/// The connect timeout against an address where nothing answers.
const DEAD_CONNECT: Duration = Duration::from_secs(10);

#[tokio::test]
async fn a_primary_where_nothing_answers_is_given_up_in_about_one_connect_timeout() {
    let dead_address = DeadAddress::start().await.unwrap();
    let farm = Farm::start(post(), vec![Faults::default()], 5, steady()).await;
    let port = dead_address.addr().unwrap().port();
    let mut dead = fusenet::ServerConfig::new("127.0.0.1", port);
    dead.tls = fusenet::TlsMode::None;
    dead.max_connections = 5;
    let mut backup = peer(&farm, 5);
    backup.priority = 1;
    let mut config = fusenet::Config::new(vec![dead, backup], farm.scratch.work());
    config.tuning = steady();
    config.tuning.connect_timeout = DEAD_CONNECT;
    config.tuning.stall_limit = 2 * PATIENCE;
    let engine = fusenet::Engine::new(config).unwrap();
    let started = std::time::Instant::now();
    let handle = engine.submit(farm.nzb(), farm.options()).await.unwrap();
    let events = handle.events();
    let report = patiently(handle.wait()).await.unwrap();
    let took = started.elapsed();
    assert!(report.missing.is_empty());
    farm.assert_identical();
    let gone = unavailable(&drain(events).await);
    assert_eq!(gone.len(), 1, "{gone:?}");
    assert_eq!(gone[0].0, ServerId::new(0));
    // timing: one timeout of 10 s at once, against 50 s for five in a row and 20 s for two; a
    // slow machine would have to add 10 s to the one to fail it.
    assert!(
        took < 2 * DEAD_CONNECT,
        "{took:?}: the first five connections each waited one timeout of 10 s, at once"
    );
}

/// The stall limit is past PATIENCE, so a job that ended only on it would never end in time.
#[tokio::test]
async fn a_single_server_that_never_answers_fails_the_job_in_seconds() {
    let mut tuning = steady();
    tuning.stall_limit = 2 * PATIENCE;
    let farm = Farm::start(
        post(),
        vec![Faults {
            close_new_sessions: true,
            ..Faults::default()
        }],
        3,
        tuning,
    )
    .await;
    let (result, _) = farm.run().await;
    match result.unwrap_err() {
        JobError::AllServersFailed { failures } => {
            assert_eq!(failures.len(), 1);
            assert!(matches!(failures[0].1, ServerFailure::Unreachable(_)));
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn an_outvoted_article_is_fetched_again_from_the_backup() {
    let source = files_source(&[("a.bin", 500_000)], 100_000);
    let probe = Farm::start(source.clone(), vec![Faults::default()], 3, steady()).await;
    let liar = probe.every_id()[2].clone();
    drop(probe);
    let farm = Farm::start(
        source,
        vec![
            Faults {
                wrong_file_size: [(liar.clone(), 600_000)].into(),
                ..Faults::default()
            },
            Faults::default(),
        ],
        3,
        steady(),
    )
    .await;
    let (result, events) = farm.run().await;
    let report = result.unwrap();
    assert!(report.missing.is_empty(), "{:?}", report.missing);
    farm.assert_identical();
    assert_eq!((farm.asked(0, &liar), farm.asked(1, &liar)), (1, 1));
    assert_eq!(missing_events(&events), 0);
    assert!(warnings(&events).contains(&JobWarning::DisputedFileLayout {
        file: fusenet::FileIndex::new(0),
        rejected_segments: 1
    }));
    let progress = report.servers[1].articles_fetched;
    assert_eq!(progress, 1);
}

#[tokio::test]
async fn an_outvoted_article_that_the_backup_also_gets_wrong_is_missing_once() {
    let source = files_source(&[("a.bin", 500_000)], 100_000);
    let probe = Farm::start(source.clone(), vec![Faults::default()], 3, steady()).await;
    let liar = probe.every_id()[2].clone();
    drop(probe);
    let lying = || Faults {
        wrong_file_size: [(liar.clone(), 600_000)].into(),
        ..Faults::default()
    };
    let farm = Farm::start(source, vec![lying(), lying()], 3, steady()).await;
    let (result, events) = farm.run().await;
    let report = result.unwrap();
    assert_eq!(report.missing.len(), 1);
    assert_eq!(report.missing[0].reason, MissingReason::Outlier);
    assert_eq!(missing_events(&events), 1);
    assert_eq!((farm.asked(0, &liar), farm.asked(1, &liar)), (1, 1));
    assert_eq!(report.unlisted_segments, 0);
    let output = std::fs::read(farm.output("a.bin")).unwrap();
    assert_eq!(output.len(), 500_000);
}

#[tokio::test]
async fn servers_of_equal_priority_share_the_work_and_each_covers_for_the_other() {
    let source = post();
    let probe = Farm::start(source.clone(), vec![Faults::default()], 3, steady()).await;
    let lacking_on_first = set(probe.every_id().into_iter().step_by(4));
    drop(probe);
    let first = Farm::start(
        source.clone(),
        vec![Faults {
            missing: lacking_on_first.clone(),
            ..Faults::default()
        }],
        2,
        steady(),
    )
    .await;
    let second = Farm::start(source.clone(), vec![Faults::default()], 2, steady()).await;
    let mut config = fusenet::Config::new(
        vec![peer(&first, 2), peer(&second, 2)],
        first.scratch.work(),
    );
    config.tuning = steady();
    let engine = fusenet::Engine::new(config).unwrap();
    let handle = engine.submit(first.nzb(), first.options()).await.unwrap();
    let report = patiently(handle.wait()).await.unwrap();
    assert!(report.missing.is_empty());
    first.assert_identical();
    assert!(report.servers.iter().all(|row| !row.is_backup));
    assert_eq!(
        report.servers[1].segments_rescued, report.servers[0].articles_missing,
        "a peer gets credit for filling each observed gap"
    );
    assert_eq!(
        report
            .servers
            .iter()
            .map(|row| row.segments_supplied)
            .sum::<u32>() as usize,
        first.every_id().len()
    );
    let from_first = first.servers[0].stats().total_bodies();
    let from_second = second.servers[0].stats().total_bodies();
    assert!(
        from_first > 0 && from_second > 0,
        "{from_first} {from_second}"
    );
    for id in first.every_id() {
        let (one, two) = (first.asked(0, &id), second.asked(0, &id));
        assert!(one + two >= 1, "{id} was never fetched");
        if lacking_on_first.contains(&id) && one == 1 {
            assert_eq!(two, 1, "{id}: the peer covers what the first lacks");
        } else {
            assert_eq!(one + two, 1, "{id} is fetched once, from either");
        }
    }
}

/// Two servers of equal priority that both drop the same article partway through its body, so
/// each failure hands it to the other. Bytes keep arriving, so only the retries can end it: the
/// stall limit is past PATIENCE.
#[tokio::test]
async fn an_article_that_servers_of_equal_priority_both_fail_is_missing_soon() {
    let source = files_source(&[("a.bin", 300_000)], 100_000);
    let probe = Farm::start(source.clone(), vec![Faults::default()], 1, steady()).await;
    let id = probe.every_id()[1].clone();
    drop(probe);
    let dropping = || Faults {
        disconnect_mid_body: set([id.clone()]),
        ..Faults::default()
    };
    let first = Farm::start(source.clone(), vec![dropping()], 1, steady()).await;
    let second = Farm::start(source, vec![dropping()], 1, steady()).await;
    let mut config = fusenet::Config::new(
        vec![peer(&first, 1), peer(&second, 1)],
        first.scratch.work(),
    );
    config.tuning = steady();
    config.tuning.stall_limit = 2 * PATIENCE;
    let engine = fusenet::Engine::new(config).unwrap();
    let handle = engine.submit(first.nzb(), first.options()).await.unwrap();
    let report = tokio::time::timeout(PATIENCE, handle.wait())
        .await
        .unwrap_or_else(|_| {
            panic!(
                "still asking after {PATIENCE:?}: {} and {} times",
                first.asked(0, &id),
                second.asked(0, &id)
            )
        })
        .unwrap();
    assert_eq!(report.missing.len(), 1, "{:?}", report.missing);
    assert_eq!(report.missing[0].reason, MissingReason::ServerFailed);
    let asked = (first.asked(0, &id), second.asked(0, &id));
    assert!(
        asked.0 + asked.1 <= 10,
        "four asks of each and one more each once those are spent: {asked:?}"
    );
}

/// The first server's index has parts 1 and 2 of a.bin the wrong way round and names another
/// file's parts for them; its peer, which is slower, has both right. Whichever part the first
/// server sends lands where the other belongs, before the peer's, so the peer's is fetched again
/// too. A server whose article was rejected is not asked for it again, however often that
/// happens, or the two would trade places for ever.
#[tokio::test]
async fn two_servers_that_disagree_about_two_parts_are_each_asked_a_bounded_number_of_times() {
    let source = files_source(&[("a.bin", 350_000), ("b.bin", 210_000)], 70_000);
    let part = |file, number| source.message_id(file, number);
    let swapped = Faults {
        serve_instead: [(part(0, 1), part(1, 2)), (part(0, 2), part(1, 1))].into(),
        ..Faults::default()
    };
    let slow = Faults {
        latency: Some(Duration::from_millis(100)),
        ..Faults::default()
    };
    let first = Farm::start(source.clone(), vec![swapped], 1, steady()).await;
    let second = Farm::start(source.clone(), vec![slow], 1, steady()).await;
    let mut config = fusenet::Config::new(
        vec![peer(&first, 1), peer(&second, 1)],
        first.scratch.work(),
    );
    config.tuning = steady();
    let engine = fusenet::Engine::new(config).unwrap();
    let nzb = nzb_of(&source.nzb("news.test"), &["a.bin"]);
    let handle = engine.submit(nzb, first.options()).await.unwrap();
    let mut progress = handle.progress();
    let ended = async {
        while progress.changed().await.is_ok() {
            let asked: u64 = [&first, &second]
                .iter()
                .map(|farm| farm.asked(0, &part(0, 1)) + farm.asked(0, &part(0, 2)))
                .sum();
            assert!(
                asked <= 8,
                "parts 1 and 2 were asked for {asked} times, and the job goes on"
            );
        }
    };
    patiently(ended).await;
    let report = patiently(handle.wait()).await.unwrap();
    assert!(report.missing.is_empty(), "{:?}", report.missing);
    assert_eq!(
        sha256_file(&first.output("a.bin")),
        source.expected_sha256(0).unwrap()
    );
}

fn peer(farm: &Farm, connections: u16) -> fusenet::ServerConfig {
    let mut config = fusenet::ServerConfig::new("127.0.0.1", farm.servers[0].addr().port());
    config.tls = fusenet::TlsMode::None;
    config.credentials = Some(fusenet::Credentials::new(USER, PASSWORD));
    config.max_connections = connections;
    config.priority = 0;
    config
}
