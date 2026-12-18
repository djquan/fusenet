//! A real indexer, download, library import and restart through the web UI.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support::{
    self,
    fleet::{Fleet, Spec},
    stack::Make,
    ui::{Visit, set_password},
};
use fusenet_server::{
    domain::{MonitorKind, NewEpisode, NewSeason, NewSeries},
    store::{DataDirLock, Store},
};
use std::{fs, path::PathBuf, time::Duration};

const VIDEO: &str = "sonarr-import-video";
async fn seeded(name: &str) -> (Fleet, Visit, PathBuf) {
    with_indexers(name, vec![Spec::new(1, "Pioneer", 1001)]).await
}

async fn with_indexers(name: &str, specs: Vec<Spec>) -> (Fleet, Visit, PathBuf) {
    let mut fleet = Fleet::start_with(
        name,
        specs,
        Make {
            fixture: Some(VIDEO),
            ..Make::default()
        },
    )
    .await;
    let server = &mut fleet.stack.serve;
    assert!(server.stop().await.success());
    let root = server.data_dir().join("TV");
    fs::create_dir(&root).unwrap();
    let store = Store::open(DataDirLock::acquire(&server.data_dir()).unwrap()).unwrap();
    let folder = store.add_root_folder(&root).await.unwrap();
    let profile = store.add_default_quality_profile().await.unwrap();
    let detail = store
        .add_series(NewSeries {
            tmdb_id: 1,
            title: "Pioneer".into(),
            sort_title: "Pioneer".into(),
            root_folder_id: folder.id,
            path_relative: "Pioneer".into(),
            profile_id: profile.id,
            monitor: MonitorKind::All,
            added_secs: 1,
            seasons: vec![NewSeason {
                number: 1,
                monitored: true,
                episodes: vec![NewEpisode {
                    episode_number: 1,
                    title: "Pilot".into(),
                    air_date_secs: Some(1),
                    monitored: true,
                }],
            }],
        })
        .await
        .unwrap();
    assert_eq!(detail.episodes[0].id, 1);
    store.shutdown().await.unwrap();
    drop(store);
    server.restart().await;
    set_password(&fleet.stack);
    let visit = Visit::of(&fleet.stack).await;
    (fleet, visit, root.join("Pioneer/Season 01/S01E01.mkv"))
}

#[tokio::test]
async fn empty_excluded_and_unavailable_results_are_distinct() {
    use fusenet_testserver::{IndexerFaults, Release};
    for (name, expected) in [
        ("empty", "No releases found."),
        ("sample", "No eligible releases."),
        ("down", "No indexer answered."),
        ("partial", "Best match"),
    ] {
        let unavailable = IndexerFaults {
            rate_limit: Some(60),
            ..Default::default()
        };
        let mut specs = vec![Spec::new(1, "Pioneer", 1001)];
        if name == "partial" {
            specs.push(Spec::new(2, "Pioneer", 1001).faults(unavailable.clone()));
        }
        let (fleet, visit, _) = with_indexers(&format!("media-{name}"), specs).await;
        match name {
            "empty" => fleet.indexer(1).set_releases(Vec::new()),
            "sample" => {
                let mut sample = Release::episode(
                    "Pioneer",
                    1001,
                    1,
                    1,
                    1_700_000_000,
                    fleet.stack.nzb.as_bytes(),
                );
                sample.item.title.push_str(".sample");
                fleet.indexer(1).set_releases(vec![sample]);
            }
            "down" => fleet.indexer(1).set_faults(unavailable),
            _ => {}
        }
        let page = fleet
            .stack
            .serve
            .send(&visit.get("/library/episode?id=1&search=1"))
            .await
            .text();
        assert!(page.contains(expected), "{name}: {page}");
        assert_eq!(
            page.contains("Unavailable · Fake 2"),
            name == "partial",
            "{page}"
        );
        assert_eq!(page.contains("value=\"grab\""), name == "partial", "{page}");
        assert_eq!(fleet.jobs(), 0);
    }
}

async fn until(fleet: &Fleet, sql: &str) {
    tokio::time::timeout(Duration::from_secs(90), async {
        loop {
            if fleet
                .db()
                .query_row(sql, [], |r| r.get::<_, bool>(0))
                .unwrap()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{sql}: {}", fleet.stack.serve.log()));
}

#[tokio::test]
async fn preview_one_grab_and_retry_after_a_restart() {
    let (mut fleet, visit, file) = seeded("media-manual").await;
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, b"unrelated").unwrap();
    let stack = &fleet.stack;
    let page = stack
        .serve
        .send(&visit.get("/library/episode?id=1&search=1"))
        .await
        .text();
    assert!(page.contains("Best match"), "{page}");
    assert!(
        page.contains(&format!("Would grab {}", fleet.spec(1).title(1))),
        "{page}"
    );
    assert_eq!(fleet.jobs(), 0);
    assert_eq!(fleet.downloads(1), 0);
    let release = fleet.release_id(1, &fleet.spec(1).guid(1)).to_string();
    let request = visit.htmx(stack, "/library/episode").form(&[
        ("episode", "1"),
        ("action", "grab"),
        ("release", &release),
    ]);
    stack.call("mode=pause").await;
    let (a, b) = tokio::join!(stack.serve.send(&request), stack.serve.send(&request));
    let mut statuses = [a.status, b.status];
    statuses.sort();
    assert_eq!(statuses, [303, 409], "{} {}", a.text(), b.text());
    let link = "href=\"/library/episode?id=1\">S01E01</a>";
    let queue = stack.serve.send(&visit.get("/queue")).await.text();
    assert!(queue.contains(link), "{queue}");
    stack.call("mode=resume").await;
    until(
        &fleet,
        "SELECT EXISTS(SELECT 1 FROM media_grab WHERE error IS NOT NULL)",
    )
    .await;
    assert_eq!(fs::read(&file).unwrap(), b"unrelated");
    let history = stack.serve.send(&visit.get("/history")).await.text();
    assert!(
        history.contains(link) && history.contains("Completed"),
        "{history}"
    );
    let blocked = stack
        .serve
        .send(&visit.get("/library/episode?id=1"))
        .await
        .text();
    assert!(blocked.contains("Season 01"), "{blocked}");
    assert!(!blocked.contains("Retry import"), "{blocked}");
    let health = stack.serve.send(&visit.get("/library/health")).await;
    assert!(
        health.text().contains("Import blocked"),
        "{}",
        health.text()
    );
    assert!(fleet.stack.serve.stop().await.success());
    fs::rename(&file, file.with_extension("old")).unwrap();
    fleet.stack.serve.restart().await;
    let stack = &fleet.stack;
    let visit = Visit::of(stack).await;
    let retry = stack
        .serve
        .send(&visit.get("/library/episode?id=1"))
        .await
        .text();
    assert!(retry.contains("Retry import"), "{retry}");
    let bodies = stack.news.stats().bodies_read;
    for _ in 0..2 {
        let result = stack
            .serve
            .send(
                &visit
                    .htmx(stack, "/library/episode")
                    .form(&[("episode", "1"), ("action", "retry")]),
            )
            .await;
        assert_eq!(result.status, 303, "{}", result.text());
    }
    assert_eq!(stack.news.stats().bodies_read, bodies);
    assert_eq!(fleet.downloads(1), 1);
    check_import(&fleet, &file);
    let activity = stack
        .serve
        .send(&visit.get("/library/episode?id=1"))
        .await
        .text();
    for text in ["Search", "Grabbed", "Download complete", "In library"] {
        assert!(activity.contains(text), "{activity}");
    }
    fs::rename(&file, file.with_extension("moved")).unwrap();
    assert!(
        stack
            .serve
            .send(&visit.get("/library/health"))
            .await
            .text()
            .contains("File missing")
    );
}

fn check_import(fleet: &Fleet, file: &std::path::Path) {
    assert_eq!(fleet.jobs(), 1);
    assert_eq!(
        fleet
            .db()
            .query_row("SELECT count(*) FROM episode_file", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert_eq!(
        support::sha256_file(file),
        support::sha256_file(
            &support::fixture_dir(VIDEO).join("Pioneer.One.S01E01.1080p.WEB.h264-FUSE.mkv")
        )
    );
}

#[tokio::test]
async fn automatic_search_persists_and_imports_once() {
    let (mut fleet, visit, file) = seeded("media-auto").await;
    let stack = &fleet.stack;
    for (minutes, status) in [("1", 409), ("15", 303)] {
        let result = stack
            .serve
            .send(
                &visit
                    .htmx(stack, "/library/automation")
                    .form(&[("minutes", minutes), ("fallback", "1")]),
            )
            .await;
        assert_eq!(result.status, status, "{}", result.text());
    }
    assert!(fleet.stack.serve.stop().await.success());
    fleet.stack.serve.restart().await;
    until(&fleet, "SELECT EXISTS(SELECT 1 FROM episode_file)").await;
    check_import(&fleet, &file);
    assert_eq!(fleet.downloads(1), 1);
}

#[tokio::test]
async fn a_removed_release_is_skipped_only_after_opt_in() {
    use fusenet_testserver::{IndexerFaults, Release, Takedown};
    let (mut fleet, visit, file) = seeded("media-fallback").await;
    let stack = &fleet.stack;
    let first = Release::episode("Pioneer", 1001, 1, 1, 1_700_000_000, stack.nzb.as_bytes());
    let mut second = first.clone();
    second.item.title = "Pioneer.S01E01.720p.WEB-FUSE".into();
    second.item.guid = "another".into();
    let mut sample = first.clone();
    sample.item.title = "Pioneer.S01E01.1080p.WEB.Sample".into();
    sample.item.guid = "sample".into();
    fleet.indexer(1).set_releases(vec![first, second, sample]);
    fleet.indexer(1).set_faults(IndexerFaults {
        takedowns: std::collections::HashMap::from([(fleet.spec(1).guid(1), Takedown::NotFound)]),
        ..Default::default()
    });
    let search = visit.get("/library/episode?id=1&search=1");
    let html = stack.serve.send(&search).await.text();
    assert!(
        html.contains("Excluded (1)") && html.contains("Would grab Pioneer.S01E01.1080p"),
        "{html}"
    );
    let release = fleet.release_id(1, &fleet.spec(1).guid(1)).to_string();
    let result = stack
        .serve
        .send(&visit.htmx(stack, "/library/episode").form(&[
            ("episode", "1"),
            ("action", "grab"),
            ("release", &release),
        ]))
        .await;
    assert_eq!(result.status, 409);
    let html = stack.serve.send(&search).await.text();
    assert!(
        html.contains("Alternative releases are disabled."),
        "{html}"
    );
    assert_eq!(fleet.jobs(), 0);
    let result = stack
        .serve
        .send(
            &visit
                .htmx(stack, "/library/automation")
                .form(&[("minutes", "15"), ("fallback", "1")]),
        )
        .await;
    assert_eq!(result.status, 303);
    assert!(fleet.stack.serve.stop().await.success());
    fleet.stack.serve.restart().await;
    until(&fleet, "SELECT EXISTS(SELECT 1 FROM episode_file)").await;
    check_import(&fleet, &file);
    assert_eq!(fleet.jobs_named("Pioneer.S01E01.720p.WEB-FUSE").len(), 1);
}

#[tokio::test]
async fn opening_a_preview_in_the_browser_does_not_search_twice_or_grab() {
    use crate::support::browser::Browser;
    let Some(browser) = Browser::start(390, 844, "light").await else {
        return;
    };
    let (fleet, visit, file) = seeded("media-chrome").await;
    let base = format!("http://{}", fleet.stack.serve.addr);
    browser.sign_in(&base, &visit.session).await;
    browser.goto(&format!("{base}/library/wanted")).await;
    browser.click("#episode-1 a[href*='search=1']").await;
    browser
        .wait_for("!!document.querySelector('.episode-best')", 15)
        .await;
    let before = fleet.searches(1);
    assert!(!before.is_empty());
    browser.click(".episode-line summary").await;
    assert_eq!(
        browser
            .eval("document.querySelector('details.episode-line[open] p').textContent")
            .await,
        format!("Would grab {}", fleet.spec(1).title(1))
    );
    assert_eq!(fleet.searches(1).len(), before.len());
    assert_eq!(fleet.downloads(1), 0);
    assert_eq!(fleet.jobs(), 0);
    for width in [320, 390, 768, 1280] {
        browser
            .call(
                serde_json::json!({"cmd":"viewport","width":width,"height":844,"mobile":width<761}),
            )
            .await;
        assert_eq!(
            browser
                .eval("document.documentElement.scrollWidth<=innerWidth")
                .await,
            true,
            "{width}"
        );
    }
    browser.click("button[value=grab]").await;
    until(&fleet, "SELECT EXISTS(SELECT 1 FROM episode_file)").await;
    check_import(&fleet, &file);
    browser.goto(&format!("{base}/library/wanted")).await;
    assert_eq!(
        browser
            .eval("document.querySelector('.library .empty').textContent")
            .await,
        "No wanted episodes."
    );
    browser.assert_clean("library search and grab").await;
}
