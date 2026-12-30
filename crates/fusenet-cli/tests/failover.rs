//! A backup server, through the real binary: DoD item 8.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::collections::HashSet;

use fusenet_testserver::Faults;
use support::*;

fn post() -> fusenet_testserver::ArticleSource {
    files_source(
        &[
            ("movie.mkv", 1_000_000),
            ("movie.nfo", 3_000),
            ("extras.bin", 450_000),
        ],
        50_000,
    )
}

fn every_id(source: &fusenet_testserver::ArticleSource) -> Vec<String> {
    (0..source.file_count())
        .flat_map(|file| (1..=source.part_count(file).unwrap()).map(move |part| (file, part)))
        .map(|(file, part)| source.message_id(file, part))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_primary_that_lacks_articles_is_covered_by_the_backup_and_the_output_is_whole() {
    let source = post();
    let lacking: HashSet<String> = every_id(&source).into_iter().step_by(4).collect();
    let rig = Rig::start(
        source.clone(),
        Faults {
            missing: lacking.clone(),
            ..Faults::default()
        },
        false,
    )
    .await;
    let backup = another_server(&source, Faults::default()).await;
    let config = rig.config(&Setup {
        extra: server_table(backup.addr().port(), 1, 3),
        ..rig.setup()
    });
    let run = rig
        .download_with(&config, &["--json", "--download-only"], &[])
        .await;
    assert_eq!(run.code(), 0, "{}", run.stderr());
    for (file, name) in (0..source.file_count()).map(|f| (f, source.file_name(f).unwrap())) {
        assert_eq!(sha256_file(&rig.output(name)), rig.expected(file), "{name}");
    }
    let (primary, fallback) = (rig.server.stats(), backup.stats());
    for id in every_id(&source) {
        assert_eq!(
            primary.body_count(&id),
            1,
            "the primary is asked once for {id}"
        );
        let wanted = u64::from(lacking.contains(&id));
        assert_eq!(fallback.body_count(&id), wanted, "the backup for {id}");
    }
    let last = run.last_event();
    assert_eq!(last.event(), "completed");
    assert_eq!(last.get("missing").arr().len(), 0);
    let servers = last.get("servers").arr();
    assert!(!servers[0].get("is_backup").bool());
    assert!(servers[1].get("is_backup").bool());
    assert_eq!(servers[0].get("segments_rescued").uint(), 0);
    assert_eq!(
        servers[1].get("segments_rescued").uint(),
        lacking.len() as u64
    );
    assert_eq!(
        servers[1].get("segments_supplied").uint(),
        lacking.len() as u64
    );
    assert_eq!(
        servers[0].get("segments_supplied").uint() + servers[1].get("segments_supplied").uint(),
        every_id(&source).len() as u64
    );
    assert_eq!(servers.len(), 2);
    assert_eq!(
        servers[0].get("articles_missing").uint(),
        lacking.len() as u64
    );
    assert_eq!(
        servers[1].get("articles_fetched").uint(),
        lacking.len() as u64
    );
    assert!(
        run.events()
            .iter()
            .all(|event| event.event() != "segment_missing"),
        "an article the backup had is not reported missing"
    );
    backup.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_primary_that_refuses_the_login_is_given_up_and_the_backup_finishes_the_job() {
    let source = post();
    let rig = Rig::start(
        source.clone(),
        Faults {
            auth_fail: true,
            ..Faults::default()
        },
        false,
    )
    .await;
    let backup = another_server(&source, Faults::default()).await;
    let config = rig.config(&Setup {
        extra: server_table(backup.addr().port(), 1, 3),
        ..rig.setup()
    });
    let run = rig
        .download_with(&config, &["--json", "--download-only"], &[])
        .await;
    assert_eq!(run.code(), 0, "{}", run.stderr());
    for (file, name) in (0..source.file_count()).map(|f| (f, source.file_name(f).unwrap())) {
        assert_eq!(sha256_file(&rig.output(name)), rig.expected(file), "{name}");
    }
    let unavailable = run
        .events()
        .into_iter()
        .find(|event| event.event() == "server_unavailable")
        .expect("the primary is reported unavailable");
    assert_eq!(unavailable.get("server").uint(), 0);
    assert!(
        unavailable
            .get("reason")
            .str()
            .contains("authentication failed")
    );
    assert_eq!(rig.server.stats().total_bodies(), 0);
    let last = run.last_event();
    let standby = &last.get("servers").arr()[1];
    assert!(standby.get("is_backup").bool());
    assert_eq!(
        standby.get("segments_supplied").uint(),
        every_id(&source).len() as u64
    );
    assert_eq!(
        standby.get("segments_rescued").uint(),
        0,
        "no article was tried elsewhere"
    );
    backup.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn when_no_server_can_be_used_the_exit_code_is_3_and_every_server_is_named() {
    let source = post();
    let refusing = || Faults {
        auth_fail: true,
        ..Faults::default()
    };
    let rig = Rig::start(source.clone(), refusing(), false).await;
    let backup = another_server(&source, refusing()).await;
    let config = rig.config(&Setup {
        extra: server_table(backup.addr().port(), 1, 3),
        ..rig.setup()
    });
    let run = rig.download_with(&config, &["--json"], &[]).await;
    assert_eq!(run.code(), 3);
    let failure = run.last_event();
    assert_eq!(failure.get("error").str(), "server_failure");
    let message = failure.get("message").str();
    assert!(
        message.contains("server 1") && message.contains("server 2"),
        "{message}"
    );
    backup.shutdown().await;
}
