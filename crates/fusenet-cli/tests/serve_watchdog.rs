//! The disk watchdog through the running binary (HP17): `[downloads] download_free` above the
//! room the disk has pauses downloading and says so in the warnings of `fullstatus`, a user's pause
//! is not what `queue` shows for it, and lowering the setting in the file and reloading lets the
//! queue go on with no restart. The Queue page names the setting and the folder it judged, and
//! the job it holds in place is queued, not paused (queue-05 of the second UX sprint).
//!
//! A test cannot fill a disk, so the setting is the lever. The watchdog looks every 5 seconds.
//!
//! Run with `cargo test -p fusenet-cli --test cli serve_watchdog::`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::time::{Duration, Instant};

use fusenet_testserver::Faults;
use support::stack::{Make, Stack};
use support::ui::{Visit, set_password};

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
    assert_eq!(stack.news.stats().total_bodies(), 0, "nothing was fetched");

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

#[tokio::test(flavor = "multi_thread")]
async fn a_disk_hold_while_a_job_downloads_names_the_setting_and_the_folder_and_offers_no_pause() {
    // The news server holds the last article of the first job, so it downloads until the test is
    // done; a job of a higher priority waits behind it.
    let files = vec![("a.bin", 300_000), ("b.bin", 100_000)];
    let source = support::files_source(&files, 20_000);
    let last = support::last_article(&source, 0);
    let stack = Stack::start(
        "watchdog-queue",
        Make {
            files,
            part_size: 20_000,
            faults: Faults {
                hold: [last].into(),
                ..Faults::default()
            },
            ..Make::default()
        },
    )
    .await;
    set_password(&stack);
    let running = stack.add_nzb("Disk.Runs", &stack.nzb_of(0), "").await;
    stack
        .until(&running, "downloading", |list, slot| {
            list == "queue" && slot.get("status").str() == "Downloading"
        })
        .await;
    let _high = stack
        .add_nzb("Disk.Waits", &stack.nzb_of(1), "&priority=1")
        .await;
    let visit = Visit::of(&stack).await;
    let before = stack.serve.send(&visit.get("/queue")).await.text();
    assert!(
        before.contains("higher priority"),
        "the High job waits for the one that runs: {before}"
    );

    let text = std::fs::read_to_string(&stack.serve.config).unwrap();
    std::fs::write(
        &stack.serve.config,
        text.replace(
            "[downloads]\n",
            &format!("[downloads]\ndownload_free = \"{MORE_THAN_ANY_DISK}\"\n"),
        ),
    )
    .unwrap();
    let reloaded = stack.serve.reload().await;
    assert_eq!(reloaded.status, 200, "{}", reloaded.text());
    let started = Instant::now();
    while !warnings(&stack)
        .await
        .iter()
        .any(|text| text.contains("download_free"))
    {
        assert!(
            started.elapsed() < support::PATIENCE,
            "no warning of the watchdog"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let page = stack.serve.send(&visit.get("/queue")).await.text();
    let folders = [
        stack.complete.display().to_string(),
        stack.work.display().to_string(),
    ];
    assert!(
        folders
            .iter()
            .any(|folder| page
                .contains(&format!("free on {folder}, below Keep disk free (8.0 PB)."))),
        "the alert names the folder it judged and the setting: {page}"
    );
    assert!(
        page.contains("href=\"/settings/downloads#download_free\""),
        "{page}"
    );
    let row = page
        .split(&format!("id=\"job-{running}\""))
        .nth(1)
        .unwrap()
        .split("</li>")
        .next()
        .unwrap();
    assert!(row.contains(">Queued<"), "{row}");
    assert!(row.contains("disk full"), "{row}");
    assert!(
        !row.contains("aria-label=\"Pause "),
        "the disk holds it, and a Pause button would say otherwise: {row}"
    );
    assert!(!page.contains("higher priority"), "nothing runs: {page}");
}
