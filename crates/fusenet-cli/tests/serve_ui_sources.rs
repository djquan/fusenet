//! A release that several indexers list, on the Search page and in a grab, through the real
//! binary: the copies of one post are one row with a badge that names its sources and a
//! disclosure that lists each copy, the one-click Grab tries the copies in the order of
//! preference and says which source it used, and the feed and `/api/v1/search` serve the same
//! best copies as before. What a browser makes of the page is in `serve_ui_sources_browser.rs`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::collections::BTreeSet;
use std::os::unix::fs::PermissionsExt;
use std::time::{Duration, Instant};

use fusenet_testserver::{IndexerFaults, Release, Takedown, dated_episodes};
use support::fleet::{Fleet, Spec};
use support::markup::{Result as Row, field, results, unescape};
use support::serve::{Req, Resp};
use support::ui::{HOSTILE, HOSTILE_ESCAPED, Visit, set_password};

/// How many episodes each Alpha indexer lists, a day apart.
const EPISODES: usize = 3;

/// Seconds since 1970.
fn now() -> i64 {
    i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs(),
    )
    .unwrap()
}

/// Four indexers. Alpha is listed by three of them, and each lists it a little differently: the
/// best priority is Fake 2's (3 hours ago, 600 MB, no grab yet), then Fake 3's (2 hours ago,
/// 602 MB, 7 grabs), then Fake 1's (4 hours ago, 596 MB, 12 grabs). Beta is Fake 4's alone.
async fn scene(name: &str) -> (Fleet, Visit) {
    let at = now();
    let fleet = Fleet::start(
        name,
        vec![
            Spec::new(1, "Alpha", 1001).dates(EPISODES, at - 4 * 3600, 86_400),
            Spec::new(2, "Alpha", 1001)
                .priority(10)
                .dates(EPISODES, at - 3 * 3600, 86_400),
            Spec::new(3, "Alpha", 1001)
                .priority(20)
                .dates(EPISODES, at - 2 * 3600 - 600, 86_400),
            Spec::new(4, "Beta", 1002).dates(EPISODES, at - 3600, 86_400),
        ],
    )
    .await;
    relist(&fleet, 1, 596 * 1_048_576, 12);
    relist(&fleet, 2, 600 * 1_048_576, 0);
    relist(&fleet, 3, 602 * 1_048_576, 7);
    set_password(&fleet.stack);
    let visit = Visit::of(&fleet.stack).await;
    (fleet, visit)
}

/// Indexer `id` lists its episodes with this size and this many grabs.
fn relist(fleet: &Fleet, id: u16, size: u64, grabs: u32) {
    let spec = fleet.spec(id);
    let mut releases = dated_episodes(
        spec.show,
        spec.tvdb,
        spec.count,
        spec.newest,
        spec.step,
        fleet.stack.nzb.as_bytes(),
    );
    for release in &mut releases {
        release.item.size = Some(size);
        release.item.grabs = Some(grabs);
    }
    fleet.indexer(id).set_releases(releases);
}

async fn page(fleet: &Fleet, visit: &Visit, query: &str) -> String {
    let response = fleet
        .stack
        .serve
        .send(&visit.htmx_get(&format!("/search?{query}")))
        .await;
    assert_eq!(response.status, 200, "{}", response.text());
    response.text()
}

/// The page's rows for the search of everything.
async fn rows(fleet: &Fleet, visit: &Visit) -> Vec<Row> {
    results(&page(fleet, visit, "type=search&q=").await)
}

fn episode<'a>(rows: &'a [Row], fleet: &Fleet, number: usize) -> &'a Row {
    let title = fleet.spec(1).title(number);
    rows.iter()
        .find(|row| row.title == title)
        .unwrap_or_else(|| panic!("no row titled {title}"))
}

/// What a click on `url`, an address the page wrote, sends: htmx's post with the visitor's token.
async fn click(fleet: &Fleet, visit: &Visit, url: &str, fields: &[(&str, &str)]) -> Resp {
    fleet
        .stack
        .serve
        .send(&visit.htmx(&fleet.stack, url).form(fields))
        .await
}

/// The same button as a plain form posts it: no htmx, so the answer is the API's.
async fn plain_click(fleet: &Fleet, visit: &Visit, url: &str) -> Resp {
    fleet
        .stack
        .serve
        .send(
            &Req::post(url)
                .cookie(&visit.session)
                .header("Origin", &format!("http://{}", fleet.stack.serve.addr))
                .header("X-CSRF-Token", &visit.token)
                .form(&[]),
        )
        .await
}

async fn state(fleet: &Fleet, visit: &Visit, url: &str) -> Resp {
    fleet.stack.serve.send(&visit.get(url)).await
}

/// The address a row's cell polls once it has a job: its Grab's address, under `state`.
fn state_url(row: &Row) -> String {
    row.grab
        .as_deref()
        .unwrap()
        .replacen("/search/grab/", "/search/state/", 1)
}

/// The release rows of Alpha's episode `number` on indexers 2, 3 and 1: the order a grab tries.
fn copies_of(fleet: &Fleet, number: usize) -> Vec<i64> {
    let guid = fleet.spec(1).guid(number);
    [2, 3, 1]
        .into_iter()
        .map(|indexer| fleet.release_id(indexer, &guid))
        .collect()
}

/// The job a grab made: its release row, the indexer it names and its release title.
fn job_of(fleet: &Fleet, title: &str) -> (i64, String, String) {
    let ids = fleet.jobs_named(title);
    assert_eq!(ids.len(), 1, "one job names {title}: {ids:?}");
    fleet
        .db()
        .query_row(
            "SELECT release_id, release_indexer, release_title FROM job WHERE nzo_id = ?1",
            [&ids[0]],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap()
}

/// How many NZBs each indexer was asked for.
fn downloads(fleet: &Fleet) -> [usize; 4] {
    [1, 2, 3, 4].map(|id| fleet.downloads(id))
}

async fn completed(fleet: &Fleet, visit: &Visit, url: &str) -> String {
    let started = Instant::now();
    loop {
        let fragment = state(fleet, visit, url).await.text();
        if field(&fragment, "mark") == "Completed" {
            return fragment;
        }
        assert!(started.elapsed() < Duration::from_secs(90), "{fragment}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

mod page {
    use super::*;

    #[tokio::test]
    async fn a_release_three_indexers_list_is_one_row_with_a_badge_that_names_them() {
        let (fleet, visit) = scene("sources-row").await;
        let html = page(&fleet, &visit, "type=search&q=").await;
        let rows = results(&html);
        assert_eq!(rows.len(), 2 * EPISODES, "three of Alpha and three of Beta");
        assert_eq!(
            field(&html, "count"),
            "6 releases",
            "the count is of releases"
        );
        for number in 1..=EPISODES {
            let row = episode(&rows, &fleet, number);
            assert_eq!(row.sources, "3 sources", "{}", row.html);
            assert_eq!(
                row.names, "Fake 2, Fake 3, Fake 1",
                "the order a grab tries them: priority 10, 20, 25"
            );
            assert_eq!(row.indexer, "Fake 2", "the row shows the best copy");
            assert_eq!(row.size, "600.0 MB");
            let ids = copies_of(&fleet, number);
            assert_eq!(row.id, ids[0], "the row is the best copy's release row");
            assert_eq!(
                row.copies.iter().map(|copy| copy.id).collect::<Vec<_>>(),
                ids,
                "every copy, the best first"
            );
            assert!(!row.open, "the disclosure starts closed");
        }
        for row in rows.iter().filter(|row| row.title.starts_with("Beta")) {
            assert_eq!(row.sources, "", "a release with one source has no badge");
            assert!(
                row.copies.is_empty() && !row.html.contains("<details class=\"result-sources\"")
            );
            assert_eq!(row.indexer, "Fake 4");
        }
    }

    #[tokio::test]
    async fn the_disclosure_lists_each_copy_with_its_indexer_age_size_and_grabs() {
        let (fleet, visit) = scene("sources-copies").await;
        let rows = rows(&fleet, &visit).await;
        let row = episode(&rows, &fleet, 1);
        let seen: Vec<[&str; 4]> = row
            .copies
            .iter()
            .map(|copy| {
                [
                    copy.indexer.as_str(),
                    copy.age.as_str(),
                    copy.size.as_str(),
                    copy.grabs.as_str(),
                ]
            })
            .collect();
        assert_eq!(
            seen,
            [
                ["Fake 2", "3h", "600.0 MB", "0"],
                ["Fake 3", "2h", "602.0 MB", "7"],
                ["Fake 1", "4h", "596.0 MB", "12"],
            ]
        );
        assert_eq!(row.age, "3h", "the row's own age is the best copy's");
        for copy in &row.copies {
            let grab = copy
                .grab
                .as_deref()
                .expect("a copy that nobody has offers a Grab");
            assert!(
                grab.starts_with(&format!("/search/grab/{}?", row.id)),
                "a copy's Grab names the row, and the copy it is for: {grab}"
            );
            assert!(grab.ends_with(&format!("only={}", copy.id)), "{grab}");
        }
        assert!(row.button, "and so does the row");
        assert_eq!(
            row.grab.as_deref(),
            Some(&*format!(
                "/search/grab/{}?others={},{}",
                row.id, row.copies[1].id, row.copies[2].id
            )),
            "the row's Grab names the other copies in the order to try them"
        );
    }

    #[tokio::test]
    async fn the_feed_the_api_and_the_page_serve_the_same_best_copy_of_each_release() {
        let (fleet, visit) = scene("sources-same-best").await;
        let rows = rows(&fleet, &visit).await;
        let feed = fleet.items("t=search").await;
        assert_eq!(feed.items.len(), rows.len(), "one item for each release");
        assert_eq!(feed.response.map(|r| r.total), Some(6));
        let api = fleet.search("type=search").await;
        assert_eq!(api.len(), rows.len(), "one resource for each release");
        for ((row, item), resource) in rows.iter().zip(&feed.items).zip(&api) {
            assert_eq!(support::markup::unescape(&row.title), item.title);
            assert_eq!(
                resource["id"], row.id,
                "the resource is the best copy's row"
            );
            assert_eq!(resource["title"].as_str().unwrap(), item.title);
            let indexer: u16 = resource["indexerId"].as_u64().unwrap().try_into().unwrap();
            assert_eq!(
                Fleet::indexer_of(&item.download_url),
                indexer,
                "{}: the feed's link is the page's best copy",
                item.title
            );
            assert_eq!(
                row.indexer,
                format!("Fake {indexer}"),
                "{}: and the page shows it",
                item.title
            );
        }
        let fields = |resource: &serde_json::Value| -> BTreeSet<String> {
            resource.as_object().unwrap().keys().cloned().collect()
        };
        let grouped = api
            .iter()
            .find(|r| r["title"].as_str().unwrap().starts_with("Alpha"));
        let single = api
            .iter()
            .find(|r| r["title"].as_str().unwrap().starts_with("Beta"));
        assert_eq!(
            fields(grouped.unwrap()),
            fields(single.unwrap()),
            "the API has no field for the other sources: grouping is the page's"
        );
    }

    #[tokio::test]
    async fn posts_with_one_title_that_are_not_the_same_post_are_rows_of_their_own_next_to_each_other()
     {
        let at = now();
        let fleet = Fleet::start(
            "sources-repack",
            vec![
                Spec::new(1, "Alpha", 1001).dates(4, at - 3600, 86_400),
                Spec::new(2, "Alpha", 1001)
                    .priority(10)
                    .dates(4, at - 3600, 86_400),
            ],
        )
        .await;
        // Fake 2 also has a post of episode 3's title that is 2.5 days newer and twice the size:
        // not the same post as episode 3, but the same title.
        let mut releases = dated_episodes(
            "Alpha",
            1001,
            4,
            at - 3600,
            86_400,
            fleet.stack.nzb.as_bytes(),
        );
        let mut again = releases[2].clone();
        again.item.guid = "repost".to_owned();
        again.item.posted = Some(at - 1800);
        again.item.size = Some(3_000_000_000);
        releases.push(again);
        fleet.indexer(2).set_releases(releases);
        set_password(&fleet.stack);
        let visit = Visit::of(&fleet.stack).await;

        let rows = rows(&fleet, &visit).await;
        let titles: Vec<&str> = rows.iter().map(|row| row.title.as_str()).collect();
        let third = fleet.spec(1).title(3);
        assert_eq!(
            rows.len(),
            5,
            "four posts, and the one that is another post: {titles:?}"
        );
        let at_third: Vec<usize> = titles
            .iter()
            .enumerate()
            .filter(|(_, title)| **title == third)
            .map(|(at, _)| at)
            .collect();
        assert_eq!(at_third.len(), 2, "{titles:?}");
        assert_eq!(
            at_third[1],
            at_third[0] + 1,
            "the two are next to each other, the newer first: {titles:?}"
        );
        assert_eq!(at_third[0], 0, "the newest post of all is first");
        assert_eq!(
            [rows[0].size.as_str(), rows[1].size.as_str()],
            ["2.8 GB", "1.4 GB"]
        );
        assert_eq!(rows[0].sources, "", "the repost is listed by one indexer");
        assert_eq!(rows[1].sources, "2 sources");

        let feed = fleet.items("t=search").await;
        let order: Vec<&str> = feed.items.iter().map(|item| item.title.as_str()).collect();
        assert_eq!(order.len(), 5);
        assert_eq!(
            order[0], third,
            "the feed is in the order of dates: the newest post first, whatever its title"
        );
        assert_eq!(
            order.iter().skip(1).position(|title| *title == third),
            Some(2),
            "and the older post of that title is where its date puts it: {order:?}"
        );
    }

    #[tokio::test]
    async fn hostile_titles_and_indexer_names_are_text_in_the_badge_the_disclosure_and_the_buttons()
    {
        let (fleet, visit) = scene("sources-hostile").await;
        for id in [2, 3] {
            fleet.indexer(id).set_faults(IndexerFaults {
                hostile_strings: true,
                ..IndexerFaults::default()
            });
        }
        // Fake 1 lists the titles without the markup, which are other posts: two sources only.
        let config = std::fs::read_to_string(&fleet.stack.serve.config).unwrap();
        let hostile = config.replacen("name = \"Fake 3\"", &format!("name = \"{HOSTILE}\""), 1);
        std::fs::write(&fleet.stack.serve.config, hostile).unwrap();
        assert_eq!(fleet.stack.serve.reload().await.status, 200);

        let html = page(&fleet, &visit, "type=search&q=").await;
        let rows = results(&html);
        let row = rows
            .iter()
            .find(|row| row.sources == "2 sources")
            .unwrap_or_else(|| panic!("no hostile release grouped: {html}"));
        assert!(
            row.title
                .contains("&#60;script&#62;alert(1)&#60;/script&#62;"),
            "{}",
            row.title
        );
        assert_eq!(row.names, format!("Fake 2, {HOSTILE_ESCAPED}"));
        assert_eq!(row.copies[1].indexer, HOSTILE_ESCAPED);
        for needle in [
            "<script>alert",
            "<img",
            "<b onmouseover",
            "onerror=alert(1)>",
        ] {
            assert!(!html.contains(needle), "{needle} is markup on the page");
        }
        for copy in &row.copies {
            assert!(
                copy.grab.as_deref().unwrap().starts_with("/search/grab/"),
                "{}",
                copy.html
            );
        }
        for href in support::markup::attrs(&html, "href") {
            assert!(!href.to_ascii_lowercase().contains("javascript:"), "{href}");
        }
        for spec in &fleet.specs {
            assert!(!html.contains(&spec.key()), "indexer {}'s key", spec.id);
        }
    }

    #[tokio::test]
    async fn a_release_a_job_has_offers_no_grab_in_its_row_or_its_copies_and_names_the_source() {
        let (fleet, visit) = scene("sources-marked").await;
        let rows = rows(&fleet, &visit).await;
        let row = episode(&rows, &fleet, 2);
        let grab = click(&fleet, &visit, row.grab.as_deref().unwrap(), &[]).await;
        assert_eq!(grab.status, 200, "{}", grab.text());
        completed(&fleet, &visit, &state_url(row)).await;

        let again = results(&page(&fleet, &visit, "type=search&q=").await);
        let row = episode(&again, &fleet, 2);
        assert_eq!(row.mark.as_deref(), Some("Completed"), "{}", row.html);
        assert_eq!(row.via.as_deref(), Some("from Fake 2"));
        assert!(!row.button && row.grab.is_none());
        assert!(
            row.copies.iter().all(|copy| copy.grab.is_none()),
            "a copy of a release that has a job offers no second grab: {:?}",
            row.copies
        );
        assert_eq!(row.copies.len(), 3, "but the copies are still listed");
        for other in again.iter().filter(|r| r.title != row.title) {
            assert!(other.mark.is_none() && other.button, "{}", other.title);
        }
    }
}

mod grab {
    use super::*;

    #[tokio::test]
    async fn a_grab_takes_the_best_copy_links_the_job_to_it_and_says_where_it_came_from() {
        let (fleet, visit) = scene("sources-grab-best").await;
        let rows = rows(&fleet, &visit).await;
        let row = episode(&rows, &fleet, 1);
        let response = click(&fleet, &visit, row.grab.as_deref().unwrap(), &[]).await;
        assert_eq!(response.status, 200, "{}", response.text());
        let cell = response.text();
        assert!(
            cell.contains(&format!("id=\"state-{}\"", row.id)),
            "the answer is the row's state: {cell}"
        );
        assert_eq!(field(&cell, "via"), "from Fake 2");
        assert!(!cell.contains("data-grab"));
        assert!(
            cell.contains(&format!("hx-get=\"/search/state/{}?others=", row.id)),
            "the cell asks again about the same copies: {cell}"
        );

        let (release, indexer, title) = job_of(&fleet, &row.title);
        assert_eq!(release, copies_of(&fleet, 1)[0]);
        assert_eq!(
            (indexer.as_str(), title.as_str()),
            ("Fake 2", row.title.as_str())
        );
        assert_eq!(
            downloads(&fleet),
            [0, 1, 0, 0],
            "only the best copy was asked for"
        );
        let done = completed(&fleet, &visit, &state_url(row)).await;
        assert_eq!(field(&done, "via"), "from Fake 2");
        assert!(!done.contains("hx-trigger"), "{done}");
    }

    #[tokio::test]
    async fn a_best_copy_that_was_taken_down_gives_way_to_the_next_and_the_row_names_the_one_used()
    {
        let (fleet, visit) = scene("sources-grab-takedown").await;
        let rows = rows(&fleet, &visit).await;
        let row = episode(&rows, &fleet, 2);
        let guid = fleet.spec(1).guid(2);
        fleet.indexer(2).set_faults(IndexerFaults {
            takedowns: [(guid.clone(), Takedown::NotFound)].into(),
            ..IndexerFaults::default()
        });
        let response = click(&fleet, &visit, row.grab.as_deref().unwrap(), &[]).await;
        assert_eq!(response.status, 200, "{}", response.text());
        assert_eq!(field(&response.text(), "via"), "from Fake 3");

        let (release, indexer, title) = job_of(&fleet, &row.title);
        assert_eq!(
            release,
            copies_of(&fleet, 2)[1],
            "the job is linked to the copy that was used, not to the one the row shows"
        );
        assert_eq!(
            (indexer.as_str(), title.as_str()),
            ("Fake 3", row.title.as_str())
        );
        assert_eq!(
            downloads(&fleet),
            [0, 1, 1, 0],
            "the best copy was asked and refused, the next gave the NZB, the last was not asked"
        );
        let grabs: Vec<(u16, i64)> = {
            let db = fleet.db();
            let mut statement = db
                .prepare("SELECT indexer_id, ok FROM grab ORDER BY id")
                .unwrap();
            statement
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap()
                .map(Result::unwrap)
                .collect()
        };
        assert_eq!(
            grabs,
            [(2, 0), (3, 1)],
            "each try was written down as it went"
        );

        let fragment = completed(&fleet, &visit, &state_url(row)).await;
        assert_eq!(
            field(&fragment, "via"),
            "from Fake 3",
            "the poll says it too"
        );
        let again = results(&page(&fleet, &visit, "type=search&q=").await);
        let row = episode(&again, &fleet, 2);
        assert_eq!(row.mark.as_deref(), Some("Completed"));
        assert_eq!(row.via.as_deref(), Some("from Fake 3"));
        assert_eq!(
            row.id,
            copies_of(&fleet, 2)[0],
            "the row still shows the best copy"
        );

        let history = fleet.stack.serve.send(&visit.get("/history")).await.text();
        assert!(
            history.contains(&format!("Fake 3: {}", row.title)),
            "the history names the indexer the job came from: {history}"
        );
    }

    #[tokio::test]
    async fn a_page_that_is_no_nzb_and_a_taken_down_release_both_give_way_in_order() {
        let (fleet, visit) = scene("sources-grab-two-fail").await;
        let rows = rows(&fleet, &visit).await;
        let row = episode(&rows, &fleet, 3);
        let guid = fleet.spec(1).guid(3);
        fleet.indexer(2).set_faults(IndexerFaults {
            non_nzb: [guid.clone()].into(),
            ..IndexerFaults::default()
        });
        fleet.indexer(3).set_faults(IndexerFaults {
            takedowns: [(guid, Takedown::Gone)].into(),
            ..IndexerFaults::default()
        });
        let response = click(&fleet, &visit, row.grab.as_deref().unwrap(), &[]).await;
        assert_eq!(response.status, 200, "{}", response.text());
        let (release, indexer, _) = job_of(&fleet, &row.title);
        assert_eq!(
            (release, indexer.as_str()),
            (copies_of(&fleet, 3)[2], "Fake 1")
        );
        assert_eq!(
            downloads(&fleet),
            [1, 1, 1, 0],
            "each copy was tried once, in order"
        );
    }

    #[tokio::test]
    async fn when_every_copy_is_refused_the_answer_lists_each_source_and_why_and_no_job_is_added() {
        let (fleet, visit) = scene("sources-grab-all-fail").await;
        let rows = rows(&fleet, &visit).await;
        let row = episode(&rows, &fleet, 1);
        let guid = fleet.spec(1).guid(1);
        fleet.indexer(2).set_faults(IndexerFaults {
            takedowns: [(guid.clone(), Takedown::NotFound)].into(),
            ..IndexerFaults::default()
        });
        fleet.indexer(3).set_faults(IndexerFaults {
            non_nzb: [guid.clone()].into(),
            ..IndexerFaults::default()
        });
        fleet.indexer(1).set_faults(IndexerFaults {
            takedowns: [(guid, Takedown::Gone)].into(),
            ..IndexerFaults::default()
        });
        let response = click(&fleet, &visit, row.grab.as_deref().unwrap(), &[]).await;
        assert_eq!(response.status, 200, "{}", response.text());
        let cell = response.text();
        let lines: Vec<String> = cell
            .split("<li data-source>")
            .skip(1)
            .map(|part| unescape(part.split("</li>").next().unwrap()))
            .collect();
        assert_eq!(lines.len(), 3, "a line for each source: {cell}");
        assert!(
            field(&cell, "refused").contains('3'),
            "the head says how many: {cell}"
        );
        assert!(
            lines[0].starts_with("Fake 2 "),
            "in the order they were tried: {lines:?}"
        );
        assert!(lines[1].starts_with("Fake 3 "), "{lines:?}");
        assert!(lines[2].starts_with("Fake 1 "), "{lines:?}");
        assert!(
            lines[0].contains("removed") && lines[2].contains("removed"),
            "a takedown says so: {lines:?}"
        );
        assert!(
            lines[1].to_lowercase().contains("nzb"),
            "a page that is no NZB says so: {lines:?}"
        );
        assert!(
            cell.contains("data-grab") && cell.contains(">Grab again<"),
            "{cell}"
        );
        assert_eq!(fleet.jobs(), 0);
        assert_eq!(downloads(&fleet), [1, 1, 1, 0]);
        // The APIs keep their own words, one line for each source.
        let plain = plain_click(&fleet, &visit, row.grab.as_deref().unwrap()).await;
        assert_eq!(plain.status, 409, "{}", plain.text());
        assert_eq!(plain.text().lines().count(), 4, "{}", plain.text());

        let cell = state(&fleet, &visit, &state_url(row)).await.text();
        assert!(
            cell.contains("data-grab"),
            "the button is still there: {cell}"
        );
        assert!(field(&cell, "via").is_empty());
    }

    #[tokio::test]
    async fn an_indexer_that_is_held_is_skipped_without_being_asked() {
        let (fleet, visit) = scene("sources-grab-held").await;
        let rows = rows(&fleet, &visit).await;
        let (first, second) = (episode(&rows, &fleet, 1), episode(&rows, &fleet, 2));
        fleet.indexer(2).set_faults(IndexerFaults {
            rate_limit: Some(3600),
            ..IndexerFaults::default()
        });
        // The first grab asks Fake 2, which says it is out of requests, and holds it for the hour.
        let response = click(&fleet, &visit, first.grab.as_deref().unwrap(), &[]).await;
        assert_eq!(response.status, 200, "{}", response.text());
        assert_eq!(job_of(&fleet, &first.title).1, "Fake 3");
        assert_eq!(downloads(&fleet), [0, 1, 1, 0]);
        // The second does not ask it again.
        let response = click(&fleet, &visit, second.grab.as_deref().unwrap(), &[]).await;
        assert_eq!(response.status, 200, "{}", response.text());
        assert_eq!(job_of(&fleet, &second.title).1, "Fake 3");
        assert_eq!(
            downloads(&fleet),
            [0, 1, 2, 0],
            "Fake 2 is held and was not asked, so the second grab cost it nothing"
        );
    }

    #[tokio::test]
    async fn each_try_is_counted_against_the_grab_limit_of_the_indexer_that_was_asked() {
        let at = now();
        let fleet = Fleet::start(
            "sources-grab-limit",
            vec![
                Spec::new(1, "Alpha", 1001).dates(EPISODES, at - 3600, 86_400),
                Spec::new(2, "Alpha", 1001)
                    .priority(10)
                    .dates(EPISODES, at - 3600, 86_400)
                    .config("grab_limit = 1"),
            ],
        )
        .await;
        set_password(&fleet.stack);
        let visit = Visit::of(&fleet.stack).await;
        let rows = rows(&fleet, &visit).await;
        let guid = fleet.spec(1).guid(1);
        fleet.indexer(2).set_faults(IndexerFaults {
            takedowns: [(guid, Takedown::NotFound)].into(),
            ..IndexerFaults::default()
        });
        // Fake 2 is asked for episode 1 and says it is gone, which still counts as a grab for
        // its limit of one. Fake 1 gives the NZB.
        let first = episode(&rows, &fleet, 1);
        let response = click(&fleet, &visit, first.grab.as_deref().unwrap(), &[]).await;
        assert_eq!(response.status, 200, "{}", response.text());
        assert_eq!(job_of(&fleet, &first.title).1, "Fake 1");
        assert_eq!((fleet.downloads(1), fleet.downloads(2)), (1, 1));
        // Episode 2 goes to Fake 1 without Fake 2 being asked: its limit is used up.
        let second = episode(&rows, &fleet, 2);
        let response = click(&fleet, &visit, second.grab.as_deref().unwrap(), &[]).await;
        assert_eq!(response.status, 200, "{}", response.text());
        assert_eq!(job_of(&fleet, &second.title).1, "Fake 1");
        assert_eq!((fleet.downloads(1), fleet.downloads(2)), (2, 1));
        let refused: i64 = fleet
            .db()
            .query_row(
                "SELECT COUNT(*) FROM grab WHERE indexer_id = 2 AND ok = 0",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            refused, 1,
            "the one it was asked, and none for the one it was spared"
        );
    }

    #[tokio::test]
    async fn a_failure_that_is_fusenets_own_ends_the_grab_before_another_indexer_is_asked() {
        if support::serve::is_root() {
            return;
        }
        let (fleet, visit) = scene("sources-grab-ours").await;
        let rows = rows(&fleet, &visit).await;
        let row = episode(&rows, &fleet, 1);
        // An NZB that cannot be kept is no copy's fault: the next would meet the same.
        let tmp = fleet.stack.serve.data_dir().join("nzb/tmp");
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o500)).unwrap();
        let response = click(&fleet, &visit, row.grab.as_deref().unwrap(), &[]).await;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(response.status, 200, "{}", response.text());
        assert!(
            field(&response.text(), "refused").starts_with("Not grabbed: "),
            "{}",
            response.text()
        );
        assert!(
            !response.text().contains("data-source"),
            "one reason, not a list: {}",
            response.text()
        );
        assert_eq!(fleet.jobs(), 0);
        assert_eq!(
            downloads(&fleet),
            [0, 1, 0, 0],
            "the best copy was fetched, and no other indexer was asked for the same"
        );
    }

    #[tokio::test]
    async fn a_copy_picked_in_the_disclosure_is_the_only_one_tried() {
        let (fleet, visit) = scene("sources-grab-only").await;
        let rows = rows(&fleet, &visit).await;
        let row = episode(&rows, &fleet, 1);
        let third = row.copies[2].grab.clone().unwrap();
        let response = click(&fleet, &visit, &third, &[]).await;
        assert_eq!(response.status, 200, "{}", response.text());
        let cell = response.text();
        assert!(
            cell.contains(&format!("id=\"state-{}\"", row.id)),
            "the answer is still the state of the row: {cell}"
        );
        assert_eq!(field(&cell, "via"), "from Fake 1");
        let (release, indexer, _) = job_of(&fleet, &row.title);
        assert_eq!(
            (release, indexer.as_str()),
            (copies_of(&fleet, 1)[2], "Fake 1")
        );
        assert_eq!(downloads(&fleet), [1, 0, 0, 0]);

        // A copy that is refused is not replaced by another.
        let row = episode(&rows, &fleet, 2);
        fleet.indexer(3).set_faults(IndexerFaults {
            takedowns: [(fleet.spec(1).guid(2), Takedown::NotFound)].into(),
            ..IndexerFaults::default()
        });
        let second = row.copies[1].grab.clone().unwrap();
        let response = click(&fleet, &visit, &second, &[]).await;
        assert_eq!(response.status, 200, "{}", response.text());
        assert_eq!(
            field(&response.text(), "refused"),
            "Not grabbed: Fake 3 has removed this release.",
            "one copy was asked for, so one reason is given: {}",
            response.text()
        );
        assert!(!response.text().contains("data-source"));
        assert_eq!(fleet.jobs(), 1);
        assert_eq!(downloads(&fleet), [1, 0, 1, 0], "no other copy was asked");
    }

    #[tokio::test]
    async fn the_category_picked_beside_the_results_applies_to_the_copy_that_is_used() {
        let (fleet, visit) = scene("sources-grab-category").await;
        let rows = rows(&fleet, &visit).await;
        let row = episode(&rows, &fleet, 1);
        fleet.indexer(2).set_faults(IndexerFaults {
            takedowns: [(fleet.spec(1).guid(1), Takedown::NotFound)].into(),
            ..IndexerFaults::default()
        });
        let response = click(
            &fleet,
            &visit,
            row.grab.as_deref().unwrap(),
            &[("category", "movies")],
        )
        .await;
        assert_eq!(response.status, 200, "{}", response.text());
        let ids = fleet.jobs_named(&row.title);
        let category: String = fleet
            .db()
            .query_row(
                "SELECT category FROM job WHERE nzo_id = ?1",
                [&ids[0]],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(category, "movies");
    }

    #[tokio::test]
    async fn a_link_that_names_copies_wrongly_is_refused_before_any_indexer_is_asked() {
        let (fleet, visit) = scene("sources-grab-bad-links").await;
        let rows = rows(&fleet, &visit).await;
        let row = episode(&rows, &fleet, 1);
        let ids = copies_of(&fleet, 1);
        let other = copies_of(&fleet, 2)[0];
        let grab = |query: &str| format!("/search/grab/{}?{query}", row.id);
        for (query, why) in [
            ("others=x".to_owned(), "not a number"),
            (format!("others={},", ids[1]), "an empty entry"),
            (format!("others={},-3", ids[1]), "a negative number"),
            ("others=0".to_owned(), "a release that cannot be"),
            (
                format!(
                    "others={}",
                    (1..=17)
                        .map(|n| n.to_string())
                        .collect::<Vec<_>>()
                        .join(",")
                ),
                "more copies than any release has",
            ),
        ] {
            let response = click(&fleet, &visit, &grab(&query), &[]).await;
            assert_eq!(response.status, 400, "{why}: {query}: {}", response.text());
            assert!(!response.text().trim().is_empty(), "{why}");
            let polled = state(&fleet, &visit, &format!("/search/state/{}?{query}", row.id)).await;
            assert_eq!(polled.status, 400, "{why}: GET {query}");
        }
        for (query, why) in [
            (
                format!("only={other}"),
                "a copy that is not among the row's",
            ),
            ("only=abc".to_owned(), "a copy that is no number"),
            (
                format!("others={}&only={other}", ids[1]),
                "a copy that is not among the named",
            ),
        ] {
            let response = click(&fleet, &visit, &grab(&query), &[]).await;
            assert_eq!(response.status, 400, "{why}: {query}: {}", response.text());
        }
        assert_eq!(downloads(&fleet), [0, 0, 0, 0]);
        assert_eq!(fleet.jobs(), 0);

        // A copy that is no longer in the list is left out, and the rest are tried.
        fleet.indexer(2).set_faults(IndexerFaults {
            takedowns: [(fleet.spec(1).guid(1), Takedown::NotFound)].into(),
            ..IndexerFaults::default()
        });
        let response = click(
            &fleet,
            &visit,
            &grab(&format!("others=9999999,{}", ids[1])),
            &[],
        )
        .await;
        assert_eq!(response.status, 200, "{}", response.text());
        assert_eq!(job_of(&fleet, &row.title).1, "Fake 3");

        // The row itself, if it is gone, is the 404 it always was.
        let response = click(&fleet, &visit, "/search/grab/9999999?others=1", &[]).await;
        assert_eq!(response.status, 404, "{}", response.text());
    }

    #[tokio::test]
    async fn a_row_that_names_no_other_copy_is_the_grab_it_always_was() {
        let (fleet, visit) = scene("sources-grab-plain").await;
        let rows = rows(&fleet, &visit).await;
        let beta = rows
            .iter()
            .find(|row| row.title.starts_with("Beta"))
            .unwrap();
        assert_eq!(
            beta.grab.as_deref(),
            Some(&*format!("/search/grab/{}", beta.id)),
            "no query for a release with one source"
        );
        let response = click(&fleet, &visit, beta.grab.as_deref().unwrap(), &[]).await;
        assert_eq!(response.status, 200, "{}", response.text());
        assert!(
            response
                .text()
                .contains(&format!("hx-get=\"/search/state/{}\"", beta.id))
        );
        assert_eq!(
            field(&response.text(), "via"),
            "",
            "one source needs no word of it"
        );
        assert_eq!(downloads(&fleet), [0, 0, 0, 1]);
    }
}

#[tokio::test]
async fn an_indexer_that_lists_a_post_twice_has_both_listings_among_the_copies_and_is_one_source() {
    let at = now();
    let fleet = Fleet::start(
        "sources-repost",
        vec![
            Spec::new(1, "Alpha", 1001).dates(1, at - 3600, 86_400),
            Spec::new(2, "Alpha", 1001)
                .priority(10)
                .dates(1, at - 3600, 86_400),
        ],
    )
    .await;
    let mut releases = dated_episodes(
        "Alpha",
        1001,
        1,
        at - 3600,
        86_400,
        fleet.stack.nzb.as_bytes(),
    );
    let mut repost: Release = releases[0].clone();
    repost.item.guid = "repost".to_owned();
    releases.push(repost);
    fleet.indexer(1).set_releases(releases);
    set_password(&fleet.stack);
    let visit = Visit::of(&fleet.stack).await;
    let rows = rows(&fleet, &visit).await;
    assert_eq!(
        rows.len(),
        1,
        "{:?}",
        rows.iter().map(|r| &r.title).collect::<Vec<_>>()
    );
    assert_eq!(
        rows[0].sources, "2 sources",
        "two indexers, though there are three copies"
    );
    assert_eq!(rows[0].names, "Fake 2, Fake 1");
    assert_eq!(rows[0].copies.len(), 3);
    assert_eq!(
        rows[0]
            .copies
            .iter()
            .map(|copy| copy.indexer.as_str())
            .collect::<Vec<_>>(),
        ["Fake 2", "Fake 1", "Fake 1"]
    );
}
