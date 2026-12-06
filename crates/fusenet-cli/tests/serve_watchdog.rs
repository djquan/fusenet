//! The disk watchdog through the running binary (HP17): `[downloads] download_free` above the
//! room the disk has pauses downloading and says so in the warnings of `fullstatus`, a user's pause
//! is not what `queue` shows for it, and lowering the setting in the file and reloading lets the
//! queue go on with no restart.
//!
//! A test cannot fill a disk, so the setting is the lever. The watchdog looks every 5 seconds.
//!
//! Run with `cargo test -p fusenet-cli --test cli serve_watchdog::`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::time::{Duration, Instant};

use support::stack::{Make, Stack};

/// More room than any disk has: 9 PB.
const MORE_THAN_ANY_DISK: &str = "9000000000000000";

async fn warnings(stack: &Stack) -> Vec<String> {
    stack
        .call("mode=fullstatus&skip_dashboard=1")
        .await
        .get("status")
        .get("warnings")
        .arr()
        .iter()
        .map(|warning| warning.get("text").str().to_owned())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_download_free_above_the_room_pauses_downloading_with_a_warning_and_lowering_it_goes_on()
{
    let stack = Stack::start(
        "watchdog",
        Make {
            files: vec![("a.bin", 200_000)],
            part_size: 50_000,
            downloads: format!("download_free = \"{MORE_THAN_ANY_DISK}\"\n"),
            ..Make::default()
        },
    )
    .await;
    let id = stack.add("Disk.Short").await;
    let started = Instant::now();
    loop {
        if warnings(&stack)
            .await
            .iter()
            .any(|text| text.contains("download_free"))
        {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "no warning of the watchdog: {:?}",
            warnings(&stack).await
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    tokio::time::sleep(Duration::from_millis(1_000)).await;
    let queue = stack.call("mode=queue").await;
    assert!(
        !queue.get("queue").get("paused").bool(),
        "the disk's pause is not the user's, which is what paused says"
    );
    let (list, slot) = stack.find(&id).await.unwrap();
    assert_eq!(list, "queue");
    assert_eq!(slot.get("status").str(), "Queued");
    assert_eq!(
        stack.news.stats().connections_opened,
        0,
        "nothing was fetched"
    );

    let text = std::fs::read_to_string(&stack.serve.config).unwrap();
    let old = format!("download_free = \"{MORE_THAN_ANY_DISK}\"");
    assert!(text.contains(&old), "{text}");
    std::fs::write(
        &stack.serve.config,
        text.replace(&old, "download_free = \"1\""),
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
        stack.folder("Disk.Short").join("a.bin").is_file(),
        "published"
    );
}
