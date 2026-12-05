//! `[downloads] history_retention` through the running binary: finished jobs past `number:N` leave
//! history as each job ends, the folders of completed ones stay on the disk, and an edit of the
//! setting that the server reloads is applied within a few seconds, with no restart.
//!
//! Run with `cargo test -p fusenet-cli --test cli serve_retention::`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::time::{Duration, Instant};

use support::stack::{Make, Stack};

async fn history_names(stack: &Stack) -> Vec<String> {
    let mut names: Vec<String> = stack
        .call("mode=history&limit=0")
        .await
        .get("history")
        .get("slots")
        .arr()
        .iter()
        .map(|slot| slot.get("name").str().to_owned())
        .collect();
    names.sort();
    names
}

#[tokio::test(flavor = "multi_thread")]
async fn history_keeps_the_newest_jobs_the_setting_names_and_an_edit_of_it_applies_on_reload() {
    let stack = Stack::start(
        "retention",
        Make {
            files: vec![("a.bin", 60_000)],
            part_size: 30_000,
            downloads: "history_retention = \"number:2\"\n".to_owned(),
            ..Make::default()
        },
    )
    .await;
    for n in 1..=4 {
        let id = stack.add(&format!("Kept.{n}")).await;
        stack.completed(&id).await;
    }
    let started = Instant::now();
    while history_names(&stack).await != ["Kept.3", "Kept.4"] {
        assert!(
            started.elapsed() < Duration::from_secs(15),
            "history is {:?}",
            history_names(&stack).await
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    for n in 1..=4 {
        assert!(
            stack.folder(&format!("Kept.{n}")).join("a.bin").is_file(),
            "the folder of Kept.{n} is the user's"
        );
    }

    let text = std::fs::read_to_string(&stack.serve.config).unwrap();
    assert!(text.contains("history_retention = \"number:2\""), "{text}");
    std::fs::write(&stack.serve.config, text.replace("number:2", "number:1")).unwrap();
    let reloaded = stack.serve.reload().await;
    assert_eq!(reloaded.status, 200, "{}", reloaded.text());
    let started = Instant::now();
    while history_names(&stack).await != ["Kept.4"] {
        assert!(
            started.elapsed() < Duration::from_secs(15),
            "history is {:?}",
            history_names(&stack).await
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}
