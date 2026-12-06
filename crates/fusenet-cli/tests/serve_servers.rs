//! A server edit through the running binary (HP15, from M4): the file changes, `reload` reads it,
//! and the engine uses the new servers for the next job with no restart. A queue held because its
//! server refuses every login goes on when the file names one that does not, and the status says
//! nothing waits for a restart.
//!
//! It needs the binary built with `--features crash-points`, for the quick clocks that make a
//! refused login a hold in seconds (`FUSENET_TEST_TUNING=quick`). Without the feature this file is
//! empty.
//!
//! Run with `cargo test -p fusenet-cli --features crash-points --test cli serve_servers::`.

#![cfg(feature = "crash-points")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use fusenet_testserver::{Faults, ServerConfig, TestServer};
use support::stack::{Make, Stack};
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
