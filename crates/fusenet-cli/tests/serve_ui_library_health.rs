//! Library health through the real server and its existing import preview.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::serve_ui_series::World;
use crate::support::browser::{Browser, FACES};
use std::fs;
use std::os::unix::fs::symlink;

const CHECK: &str = "/system/library?source=series";

#[tokio::test]
async fn a_check_compares_recorded_files_without_changing_the_library() {
    let w = World::start("library-check").await;
    let folder = w.library().join("The Office (2005)/Season 01");
    fs::create_dir_all(&folder).unwrap();
    let first = folder.join("The Office (2005) - S01E01 - Pilot [720p].mkv");
    let second = folder.join("The Office (2005) - S01E02 - Second [1080p].mkv");
    fs::write(&first, b"pilot").unwrap();
    fs::write(&second, b"second").unwrap();
    let id = w.add(526, "1080p", "none").await;
    let recorded = || {
        w.db()
            .query_row(
                "SELECT count(*) FROM episode WHERE file IS NOT NULL",
                [],
                |r| r.get::<_, u32>(0),
            )
            .unwrap()
    };
    assert_eq!(recorded(), 2);
    fs::remove_file(&second).unwrap();
    fs::write(folder.join("The.Office.S01E01.2160p.mkv"), b"other").unwrap();
    fs::write(folder.join("unmatched <video>.mkv"), b"lost").unwrap();
    fs::write(folder.join("sub.srt"), b"sidecar").unwrap();
    fs::write(w.library().join("loose.mp4"), b"loose").unwrap();
    symlink(&first, folder.join("linked.mkv")).unwrap();
    let hidden = w.library().join(".fusenet/replaced/old");
    fs::create_dir_all(&hidden).unwrap();
    fs::write(hidden.join("kept.mkv"), b"old").unwrap();
    let page = w.get(CHECK).await;
    assert_eq!(page.status, 200);
    let html = page.text();
    for evidence in [
        "Missing file",
        "The Office (2005) - S01E02 - Second [1080p].mkv",
        "Possible duplicate",
        "The.Office.S01E01.2160p.mkv",
        "Quality mismatch",
        "720p",
        "1080p",
        "Unrecognized",
        "unmatched &#60;video&#62;.mkv",
        "loose.mp4",
        "action=\"/settings/library/preview\"",
        "href=\"/series/1\"",
    ] {
        assert!(html.contains(evidence), "missing {evidence}: {html}");
    }
    for absent in [
        "linked.mkv",
        "kept.mkv",
        "sub.srt",
        "<video>",
        "library/apply",
    ] {
        assert!(!html.contains(absent), "{absent}");
    }
    let duplicates = w.get(&format!("{CHECK}&issue=duplicate")).await.text();
    assert!(duplicates.contains("The.Office.S01E01.2160p.mkv"));
    assert!(!duplicates.contains("loose.mp4"));
    assert_eq!(recorded(), 2);
    assert!(!second.exists());
    assert_eq!(fs::read(&first).unwrap(), b"pilot");
    fs::write(&first, b"truncated").unwrap();
    let changed = w.get(CHECK).await.text();
    assert!(changed.contains("Size changed") && changed.contains("5 B") && changed.contains("9 B"));
    let missing = w.episode(id, 2, 1);
    w.settled_grab(id, missing, "SABnzbd_nzo_abc12345", "no video for S02E01");
    w.db()
        .execute(
            "UPDATE series_grab SET title='Office.S02E01{{import-secret}}' WHERE nzo_id='SABnzbd_nzo_abc12345'",
            [],
        )
        .unwrap();
    let broken = w.get(CHECK).await.text();
    assert!(broken.contains("Office.S02E01") && !broken.contains("import-secret"));
    assert!(
        broken.contains("Broken import") && broken.contains("no video for S02E01"),
        "{broken}"
    );
    w.give_file(missing, "1080p");
    assert!(!w.get(CHECK).await.text().contains("no video for S02E01"));
}

#[tokio::test]
async fn a_missing_title_folder_and_an_offline_root_are_different() {
    let w = World::start("library-offline").await;
    let folder = w.library().join("The Office (2005)/Season 01");
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        folder.join("The Office (2005) - S01E01 - Pilot [720p].mkv"),
        b"episode",
    )
    .unwrap();
    w.add(526, "any", "none").await;
    fs::rename(folder.parent().unwrap(), w.library.root.join("moved")).unwrap();
    fs::create_dir_all(w.library().join(".fusenet/replaced")).unwrap();
    assert!(w.get(CHECK).await.text().contains("Missing file"));
    let elsewhere = w.library.root.join("away");
    fs::rename(w.library(), &elsewhere).unwrap();
    for linked in [false, true] {
        if linked {
            fs::write(elsewhere.join("foreign.mkv"), b"outside").unwrap();
            symlink(&elsewhere, w.library()).unwrap();
        }
        let page = w.get(CHECK).await.text();
        assert!(page.contains("Library unavailable"), "{page}");
        assert!(!page.contains("Missing file") && !page.contains("foreign.mkv"));
        assert!(!page.contains("/settings/library/preview"));
    }
}

#[tokio::test]
async fn a_movie_root_checks_only_its_own_records_and_rejects_wrong_root_ids() {
    let w = World::start("library-movies").await;
    let other = w.library.root.join("other");
    let folder = other.join("Harbor (2020)");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("Harbor.2020.1080p.mkv"), b"film").unwrap();
    fs::write(folder.join("Harbor.2020.720p.mkv"), b"copy").unwrap();
    let form = [("source", "movies"), ("path", other.to_str().unwrap())];
    assert_eq!(w.form("/settings/library/roots", &form).await.status, 303);
    w.db().execute("INSERT INTO movie(tmdb,title,status,folder,resolution,monitored,added,root_id,file,file_size,file_quality)
      VALUES (603,'Harbor','Released','Harbor (2020)','any',0,0,1,'Harbor (2020)/Harbor.2020.1080p.mkv',4,'720p')", []).unwrap();
    let check = "/system/library?source=movies&root=1";
    let html = w.get(check).await.text();
    assert!(
        html.contains("Possible duplicate") && html.contains("Quality mismatch"),
        "{html}"
    );
    assert!(html.contains("name=\"root\" value=\"1\"") && html.contains("href=\"/movies/1\""));
    assert!(!html.contains("Missing file"));
    assert!(!w.get(CHECK).await.text().contains("Harbor.2020.1080p.mkv"));
    for bad in ["series&root=1", "movies&root=9", "movies&root=../", "foo"] {
        assert_eq!(
            w.get(&format!("/system/library?source={bad}")).await.status,
            400
        );
    }
}

#[tokio::test]
async fn a_phone_opens_the_affected_folder_and_reviews_an_episode_match() {
    let Some(browser) = Browser::start(340, 780, "dark").await else {
        return;
    };
    let w = World::start("library-browser").await;
    w.add(526, "any", "none").await;
    for i in 0..10 {
        fs::create_dir(w.library().join(format!("A{i}"))).unwrap();
    }
    let folder = w.library().join("The Office (2005)");
    fs::create_dir(&folder).unwrap();
    let file = format!("{}.mkv", "untitled".repeat(14));
    fs::write(folder.join(&file), b"unmatched").unwrap();
    let url = format!("http://{}", w.stack.serve.addr);
    browser.sign_in(&url, &w.visit.session).await;
    browser.goto(&format!("{url}/system/status")).await;
    browser.click("a[href='/system/library']").await;
    browser
        .wait_for("document.querySelector('a[href$=\"?source=series\"]')", 10)
        .await;
    browser.click("a[href$='?source=series']").await;
    browser
        .wait_for("document.body.innerText.includes('Unrecognized')", 10)
        .await;
    for face in FACES {
        browser.face(face).await;
        browser.assert_on_screen(face).await;
    }
    // A click cannot drift to another page when the order changes after the check.
    fs::create_dir(w.library().join("A new folder")).unwrap();
    fs::create_dir(w.library().join("Z other show")).unwrap();
    browser
        .click("form[action$='/library/preview'] button")
        .await;
    browser
        .wait_for(
            "document.body.innerText.includes('Rescan · The Office')",
            10,
        )
        .await;
    assert_eq!(
        browser
            .eval("Array.from(document.querySelectorAll('form section h3'), h => h.textContent)")
            .await,
        serde_json::json!(["The Office (2005)"])
    );
    browser.eval("document.querySelector('[name=pick]').checked=true; document.querySelector('[name=episode-0-0]').value='S01E01'").await;
    browser.click("button[formaction$='/library/apply']").await;
    browser
        .wait_for("document.body.innerText.includes('Updated · 1')", 10)
        .await;
    browser.goto(&format!("{url}{CHECK}")).await;
    assert_eq!(
        browser
            .eval("document.body.innerText.includes('Unrecognized')")
            .await,
        false
    );
    assert_eq!(fs::read(folder.join(file)).unwrap(), b"unmatched");
    browser.assert_clean("library health").await;
}

#[tokio::test]
async fn a_link_or_an_incomplete_walk_never_offers_to_forget_a_file() {
    let w = World::start("health-partial").await;
    let folder = w.library().join("The Office (2005)/Season 01");
    fs::create_dir_all(&folder).unwrap();
    let video = folder.join("The Office (2005) - S01E01 - Pilot [720p].mkv");
    fs::write(&video, b"mine").unwrap();
    w.add(526, "any", "none").await;
    let original = w.library.root.join("elsewhere.mkv");
    fs::rename(&video, &original).unwrap();
    symlink(&original, &video).unwrap();
    let page = w.get(CHECK).await.text();
    assert!(page.contains("Linked path"), "{page}");
    assert!(!page.contains("Missing file") && !page.contains("/settings/library/preview"));
    fs::remove_file(&video).unwrap();
    fs::create_dir_all(folder.join("a/b/c/d/e/f/g/h/i")).unwrap();
    let page = w.get(CHECK).await.text();
    assert!(page.contains("Incomplete scan"));
    assert!(!page.contains("Missing file") && !page.contains("/settings/library/preview"));
    assert_eq!(fs::read(original).unwrap(), b"mine");
}

#[tokio::test]
async fn a_shared_episode_file_is_checked_once_and_the_next_page_is_reachable() {
    let w = World::start("health-shared").await;
    let folder = w.library().join("The Office (2005)/Season 01");
    fs::create_dir_all(&folder).unwrap();
    let video = folder.join("The Office (2005) - S01E01E02 - Both [720p].mkv");
    fs::write(&video, b"both").unwrap();
    w.add(526, "any", "none").await;
    let path = video.strip_prefix(w.library()).unwrap().to_str().unwrap();
    assert_eq!(
        w.db()
            .query_row(
                "SELECT count(*) FROM episode WHERE file=?1",
                [path],
                |row| row.get::<_, u32>(0)
            )
            .unwrap(),
        2
    );
    let page = w.get(CHECK).await.text();
    assert!(page.contains("Videos checked · 1"));
    assert!(!page.contains("Possible duplicate") && !page.contains("Unrecognized"));
    for i in 0..51 {
        fs::write(folder.join(format!("unmatched-{i:02}.mkv")), b"other").unwrap();
    }
    let page = w.get(CHECK).await.text();
    assert!(page.contains("Page 1 of 2") && !page.contains("unmatched-50.mkv"));
    let page = w.get(&format!("{CHECK}&page=2")).await.text();
    assert!(page.contains("Page 2 of 2") && page.contains("unmatched-50.mkv"));
}

#[tokio::test]
async fn forgetting_a_missing_file_requires_the_folder_that_was_reviewed() {
    let w = World::start("health-stale-folder").await;
    let title = w.library().join("The Office (2005)");
    let season = title.join("Season 01");
    fs::create_dir_all(&season).unwrap();
    let video = season.join("The Office (2005) - S01E01 - Pilot [720p].mkv");
    fs::write(&video, b"mine").unwrap();
    let series = w.add(526, "any", "none").await;
    let episode = w.episode(series, 1, 1);
    fs::rename(&video, w.library.root.join("saved.mkv")).unwrap();
    let source = ("source", "series");
    let preview = w.form("/settings/library/preview", &[source]).await.text();
    assert!(preview.contains("Forget missing files"));
    let stamp = preview
        .split_once("name=\"stamp\" value=\"")
        .unwrap()
        .1
        .split('"')
        .next()
        .unwrap();
    fs::rename(&title, w.library.root.join("previous")).unwrap();
    fs::create_dir(&title).unwrap();
    let response = w
        .form(
            "/settings/library/apply",
            &[source, ("stamp", stamp), ("pick", "0"), ("forget-0", "yes")],
        )
        .await;
    assert_eq!(response.status, 409);
    let stored: String = w
        .db()
        .query_row("SELECT file FROM episode WHERE id=?1", [episode], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(w.library().join(stored), video);
}

#[tokio::test]
async fn a_shared_folder_does_not_offer_a_movie_as_an_unrecognized_episode() {
    use crate::support::ui::{Visit, stack};
    use std::os::unix::fs::MetadataExt;

    for (label, movie_dir) in [("shared", "Media"), ("nested", "Media/Films")] {
        let stack = stack(
            &format!("library-{label}-categories"),
            true,
            &format!("\n[[category]]\nname = \"series\"\ndir = \"Media\"\n[[category]]\nname = \"films\"\ndir = \"{movie_dir}\"\n"),
        )
        .await;
        let visit = Visit::of(&stack).await;
        let folder = stack.complete.join(movie_dir).join("Harbor (2020)");
        fs::create_dir_all(&folder).unwrap();
        let video = folder.join("Harbor.2020.1080p.mkv");
        fs::write(&video, b"film").unwrap();
        let new = stack.complete.join("Media/New Show");
        fs::create_dir_all(&new).unwrap();
        fs::write(new.join("pilot.mkv"), b"new").unwrap();
        let db = rusqlite::Connection::open(stack.serve.data_dir().join("fusenet.db")).unwrap();
        db.execute("INSERT INTO movie(tmdb,title,status,folder,resolution,monitored,added,file,file_size,file_quality)
            VALUES (603,'Harbor','Released','Harbor (2020)','any',0,0,'Harbor (2020)/Harbor.2020.1080p.mkv',4,'720p')", []).unwrap();
        let page = stack.serve.send(&visit.get(CHECK)).await.text();
        assert!(page.contains("Folders · 2"), "{page}");
        assert!(
            page.contains("pilot.mkv") && !page.contains("Harbor.2020"),
            "{page}"
        );
        assert!(page.contains("Videos checked · 1"));
        assert!(page.contains("name=\"focus\" value=\"New Show\""));
        let movies = stack
            .serve
            .send(&visit.get("/system/library?source=movies"))
            .await
            .text();
        assert!(movies.contains("Harbor.2020") && movies.contains("Quality mismatch"));
        if label == "shared" {
            let measured = stack
                .serve
                .send(&visit.get("/system/storage?folders=1"))
                .await
                .text();
            let amount = fs::metadata(&video).unwrap().blocks()
                + fs::metadata(new.join("pilot.mkv")).unwrap().blocks();
            assert!(measured.contains(&format!(
                "<dt>Series · Movies</dt><dd><data value=\"{}\"",
                amount * 512
            )));
        }
    }
}

#[tokio::test]
async fn a_preview_rechecks_the_chosen_folder_name_against_the_library() {
    let w = World::start("health-focus").await;
    fs::create_dir(w.library().join("Some Show")).unwrap();
    for name in ["Gone", "../Some Show", ".", "/etc"] {
        let response = w
            .form(
                "/settings/library/preview",
                &[("source", "series"), ("focus", name)],
            )
            .await;
        assert_eq!(response.status, 409, "{name}");
    }
}

async fn scheduled_report(w: &World, expected: &str) -> String {
    tokio::time::timeout(crate::support::PATIENCE, async {
        loop {
            let html = w.get("/system/library").await.text();
            if html.contains(expected) {
                return html;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn a_daily_check_reports_missing_duplicate_and_unfiled_videos_without_writing_them() {
    let w = World::start("library-overnight").await;
    let folder = w.library().join("The Office (2005)/Season 01");
    fs::create_dir_all(&folder).unwrap();
    let one = folder.join("The Office (2005) - S01E01 - Pilot [720p].mkv");
    let two = folder.join("The Office (2005) - S01E02 - Second [1080p].mkv");
    fs::write(&one, b"pilot").unwrap();
    fs::write(&two, b"second").unwrap();
    let id = w.add(526, "any", "none").await;
    fs::remove_file(&two).unwrap();
    let copy = folder.join("The.Office.S01E01.2160p.mkv");
    fs::write(&copy, b"copy").unwrap();
    let unfiled = w.episode(id, 2, 1);
    w.settled_grab(id, unfiled, "SABnzbd_nzo_abc12345", "no video for S02E01");
    let schedule = "/system/library/schedule";
    let again = "/system/library/recheck";
    let page = w.get("/system/library").await.text();
    assert!(page.contains("Daily check · Off"), "{page}");
    assert!(!page.contains("Last check"));
    for bad in ["25:00", "23:60", "13", "noon"] {
        assert_eq!(w.form(schedule, &[("at", bad)]).await.status, 400);
    }
    assert_eq!(w.form(again, &[]).await.status, 409);
    let save = [("at", "00:00")];
    assert_eq!(w.form(schedule, &save).await.status, 303);
    let page = scheduled_report(&w, "Last check").await;
    for expected in [
        "Daily check · 00:00 UTC",
        "Missing · 1",
        "Possible duplicates · 1",
        "Broken imports · 1",
        "/system/library?source=series#check",
        "/system/library/recheck",
    ] {
        assert!(page.contains(expected), "{expected}: {page}");
    }
    for path in ["/system/status", "/"] {
        let page = w.get(path).await.text();
        assert!(page.contains("Library check · 3 issues"), "{path}: {page}");
        assert!(page.contains("/system/library#daily"));
        assert!(!page.contains("The.Office.S01E01.2160p.mkv"));
    }
    assert_eq!(fs::read(&one).unwrap(), b"pilot");
    assert_eq!(fs::read(&copy).unwrap(), b"copy");
    assert!(!two.exists());
    let files: u32 = w
        .db()
        .query_row(
            "SELECT count(*) FROM episode WHERE file IS NOT NULL",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(files, 2);
    fs::remove_file(&copy).unwrap();
    fs::write(&two, b"second").unwrap();
    // Saving again on the same day keeps the completed report.
    assert_eq!(w.form(schedule, &save).await.status, 303);
    assert!(
        w.get("/system/library")
            .await
            .text()
            .contains("Missing · 1")
    );
    assert_eq!(w.form(again, &[]).await.status, 303);
    scheduled_report(&w, "Issues · 1").await;
    assert!(
        w.get("/system/status")
            .await
            .text()
            .contains("Library check · 1 issue")
    );
    let away = w.library.root.join("offline");
    fs::rename(w.library(), &away).unwrap();
    assert_eq!(w.form(again, &[]).await.status, 303);
    scheduled_report(&w, "Library unavailable").await;
    let unavailable = w.get("/system/status").await.text();
    assert!(unavailable.contains("Library check · 1 unavailable"));
    assert!(!unavailable.contains("Library check · 1 issue"));
    assert!(!w.library().exists());
    assert_eq!(w.form(schedule, &[("at", "")]).await.status, 303);
    assert!(
        !w.get("/system/status")
            .await
            .text()
            .contains("Library check ·")
    );
    assert!(!w.get("/system/library").await.text().contains("Last check"));
}

#[tokio::test]
async fn a_phone_can_schedule_review_and_stop_a_library_check() {
    let Some(browser) = Browser::start(344, 780, "dark").await else {
        return;
    };
    let w = World::start("library-daily-browser").await;
    fs::create_dir_all(w.library()).unwrap();
    fs::write(w.library().join("loose.mp4"), b"unmatched").unwrap();
    let url = format!("http://{}", w.stack.serve.addr);
    browser.sign_in(&url, &w.visit.session).await;
    browser.goto(&format!("{url}/system/library")).await;
    browser.click("#daily summary").await;
    browser
        .eval("document.querySelector('#daily input[type=time]').value='00:00'")
        .await;
    browser.click("#daily button.btn--primary").await;
    browser
        .wait_for(
            "document.querySelector('#last-check')?.innerText.includes('Issues · 1')",
            30,
        )
        .await;
    for face in FACES {
        browser.face(face).await;
        browser.assert_on_screen(face).await;
    }
    browser.click("#last-check a[href$='#check']").await;
    browser
        .wait_for(
            "document.querySelector('#check')?.innerText.includes('loose.mp4')",
            10,
        )
        .await;
    browser.click("#daily summary").await;
    browser.click("#daily button[name=disable]").await;
    browser
        .wait_for(
            "document.querySelector('#daily summary')?.innerText.includes('Off')",
            10,
        )
        .await;
    browser.assert_clean("daily checks").await;
}

#[tokio::test]
async fn deleting_a_root_retires_its_scheduled_findings_from_needs_attention() {
    let w = World::start("library-check-forgotten").await;
    fs::create_dir_all(w.library()).unwrap();
    let other = w.library.root.join("Other");
    fs::create_dir_all(&other).unwrap();
    fs::write(other.join("loose.mp4"), b"unmatched").unwrap();
    let form = [("source", "movies"), ("path", other.to_str().unwrap())];
    assert_eq!(w.form("/settings/library/roots", &form).await.status, 303);
    let schedule = "/system/library/schedule";
    assert_eq!(w.form(schedule, &[("at", "00:00")]).await.status, 303);
    scheduled_report(&w, "Issues · 1").await;
    assert!(
        w.get("/system/status")
            .await
            .text()
            .contains("Library check · 1 issue")
    );
    assert_eq!(
        w.form("/settings/library/roots/remove", &[("root", "1")])
            .await
            .status,
        303
    );
    for path in ["/", "/system/status"] {
        assert!(
            !w.get(path).await.text().contains("Library check ·"),
            "{path}"
        );
    }
    assert!(
        w.get("/system/library")
            .await
            .text()
            .contains("Daily check · 00:00 UTC")
    );
    assert_eq!(fs::read(other.join("loose.mp4")).unwrap(), b"unmatched");
}

#[tokio::test]
async fn media_verification_compares_the_release_and_never_replaces_the_video() {
    let w = World::start("verify-media").await;
    let series = w.add(526, "any", "none").await;
    let episode = w.episode(series, 1, 1);
    let folder = w.library().join("Season 01");
    fs::create_dir_all(&folder).unwrap();
    let file = folder.join("a.mkv");
    let original = include_bytes!("../../../fixtures/web/media-info/sample.mkv");
    fs::write(&file, original).unwrap();
    w.give_file(episode, "1080p WEB-DL");
    w.db().execute(
        "UPDATE episode SET file_size=?1, file_placed=1, file_at=1000,
        file_release='The.Office.S01E01.1080p.WEB-DL.HEVC.SDR.DTS.English-GROUP{{hidden-secret}}' WHERE id=?2",
        rusqlite::params![original.len() as i64, episode],
    ).unwrap();
    let page = w.get("/system/library").await.text();
    assert!(page.contains("Verify recent imports"));
    assert!(!page.contains("name=\"media\" value=\"yes\" checked"));
    let response = w
        .form(
            "/system/library/schedule",
            &[("at", "00:00"), ("media", "yes")],
        )
        .await;
    assert_eq!(response.status, 303);
    let page = scheduled_report(&w, "Last check").await;
    assert!(page.contains("name=\"media\" value=\"yes\" checked"));
    let path = format!("/series/{series}/episode/{episode}/media");
    let details = w.htmx(&path, &[]).await.text();
    for html in [&page, &details] {
        assert!(!html.contains("hidden-secret"));
    }
    if std::path::Path::new("/usr/bin/ffprobe").is_file()
        && std::path::Path::new("/usr/bin/prlimit").is_file()
    {
        for label in [
            "1080p",
            "320 × 180",
            "HEVC",
            "h264",
            "SDR",
            "HDR",
            "DTS",
            "aac",
            "English",
            "fra",
        ] {
            assert!(details.contains(label), "{label} missing in {details}");
        }
        assert!(details.contains("Release mismatch"));
        assert!(page.contains("Media mismatches · 1"), "{page}");
        assert!(page.contains(&format!("/series/{series}\"")));
        assert!(
            w.get("/system/status")
                .await
                .text()
                .contains("Library check · 1 issue")
        );
    } else {
        assert!(page.contains("Media unavailable · 1"), "{page}");
        assert!(!details.contains("Release mismatch"));
    }
    assert_eq!(fs::read(&file).unwrap(), original);
    assert_eq!(w.count("job"), 0);
    assert_eq!(w.count("series_block"), 0);
}
