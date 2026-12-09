//! A server edit through the running binary (HP15, from M4): the file changes, `reload` reads it,
//! and the engine uses the new servers with no restart, for the job that downloads too (D13 of the
//! second UX sprint). A queue held because its server refuses every login goes on when the file
//! names one that does not, and the status says nothing waits for a restart. A server that stops
//! answering while a job downloads is named by `fullstatus` and the Queue page until it delivers
//! again, and is probed again with no job running unless it refused the login. A backup that
//! refused the login is left out of jobs until a Test of it passes.
//!
//! It needs the binary built with `--features crash-points`, for the quick clocks that make a
//! refused login a hold in seconds (`FUSENET_TEST_TUNING=quick`). Without the feature this file is
//! empty.
//!
//! Run with `cargo test -p fusenet-cli --features crash-points --test cli serve_servers::`.

#![cfg(feature = "crash-points")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::time::{Duration, Instant};

use fusenet_testserver::{Faults, ServerConfig, TestServer};
use support::stack::{Make, Stack};
use support::ui::{Visit, set_password};
use support::{PASSWORD, USER};

#[tokio::test(flavor = "multi_thread")]
async fn a_held_queue_goes_on_when_the_file_names_a_server_that_delivers_and_nothing_waits_for_a_restart()
 {
    let stack = Stack::start(
        "servers-edit",
        Make {
            files: vec![("a.bin", 200_000)],
            part_size: 20_000,
            faults: Faults {
                auth_fail: true,
                ..Faults::default()
            },
            env: vec![("FUSENET_TEST_TUNING".into(), "quick".into())],
            ..Make::default()
        },
    )
    .await;
    let id = stack.add("Held.Then.Fixed").await;
    stack
        .until(&id, "held", |list, slot| {
            list == "queue"
                && Stack::labels(slot)
                    .iter()
                    .any(|label| label.starts_with("HELD:"))
        })
        .await;
    assert!(
        !stack
            .serve
            .status()
            .await
            .get("engine")
            .get("restart_pending")
            .bool()
    );

    let better = TestServer::start(ServerConfig {
        credentials: Some((USER.into(), PASSWORD.into())),
        ..ServerConfig::new(stack.source.clone())
    })
    .await
    .unwrap();
    let text = std::fs::read_to_string(&stack.serve.config).unwrap();
    let old = format!("port = {}", stack.news.addr().port());
    assert!(text.contains(&old), "{text}");
    std::fs::write(
        &stack.serve.config,
        text.replace(&old, &format!("port = {}", better.addr().port())),
    )
    .unwrap();
    let reloaded = stack.serve.reload().await;
    assert_eq!(reloaded.status, 200, "{}", reloaded.text());

    let slot = stack.completed(&id).await;
    assert_eq!(
        slot.get("nzo_id").str(),
        id,
        "the same job, with no restart"
    );
    assert!(
        better.stats().total_bodies() >= 10,
        "its articles came from the new server: {}",
        better.stats().total_bodies()
    );
    let engine = stack.serve.status().await.get("engine").clone();
    assert!(engine.get("running").bool());
    assert!(!engine.get("restart_pending").bool(), "{engine:?}");
    assert_eq!(
        engine.get("error"),
        &support::json::Json::Null,
        "{engine:?}"
    );
}

/// The `servererror` of each server in `fullstatus`, by name.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_stops_answering_while_a_job_downloads_is_named_by_the_status_and_the_queue()
{
    let stack = Stack::start(
        "servers-down",
        Make {
            files: vec![("a.bin", 600_000)],
            part_size: 20_000,
            faults: Faults {
                slow_bytes_per_sec: Some(20_000),
                ..Faults::default()
            },
            env: vec![("FUSENET_TEST_TUNING".into(), "quick".into())],
            ..Make::default()
        },
    )
    .await;
    set_password(&stack);
    let id = stack.add("Server.Goes.Away").await;
    stack
        .until(&id, "downloading", |list, slot| {
            list == "queue" && slot.get("status").str() == "Downloading"
        })
        .await;
    // Every request is refused: a session open now answers its next BODY with 400 and closes,
    // and a new one is closed before its greeting.
    stack.news.set_faults(Faults {
        close_new_sessions: true,
        transient_400_every: Some(1),
        ..Faults::default()
    });
    let started = Instant::now();
    let error = loop {
        let errors = stack.server_errors().await;
        if let Some((_, error)) = errors
            .iter()
            .find(|(name, error)| name == "news" && !error.is_empty())
        {
            break error.clone();
        }
        assert!(
            started.elapsed() < support::PATIENCE,
            "the status never named the server: {errors:?}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let visit = Visit::of(&stack).await;
    let page = stack.serve.send(&visit.get("/queue")).await.text();
    assert!(
        page.contains(&format!("No news server answers. news: {error}")),
        "{page}"
    );
    assert!(
        page.contains("href=\"/settings/servers#server-0\""),
        "{page}"
    );

    // The server answers again: the job goes on, and once it has its articles the server is
    // working again in the status and on the page.
    stack.news.set_faults(Faults::default());
    stack.completed(&id).await;
    assert_eq!(
        stack.server_errors().await,
        [("news".to_owned(), String::new())]
    );
    let page = stack.serve.send(&visit.get("/queue")).await.text();
    assert!(!page.contains("No news server answers"), "{page}");
}

/// Waits until `check` holds of the `servererror` of each server, or `PATIENCE` runs out.
async fn errors_until(stack: &Stack, what: &str, check: impl Fn(&[(String, String)]) -> bool) {
    let started = Instant::now();
    loop {
        let errors = stack.server_errors().await;
        if check(&errors) {
            return;
        }
        assert!(
            started.elapsed() < support::PATIENCE,
            "{what} never happened: {errors:?}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_failed_a_job_is_working_again_once_it_answers_with_no_job_running() {
    let stack = Stack::start(
        "servers-down-then-idle",
        Make {
            files: vec![("a.bin", 600_000)],
            part_size: 20_000,
            faults: Faults {
                slow_bytes_per_sec: Some(20_000),
                ..Faults::default()
            },
            env: vec![("FUSENET_TEST_TUNING".into(), "quick".into())],
            ..Make::default()
        },
    )
    .await;
    set_password(&stack);
    let id = stack.add("Server.Goes.Away.Overnight").await;
    stack
        .until(&id, "downloading", |list, slot| {
            list == "queue" && slot.get("status").str() == "Downloading"
        })
        .await;
    stack.news.set_faults(Faults {
        close_new_sessions: true,
        transient_400_every: Some(1),
        ..Faults::default()
    });
    errors_until(&stack, "the status naming the server", |errors| {
        errors
            .iter()
            .any(|(name, error)| name == "news" && !error.is_empty())
    })
    .await;
    stack
        .call(&format!("mode=queue&name=delete&value={id}"))
        .await;
    let started = Instant::now();
    while stack.find(&id).await.is_some() {
        assert!(started.elapsed() < support::PATIENCE, "the job stayed");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let visit = Visit::of(&stack).await;
    let page = stack.serve.send(&visit.get("/queue")).await.text();
    assert!(page.contains("No news server answers."), "{page}");
    let system = stack.serve.send(&visit.get("/system/status")).await.text();
    assert!(system.contains("news cannot"), "{system}");

    // The outage ends while nothing downloads: the server is probed again on its own and is
    // working in the status, on the Queue and on System.
    stack.news.set_faults(Faults::default());
    errors_until(&stack, "the server working again", |errors| {
        errors == [("news".to_owned(), String::new())]
    })
    .await;
    assert!(stack.find(&id).await.is_none(), "no job ran");
    let page = stack.serve.send(&visit.get("/queue")).await.text();
    assert!(!page.contains("No news server answers"), "{page}");
    let system = stack.serve.send(&visit.get("/system/status")).await.text();
    assert!(!system.contains("news cannot"), "{system}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_refused_the_login_is_not_probed_again_while_a_full_one_is() {
    // Some providers lock an account after repeated bad logins: the server that refuses the login
    // is left alone, while the one that refuses for too many connections is probed again.
    let stack = Stack::start(
        "servers-wrong-login",
        Make {
            files: vec![("a.bin", 20_000)],
            part_size: 20_000,
            faults: Faults {
                auth_fail: true,
                ..Faults::default()
            },
            env: vec![("FUSENET_TEST_TUNING".into(), "quick".into())],
            ..Make::default()
        },
    )
    .await;
    let full = TestServer::start(ServerConfig {
        credentials: Some((USER.into(), PASSWORD.into())),
        faults: Faults {
            too_many_connections_after: Some(0),
            ..Faults::default()
        },
        ..ServerConfig::new(stack.source.clone())
    })
    .await
    .unwrap();
    let text = std::fs::read_to_string(&stack.serve.config).unwrap();
    std::fs::write(
        &stack.serve.config,
        format!(
            "{text}\n{}",
            support::stack::server_table(full.addr().port()).replace("\"news\"", "\"full\"")
        ),
    )
    .unwrap();
    let reloaded = stack.serve.reload().await;
    assert_eq!(reloaded.status, 200, "{}", reloaded.text());
    errors_until(&stack, "both servers failing", |errors| {
        errors.len() == 2 && errors.iter().all(|(_, error)| !error.is_empty())
    })
    .await;
    let refused = stack.news.stats().auth_attempts;
    assert!(refused >= 1, "the refused login was never tried");
    let crowded = full.stats().auth_attempts;
    let started = Instant::now();
    while full.stats().auth_attempts < crowded + 3 {
        assert!(
            started.elapsed() < support::PATIENCE,
            "the full server was not probed again: {} attempts",
            full.stats().auth_attempts
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(
        stack.news.stats().auth_attempts,
        refused,
        "the refused login was tried again"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_backup_that_refused_the_login_is_left_out_of_jobs_until_a_test_of_it_passes() {
    // Some providers lock an account after repeated bad logins. The primary lacks one article of
    // each job, which only the backup could fill: once the backup has refused the login, a job
    // does without it rather than log in to it again.
    let files = vec![("a.bin", 40_000), ("b.bin", 40_000), ("c.bin", 40_000)];
    let stack = Stack::start(
        "servers-backup-refused",
        Make {
            files: files.clone(),
            part_size: 20_000,
            env: vec![("FUSENET_TEST_TUNING".into(), "quick".into())],
            ..Make::default()
        },
    )
    .await;
    set_password(&stack);
    let lacking: Vec<String> = (0..files.len())
        .map(|file| stack.source.message_id(file, 2))
        .collect();
    stack.news.set_faults(Faults {
        missing: lacking.iter().cloned().collect(),
        ..Faults::default()
    });
    let backup = TestServer::start(ServerConfig {
        credentials: Some((USER.into(), PASSWORD.into())),
        faults: Faults {
            auth_fail: true,
            ..Faults::default()
        },
        ..ServerConfig::new(stack.source.clone())
    })
    .await
    .unwrap();
    let text = std::fs::read_to_string(&stack.serve.config).unwrap();
    let table = support::stack::server_table(backup.addr().port())
        .replace("\"news\"", "\"backup\"")
        .replace("connections = 4\n", "connections = 4\npriority = 1\n");
    std::fs::write(&stack.serve.config, format!("{text}\n{table}")).unwrap();
    let reloaded = stack.serve.reload().await;
    assert_eq!(reloaded.status, 200, "{}", reloaded.text());
    stack.refused("backup").await;
    let logins = backup.stats().auth_attempts;
    assert!(logins <= 1, "the backup's login was tried {logins} times");

    let first = stack.add_nzb("Lacking.One", &stack.nzb_of(0), "").await;
    let second = stack.add_nzb("Lacking.Two", &stack.nzb_of(1), "").await;
    for id in [&first, &second] {
        stack
            .until(id, "ended", |list, slot| {
                list == "history" && matches!(slot.get("status").str(), "Completed" | "Failed")
            })
            .await;
    }
    assert_eq!(
        backup.stats().auth_attempts,
        logins,
        "a job logged in to the backup that refused the login"
    );

    // The provider takes the login again, and a Test of the backup says so: the next job has it.
    backup.set_faults(Faults::default());
    let visit = Visit::of(&stack).await;
    let tested = stack
        .serve
        .send(
            &visit
                .htmx(&stack, "/settings/servers/1/test")
                .form(&[("where", "row")]),
        )
        .await;
    assert_eq!(tested.status, 200);
    assert!(
        tested.text().contains("Connected and logged in ("),
        "{}",
        tested.text()
    );
    let third = stack.add_nzb("Lacking.Three", &stack.nzb_of(2), "").await;
    stack.completed(&third).await;
    assert_eq!(backup.stats().body_count(&lacking[2]), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_backup_that_refuses_the_login_while_a_session_still_delivers_is_refused_once_across_jobs()
 {
    // Some providers lock an account after repeated bad logins. The primary lacks two articles
    // of the first job and one of each later job, which only the backup has. The provider starts
    // refusing the backup's login while the first job has a session open to it on each: the
    // session that reconnects is refused, and the other then delivers the article it was asked
    // for. That article says nothing of the login: no later job, nor the first one's next run,
    // logs in to the backup again, and its Servers row says it refuses. The engine's own clocks:
    // a held article outlasts the quick ones' 400 ms read timeout only under the 30 s one.
    let files = vec![("a.bin", 60_000), ("b.bin", 40_000), ("c.bin", 40_000)];
    let stack = Stack::start(
        "servers-backup-turns",
        Make {
            files: files.clone(),
            part_size: 20_000,
            ..Make::default()
        },
    )
    .await;
    set_password(&stack);
    let (kept, dropped) = (stack.source.message_id(0, 1), stack.source.message_id(0, 2));
    let mut lacking = vec![kept.clone(), dropped.clone()];
    lacking.extend((1..files.len()).map(|file| stack.source.message_id(file, 2)));
    stack.news.set_faults(Faults {
        missing: lacking.iter().cloned().collect(),
        ..Faults::default()
    });
    let backup = TestServer::start(ServerConfig {
        credentials: Some((USER.into(), PASSWORD.into())),
        faults: Faults {
            hold: [kept.clone(), dropped.clone()].into(),
            ..Faults::default()
        },
        ..ServerConfig::new(stack.source.clone())
    })
    .await
    .unwrap();
    let text = std::fs::read_to_string(&stack.serve.config).unwrap();
    let table = support::stack::server_table(backup.addr().port())
        .replace("\"news\"", "\"backup\"")
        .replace(
            "connections = 4\n",
            "connections = 2\npriority = 1\npipeline_depth = 1\n",
        );
    std::fs::write(&stack.serve.config, format!("{text}\n{table}")).unwrap();
    let reloaded = stack.serve.reload().await;
    assert_eq!(reloaded.status, 200, "{}", reloaded.text());
    support::eventually("the status probe of the backup", || {
        backup.stats().auth_successes >= 1
    })
    .await;

    let first = stack.add_nzb("Turns", &stack.nzb_of(0), "").await;
    support::eventually("the job asked the backup on two sessions", || {
        let stats = backup.stats();
        stats.body_count(&kept) >= 1 && stats.body_count(&dropped) >= 1
    })
    .await;
    backup.set_faults(Faults {
        hold: [kept.clone()].into(),
        auth_fail: true,
        drop_first_bodies: [(dropped.clone(), 1)].into(),
        ..Faults::default()
    });
    stack.refused("backup").await;
    let finished = backup.stats().bodies_finished;
    backup.set_faults(Faults {
        auth_fail: true,
        ..Faults::default()
    });
    support::eventually("the backup delivered the held article", || {
        backup.stats().bodies_finished > finished
    })
    .await;

    let later = [
        stack.add_nzb("Turns.Two", &stack.nzb_of(1), "").await,
        stack.add_nzb("Turns.Three", &stack.nzb_of(2), "").await,
    ];
    for id in std::iter::once(&first).chain(&later) {
        stack
            .until(id, "ended", |list, slot| {
                list == "history" && matches!(slot.get("status").str(), "Completed" | "Failed")
            })
            .await;
    }
    let stats = backup.stats();
    assert_eq!(
        stats.auth_attempts - stats.auth_successes,
        1,
        "the backup's login was refused more than once: {} attempts, {} accepted",
        stats.auth_attempts,
        stats.auth_successes
    );
    let visit = Visit::of(&stack).await;
    let page = stack
        .serve
        .send(&visit.get("/settings/servers"))
        .await
        .text();
    assert!(page.contains("Wrong user name or password."), "{page}");
}

#[tokio::test(flavor = "multi_thread")]
async fn two_accounts_at_one_address_are_told_apart_by_their_login_when_the_first_is_refused() {
    // Two accounts at one provider: the same host and port, another user. The first refuses the
    // login and is left out of the job, so the job's one server is the second, and what it sends
    // is counted under its name.
    let stack = Stack::start(
        "servers-two-accounts",
        Make {
            files: vec![("a.bin", 40_000)],
            part_size: 20_000,
            ..Make::default()
        },
    )
    .await;
    set_password(&stack);
    let text = std::fs::read_to_string(&stack.serve.config).unwrap();
    let ours = support::stack::server_table(stack.news.addr().port());
    let theirs = ours.replace("\"news\"", "\"other\"").replace(
        &format!("username = \"{USER}\""),
        "username = \"someone-else\"",
    );
    assert!(text.contains(&ours), "{text}");
    std::fs::write(
        &stack.serve.config,
        text.replace(&ours, &format!("{theirs}\n{ours}")),
    )
    .unwrap();
    let reloaded = stack.serve.reload().await;
    assert_eq!(reloaded.status, 200, "{}", reloaded.text());
    stack.refused("other").await;

    let id = stack.add("Two.Accounts").await;
    stack.completed(&id).await;
    let stats = stack.call("mode=server_stats").await;
    let total = stats.get("total").num();
    assert!(total > 0.0, "{stats:?}");
    assert_eq!(
        stats.get("servers").get("news").get("total").num(),
        total,
        "what news sent is counted under news: {stats:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn two_servers_with_one_login_are_told_apart_when_the_first_stays_refused() {
    // One account entered twice: the same host, port, TLS, user and password under two names.
    // Both refused the login, and then a Test of the second passes, so the job's one server is
    // the second, and what it sends is counted under its name.
    let stack = Stack::start(
        "servers-one-login-twice",
        Make {
            files: vec![("a.bin", 40_000)],
            part_size: 20_000,
            faults: Faults {
                auth_fail: true,
                ..Faults::default()
            },
            ..Make::default()
        },
    )
    .await;
    set_password(&stack);
    let text = std::fs::read_to_string(&stack.serve.config).unwrap();
    let ours = support::stack::server_table(stack.news.addr().port());
    let theirs = ours.replace("\"news\"", "\"other\"");
    assert!(text.contains(&ours), "{text}");
    std::fs::write(
        &stack.serve.config,
        text.replace(&ours, &format!("{theirs}\n{ours}")),
    )
    .unwrap();
    let reloaded = stack.serve.reload().await;
    assert_eq!(reloaded.status, 200, "{}", reloaded.text());
    stack.refused("other").await;
    stack.refused("news").await;

    stack.news.set_faults(Faults::default());
    let visit = Visit::of(&stack).await;
    let tested = stack
        .serve
        .send(
            &visit
                .htmx(&stack, "/settings/servers/1/test")
                .form(&[("where", "row")]),
        )
        .await;
    assert_eq!(tested.status, 200);
    assert!(
        tested.text().contains("Connected and logged in ("),
        "{}",
        tested.text()
    );

    let id = stack.add("One.Login.Twice").await;
    stack.completed(&id).await;
    let stats = stack.call("mode=server_stats").await;
    let total = stats.get("total").num();
    assert!(total > 0.0, "{stats:?}");
    assert_eq!(
        stats.get("servers").get("news").get("total").num(),
        total,
        "what news sent is counted under news: {stats:?}"
    );
    let errors = stack.server_errors().await;
    assert!(
        errors
            .iter()
            .any(|(server, error)| server == "other"
                && error.contains("Wrong user name or password")),
        "other is still refused: {errors:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_saved_while_a_job_downloads_takes_the_job_over_with_no_restart() {
    // The first server holds every article of the job: the job downloads from it and gets
    // nothing until the settings name the second.
    let files = vec![("a.bin", 200_000)];
    let source = support::files_source(&files, 20_000);
    let held: std::collections::HashSet<String> = (1..=source.part_count(0).unwrap())
        .map(|part| source.message_id(0, part))
        .collect();
    let stack = Stack::start(
        "servers-swap",
        Make {
            files,
            part_size: 20_000,
            faults: Faults {
                hold: held,
                ..Faults::default()
            },
            ..Make::default()
        },
    )
    .await;
    let id = stack.add("Server.Swapped").await;
    let started = Instant::now();
    while stack.news.stats().total_bodies() == 0 {
        assert!(
            started.elapsed() < support::PATIENCE,
            "the job never asked the first server"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let better = TestServer::start(ServerConfig {
        credentials: Some((USER.into(), PASSWORD.into())),
        ..ServerConfig::new(stack.source.clone())
    })
    .await
    .unwrap();
    let text = std::fs::read_to_string(&stack.serve.config).unwrap();
    let old = format!("port = {}", stack.news.addr().port());
    std::fs::write(
        &stack.serve.config,
        text.replace(&old, &format!("port = {}", better.addr().port())),
    )
    .unwrap();
    let reloaded = stack.serve.reload().await;
    assert_eq!(reloaded.status, 200, "{}", reloaded.text());

    let slot = stack.completed(&id).await;
    assert_eq!(
        slot.get("nzo_id").str(),
        id,
        "the same job, with no restart"
    );
    assert!(
        better.stats().total_bodies() > 0,
        "its articles came from the server the settings name now"
    );
    assert!(
        !stack
            .serve
            .status()
            .await
            .get("engine")
            .get("restart_pending")
            .bool()
    );
}
