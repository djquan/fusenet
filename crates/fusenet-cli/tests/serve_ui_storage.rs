//! Disk estimates, a paused queue and a real leftover folder through the running server.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::serve_orphans;
use crate::serve_ui_series::World;
use crate::support::browser::{Browser, FACES};
use crate::support::ui::{Visit, set_password, stack};
use std::fs;
use std::os::unix::fs::{MetadataExt, symlink};

fn bytes(html: &str, label: &str) -> u64 {
    html.split_once(&format!("<dt>{label}</dt><dd><data value=\""))
        .unwrap_or_else(|| panic!("no {label} in {html}"))
        .1
        .split('"')
        .next()
        .unwrap()
        .parse()
        .unwrap()
}

#[tokio::test]
async fn queued_work_includes_paused_jobs_and_the_same_disk_is_budgeted_once() {
    let stack = stack("storage-forecast", false, "download_free = \"16MiB\"\n").await;
    let visit = Visit::of(&stack).await;
    let id = stack
        .add_nzb("Paused", stack.nzb.as_bytes(), "&priority=-2")
        .await;
    let db = rusqlite::Connection::open(stack.serve.data_dir().join("fusenet.db")).unwrap();
    let scheduled = || {
        db.query_row(
            "SELECT bytes_total-bytes_done FROM job WHERE nzo_id=?1 AND paused=1",
            [&id],
            |row| row.get::<_, i64>(0),
        )
        .unwrap() as u64
    };
    let expected = scheduled();
    assert!(expected > 0);
    let response = stack.serve.send(&visit.get("/system/storage")).await;
    assert_eq!(response.status, 200);
    let html = response.text();
    assert_eq!(bytes(&html, "To download"), expected);
    assert_eq!(bytes(&html, "Paused"), expected);
    assert_eq!(bytes(&html, "Keep free"), 16 << 20);
    assert_eq!(bytes(&html, "Estimated need"), expected);
    assert_eq!(html.matches("<dt>Estimated need</dt>").count(), 1);
    assert!(html.contains("Disk space") && html.contains("Queue forecast"));
    assert!(
        html.contains("href=\"/queue\"")
            && html.contains("href=\"/settings/downloads#d-download_free\"")
    );
    assert!(!html.contains("/delete"));
    assert_eq!(scheduled(), expected);
}

#[tokio::test]
async fn measuring_folders_counts_a_video_once_and_never_follows_links() {
    let w = World::start("storage-libraries").await;
    let video = w.library().join("mine.mkv");
    fs::write(&video, vec![7; 10_000]).unwrap();
    let allocated = fs::metadata(&video).unwrap().blocks() * 512;
    fs::hard_link(&video, w.library().join("alias.mkv")).unwrap();
    let outside = w.library.root.join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("other.mkv"), vec![8; 400_000]).unwrap();
    symlink(&outside, w.library().join("linked")).unwrap();
    let html = w.get("/system/storage").await.text();
    assert!(
        html.contains("Measure folders") && html.contains("Unavailable"),
        "{html}"
    );
    assert!(!html.contains("<dt>Series</dt>"));
    let measured = w.get("/system/storage?folders=1").await.text();
    assert_eq!(bytes(&measured, "Series"), allocated);
    assert!(measured.contains("Data folder") && measured.contains("Downloads in progress"));
    assert!(measured.contains("/system/library?source=series"));
    assert_eq!(fs::metadata(&video).unwrap().nlink(), 2);
}

#[tokio::test]
async fn an_empty_mount_with_a_recorded_video_is_offline() {
    let w = World::start("storage-empty-mount").await;
    let folder = w.library().join("The Office (2005)/Season 01");
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        folder.join("The Office (2005) - S01E01 - Pilot [720p].mkv"),
        b"episode",
    )
    .unwrap();
    w.add(526, "any", "none").await;
    let recorded: i64 = w
        .db()
        .query_row(
            "SELECT COUNT(*) FROM episode WHERE file IS NOT NULL",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(recorded, 1);
    fs::rename(w.library(), w.library.root.join("away")).unwrap();
    fs::create_dir(w.library()).unwrap();
    let measured = w.get("/system/storage?folders=1").await.text();
    assert!(
        measured.contains("<dt>Series</dt><dd>Unavailable"),
        "{measured}"
    );
    assert!(fs::read_dir(w.library()).unwrap().next().is_none());
}

#[tokio::test]
async fn a_series_folder_below_complete_has_its_own_total() {
    let stack = stack(
        "storage-nested",
        true,
        "\n[[category]]\nname = \"series\"\ndir = \"ShowBin\"\n",
    )
    .await;
    let visit = Visit::of(&stack).await;
    let folder = stack.complete.join("ShowBin");
    fs::create_dir_all(&folder).unwrap();
    let top = stack.complete.join("a.bin");
    let video = folder.join("video.mp4");
    fs::write(&top, vec![3; 10_000]).unwrap();
    fs::write(&video, vec![7; 20_000]).unwrap();
    let measured = stack
        .serve
        .send(&visit.get("/system/storage?folders=1"))
        .await
        .text();
    assert_eq!(
        bytes(&measured, "Finished downloads"),
        fs::metadata(top).unwrap().blocks() * 512
    );
    assert_eq!(
        bytes(&measured, "Series"),
        fs::metadata(video).unwrap().blocks() * 512
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_phone_reviews_a_real_leftover_and_shared_blocks_are_never_promised_as_free() {
    let Some(browser) = Browser::start(340, 780, "dark").await else {
        return;
    };
    let stack = serve_orphans::stack("storage-cleanup", 1).await;
    set_password(&stack);
    let visit = Visit::of(&stack).await;
    let id = serve_orphans::orphan(&stack, "Leftover", 0).await;
    let dir = stack.work.join(&id);
    let storage = "/system/storage";
    let first = stack.serve.send(&visit.get(storage)).await;
    assert_eq!(first.status, 200);
    let before = bytes(&first.text(), "Reclaimable");
    let keep = stack.serve.scratch.root.join("shared");
    fs::write(&keep, vec![4; 20_000]).unwrap();
    fs::hard_link(&keep, dir.join("also-shared")).unwrap();
    symlink(&keep, dir.join("link")).unwrap();
    let mine = dir.join("private");
    fs::write(&mine, vec![5; 90_000]).unwrap();
    let after = stack.serve.send(&visit.get(storage)).await.text();
    assert_eq!(
        bytes(&after, "Reclaimable"),
        before + fs::metadata(mine).unwrap().blocks() * 512
    );
    let url = format!("http://{}", stack.serve.addr);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/system/status")).await;
    browser.click("a[href='/system/storage']").await;
    browser
        .wait_for(
            "!!document.querySelector('#cleanup a[href$=\"/system/orphans\"]')",
            10,
        )
        .await;
    browser.click("#folders a[href*='folders=1']").await;
    browser
        .wait_for("!!document.querySelector('#folders dl')", 10)
        .await;
    for face in FACES {
        browser.face(face).await;
        browser.assert_on_screen(face).await;
    }
    browser.click("#cleanup a[href$='/system/orphans']").await;
    let delete = format!("button[hx-post$='/{id}/delete']");
    browser
        .wait_for(&format!("!!document.querySelector(\"{delete}\")"), 10)
        .await;
    browser.click(&delete).await;
    browser.decline().await;
    assert!(dir.exists());
    browser.click(&delete).await;
    browser.confirm().await;
    browser
        .wait_for(
            "document.querySelector('#orphans').textContent.includes('0 leftover folders')",
            10,
        )
        .await;
    assert!(!dir.exists());
    assert_eq!(fs::read(&keep).unwrap(), vec![4; 20_000]);
    assert_eq!(
        bytes(
            &stack.serve.send(&visit.get(storage)).await.text(),
            "Reclaimable"
        ),
        0
    );
    browser.assert_clean("storage cleanup").await;
}
