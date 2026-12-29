//! `Engine::check_article`: whether each server delivers one article, which logging in cannot
//! tell.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::time::Duration;

use fusenet::{ArticleCheck, ServerFailure, ServerId, Tuning};
use fusenet_testserver::Faults;
use support::*;

fn source() -> fusenet_testserver::ArticleSource {
    files_source(&[("a.bin", 300_000)], 100_000)
}

/// What a check of every server of the farm finds.
async fn ask(farm: &Farm, id: &str) -> Vec<ArticleCheck> {
    farm.engine
        .check_article(farm.config.servers.clone(), id)
        .await
        .unwrap()
}

fn failing(check: &ArticleCheck) -> &ServerFailure {
    check.outcome.as_ref().unwrap_err()
}

/// [`Tuning::quick`] with a read-idle timeout of 3 s: the silent server is still cut off by it,
/// and no answer a starved runner delays is.
fn steady() -> Tuning {
    let mut tuning = Tuning::quick();
    tuning.read_idle_timeout = Duration::from_secs(3);
    tuning
}

/// One server for each way a server answers a request for an article. Each lacks or breaks
/// the first article of the post, and only that one.
async fn farm_of_every_shape() -> (Farm, String) {
    let source = source();
    let id = source.message_id(0, 1);
    let faults = vec![
        Faults::default(),
        Faults {
            missing: [id.clone()].into(),
            ..Faults::default()
        },
        Faults {
            auth_fail: true,
            ..Faults::default()
        },
        Faults {
            disconnect_mid_body: [id.clone()].into(),
            ..Faults::default()
        },
        Faults {
            stall: [id.clone()].into(),
            ..Faults::default()
        },
    ];
    let farm = Farm::start(source, faults, 2, steady()).await;
    (farm, id)
}

#[tokio::test]
async fn check_article_tells_delivered_missing_and_failing_apart() {
    let (farm, id) = farm_of_every_shape().await;
    let read_idle = steady().read_idle_timeout;

    let checks = ask(&farm, &id).await;
    assert_eq!(
        checks.iter().map(|check| check.server).collect::<Vec<_>>(),
        (0..5).map(ServerId::new).collect::<Vec<_>>(),
        "one answer per server, in the order of the configuration"
    );
    assert_eq!(checks[0].outcome, Ok(true), "a server that has the article");
    assert_eq!(checks[1].outcome, Ok(false), "a server that answers 430");
    assert!(
        matches!(failing(&checks[2]), ServerFailure::AuthFailed(_)),
        "{:?}",
        checks[2]
    );
    assert!(
        matches!(failing(&checks[3]), ServerFailure::Unreachable(_)),
        "a server that hangs up half way through the body: {:?}",
        checks[3]
    );
    assert!(
        matches!(failing(&checks[4]), ServerFailure::Unreachable(_)),
        "a server that goes silent half way through the body: {:?}",
        checks[4]
    );
    // timing: a floor the engine's own read-idle timer sets; load only adds.
    assert!(
        checks[4].elapsed >= read_idle,
        "the silent server is given the read-idle timeout: {:?}",
        checks[4].elapsed
    );
    assert!(
        checks[4].elapsed < Duration::from_secs(20),
        "and no more than the engine's own bounds: {:?}",
        checks[4].elapsed
    );
}

#[tokio::test]
async fn logging_in_says_nothing_about_a_server_that_cannot_deliver() {
    let (farm, id) = farm_of_every_shape().await;
    let logins = farm.engine.check_servers().await;
    let checks = ask(&farm, &id).await;
    for shape in [3, 4] {
        assert_eq!(
            logins[shape].outcome,
            Ok(()),
            "check_servers lets server {shape} in"
        );
        assert!(
            checks[shape].outcome.is_err(),
            "check_article sees it fail: {:?}",
            checks[shape]
        );
    }
}

#[tokio::test]
async fn an_id_that_cannot_be_asked_for_is_asked_of_no_server() {
    let farm = Farm::start(source(), vec![Faults::default()], 2, Tuning::quick()).await;
    let long = "a".repeat(249);
    for id in [
        "",
        "has a space",
        "<wrapped@in.brackets>",
        "a\r\nQUIT",
        long.as_str(),
    ] {
        assert!(ask(&farm, id).await.is_empty(), "{id:?}");
    }
    assert_eq!(farm.servers[0].stats().connections_opened, 0);
}

#[tokio::test]
async fn a_check_asks_only_the_servers_it_is_given_and_numbers_them_by_their_place() {
    // The engine has both servers; the check is given the second alone, as a caller leaves out
    // one that refused the login.
    let source = source();
    let id = source.message_id(0, 1);
    let refusing = Faults {
        auth_fail: true,
        ..Faults::default()
    };
    let farm = Farm::start(
        source,
        vec![refusing, Faults::default()],
        2,
        Tuning::quick(),
    )
    .await;
    let checks = farm
        .engine
        .check_article(vec![farm.config.servers[1].clone()], &id)
        .await
        .unwrap();
    assert_eq!(checks.len(), 1, "{checks:?}");
    assert_eq!(checks[0].server, ServerId::new(0));
    assert_eq!(checks[0].outcome, Ok(true));
    assert_eq!(farm.servers[0].stats().connections_opened, 0);
    assert_eq!(
        farm.engine.check_article(Vec::new(), &id).await,
        Err(fusenet::ConfigError::NoServers),
        "a list the engine would refuse"
    );
}

#[tokio::test]
async fn a_server_that_sends_the_article_too_slowly_fails_at_the_article_deadline() {
    let source = source();
    let id = source.message_id(0, 1);
    let mut tuning = steady();
    tuning.article_deadline_floor = Duration::from_millis(800);
    // The whole article would take 50 s to arrive.
    let slow = Faults {
        slow_bytes_per_sec: Some(2_000),
        ..Faults::default()
    };
    let farm = Farm::start(source, vec![slow], 2, tuning).await;

    let checks = ask(&farm, &id).await;
    assert_eq!(checks.len(), 1);
    assert!(
        matches!(failing(&checks[0]), ServerFailure::Unreachable(_)),
        "{:?}",
        checks[0]
    );
    // timing: a floor the engine's own article deadline sets; load only adds.
    assert!(checks[0].elapsed >= Duration::from_millis(800));
    assert!(
        checks[0].elapsed < Duration::from_secs(20),
        "the article would take fifty seconds to arrive whole: {:?}",
        checks[0].elapsed
    );
}

/// The server sends every reply a byte at a time, 20 ms apart, so its greeting and login take
/// 1.6 s, each byte far inside the read-idle timeout of 0.4 s. A job's connection gives the
/// greeting and the login three read-idle timeouts, 1.2 s, and so does the check: it stops there,
/// says that logging in ran out, and never asks for the body.
#[tokio::test]
async fn the_article_check_gives_logging_in_what_a_job_connection_gives_it_and_no_more() {
    let source = source();
    let id = source.message_id(0, 1);
    let mut tuning = steady();
    tuning.read_idle_timeout = Duration::from_millis(400);
    tuning.article_deadline_floor = Duration::from_secs(1);
    let trickling = Faults {
        slow_bytes_per_sec: Some(1),
        ..Faults::default()
    };
    let farm = Farm::start(source, vec![trickling], 2, tuning).await;

    let checks = ask(&farm, &id).await;
    assert_eq!(farm.servers[0].stats().bodies_read, 0, "{checks:?}");
    let ServerFailure::Unreachable(text) = failing(&checks[0]) else {
        panic!("{:?}", checks[0]);
    };
    assert!(text.contains("logging in"), "{text}");
}

/// Each command is answered 1.5 s after it arrives, so logging in takes 3 s and the body 1.5 s.
/// The article deadline of 2.9 s is for the body: the login has what a job's connection gives
/// it, three read-idle timeouts of 3 s, and the server that delivers is not called silent.
#[tokio::test]
async fn a_server_that_logs_in_slowly_and_delivers_the_article_passes_the_check() {
    let source = source();
    let id = source.message_id(0, 1);
    let mut tuning = steady();
    tuning.article_deadline_floor = Duration::from_millis(2_900);
    let slow_login = Faults {
        latency: Some(Duration::from_millis(1_500)),
        ..Faults::default()
    };
    let farm = Farm::start(source, vec![slow_login], 2, tuning).await;

    let checks = ask(&farm, &id).await;
    assert_eq!(checks[0].outcome, Ok(true), "{checks:?}");
    assert_eq!(farm.servers[0].stats().bodies_finished, 1);
}

/// The job's two connections are each kept on an article the server holds, so the check can only
/// get its answer on a connection of its own. `Rig` keeps the default tuning, under which a held
/// article is not taken for a dead connection.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_check_uses_connections_of_its_own_and_leaves_a_running_job_alone() {
    let source = files_source(&[("a.bin", 1_600_000)], 100_000);
    let id = source.message_id(0, 16);
    let held = Faults {
        hold: [source.message_id(0, 1), source.message_id(0, 2)].into(),
        ..Faults::default()
    };
    let rig = Rig::start(source, held, false, 2).await;
    let handle = rig
        .engine
        .submit(rig.nzb(), rig.options(fusenet::PostProcess::DownloadOnly))
        .await
        .unwrap();
    until("both of the job's connections held", || {
        rig.server.stats().bodies_read == 2
    })
    .await;

    let mut server = fusenet::ServerConfig::new("127.0.0.1", rig.server.addr().port());
    server.credentials = Some(fusenet::Credentials::new(USER, PASSWORD));
    server.tls = fusenet::TlsMode::None;
    let checks = rig.engine.check_article(vec![server], &id).await.unwrap();
    assert_eq!(checks.len(), 1);
    assert_eq!(checks[0].outcome, Ok(true));
    rig.server.set_faults(Faults::default());

    let report = patiently(handle.wait()).await.unwrap();
    assert!(report.missing.is_empty());
    assert_eq!(
        sha256_file(&rig.output("a.bin")),
        rig.source.expected_sha256(0).unwrap()
    );
    assert!(
        rig.server.stats().peak_connections >= 3,
        "the job's two connections and the check's"
    );
}

#[tokio::test]
async fn sampling_asks_once_per_id_on_one_connection_without_downloading() {
    let (farm, id) = farm_of_every_shape().await;
    let ids = [
        id,
        farm.source.message_id(0, 2),
        farm.source.message_id(0, 3),
    ];
    for (i, expected) in [vec![true; 3], vec![false, true, true], vec![]]
        .iter()
        .enumerate()
    {
        let check = farm
            .engine
            .check_availability(&farm.config.servers[i], &ids)
            .await
            .unwrap();
        assert_eq!(&check.answers, expected);
        if i == 2 {
            assert!(matches!(check.failure, Some(ServerFailure::AuthFailed(_))));
        } else {
            assert_eq!(check.failure, None);
        }
        let stats = farm.servers[i].stats();
        assert_eq!(stats.connections_opened, 1);
        assert_eq!(stats.bodies_read, 0);
        assert_eq!(stats.stats.len(), expected.len());
        assert!(stats.stats.values().all(|&count| count == 1));
    }
}

#[tokio::test]
async fn sampling_refuses_an_invalid_or_oversized_list_before_connecting() {
    let (farm, id) = farm_of_every_shape().await;
    for ids in [
        vec![],
        vec![id.clone(), "x\r\nQUIT".to_owned()],
        vec![id; 13],
    ] {
        let check = farm
            .engine
            .check_availability(&farm.config.servers[0], &ids)
            .await
            .unwrap();
        assert!(check.answers.is_empty());
    }
    assert_eq!(farm.servers[0].stats().connections_opened, 0);
}
