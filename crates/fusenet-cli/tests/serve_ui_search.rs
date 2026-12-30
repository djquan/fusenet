//! The Search page through the real binary: a search over three fake indexers as the aggregate
//! rules answer it, what each row says (its category, where a grab would put it, whether a job
//! already has it), the one-click grab and the state that follows it, an indexer that fails, and
//! the hostile text an indexer can send. What a browser makes of the page is in
//! `serve_ui_browser.rs`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::collections::HashMap;
use std::time::{Duration, Instant};

use fusenet_testserver::{ErrorReply, IndexerFaults, Release, Takedown, full_caps};
use support::fleet::{Fleet, Spec};
use support::indexers::{NEWEST, World};
use support::markup::{Result as Row, attrs, field, notes, results, unescape};
use support::serve::{Req, Resp};
use support::ui::{HOSTILE, HOSTILE_ESCAPED, Visit, set_password};

/// Three indexers: the first two list the same five episodes of Alpha (the second at the better
/// priority, so the fold keeps its copies), the third five of Beta.
async fn start(name: &str) -> (Fleet, Visit) {
    let fleet = Fleet::start(
        name,
        vec![
            Spec::new(1, "Alpha", 1001),
            Spec::new(2, "Alpha", 1001).priority(10),
            Spec::new(3, "Beta", 1002).dates(5, NEWEST - 1800, 3600),
        ],
    )
    .await;
    set_password(&fleet.stack);
    let visit = Visit::of(&fleet.stack).await;
    (fleet, visit)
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

async fn grab(fleet: &Fleet, visit: &Visit, release: i64, fields: &[(&str, &str)]) -> Resp {
    fleet
        .stack
        .serve
        .send(
            &visit
                .htmx(&fleet.stack, &format!("/search/grab/{release}"))
                .form(fields),
        )
        .await
}

async fn state(fleet: &Fleet, visit: &Visit, release: i64) -> String {
    let response = fleet
        .stack
        .serve
        .send(&visit.get(&format!("/search/state/{release}")))
        .await;
    assert_eq!(response.status, 200, "{}", response.text());
    response.text()
}

fn row_titled<'a>(rows: &'a [Row], title: &str) -> &'a Row {
    rows.iter()
        .find(|row| row.title == title)
        .unwrap_or_else(|| panic!("no row titled {title}: {:?}", titles(rows)))
}

fn titles(rows: &[Row]) -> Vec<&str> {
    rows.iter().map(|row| row.title.as_str()).collect()
}

fn job_columns(fleet: &Fleet, nzo: &str) -> (String, String, Option<String>) {
    fleet
        .db()
        .query_row(
            "SELECT category, source, grab_origin FROM job WHERE nzo_id = ?1",
            [nzo],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap()
}

#[tokio::test]
async fn the_page_has_its_form_and_asks_no_indexer_until_a_search_is_made() {
    let (fleet, visit) = start("ui-search-form").await;
    let html = page(&fleet, &visit, "").await;
    assert!(html.contains("<h1>Search</h1>"), "{html}");
    assert!(html.contains("id=\"search-form\""));
    for name in ["q", "season", "ep", "cat", "indexer"] {
        assert!(
            html.contains(&format!("name=\"{name}\"")),
            "the form has no {name}"
        );
    }
    assert!(!html.contains("name=\"type\""), "the category is the type");
    for group in ["TV", "Movies", "Music", "Books", "XXX", "Other"] {
        assert!(
            html.contains(&format!("<optgroup label=\"{group}\"")),
            "the category list has the group {group}"
        );
    }
    for (value, label) in [
        ("5000", "TV"),
        ("5040", "TV/HD"),
        ("2000", "Movies"),
        ("3000", "Music"),
    ] {
        assert!(
            html.contains(&format!("<option value=\"{value}\"")),
            "{label}"
        );
    }
    let under_the_form = html
        .split("<div id=\"search-results\">")
        .nth(1)
        .unwrap()
        .split("</div>")
        .next()
        .unwrap();
    assert_eq!(
        under_the_form.trim(),
        "",
        "before a search the page says nothing under the form: {html}"
    );
    assert!(
        !html.contains("placeholder="),
        "the box is a search box, and says no more"
    );
    for gone in ["grab-into", "category-note", "Put a grab in", "Sonarr"] {
        assert!(!html.contains(gone), "{gone} is not in the form");
    }
    for id in 1..=3 {
        assert!(
            html.contains(&format!("<option value=\"{id}\"")),
            "indexer {id}"
        );
    }
    assert!(results(&html).is_empty());
    for id in 1..=3 {
        assert!(
            fleet.searches(id).is_empty(),
            "indexer {id} was asked something by a page that was only opened"
        );
    }
}

#[tokio::test]
async fn a_search_lists_what_the_api_search_lists_in_the_same_order_with_each_release_once() {
    let (fleet, visit) = start("ui-search-aggregate").await;
    let html = page(&fleet, &visit, "type=search&q=").await;
    let rows = results(&html);
    let api = fleet.search("type=search").await;
    assert_eq!(
        rows.len(),
        10,
        "five of Alpha and five of Beta: {:?}",
        titles(&rows)
    );
    assert_eq!(rows.len(), api.len());
    for (row, release) in rows.iter().zip(&api) {
        assert_eq!(unescape(&row.title), release["title"].as_str().unwrap());
        assert_eq!(unescape(&row.indexer), release["indexer"].as_str().unwrap());
    }
    let alpha: Vec<&Row> = rows
        .iter()
        .filter(|row| row.title.starts_with("Alpha"))
        .collect();
    assert_eq!(alpha.len(), 5);
    assert!(
        alpha.iter().all(|row| row.indexer == "Fake 2"),
        "the fold keeps the copy of the better priority"
    );
    assert!(rows.iter().all(|row| row.button && row.mark.is_none()));
    assert_eq!(field(&html, "count"), "10 releases", "{html}");
}

#[tokio::test]
async fn a_fold_shows_both_provider_tables_and_saves_the_release_preference() {
    use serde_json::json;
    use support::browser::{Browser, FACES};
    let Some(browser) = Browser::start(344, 830, "dark").await else {
        return;
    };
    let (fleet, visit) = start("ui-indexer-fold").await;
    let rows = results(&page(&fleet, &visit, "type=search&q=").await);
    let release = row_titled(&rows, &fleet.spec(3).title(1));
    assert_eq!(grab(&fleet, &visit, release.id, &[]).await.status, 200);
    let job = fleet.jobs_named(&release.title).pop().unwrap();
    fleet.stack.completed(&job).await;
    let base = format!("http://{}", fleet.stack.serve.addr);
    browser.sign_in(&base, &visit.session).await;
    for (page, section) in [("servers", "servers"), ("indexers", "indexer-performance")] {
        browser.goto(&format!("{base}/settings/{page}")).await;
        browser.assert_on_screen(page).await;
        let link = format!("a[href$='/system/status#{section}']");
        assert_eq!(
            browser
                .eval(&format!(r#"document.querySelector("{link}")?.textContent"#))
                .await,
            "Performance"
        );
        browser.click(&link).await;
        browser
            .wait_for(
                &format!("document.querySelector('#{section}:target .stats')"),
                10,
            )
            .await;
    }
    browser.click("#delivery summary").await;
    browser.click("#indexer-performance summary").await;
    for face in FACES {
        browser.face(face).await;
        for width in [344, 854, 740, 320, 1280] {
            browser
                .call(json!({"cmd":"viewport","width":width,"height":756,"mobile":true}))
                .await;
            browser
                .assert_on_screen("provider and indexer tables")
                .await;
            let boxes = browser.eval(r#"(() => {
                const wraps = document.querySelectorAll('#delivery .table-wrap, #indexer-performance .table-wrap');
                const select = document.querySelector('#use-history');
                const save = select.form.querySelector('button');
                const caption = document.querySelector('#indexer-performance caption').getBoundingClientRect();
                const rem = parseFloat(getComputedStyle(document.documentElement).fontSize);
                return [select.value, caption.width >= wraps[1].clientWidth - 1 && caption.height < 6 * rem, select.getBoundingClientRect().bottom <= save.getBoundingClientRect().bottom + 1
                    && select.getBoundingClientRect().right <= save.getBoundingClientRect().left,
                    ...Array.from(wraps, w => w.clientWidth > 0 && w.scrollWidth <= w.clientWidth + 1)];
            })()"#).await;
            assert_eq!(
                boxes,
                json!(["0", true, true, true, true]),
                "width {width}, {face}"
            );
        }
    }
    browser
        .eval("document.querySelector('#use-history').value = '1'")
        .await;
    browser.click("#indexer-performance button").await;
    browser.wait_for("location.hash === '#indexer-performance' && document.querySelector('#use-history')?.value === '1'", 10).await;
    browser.assert_clean("save the release preference").await;
}

#[tokio::test]
async fn system_shows_unique_listings_and_observed_response_times_without_polling_the_indexers() {
    let (fleet, visit) = start("ui-indexer-delivery").await;
    let html = page(&fleet, &visit, "type=search&q=").await;
    let rows = results(&html);
    let release = row_titled(&rows, &fleet.spec(3).title(1));
    let grabbed = grab(&fleet, &visit, release.id, &[]).await;
    assert_eq!(grabbed.status, 200);
    let job = fleet.jobs_named(&release.title).pop().unwrap();
    fleet.stack.completed(&job).await;
    let requests = || {
        (1..=3)
            .map(|id| fleet.indexer(id).requests().len())
            .sum::<usize>()
    };
    let before = requests();
    let status = fleet
        .stack
        .serve
        .send(&visit.get("/system/status"))
        .await
        .text();
    assert_eq!(before, requests(), "System reads stored requests only");
    let report = status
        .split_once("id=\"indexer-performance\"")
        .expect("indexer report")
        .1;
    for (id, unique) in [(1, 0), (2, 0), (3, 5)] {
        let row = report
            .split_once(&format!("scope=\"row\">Fake {id}</th>"))
            .unwrap()
            .1
            .split("</tr>")
            .next()
            .unwrap();
        assert!(
            row.contains(&format!("data-label=\"Titles here only\">{unique} of 5<")),
            "{row}"
        );
        let (requests, millis): (i64, i64) = fleet
            .db()
            .query_row(
                "SELECT COUNT(*), CAST(AVG(millis) AS INTEGER) FROM indexer_event
             WHERE indexer_id=?1 AND kind IN ('rss', 'query')",
                [id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert!(requests > 0);
        assert!(
            row.contains(&format!(
                "data-label=\"Searches OK\">{requests} of {requests}"
            )),
            "{row}"
        );
        assert!(
            row.contains(&format!("data-label=\"Mean search\">{millis} ms<")),
            "{row}"
        );
        if id == 3 {
            assert!(row.contains("data-label=\"NZBs fetched\">1 of 1"), "{row}");
            assert!(
                row.contains("data-label=\"Downloads completed\">1 of 1"),
                "{row}"
            );
        }
        assert!(!status.contains(&fleet.spec(id).key()), "no indexer key");
    }
}

#[tokio::test]
async fn a_row_says_its_size_age_indexer_category_and_where_a_grab_would_put_it() {
    let (fleet, visit) = start("ui-search-row").await;
    let html = page(&fleet, &visit, "type=search&q=Beta").await;
    let rows = results(&html);
    assert_eq!(rows.len(), 5, "{:?}", titles(&rows));
    let first = &rows[0];
    assert_eq!(first.title, fleet.spec(3).title(1));
    assert_eq!(first.indexer, "Fake 3");
    assert_eq!(first.size, "1.4 GB", "1,500,000,000 bytes");
    assert!(
        first.age.chars().last().is_some_and(char::is_alphabetic),
        "an age is a number and a unit: {:?}",
        first.age
    );
    assert!(first.category.contains("TV"), "{}", first.category);
    assert_eq!(first.lands, "tv", "5040 is held by the tv category's 5000");
    assert_eq!(
        fleet.release_id(3, &fleet.spec(3).guid(1)),
        first.id,
        "the row is the release row, which the grab names"
    );
}

/// An indexer writes `grabs` only for a request that asks for `extended=1`, as NZBgeek and
/// DrunkenSlug do, and so does the fake.
#[tokio::test]
async fn a_row_says_how_often_the_indexer_says_the_release_was_grabbed() {
    let (fleet, visit) = start("ui-search-grabs").await;
    let nzb = fleet.stack.nzb.as_bytes();
    let grabbed = |title: &str, guid: &str, posted: i64, grabs: u32| {
        let mut release = Release::new(title, guid, posted, 2_000_000_000, nzb);
        release.item.grabs = Some(grabs);
        release
    };
    fleet.indexer(1).set_releases(vec![
        grabbed("Often.Grabbed.1080p", "often1", 1_700_000_000, 1234),
        grabbed("Never.Grabbed.1080p", "never1", 1_699_000_000, 0),
    ]);
    let html = page(&fleet, &visit, "type=search&q=Grabbed&indexer=1").await;
    let rows = results(&html);
    assert_eq!(rows.len(), 2, "{:?}", titles(&rows));
    assert_eq!(row_titled(&rows, "Often.Grabbed.1080p").grabs, "1234");
    assert_eq!(row_titled(&rows, "Never.Grabbed.1080p").grabs, "0");
}

#[tokio::test]
async fn a_release_lands_in_the_category_its_number_picks_and_the_default_when_none_does() {
    let (fleet, visit) = start("ui-search-lands").await;
    let nzb = fleet.stack.nzb.as_bytes();
    let film = |title: &str, guid: &str, categories: Vec<u32>| {
        let mut release = Release::new(title, guid, 1_700_000_000, 2_000_000_000, nzb);
        release.item.categories = categories;
        release
    };
    fleet.indexer(1).set_releases(vec![
        film("A.Film.2024.1080p", "film1", vec![2000, 2040]),
        film("A.Record.FLAC", "record1", vec![3040]),
        film("An.Ebook", "book1", vec![7020]),
        film("Something", "none1", vec![]),
    ]);
    let html = page(&fleet, &visit, "type=search&q=&indexer=1").await;
    let rows = results(&html);
    assert_eq!(rows.len(), 4, "{:?}", titles(&rows));
    assert_eq!(row_titled(&rows, "A.Film.2024.1080p").lands, "movies");
    assert_eq!(row_titled(&rows, "A.Record.FLAC").lands, "music");
    assert_eq!(row_titled(&rows, "An.Ebook").lands, "Default");
    assert_eq!(row_titled(&rows, "Something").lands, "Default");
}

#[tokio::test]
async fn the_type_the_season_and_the_category_become_the_request_the_indexers_get() {
    let mut caps = full_caps();
    caps.searching.music.available = true;
    let fleet = Fleet::start(
        "ui-search-request",
        vec![Spec::new(1, "Alpha", 1001).caps(caps)],
    )
    .await;
    set_password(&fleet.stack);
    let visit = Visit::of(&fleet.stack).await;
    let last = |kind: &str| {
        let seen = fleet.searches(1);
        let found = seen
            .iter()
            .rev()
            .find(|seen| seen.param("q").as_deref() == Some(kind))
            .cloned();
        found.unwrap_or_else(|| panic!("no search for {kind}: {seen:?}"))
    };

    let html = page(&fleet, &visit, "type=tv&q=tvcase&season=1&ep=2").await;
    assert_eq!(results(&html).len(), 0, "no release is called tvcase");
    let seen = last("tvcase");
    assert_eq!(seen.param("t").as_deref(), Some("tvsearch"));
    assert_eq!(seen.param("season").as_deref(), Some("1"));
    assert_eq!(seen.param("ep").as_deref(), Some("2"));

    // An id-less movie search, and a music search with no artist, go as plain searches (the
    // indexer client's rule), so the type is also a filter: the standard category of its kind.
    page(&fleet, &visit, "type=movie&q=moviecase").await;
    let seen = last("moviecase");
    assert_eq!(seen.param("t").as_deref(), Some("search"));
    assert_eq!(seen.param("cat").as_deref(), Some("2000"));
    page(&fleet, &visit, "type=music&q=musiccase").await;
    let seen = last("musiccase");
    assert_eq!(seen.param("t").as_deref(), Some("search"));
    assert_eq!(seen.param("cat").as_deref(), Some("3000"));
    assert_eq!(last("tvcase").param("cat").as_deref(), Some("5000"));
    page(&fleet, &visit, "type=search&q=plaincase").await;
    assert_eq!(last("plaincase").param("t").as_deref(), Some("search"));
    assert_eq!(
        last("plaincase").param("cat"),
        None,
        "anything has no category"
    );

    page(&fleet, &visit, "type=search&q=catcase&cat=movies").await;
    assert_eq!(
        last("catcase").param("cat").as_deref(),
        Some("2000"),
        "a category's Newznab list is the cat of the request (HP13)"
    );

    let html = page(&fleet, &visit, "type=tv&q=Alpha&season=1&ep=2").await;
    let rows = results(&html);
    assert_eq!(rows.len(), 1, "{:?}", titles(&rows));
    assert!(rows[0].title.contains("S01E02"));
}

#[tokio::test]
async fn the_form_keeps_what_was_asked_and_a_request_that_makes_no_sense_asks_no_one() {
    let (fleet, visit) = start("ui-search-problems").await;
    let html = page(
        &fleet,
        &visit,
        "type=tv&q=Alpha&season=1&ep=2&cat=tv&indexer=2",
    )
    .await;
    assert!(html.contains("value=\"Alpha\""));
    assert!(html.contains("<option value=\"tv\" selected"), "{html}");
    assert!(html.contains("<option value=\"2\" selected"), "{html}");
    let form = html.split("id=\"search-form\"").nth(1).unwrap();
    let form = &form[..form.find("</form>").unwrap()];
    assert_eq!(attrs(form, "name").iter().filter(|n| *n == "q").count(), 1);

    let hostile = "\"><script>window.x=1</script>";
    let html = page(
        &fleet,
        &visit,
        &format!("type=search&q={}", urlencoding(hostile)),
    )
    .await;
    assert!(!html.contains("<script>window.x"), "{html}");
    assert!(
        html.contains("&#34;&#62;&#60;script&#62;window.x=1"),
        "{html}"
    );

    let before: Vec<usize> = (1..=3).map(|id| fleet.searches(id).len()).collect();
    assert!(
        before.iter().all(|n| *n > 0),
        "the searches that were valid were sent"
    );
    for (query, wanted) in [
        ("type=tv&q=x&season=one", "Season"),
        ("type=tv&q=x&season=1&ep=x", "Episode"),
        ("type=book&q=x", "type"),
        ("type=search&q=x&cat=nonesuch", "category"),
        ("type=search&q=x&indexer=abc", "ndexer"),
        ("type=search&q=x&indexer=77", "ndexer"),
        ("type=search&q=x&offset=-1", "ffset"),
    ] {
        let html = page(&fleet, &visit, query).await;
        let problem = field(&html, "problem");
        assert!(problem.contains(wanted), "{query}: {problem:?}");
        assert!(results(&html).is_empty(), "{query}");
    }
    let after: Vec<usize> = (1..=3).map(|id| fleet.searches(id).len()).collect();
    assert_eq!(after, before, "a request that makes no sense asked no one");
}

fn urlencoding(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                char::from(b).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[tokio::test]
async fn a_page_of_results_is_fifty_releases_and_the_links_walk_the_rest() {
    let fleet = Fleet::start(
        "ui-search-pages",
        vec![Spec::new(1, "Alpha", 1001).dates(60, 1_700_000_000, 600)],
    )
    .await;
    set_password(&fleet.stack);
    let visit = Visit::of(&fleet.stack).await;
    let first = page(&fleet, &visit, "type=search&q=").await;
    let rows = results(&first);
    assert_eq!(rows.len(), 50);
    assert!(first.contains("class=\"page-next "), "{first}");
    assert!(!first.contains("class=\"page-prev "));
    let next = attrs(&first, "href")
        .into_iter()
        .find(|href| href.contains("offset=50"))
        .expect("a link to the next page");
    let second = fleet
        .stack
        .serve
        .send(&visit.htmx_get(&unescape(&next)))
        .await
        .text();
    let more = results(&second);
    assert_eq!(more.len(), 10);
    assert!(second.contains("class=\"page-prev "));
    assert!(!second.contains("class=\"page-next "));
    let mut all = titles(&rows);
    all.extend(titles(&more));
    let unique: std::collections::HashSet<_> = all.iter().collect();
    assert_eq!(unique.len(), 60, "no release on two pages and none lost");
    assert_eq!(all[0], fleet.spec(1).title(1));
    assert_eq!(all[59], fleet.spec(1).title(60));
}

#[tokio::test]
async fn a_grab_adds_the_job_in_the_default_category_and_the_row_follows_it_to_completed() {
    let (fleet, visit) = start("ui-search-grab").await;
    let html = page(&fleet, &visit, "type=search&q=Beta").await;
    let rows = results(&html);
    let title = fleet.spec(3).title(2);
    let row = row_titled(&rows, &title).clone();
    assert!(row.button);

    let response = grab(&fleet, &visit, row.id, &[]).await;
    assert_eq!(response.status, 200, "{}", response.text());
    let fragment = response.text();
    assert!(
        fragment.contains(&format!("id=\"state-{}\"", row.id)),
        "the answer is the state of the row: {fragment}"
    );
    assert!(
        !fragment.contains("data-grab"),
        "a row that was grabbed offers no second grab"
    );
    let mark = field(&fragment, "mark");
    assert!(
        ["Grabbing", "Queued", "Downloading"].contains(&mark.as_str()),
        "{mark}"
    );

    let jobs = fleet.jobs_named(&title);
    assert_eq!(jobs.len(), 1, "one job for one click");
    let (category, source, origin) = job_columns(&fleet, &jobs[0]);
    assert_eq!(category, "tv");
    assert_eq!(source, "grab");
    assert_eq!(origin.as_deref(), Some("ui"));

    let started = Instant::now();
    let mut seen = Vec::new();
    loop {
        let fragment = state(&fleet, &visit, row.id).await;
        let mark = field(&fragment, "mark");
        if seen.last() != Some(&mark) {
            seen.push(mark.clone());
        }
        if mark == "Completed" {
            assert!(
                !fragment.contains("hx-trigger"),
                "a row that is done stops asking: {fragment}"
            );
            break;
        }
        assert!(
            fragment.contains("hx-trigger=\"every"),
            "a row that is not done asks again: {fragment}"
        );
        assert!(started.elapsed() < Duration::from_secs(90), "{seen:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        seen.iter().all(|mark| [
            "Grabbing",
            "Queued",
            "Downloading",
            "Verifying",
            "Moving",
            "Completed"
        ]
        .contains(&mark.as_str())),
        "{seen:?}"
    );
    let slot = fleet.stack.completed(&jobs[0]).await;
    assert_eq!(slot.get("category").str(), "tv");

    let again = page(&fleet, &visit, "type=search&q=Beta").await;
    let rows = results(&again);
    let row = row_titled(&rows, &title);
    assert_eq!(
        row.mark.as_deref(),
        Some("Completed"),
        "the next search marks it"
    );
    assert!(!row.button);
    assert!(
        rows.iter()
            .filter(|row| row.title != title)
            .all(|row| row.button && row.mark.is_none()),
        "and marks no other"
    );
}

#[tokio::test]
async fn a_grab_into_the_category_the_user_picked_lands_there_and_a_category_that_is_not_there_is_refused()
 {
    let (fleet, visit) = start("ui-search-pick").await;
    let html = page(&fleet, &visit, "type=search&q=Beta").await;
    let rows = results(&html);
    let (chosen, refused) = (&rows[0], &rows[1]);

    let response = grab(&fleet, &visit, chosen.id, &[("category", "movies")]).await;
    assert_eq!(response.status, 200, "{}", response.text());
    let jobs = fleet.jobs_named(&chosen.title);
    assert_eq!(jobs.len(), 1);
    assert_eq!(job_columns(&fleet, &jobs[0]).0, "movies");

    let response = grab(&fleet, &visit, refused.id, &[("category", "no-such")]).await;
    assert_eq!(response.status, 400, "{}", response.text());
    assert!(response.text().contains("category"), "{}", response.text());
    assert!(fleet.jobs_named(&refused.title).is_empty());

    let response = grab(&fleet, &visit, refused.id, &[("category", "")]).await;
    assert_eq!(
        response.status, 200,
        "an empty choice is the release's own category"
    );
    let jobs = fleet.jobs_named(&refused.title);
    assert_eq!(job_columns(&fleet, &jobs[0]).0, "tv");
}

#[tokio::test]
async fn a_release_a_job_already_has_is_marked_whoever_added_it() {
    let (fleet, visit) = start("ui-search-marks").await;
    let title_of = |n| fleet.spec(3).title(n);
    // A search lists the releases, which is what a grab by an app needs to have happened.
    page(&fleet, &visit, "type=search&q=Beta").await;
    // Added by an app through the aggregate API: the job names its release.
    let api = fleet.grab(3, &fleet.spec(3).guid(1)).await;
    assert_eq!(api.status, 200, "{}", api.text());
    // Added by an upload that has the release's name and no link to it.
    let nzb = fleet.stack.nzb.as_bytes();
    fleet.stack.add_nzb(&title_of(2), nzb, "").await;

    let html = page(&fleet, &visit, "type=search&q=Beta").await;
    let rows = results(&html);
    for n in [1, 2] {
        let row = row_titled(&rows, &title_of(n));
        assert!(row.mark.is_some(), "{n}: {row:?}");
        assert!(!row.button, "{n}");
    }
    for n in [3, 4, 5] {
        let row = row_titled(&rows, &title_of(n));
        assert!(row.mark.is_none() && row.button, "{n}: {row:?}");
    }
}

#[tokio::test]
async fn a_release_that_cannot_be_had_says_why_adds_no_job_and_keeps_its_button() {
    let (fleet, visit) = start("ui-search-refused").await;
    let html = page(&fleet, &visit, "type=search&q=Beta").await;
    let rows = results(&html);
    let row = &rows[0];
    fleet.indexer(3).set_faults(IndexerFaults {
        takedowns: HashMap::from([(fleet.spec(3).guid(1), Takedown::NotFound)]),
        ..IndexerFaults::default()
    });
    let response = grab(&fleet, &visit, row.id, &[]).await;
    assert_eq!(response.status, 200, "{}", response.text());
    let cell = response.text();
    assert_eq!(
        field(&cell, "refused"),
        "Not grabbed: Fake 3 has removed this release.",
        "{cell}"
    );
    assert!(
        cell.contains("data-grab") && cell.contains(">Grab again<"),
        "the cell offers the Grab again: {cell}"
    );
    assert!(
        cell.contains("id=\"state-"),
        "it is the row's state cell: {cell}"
    );
    let plain = fleet
        .stack
        .serve
        .send(
            &Req::post(&format!("/search/grab/{}", row.id))
                .cookie(&visit.session)
                .header("Origin", &format!("http://{}", fleet.stack.serve.addr))
                .header("X-CSRF-Token", &visit.token)
                .form(&[]),
        )
        .await;
    assert_eq!(
        plain.status,
        409,
        "a plain post is the API's answer: {}",
        plain.text()
    );
    assert_eq!(fleet.jobs(), 0);

    let unknown = grab(&fleet, &visit, 9_999_999, &[]).await;
    assert_eq!(unknown.status, 404);
    assert!(unknown.text().contains("earch again"), "{}", unknown.text());
    let state = state(&fleet, &visit, row.id).await;
    assert!(
        state.contains("data-grab"),
        "the button is still there: {state}"
    );
    assert_eq!(fleet.jobs(), 0);
}

/// Each migration after the fifth, newest first, by its file in the server's migrations directory,
/// with what undoes it.
const UNDO_AFTER_VERSION_5: &[(&str, &str)] = &[
    (
        "042_subtitles.sql",
        "ALTER TABLE replaced_file DROP COLUMN subtitles; ALTER TABLE movie DROP COLUMN subtitles; \
         ALTER TABLE episode DROP COLUMN subtitles; ALTER TABLE movie_grab DROP COLUMN placing_subtitles;",
    ),
    (
        "041_recipient.sql",
        "DROP TABLE notice_subscription; ALTER TABLE notice_message DROP COLUMN recipient;",
    ),
    (
        "040_manual_import.sql",
        "DROP TRIGGER forget_series_import; DROP TRIGGER forget_movie_import; DROP TABLE manual_import;",
    ),
    (
        "039_server_delivery.sql",
        "DROP INDEX release_seen; ALTER TABLE server_day DROP COLUMN backup_jobs; ALTER TABLE server_day DROP COLUMN rescued; \
         ALTER TABLE server_day DROP COLUMN supplied;",
    ),
    ("038_undo_activity.sql", "DROP TABLE undo_activity;"),
    (
        "037_undo_upgrade.sql",
        "DROP INDEX episode_file; DROP INDEX movie_file; DROP TABLE upgrade; \
         ALTER TABLE replaced_file DROP COLUMN after_undo; ALTER TABLE replaced_file DROP COLUMN identity;",
    ),
    (
        "036_rejected.sql",
        "ALTER TABLE series_search DROP COLUMN rejected; ALTER TABLE movie_search DROP COLUMN rejected;",
    ),
    (
        "035_activity.sql",
        "DROP INDEX movie_search_history; ALTER TABLE series_grab DROP COLUMN filing; ALTER TABLE movie_grab DROP COLUMN filing;",
    ),
    (
        "034_failure_attention.sql",
        "DROP TRIGGER resolve_movie_failure; DROP TRIGGER resolve_episode_failure; \
         DROP TRIGGER reset_failure; DROP VIEW replaced_failure; DROP INDEX job_attention; \
         ALTER TABLE job DROP COLUMN dismissed_failure;",
    ),
    ("033_quota_days.sql", "DROP INDEX server_day_period;"),
    (
        "032_library_choices.sql",
        "ALTER TABLE movie DROP COLUMN adopted; ALTER TABLE series_grab DROP COLUMN scene;",
    ),
    ("031_release_profiles.sql", "DROP TABLE release_profile;"),
    (
        "030_library_roots.sql",
        "DROP INDEX series_folder; DROP INDEX movie_folder; \
         ALTER TABLE series DROP COLUMN root_id; ALTER TABLE movie DROP COLUMN root_id; \
         CREATE UNIQUE INDEX series_folder ON series(folder COLLATE NOCASE); \
         CREATE UNIQUE INDEX movie_folder ON movie(folder COLLATE NOCASE); DROP TABLE library_root;",
    ),
    (
        "029_release_delays.sql",
        "ALTER TABLE movie DROP COLUMN delay_until; ALTER TABLE episode DROP COLUMN delay_until;",
    ),
    ("028_series_scene.sql", "DROP TABLE series_scene;"),
    (
        "027_series_details.sql",
        "ALTER TABLE series DROP COLUMN details;",
    ),
    (
        "026_tags.sql",
        "ALTER TABLE series DROP COLUMN tags; ALTER TABLE movie DROP COLUMN tags;",
    ),
    (
        "025_movie_follows.sql",
        "DROP TABLE movie_watchlist; DROP TABLE movie_member; DROP TABLE movie_follow;",
    ),
    (
        "024_movie_details.sql",
        "ALTER TABLE movie DROP COLUMN details;",
    ),
    (
        "023_availability.sql",
        "ALTER TABLE movie DROP COLUMN availability;",
    ),
    (
        "022_seasons_asked.sql",
        "DROP TABLE series_asked; ALTER TABLE series DROP COLUMN by_season; \
         ALTER TABLE series DROP COLUMN tvdb_kept;",
    ),
    (
        "021_reads.sql",
        "DROP INDEX indexer_event_at; DROP INDEX movie_missing; DROP INDEX movie_replace; \
         DROP INDEX episode_replace; DROP INDEX series_search_series;",
    ),
    (
        "020_file_placed.sql",
        "ALTER TABLE movie DROP COLUMN file_placed; ALTER TABLE episode DROP COLUMN file_placed;",
    ),
    (
        "019_series_titles.sql",
        "DROP TABLE series_title; ALTER TABLE series_grab DROP COLUMN placing;",
    ),
    (
        "018_movie_placing.sql",
        "ALTER TABLE movie DROP COLUMN gave_up; ALTER TABLE movie_grab DROP COLUMN placing_size; \
         ALTER TABLE movie_grab DROP COLUMN placing;",
    ),
    (
        "017_numbering.sql",
        "ALTER TABLE episode DROP COLUMN timed; ALTER TABLE episode DROP COLUMN airdate; \
         ALTER TABLE series DROP COLUMN numbering;",
    ),
    (
        "016_movies.sql",
        "DROP TABLE movie_search; DROP TABLE movie_block; DROP TABLE movie_grab; DROP TABLE movie;",
    ),
    (
        "015_upgrades.sql",
        "DROP TABLE replaced_file; ALTER TABLE series_grab DROP COLUMN revision; \
         DROP INDEX episode_arrived; ALTER TABLE episode DROP COLUMN replace_asked; \
         ALTER TABLE episode DROP COLUMN file_at; ALTER TABLE episode DROP COLUMN file_first; \
         ALTER TABLE episode DROP COLUMN file_release; \
         ALTER TABLE episode DROP COLUMN file_revision; ALTER TABLE series DROP COLUMN upgrade;",
    ),
    (
        "014_notifications.sql",
        "DROP TABLE notice_message; DROP TABLE notice_event;",
    ),
    ("013_grab_release.sql", "DROP INDEX grab_release;"),
    (
        "012_series_reads.sql",
        "DROP INDEX episode_airs; DROP INDEX episode_missing;",
    ),
    (
        "011_series.sql",
        "DROP TABLE series_search; DROP TABLE series_block; DROP TABLE series_grab_episode; \
         DROP TABLE series_grab; DROP TABLE episode; DROP TABLE series;",
    ),
    (
        "010_failed_storage_kind.sql",
        "ALTER TABLE job DROP COLUMN storage_kind;",
    ),
    (
        "009_grab_pruned.sql",
        "DROP INDEX grab_at; DROP TABLE grab_pruned;",
    ),
    (
        "008_job_read_indexes.sql",
        "DROP INDEX job_name; DROP INDEX job_release; DROP INDEX job_finished;",
    ),
    (
        "007_session_credentials.sql",
        "ALTER TABLE session DROP COLUMN credentials;",
    ),
    (
        "006_release_indexer_url.sql",
        "ALTER TABLE release DROP COLUMN indexer_url;",
    ),
];

/// The migrations after the fifth, newest first, as the server's migrations directory has them.
fn migrations_after_version_5() -> Vec<String> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../fusenet-server/src/store/migrations");
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.ends_with(".sql"))
        .collect();
    names.sort();
    names.split_off(5).into_iter().rev().collect()
}

/// Stops the server, leaves its database as version 5 kept it (before a release kept its
/// indexer's url and a session the credentials it was made under) and starts it again, which
/// migrates it as an upgrade does.
async fn upgraded_from_version_5(fleet: &mut Fleet) {
    let undone: Vec<&str> = UNDO_AFTER_VERSION_5.iter().map(|(name, _)| *name).collect();
    assert_eq!(
        migrations_after_version_5(),
        undone,
        "a new migration needs its undo step in UNDO_AFTER_VERSION_5"
    );
    assert!(fleet.stack.serve.stop().await.success());
    let path = fleet.stack.serve.data_dir().join("fusenet.db");
    let db = rusqlite::Connection::open(&path).unwrap();
    for (_, undo) in UNDO_AFTER_VERSION_5 {
        db.execute_batch(undo).unwrap();
    }
    db.pragma_update(None, "user_version", 5).unwrap();
    drop(db);
    fleet.stack.serve.restart().await;
    let db = rusqlite::Connection::open(&path).unwrap();
    let version: u32 = db
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    assert_eq!(
        version as usize,
        5 + UNDO_AFTER_VERSION_5.len(),
        "the upgrade migrated"
    );
}

#[tokio::test]
async fn a_release_listed_before_the_upgrade_is_not_grabbed_and_not_said_to_have_moved() {
    let (mut fleet, visit) = start("ui-search-before-upgrade").await;
    let html = page(&fleet, &visit, "type=search&q=Beta").await;
    let id = results(&html)[0].id;
    upgraded_from_version_5(&mut fleet).await;

    let visit = Visit::of(&fleet.stack).await;
    let response = grab(&fleet, &visit, id, &[]).await;
    assert_eq!(response.status, 200, "{}", response.text());
    assert_eq!(
        unescape(&field(&response.text(), "refused")),
        "Not grabbed: Fake 3: This release was listed before fusenet kept its indexer's address. Search again.",
        "{}",
        response.text()
    );
    assert_eq!(fleet.jobs(), 0);
}

#[tokio::test]
async fn after_an_upgrade_from_version_5_a_session_and_a_feed_link_from_before_it_open_nothing() {
    let (mut fleet, visit) = start("ui-search-upgrade-rows").await;
    let listed = fleet.get("/3/api?t=search&q=Beta").await;
    assert_eq!(listed.status, 200, "{}", listed.text());
    let feed = fusenet_newznab::read_feed(&listed.body).unwrap();
    let link = World::local(&feed.items[0].download_url);
    upgraded_from_version_5(&mut fleet).await;

    let old = fleet.stack.serve.send(&visit.get("/queue")).await;
    assert_eq!(old.status, 303, "{}", old.text());
    assert!(
        old.header("location")
            .unwrap_or_default()
            .contains("/login"),
        "a session from before the upgrade opens nothing: {:?}",
        old.header("location")
    );
    let asked = fleet.indexer(3).requests().len();
    let grabbed = fleet.stack.serve.get(&link).await;
    assert_eq!(grabbed.status, 410, "{}", grabbed.text());
    assert_eq!(
        fleet.indexer(3).requests().len(),
        asked,
        "a link from before the upgrade asks its indexer nothing"
    );
    assert_eq!(fleet.jobs(), 0);
}

#[tokio::test]
async fn an_indexer_that_fails_is_named_with_its_error_and_the_others_are_listed() {
    let fleet = Fleet::start(
        "ui-search-failing",
        vec![
            Spec::new(1, "Alpha", 1001),
            Spec::new(2, "Beta", 1002),
            Spec::new(3, "Gamma", 1003).faults(IndexerFaults {
                rate_limit: Some(60),
                ..IndexerFaults::default()
            }),
        ],
    )
    .await;
    set_password(&fleet.stack);
    let visit = Visit::of(&fleet.stack).await;
    let html = page(&fleet, &visit, "type=search&q=").await;
    let rows = results(&html);
    assert_eq!(rows.len(), 10, "the two that answered: {:?}", titles(&rows));
    let notes = notes(&html);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert_eq!(notes[0].0, "3");
    assert_eq!(
        unescape(&notes[0].1),
        "Fake 3 says its request limit is reached. Try again in 1 minute."
    );
}

/// The note of indexer 2 on the page of a search, among one indexer that answers and one with
/// these faults and these settings.
async fn note_of_failing(name: &str, faults: IndexerFaults, config: &str) -> String {
    let fleet = Fleet::start(
        name,
        vec![
            Spec::new(1, "Alpha", 1001),
            Spec::new(2, "Beta", 1002).faults(faults).config(config),
        ],
    )
    .await;
    set_password(&fleet.stack);
    let visit = Visit::of(&fleet.stack).await;
    let html = page(&fleet, &visit, "type=search&q=").await;
    assert_eq!(results(&html).len(), 5, "the one that answered is listed");
    for raw in ["error sending request", "os error", "Request limit reached"] {
        assert!(!html.contains(raw), "{raw:?} is shown: {html}");
    }
    let said = notes(&html);
    assert_eq!(said.len(), 1, "{said:?}");
    assert_eq!(said[0].0, "2");
    let first = unescape(&said[0].1);
    let again = page(&fleet, &visit, "type=search&q=Beta").await;
    assert_eq!(
        notes(&again)
            .first()
            .map(|(_, text)| unescape(text))
            .as_deref(),
        Some(first.as_str()),
        "a search while it is held says the same as the one that held it"
    );
    first
}

#[tokio::test]
async fn an_indexer_that_answers_with_a_server_error_is_failing_and_its_own_words_are_shown() {
    let note = note_of_failing(
        "ui-search-500",
        IndexerFaults {
            error: Some(ErrorReply {
                status: 500,
                code: 900,
                description: "Internal error, the database is down".to_owned(),
            }),
            ..IndexerFaults::default()
        },
        "",
    )
    .await;
    assert_eq!(
        note,
        "Fake 2 is failing: \
         The indexer answered with an error: Internal error, the database is down. \
         fusenet tries again in 5 minutes."
    );
}

#[tokio::test]
async fn an_indexer_that_does_not_answer_in_time_is_failing_and_not_called_limited() {
    let note = note_of_failing(
        "ui-search-timeout",
        IndexerFaults {
            api_delay: Some(Duration::from_secs(5)),
            ..IndexerFaults::default()
        },
        "timeout = \"1s\"",
    )
    .await;
    assert_eq!(
        note,
        "Fake 2 is failing: No answer in 1 s. fusenet tries again in 5 minutes."
    );
}

#[tokio::test]
async fn an_indexer_whose_own_limit_is_used_up_says_whose_limit_and_when_it_resets() {
    let fleet = Fleet::start(
        "ui-search-own-limit",
        vec![
            Spec::new(1, "Alpha", 1001),
            Spec::new(2, "Beta", 1002).config("query_limit = 2\nlimits_unit = \"hour\""),
        ],
    )
    .await;
    set_password(&fleet.stack);
    let visit = Visit::of(&fleet.stack).await;
    for query in ["a", "b"] {
        let html = page(&fleet, &visit, &format!("type=search&q={query}")).await;
        assert!(notes(&html).is_empty(), "{query}: {:?}", notes(&html));
    }
    let html = page(&fleet, &visit, "type=search&q=c").await;
    let notes = notes(&html);
    assert_eq!(notes.len(), 1, "{notes:?}");
    let note = unescape(&notes[0].1);
    assert!(
        note.starts_with("Fake 2: your limit of 2 searches an hour is used up. It resets in ")
            && (note.ends_with(" in 1 hour.") || note.ends_with(" minutes.")),
        "{note}"
    );
}

#[tokio::test]
async fn when_every_indexer_fails_the_page_says_so_for_each_and_lists_nothing() {
    let broken = || IndexerFaults {
        error: Some(ErrorReply {
            status: 200,
            code: 100,
            description: "Incorrect user credentials".to_owned(),
        }),
        ..IndexerFaults::default()
    };
    let fleet = Fleet::start(
        "ui-search-all-failing",
        vec![
            Spec::new(1, "Alpha", 1001).faults(broken()),
            Spec::new(2, "Beta", 1002).faults(broken()),
        ],
    )
    .await;
    set_password(&fleet.stack);
    let visit = Visit::of(&fleet.stack).await;
    let html = page(&fleet, &visit, "type=search&q=").await;
    assert!(results(&html).is_empty());
    let ids: Vec<String> = notes(&html).into_iter().map(|(id, _)| id).collect();
    assert_eq!(ids, ["1", "2"], "{html}");
    assert!(
        html.contains("class=\"empty\""),
        "an empty result is said, not left blank"
    );
}

#[tokio::test]
async fn hostile_titles_and_comments_are_text_and_no_link_carries_an_indexer_key() {
    let fleet = Fleet::start(
        "ui-search-hostile",
        vec![
            Spec::new(1, "Alpha", 1001).faults(IndexerFaults {
                hostile_strings: true,
                ..IndexerFaults::default()
            }),
            Spec::new(2, "Beta", 1002).faults(IndexerFaults {
                key_in_extras: true,
                ..IndexerFaults::default()
            }),
            Spec::new(3, "Gamma", 1003).faults(IndexerFaults {
                error: Some(ErrorReply {
                    status: 200,
                    code: 100,
                    description: HOSTILE.to_owned(),
                }),
                ..IndexerFaults::default()
            }),
        ],
    )
    .await;
    set_password(&fleet.stack);
    let visit = Visit::of(&fleet.stack).await;
    let html = page(&fleet, &visit, "type=search&q=").await;
    let rows = results(&html);
    assert_eq!(rows.len(), 10);
    assert!(
        rows.iter().any(|row| row
            .title
            .contains("&#60;script&#62;alert(1)&#60;/script&#62;")),
        "the hostile title is text: {:?}",
        titles(&rows)
    );
    assert!(
        html.contains(HOSTILE_ESCAPED),
        "an indexer's error is text too"
    );
    for needle in ["<script>alert", "<img", "<b onmouseover"] {
        assert!(!html.contains(needle), "{needle} is markup on the page");
    }
    let lower = html.to_ascii_lowercase();
    assert!(
        !lower.contains("javascript:"),
        "a javascript: comment is no link"
    );
    for href in attrs(&html, "href") {
        assert!(
            href == "#content"
                || href.starts_with('/')
                || href.starts_with("http://")
                || href.starts_with("https://"),
            "{href}"
        );
        assert!(
            !href.contains("apikey") && !href.contains("{{indexer_key}}"),
            "{href}"
        );
    }
    for spec in &fleet.specs {
        assert!(
            !html.contains(&spec.key()),
            "the page shows indexer {}'s key",
            spec.id
        );
    }
    assert!(!html.contains("{{indexer_key}}"));
    assert!(
        rows.iter()
            .filter(|row| row.indexer == "Fake 2")
            .all(|row| !row.html.contains("result-info")),
        "a comments link that carried the key is dropped, not shown with the key hidden"
    );
}

#[tokio::test]
async fn every_button_needs_the_visitors_token_and_the_same_site() {
    let (fleet, visit) = start("ui-search-csrf").await;
    let html = page(&fleet, &visit, "type=search&q=Beta").await;
    let release = results(&html)[0].id;
    let path = format!("/search/grab/{release}");
    let origin = format!("http://{}", fleet.stack.serve.addr);
    let other = Visit::another(&fleet.stack, "/search").await;
    let attempts = [
        (
            "no token",
            Req::post(&path)
                .cookie(&visit.session)
                .header("Origin", &origin),
        ),
        (
            "another visitor's token",
            Req::post(&path)
                .cookie(&visit.session)
                .header("Origin", &origin)
                .header("X-CSRF-Token", &other.token),
        ),
        (
            "a token of the wrong length",
            Req::post(&path)
                .cookie(&visit.session)
                .header("Origin", &origin)
                .header("X-CSRF-Token", "abc"),
        ),
        (
            "another site",
            Req::post(&path)
                .cookie(&visit.session)
                .header("Origin", "http://evil.example")
                .header("X-CSRF-Token", &visit.token),
        ),
    ];
    for (what, request) in attempts {
        let response = fleet.stack.serve.send(&request).await;
        assert_eq!(response.status, 403, "{what}: {}", response.text());
    }
    assert_eq!(fleet.jobs(), 0, "none of them added a job");
    let right = grab(&fleet, &visit, release, &[]).await;
    assert_eq!(right.status, 200);
}

#[tokio::test]
async fn nobody_signed_out_searches_or_grabs_and_the_page_asks_no_indexer_for_them() {
    let (fleet, visit) = start("ui-search-signed-out").await;
    let serve = &fleet.stack.serve;
    let response = serve.send(&Req::get("/search?type=search&q=")).await;
    assert_eq!(response.status, 303);
    assert_eq!(
        response.header("location"),
        Some("/login?next=%2Fsearch"),
        "the page is asked for again, its query is not"
    );
    let response = serve.send(&Req::get("/search/state/1")).await;
    assert_eq!(response.status, 303);
    let post = Req::post("/search/grab/1")
        .header("Origin", &format!("http://{}", serve.addr))
        .header("X-CSRF-Token", &visit.token);
    assert_eq!(serve.send(&post).await.status, 303);
    let htmx = post.header("HX-Request", "true");
    let response = serve.send(&htmx).await;
    assert_eq!(response.status, 401);
    assert!(response.header("hx-redirect").unwrap().ends_with("/login"));
    for id in 1..=3 {
        assert!(fleet.searches(id).is_empty());
    }
}

#[tokio::test]
async fn paths_that_are_no_button_and_no_fragment_are_not_found() {
    let (fleet, visit) = start("ui-search-paths").await;
    let serve = &fleet.stack.serve;
    for path in [
        "/search/grab",
        "/search/grab/",
        "/search/grab/abc",
        "/search/grab/-1",
        "/search/grab/1/2",
        "/search/grab/99999999999999999999999",
        "/search/nothing",
    ] {
        let response = serve.send(&visit.htmx(&fleet.stack, path)).await;
        assert_eq!(response.status, 404, "POST {path}");
    }
    for path in [
        "/search/state",
        "/search/state/abc",
        "/search/state/1/2",
        "/search/state/-3",
    ] {
        let response = serve.send(&visit.get(path)).await;
        assert_eq!(response.status, 404, "GET {path}");
    }
    let unknown = serve.send(&visit.get("/search/state/9999999")).await;
    assert_eq!(
        unknown.status, 404,
        "a release that is not there has no state"
    );
}

/// The opening tag of the first element of `html` that has `needle` in it.
fn tag_with<'a>(html: &'a str, needle: &str) -> &'a str {
    let at = html
        .find(needle)
        .unwrap_or_else(|| panic!("no element with {needle}"));
    let start = html[..=at].rfind('<').unwrap();
    let rest = &html[start..];
    &rest[..rest.find('>').unwrap()]
}

fn has_word(tag: &str, word: &str) -> bool {
    tag.split_whitespace().any(|part| part == word)
}

#[tokio::test]
async fn the_box_has_the_focus_before_a_search_and_the_button_says_what_it_is_doing() {
    let (fleet, visit) = start("ui-search-focus").await;
    let blank = page(&fleet, &visit, "").await;
    assert!(
        has_word(tag_with(&blank, "id=\"search-q\""), "autofocus"),
        "a page with no search puts the cursor in the box"
    );
    let searched = page(&fleet, &visit, "q=Alpha").await;
    assert!(
        !has_word(tag_with(&searched, "id=\"search-q\""), "autofocus"),
        "a page with a search leaves the focus alone"
    );
    for html in [&blank, &searched] {
        assert!(
            tag_with(
                &html[html.find("id=\"search-form\"").unwrap()..],
                "type=\"submit\""
            )
            .contains("data-busy=\"Searching…\""),
            "the button says Searching… while the page waits for the indexers"
        );
        assert!(
            tag_with(html, "id=\"search-form\"").contains("data-indexers=\"3\""),
            "the form knows how many indexers it asks, for the line it shows"
        );
    }
}

#[tokio::test]
async fn the_chip_of_a_grabbed_release_says_where_the_job_is_and_stays_so_when_it_is_done() {
    let (fleet, visit) = start("ui-search-chip-in").await;
    let html = page(&fleet, &visit, "type=search&q=Beta").await;
    let rows = results(&html);
    let row = rows[0].clone();
    let response = grab(&fleet, &visit, row.id, &[("category", "movies")]).await;
    assert_eq!(response.status, 200, "{}", response.text());
    let fragment = response.text();
    assert_eq!(field(&fragment, "into"), "in movies", "{fragment}");
    assert!(fragment.contains("class=\"chip chip--"), "{fragment}");
    let started = Instant::now();
    loop {
        let fragment = state(&fleet, &visit, row.id).await;
        assert_eq!(
            field(&fragment, "into"),
            "in movies",
            "every state names the category: {fragment}"
        );
        if field(&fragment, "mark") == "Completed" {
            break;
        }
        assert!(started.elapsed() < Duration::from_secs(90));
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let again = page(&fleet, &visit, "type=search&q=Beta").await;
    let rows = results(&again);
    let done = rows.iter().find(|r| r.title == row.title).unwrap();
    assert_eq!(done.mark.as_deref(), Some("Completed"));
    assert!(done.html.contains("in movies"), "{}", done.html);
}

/// The text of the element with `data-f="key"`, with its tags taken out and its entities undone.
fn said(html: &str, key: &str) -> String {
    let marker = format!("data-f=\"{key}\">");
    let rest = html
        .split(&marker)
        .nth(1)
        .unwrap_or_else(|| panic!("no {key} on the page: {html}"));
    let inner = rest.split("</p>").next().unwrap();
    let inner = inner.split("</summary>").next().unwrap();
    let mut text = String::new();
    let mut tag = false;
    for c in inner.chars() {
        match c {
            '<' => tag = true,
            '>' => tag = false,
            c if !tag => text.push(c),
            _ => {}
        }
    }
    unescape(&text)
}

fn refused_key() -> IndexerFaults {
    IndexerFaults {
        error: Some(ErrorReply {
            status: 200,
            code: 100,
            description: "Incorrect user credentials".to_owned(),
        }),
        ..IndexerFaults::default()
    }
}

fn server_down() -> IndexerFaults {
    IndexerFaults {
        error: Some(ErrorReply {
            status: 500,
            code: 900,
            description: "Internal error, the database is down".to_owned(),
        }),
        ..IndexerFaults::default()
    }
}

#[tokio::test]
async fn a_search_with_no_match_does_not_blame_the_indexers_that_failed_unless_all_did() {
    let fleet = Fleet::start(
        "ui-search-blame",
        vec![
            Spec::new(1, "Alpha", 1001),
            Spec::new(2, "Beta", 1002),
            Spec::new(3, "Gamma", 1003),
            Spec::new(4, "Delta", 1004).faults(server_down()),
            Spec::new(5, "Epsilon", 1005).faults(refused_key()),
        ],
    )
    .await;
    set_password(&fleet.stack);
    let visit = Visit::of(&fleet.stack).await;
    let html = page(&fleet, &visit, "type=search&q=zzzznotfound").await;
    assert!(results(&html).is_empty());
    let empty = said(&html, "empty");
    assert_eq!(
        empty, "No releases found. 2 indexers could not be searched.",
        "three answered with nothing, so there is just nothing"
    );
    assert!(!empty.contains("did not answer"), "{empty}");
    let head = said(&html, "failed-head");
    assert_eq!(head, "2 of 5 indexers could not be searched", "{html}");
    let lines = notes(&html);
    assert_eq!(
        lines.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(),
        ["4", "5"],
        "{lines:?}"
    );
    assert!(
        html.contains("href=\"/settings/indexers#indexer-5\""),
        "each line links to its indexer on the Indexers page: {html}"
    );
    assert_eq!(
        html.matches("class=\"alert").count(),
        1,
        "one alert, not one a line"
    );

    let all = Fleet::start(
        "ui-search-blame-all",
        vec![
            Spec::new(1, "Alpha", 1001).faults(refused_key()),
            Spec::new(2, "Beta", 1002).faults(server_down()),
        ],
    )
    .await;
    set_password(&all.stack);
    let visit = Visit::of(&all.stack).await;
    let html = page(&all, &visit, "type=search&q=zzzznotfound").await;
    assert!(
        said(&html, "empty").contains("did not answer"),
        "when every indexer failed the failures are the reason"
    );
    assert_eq!(
        said(&html, "failed-head"),
        "2 of 2 indexers could not be searched"
    );
}

#[tokio::test]
async fn the_indexer_filter_says_which_indexers_are_off_failing_or_refused_and_a_search_of_one_that_is_off_says_so()
 {
    let fleet = Fleet::start(
        "ui-search-filter-labels",
        vec![
            Spec::new(1, "Alpha", 1001),
            Spec::new(2, "Beta", 1002).config("enabled = false"),
            Spec::new(3, "Gamma", 1003).faults(server_down()),
            Spec::new(4, "Delta", 1004).faults(refused_key()),
        ],
    )
    .await;
    set_password(&fleet.stack);
    let visit = Visit::of(&fleet.stack).await;
    page(&fleet, &visit, "type=search&q=").await;
    let html = page(&fleet, &visit, "").await;
    let from = html.find("id=\"search-indexer\"").unwrap();
    let select = &html[from..html[from..].find("</select>").unwrap() + from];
    for (id, label) in [
        (1, "Fake 1"),
        (2, "Fake 2 (off)"),
        (3, "Fake 3 (failing)"),
        (4, "Fake 4 (key refused)"),
    ] {
        assert!(
            select.contains(&format!(
                "<option value=\"{id}\" data-name=\"Fake {id}\">{label}</option>"
            )),
            "{label}: {select}"
        );
    }

    let html = page(&fleet, &visit, "type=search&q=Beta&indexer=2").await;
    assert_eq!(
        said(&html, "empty"),
        "Fake 2 is turned off. Turn it on on the Indexers page."
    );
    assert!(html.contains("href=\"/settings/indexers\""), "{html}");
    assert_eq!(
        fleet.searches(2).len(),
        0,
        "an indexer that is off was not asked"
    );
}

#[tokio::test]
async fn with_no_indexer_turned_on_the_page_says_so_and_the_form_is_off() {
    let none = Fleet::start("ui-search-none", vec![]).await;
    set_password(&none.stack);
    let visit = Visit::of(&none.stack).await;
    for query in ["", "type=search&q=Alpha"] {
        let html = page(&none, &visit, query).await;
        assert_eq!(
            said(&html, "closed"),
            "No indexer yet. Add indexer",
            "{html}"
        );
        assert!(html.contains("href=\"/settings/indexers\""), "{html}");
        assert!(
            has_word(tag_with(&html, "class=\"search-set\""), "disabled"),
            "the form cannot be used: {html}"
        );
        assert!(results(&html).is_empty());
        assert!(!html.contains("Search every indexer at once"), "{html}");
    }

    let off = Fleet::start(
        "ui-search-all-off",
        vec![Spec::new(1, "Alpha", 1001).config("enabled = false")],
    )
    .await;
    set_password(&off.stack);
    let visit = Visit::of(&off.stack).await;
    let html = page(&off, &visit, "type=search&q=Alpha").await;
    assert_eq!(
        said(&html, "closed"),
        "Every indexer is turned off. Turn one on"
    );
    assert!(off.searches(1).is_empty());

    let (fleet, visit) = start("ui-search-some").await;
    let html = page(&fleet, &visit, "").await;
    assert!(!html.contains("data-f=\"closed\""));
    assert!(!has_word(
        tag_with(&html, "class=\"search-set\""),
        "disabled"
    ));
}

#[tokio::test]
async fn the_pager_says_where_you_are_and_what_the_next_page_holds_above_and_below_the_results() {
    let fleet = Fleet::start(
        "ui-search-pager",
        vec![Spec::new(1, "Alpha", 1001).dates(60, NEWEST, 60)],
    )
    .await;
    set_password(&fleet.stack);
    let visit = Visit::of(&fleet.stack).await;
    let first = page(&fleet, &visit, "type=search&q=").await;
    assert_eq!(
        first.matches("<nav class=\"pages").count(),
        2,
        "above and below"
    );
    assert_eq!(first.matches("class=\"page-next ").count(), 2);
    let top = &first[first.find("class=\"list-head\"").unwrap()..first.find("<table").unwrap()];
    assert!(
        top.contains("1 to 50 of 60 releases") && top.contains(">Next 10<"),
        "the count and the links are in the header of the list: {top}"
    );
    assert!(!top.contains("Previous"), "{top}");
    assert!(
        !first.contains(">Older<") && !first.contains(">Newer<"),
        "{first}"
    );

    let next = attrs(&first, "href")
        .into_iter()
        .find(|href| href.contains("offset=50"))
        .unwrap();
    let second = fleet
        .stack
        .serve
        .send(&visit.htmx_get(&unescape(&next)))
        .await
        .text();
    let top = &second[second.find("class=\"list-head\"").unwrap()..second.find("<table").unwrap()];
    assert!(
        top.contains(">Previous 50<") && top.contains("51 to 60 of 60 releases"),
        "{top}"
    );
    assert!(!top.contains("Next"), "{top}");
    assert_eq!(second.matches("class=\"page-prev ").count(), 2);
}

#[tokio::test]
async fn each_row_links_to_its_details_and_the_results_have_a_find_box() {
    let fleet = Fleet::start("ui-search-words", vec![Spec::new(1, "Alpha", 1001)]).await;
    set_password(&fleet.stack);
    let visit = Visit::of(&fleet.stack).await;
    let html = page(&fleet, &visit, "type=search&q=").await;
    assert!(
        html.contains(">Details ↗</a>") && !html.contains(">Page</a>"),
        "{html}"
    );
    let input = tag_with(&html, "id=\"results-find\"");
    assert!(
        input.contains("type=\"search\"") && input.contains("name=\"find\""),
        "{input}"
    );
    let blank = page(&fleet, &visit, "").await;
    assert!(
        !blank.contains("results-find"),
        "nothing to find in before a search"
    );
    let none = page(&fleet, &visit, "type=search&q=zzzznotfound").await;
    assert!(!none.contains("results-find"), "or with no result");
}

#[tokio::test]
async fn a_row_that_has_a_job_offers_a_quiet_grab_again_once_it_is_completed() {
    let (fleet, visit) = start("ui-search-regrab").await;
    let html = page(&fleet, &visit, "type=search&q=Beta").await;
    let row = results(&html)[0].clone();
    let response = grab(&fleet, &visit, row.id, &[]).await;
    assert_eq!(response.status, 200, "{}", response.text());
    assert!(
        !response.text().contains("Grab again"),
        "no second grab while the job runs"
    );
    let started = Instant::now();
    let fragment = loop {
        let fragment = state(&fleet, &visit, row.id).await;
        if field(&fragment, "mark") == "Completed" {
            break fragment;
        }
        assert!(started.elapsed() < Duration::from_secs(90));
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert!(
        fragment.contains("data-regrab") && fragment.contains(">Grab again<"),
        "{fragment}"
    );
    assert!(
        !fragment.contains("data-grab"),
        "it is not the grab of a release nobody has"
    );
    let jobs = fleet.jobs_named(&row.title);
    assert_eq!(jobs.len(), 1);
    let id = &jobs[0];
    assert!(
        fragment.contains(&format!("href=\"/history?job={id}#job-{id}\"")),
        "the chip of a finished job links to its History row: {fragment}"
    );
}

/// Two tabs, or two people, show a row with its Grab while nobody has the release, and both
/// click: one job, and each answer is the row of that job. The indexer holds the NZB until both
/// grabs are under way, and the paused queue keeps the job from finishing.
#[tokio::test]
async fn two_grabs_of_one_release_at_once_add_one_job_and_both_rows_follow_it() {
    let (fleet, visit) = start("ui-search-grab-twice").await;
    assert!(fleet.stack.call("mode=pause").await.get("status").bool());
    let html = page(&fleet, &visit, "type=search&q=Beta").await;
    let row = results(&html)[0].clone();
    assert!(row.button);
    fleet.indexer(3).set_faults(IndexerFaults {
        hold_download: true,
        ..IndexerFaults::default()
    });
    let lift = async {
        support::eventually("the first grab asks the indexer for the NZB", || {
            fleet.downloads(3) == 1
        })
        .await;
        fleet.indexer(3).set_faults(IndexerFaults::default());
    };
    let (first, second, ()) = tokio::join!(
        grab(&fleet, &visit, row.id, &[]),
        grab(&fleet, &visit, row.id, &[]),
        lift
    );
    let jobs = fleet.jobs_named(&row.title);
    assert_eq!(jobs.len(), 1, "one job for the release: {jobs:?}");
    assert_eq!(fleet.jobs(), 1);
    let later = grab(&fleet, &visit, row.id, &[]).await;
    assert_eq!(
        fleet.jobs(),
        1,
        "a page from before the grab, clicked later, adds none either"
    );
    for response in [first, second, later] {
        assert_eq!(response.status, 200, "{}", response.text());
        let fragment = response.text();
        assert!(!fragment.contains("data-grab"), "{fragment}");
        assert!(
            fragment.contains(&format!("/queue#job-{}", jobs[0])),
            "the row links to the one job: {fragment}"
        );
    }
}

#[tokio::test]
async fn the_form_is_one_row_with_the_box_the_category_the_indexer_and_the_button() {
    let (fleet, visit) = start("ui-search-one-row").await;
    let html = page(&fleet, &visit, "").await;
    let form = &html[html.find("id=\"search-form\"").unwrap()..];
    let form = &form[..form.find("</form>").unwrap()];
    let at: Vec<usize> = [
        "name=\"q\"",
        "name=\"cat\"",
        "name=\"indexer\"",
        "type=\"submit\"",
    ]
    .iter()
    .map(|part| form.find(part).unwrap_or_else(|| panic!("{part}")))
    .collect();
    assert!(at.windows(2).all(|pair| pair[0] < pair[1]), "{at:?}");
    assert!(
        form.contains("<option value=\"\" selected>Anything</option>"),
        "{form}"
    );
    for gone in ["name=\"type\"", "Put a grab in", "hint"] {
        assert!(!form.contains(gone), "{gone}: {form}");
    }
}

#[tokio::test]
async fn the_category_is_the_type_of_the_search_and_an_old_link_with_a_type_still_asks_the_same() {
    let mut caps = full_caps();
    caps.searching.music.available = true;
    let fleet = Fleet::start(
        "ui-search-category-type",
        vec![Spec::new(1, "Alpha", 1001).caps(caps)],
    )
    .await;
    set_password(&fleet.stack);
    let visit = Visit::of(&fleet.stack).await;
    let last = |word: &str| {
        let seen = fleet.searches(1);
        seen.iter()
            .rev()
            .find(|seen| seen.param("q").as_deref() == Some(word))
            .cloned()
            .unwrap_or_else(|| panic!("no search for {word}: {seen:?}"))
    };
    for (query, function, cat) in [
        ("cat=5000&q=tvword", "tvsearch", Some("5000")),
        ("cat=5040&q=hdword", "tvsearch", Some("5040")),
        ("cat=2000&q=filmword", "search", Some("2000")),
        ("cat=3000&q=songword", "search", Some("3000")),
        ("cat=7020&q=bookword", "search", Some("7020")),
        ("q=anyword", "search", None),
        ("type=tv&q=oldtv", "tvsearch", Some("5000")),
        ("type=movie&q=oldfilm", "search", Some("2000")),
        ("type=search&q=oldany", "search", None),
        ("type=search&cat=movies&q=oldname", "search", Some("2000")),
    ] {
        page(&fleet, &visit, query).await;
        let word = query.split("q=").nth(1).unwrap();
        let seen = last(word);
        assert_eq!(seen.param("t").as_deref(), Some(function), "{query}");
        assert_eq!(seen.param("cat").as_deref(), cat, "{query}");
    }
    let html = page(&fleet, &visit, "cat=5040&q=x").await;
    assert!(html.contains("<option value=\"5040\" selected"), "{html}");
    let html = page(&fleet, &visit, "type=tv&q=x").await;
    assert!(
        html.contains("<option value=\"5000\" selected"),
        "an old link's type shows as its category: {html}"
    );
}

#[tokio::test]
async fn season_and_episode_are_read_from_the_text_when_the_fields_are_empty_and_the_page_says_so()
{
    let (fleet, visit) = start("ui-search-sxe").await;
    let html = page(&fleet, &visit, "q=Alpha+S01E02").await;
    let rows = results(&html);
    assert_eq!(rows.len(), 1, "only S01E02: {:?}", titles(&rows));
    assert!(rows[0].title.contains("S01E02"));
    let seen = fleet.searches(1).last().cloned().unwrap();
    assert_eq!(seen.param("t").as_deref(), Some("tvsearch"));
    assert_eq!(
        seen.param("q").as_deref(),
        Some("Alpha"),
        "the words, with S01E02 taken out"
    );
    assert_eq!(seen.param("season").as_deref(), Some("1"));
    assert_eq!(seen.param("ep").as_deref(), Some("2"));
    assert_eq!(
        said(&html, "read"),
        "Read S01E02 from the text: searching TV, season 1, episode 2."
    );
    assert!(
        html.contains("value=\"Alpha S01E02\""),
        "the box keeps what was typed"
    );
    assert!(
        html.contains("<option value=\"5000\" selected"),
        "the form shows TV: {html}"
    );
    assert!(
        html.contains("id=\"search-season\" type=\"text\" name=\"season\" value=\"1\""),
        "{html}"
    );
    assert!(html.contains("name=\"ep\" value=\"2\""), "{html}");

    let html = page(&fleet, &visit, "q=alpha+s01").await;
    assert_eq!(results(&html).len(), 5, "a whole season is every episode");
    assert_eq!(
        said(&html, "read"),
        "Read S01 from the text: searching TV, season 1."
    );

    // Fields that are filled win, and a category that is not TV reads nothing.
    let html = page(&fleet, &visit, "q=Alpha+S01E02&season=1&ep=4").await;
    assert!(!html.contains("data-f=\"read\""), "{html}");
    let seen = fleet.searches(1).last().cloned().unwrap();
    assert_eq!(seen.param("q").as_deref(), Some("Alpha S01E02"));
    assert_eq!(seen.param("ep").as_deref(), Some("4"));
    let html = page(&fleet, &visit, "q=Alpha+S01E02&cat=2000").await;
    assert!(!html.contains("data-f=\"read\""), "{html}");
    let seen = fleet.searches(1).last().cloned().unwrap();
    assert_eq!(seen.param("q").as_deref(), Some("Alpha S01E02"));
    assert_eq!(seen.param("season"), None);
    // Not an episode: a word that happens to look like one.
    let html = page(&fleet, &visit, "q=Alpha+S01E02E03x").await;
    assert!(!html.contains("data-f=\"read\""), "{html}");
}

#[tokio::test]
async fn a_season_with_the_category_anything_is_a_tv_search_and_with_another_category_is_ignored() {
    let (fleet, visit) = start("ui-search-season-cat").await;
    let html = page(&fleet, &visit, "q=Alpha&season=1&ep=2").await;
    assert_eq!(results(&html).len(), 1);
    assert!(html.contains("<option value=\"5000\" selected"), "{html}");
    let html = page(&fleet, &visit, "q=Alpha&season=1&ep=2&cat=2000").await;
    let seen = fleet.searches(1).last().cloned().unwrap();
    assert_eq!(seen.param("season"), None, "{html}");
    assert!(
        !html.contains("data-f=\"problem\""),
        "nothing is refused: {html}"
    );
    let html = page(&fleet, &visit, "q=Alpha&season=one").await;
    assert!(said(&html, "problem").contains("Season"), "{html}");
}

#[tokio::test]
async fn each_row_has_a_grab_into_menu_of_every_category_and_a_grab_there_says_where_it_went() {
    let (fleet, visit) = start("ui-search-grab-into").await;
    let html = page(&fleet, &visit, "type=search&q=Beta").await;
    assert!(
        !html.contains("id=\"grab-into\""),
        "no select beside the results"
    );
    let rows = results(&html);
    let row = rows[0].clone();
    let menu = row
        .html
        .split("<details class=\"menu grab-menu\"")
        .nth(1)
        .expect("a menu");
    let menu = &menu[..menu.find("</details>").unwrap()];
    assert!(
        menu.contains(&format!(
            "aria-label=\"Grab {} into another category\"",
            row.title
        )),
        "{menu}"
    );
    let items: Vec<String> = attrs(menu, "hx-post")
        .iter()
        .map(|url| unescape(url))
        .collect();
    let names = ["tv", "movies", "music", "Default"];
    for name in names {
        let wanted = if name == "Default" { "*" } else { name };
        assert!(
            items
                .iter()
                .any(|url| url.ends_with(&format!("category={wanted}"))),
            "{wanted}: {items:?}"
        );
        assert!(menu.contains(&format!(">{name}</button>")), "{menu}");
    }
    assert!(
        items
            .iter()
            .all(|url| url.contains(&format!("/search/grab/{}", row.id))),
        "{items:?}"
    );

    let into = items
        .iter()
        .find(|url| url.ends_with("category=movies"))
        .unwrap();
    let response = fleet
        .stack
        .serve
        .send(&visit.htmx(&fleet.stack, into).form(&[]))
        .await;
    assert_eq!(response.status, 200, "{}", response.text());
    let fragment = response.text();
    assert_eq!(field(&fragment, "into"), "in movies", "{fragment}");
    assert!(
        fragment.contains(&format!("id=\"lands-{}\"", row.id)) && fragment.contains("hx-swap-oob"),
        "the row's Goes in is swapped with it: {fragment}"
    );
    assert_eq!(field(&fragment, "lands"), "movies");
    let jobs = fleet.jobs_named(&row.title);
    assert_eq!(job_columns(&fleet, &jobs[0]).0, "movies");
    assert!(
        row.html.contains(&format!("id=\"lands-{}\"", row.id)),
        "the page's cell can be swapped"
    );
}

#[tokio::test]
async fn a_grab_over_the_limit_says_whose_limit_and_when_it_resets_in_the_row() {
    let fleet = Fleet::start(
        "ui-search-grab-limit",
        vec![Spec::new(1, "Alpha", 1001).config("grab_limit = 1")],
    )
    .await;
    set_password(&fleet.stack);
    let visit = Visit::of(&fleet.stack).await;
    let html = page(&fleet, &visit, "type=search&q=Alpha").await;
    let rows = results(&html);
    assert_eq!(grab(&fleet, &visit, rows[0].id, &[]).await.status, 200);
    let response = grab(&fleet, &visit, rows[1].id, &[]).await;
    assert_eq!(response.status, 200, "{}", response.text());
    let said = field(&response.text(), "refused");
    assert!(
        said.starts_with(
            "Not grabbed: Fake 1: your limit of 1 grab a day is used up. It resets in "
        ),
        "{said}"
    );
    assert_eq!(fleet.jobs(), 1);
}

/// The form of an indexer's edit that moves Fake `id` to `url`, with its key typed again.
fn moved_to<'a>(fleet: &'a Fleet, id: u16, url: &'a str) -> Vec<(&'static str, String)> {
    vec![
        ("name", fleet.spec(id).name()),
        ("url", url.to_owned()),
        ("api_path", "/api".to_owned()),
        ("api_key", fleet.spec(id).key()),
        ("priority", fleet.spec(id).priority.to_string()),
        ("query_limit", String::new()),
        ("grab_limit", String::new()),
        ("limits_unit", "day".to_owned()),
        ("allow_private", "on".to_owned()),
    ]
}

#[tokio::test]
async fn a_search_after_an_indexer_moved_asks_it_at_its_new_address_and_its_releases_are_grabbed() {
    let (fleet, visit) = start("ui-search-moved").await;
    let title = fleet.spec(3).title(2);
    let before = page(&fleet, &visit, "type=search&q=Beta").await;
    assert!(row_titled(&results(&before), &title).button);

    let moved = fleet.indexer(3).url().replace("127.0.0.1", "localhost");
    assert_ne!(moved, fleet.indexer(3).url());
    let form = moved_to(&fleet, 3, &moved);
    let fields: Vec<(&str, &str)> = form.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let saved = fleet
        .stack
        .serve
        .send(
            &visit
                .htmx(&fleet.stack, "/settings/indexers/3/save")
                .form(&fields),
        )
        .await;
    assert_eq!(saved.status, 200, "{}", saved.text());

    let asked = fleet.searches(3).len();
    let after = page(&fleet, &visit, "type=search&q=Beta").await;
    assert!(
        fleet.searches(3).len() > asked,
        "the search after the move is asked of the indexer at its new address, not answered \
         from what the old one listed"
    );
    let row = row_titled(&results(&after), &title).clone();
    let response = grab(&fleet, &visit, row.id, &[]).await;
    assert_eq!(response.status, 200, "{}", response.text());
    let fragment = response.text();
    assert!(
        !fragment.contains("address changed") && !fragment.contains("data-f=\"refused\""),
        "{fragment}"
    );
    assert_eq!(fleet.jobs_named(&title).len(), 1, "the grab queued the job");
}

/// Each note above the results: its indexer, and the words of its link, if it has one.
fn note_links(html: &str) -> Vec<(String, Option<String>)> {
    html.split("<li data-indexer=\"")
        .skip(1)
        .map(|chunk| {
            let (id, rest) = chunk.split_once('"').unwrap();
            let line = rest.split("</li>").next().unwrap();
            let link = line
                .split_once("<a ")
                .map(|(_, a)| a.split_once('>').unwrap().1.split("</a>").next().unwrap());
            (id.to_owned(), link.map(str::to_owned))
        })
        .collect()
}

#[tokio::test]
async fn a_failing_indexer_is_failing_on_every_page_and_each_note_links_only_where_a_click_mends_it()
 {
    let fleet = Fleet::start(
        // The status page also prints data paths. Its indexer wording
        // must be independent of the words in those paths.
        "ui-search-paused-words",
        vec![
            Spec::new(1, "Alpha", 1001),
            Spec::new(2, "Beta", 1002).faults(refused_key()),
            Spec::new(3, "Gamma", 1003).faults(server_down()),
            Spec::new(4, "Delta", 1004).faults(IndexerFaults {
                rate_limit: Some(600),
                ..IndexerFaults::default()
            }),
        ],
    )
    .await;
    set_password(&fleet.stack);
    let visit = Visit::of(&fleet.stack).await;
    let html = page(&fleet, &visit, "type=search&q=").await;
    let texts: HashMap<String, String> = notes(&html)
        .into_iter()
        .map(|(id, text)| (id, unescape(&text)))
        .collect();
    assert_eq!(texts["2"], "Fake 2 refused the API key.");
    assert!(
        texts["3"].starts_with("Fake 3 is failing: The indexer answered with an error"),
        "{texts:?}"
    );
    assert!(
        texts["3"].ends_with("fusenet tries again in 5 minutes."),
        "{texts:?}"
    );
    assert_eq!(
        texts["4"],
        "Fake 4 says its request limit is reached. Try again in 10 minutes."
    );
    let links: HashMap<String, Option<String>> = note_links(&html).into_iter().collect();
    assert_eq!(links["2"].as_deref(), Some("Fix the key"));
    assert_eq!(links["3"].as_deref(), Some("Open Indexers"));
    assert_eq!(
        links["4"], None,
        "the indexer's own limit is nothing the user can mend there"
    );

    let html = page(&fleet, &visit, "").await;
    for label in [
        "Fake 2 (key refused)",
        "Fake 3 (failing)",
        "Fake 4 (limit reached)",
    ] {
        assert!(html.contains(&format!(">{label}</option>")), "{label}");
    }
    assert!(!html.contains("(paused)"), "Paused is the queue's word");

    let indexers = fleet
        .stack
        .serve
        .send(&visit.get("/settings/indexers"))
        .await
        .text();
    let gamma = support::markup::indexers(&indexers)
        .into_iter()
        .find(|row| row.id == 3)
        .unwrap();
    assert_eq!(gamma.status, "Failing", "{}", gamma.html);
    let system = fleet
        .stack
        .serve
        .send(&visit.get("/system/status"))
        .await
        .text();
    let notices = system
        .split_once(r#"<ul class="notices">"#)
        .and_then(|(_, list)| list.split_once("</ul>"))
        .map(|(items, _)| items)
        .expect("System lists the indexer notices");
    let said = notices
        .split("<p>Fake 3 ")
        .nth(1)
        .and_then(|rest| rest.split("</p>").next())
        .map(unescape)
        .unwrap_or_default();
    assert!(
        said.starts_with("is failing: The indexer answered with an error")
            && said.ends_with(" fusenet tries again in 5 minutes."),
        "System says it as Search does (D17): {system}"
    );
    assert!(!notices.to_lowercase().contains("paused"), "{notices}");
}

#[tokio::test]
async fn rows_whose_only_source_has_used_its_grab_limit_offer_no_grab_and_say_so() {
    let fleet = Fleet::start(
        "ui-search-grab-limit-rows",
        vec![
            Spec::new(1, "Alpha", 1001).config("grab_limit = 1"),
            Spec::new(2, "Beta", 1002),
        ],
    )
    .await;
    set_password(&fleet.stack);
    let visit = Visit::of(&fleet.stack).await;
    let html = page(&fleet, &visit, "type=search&q=").await;
    let first = row_titled(&results(&html), &fleet.spec(1).title(1)).clone();
    assert_eq!(grab(&fleet, &visit, first.id, &[]).await.status, 200);

    let html = page(&fleet, &visit, "type=search&q=").await;
    let rows = results(&html);
    for number in 2..=5 {
        let row = row_titled(&rows, &fleet.spec(1).title(number));
        assert!(!row.button, "{}", row.html);
        assert_eq!(field(&row.html, "blocked"), "Fake 1: grab limit reached");
    }
    for number in 1..=5 {
        let row = row_titled(&rows, &fleet.spec(2).title(number));
        assert!(row.button, "Beta still grabs: {}", row.html);
    }
    assert!(
        html.contains(">Fake 1 (grab limit reached)</option>"),
        "{html}"
    );
    let indexers = fleet
        .stack
        .serve
        .send(&visit.get("/settings/indexers"))
        .await
        .text();
    let alpha = support::markup::indexers(&indexers).remove(0);
    assert_eq!(
        alpha.stats[1].warn, "resets in 24 hours",
        "a wait of a day is not counted in minutes"
    );
}

#[tokio::test]
async fn each_details_link_is_named_for_its_release() {
    let (fleet, visit) = start("ui-search-details-names").await;
    let html = page(&fleet, &visit, "type=search&q=Beta").await;
    for row in results(&html) {
        let link = row
            .html
            .split("<a class=\"result-info\"")
            .nth(1)
            .unwrap_or_else(|| panic!("no Details link: {}", row.html))
            .split('>')
            .next()
            .unwrap()
            .to_owned();
        assert!(
            link.contains(&format!("aria-label=\"Details of {}\"", row.title)),
            "a screen reader tells one Details from another: {link}"
        );
    }
}

/// The `href`s of the page's links that go to another page of results or another sort.
fn search_links(html: &str) -> Vec<String> {
    html.split("href=\"/search?")
        .skip(1)
        .map(|rest| unescape(rest.split('"').next().unwrap()))
        .collect()
}

#[tokio::test]
async fn find_filters_every_release_the_search_read_and_the_count_and_the_pages_are_of_what_it_found()
 {
    let fleet = Fleet::start(
        "ui-search-find",
        vec![
            Spec::new(1, "Album", 1001).dates(60, NEWEST, 600),
            Spec::new(2, "Other", 1002).dates(53, NEWEST - 300, 600),
        ],
    )
    .await;
    set_password(&fleet.stack);
    let visit = Visit::of(&fleet.stack).await;
    let html = page(&fleet, &visit, "q=").await;
    assert_eq!(field(&html, "count"), "1 to 50 of 113 releases");
    let find = html
        .split("name=\"find\"")
        .next()
        .unwrap()
        .rsplit("<label")
        .next()
        .unwrap();
    assert!(find.contains(">Find</label>"), "{find}");
    assert!(!html.contains("Filter these results"));

    let html = page(&fleet, &visit, "q=&find=album").await;
    let rows = results(&html);
    assert_eq!(rows.len(), 50);
    assert!(rows.iter().all(|row| row.title.starts_with("Album.")));
    assert_eq!(field(&html, "count"), "1 to 50 of 60 releases");
    let links = search_links(&html);
    assert!(!links.is_empty());
    assert!(
        links.iter().all(|link| link.contains("find=album")),
        "the pages and the sorts keep what was found: {links:?}"
    );
    let next = links
        .iter()
        .find(|link| link.contains("offset=50"))
        .unwrap();
    let html = page(&fleet, &visit, next).await;
    assert_eq!(field(&html, "count"), "51 to 60 of 60 releases");
    assert_eq!(results(&html).len(), 10);

    let html = page(&fleet, &visit, "q=&find=ALBUM+s01e05").await;
    assert_eq!(
        field(&html, "count"),
        "1 release",
        "every word, in any case"
    );
    let html = page(&fleet, &visit, "q=&find=zebra").await;
    assert!(results(&html).is_empty());
    assert_eq!(said(&html, "empty"), "No release has zebra in its title.");
}

#[tokio::test]
async fn a_search_from_the_address_answers_the_page_at_once_and_asks_the_indexers_from_the_page() {
    let (fleet, visit) = start("ui-search-lazy").await;
    for id in 1..=3 {
        fleet.indexer(id).set_faults(IndexerFaults {
            hold_api: true,
            ..IndexerFaults::default()
        });
    }
    let response = fleet.stack.serve.send(&visit.get("/search?q=Alpha")).await;
    assert_eq!(response.status, 200, "{}", response.text());
    let html = response.text();
    let region = html
        .split("<div id=\"search-results\"")
        .nth(1)
        .unwrap()
        .split('>')
        .next()
        .unwrap();
    assert!(region.contains("hx-trigger=\"load\""), "{region}");
    assert!(
        region.contains("hx-get=\"/search?q=Alpha"),
        "the region asks for the same search: {region}"
    );
    assert!(region.contains("hx-select=\"#search-results\""), "{region}");
    assert!(html.contains("Searching 3 indexers…"), "{html}");
    assert!(
        html.contains("value=\"Alpha\""),
        "the form shows the search"
    );
    for id in 1..=3 {
        assert!(
            fleet.searches(id).is_empty(),
            "the page searched no indexer"
        );
        fleet.indexer(id).set_faults(IndexerFaults::default());
    }
    let html = page(&fleet, &visit, "q=Alpha").await;
    assert_eq!(results(&html).len(), 5);
    assert!(!html.contains("hx-trigger=\"load\""));
}

#[tokio::test]
async fn the_search_page_links_past_the_end_of_a_full_indexer_page() {
    let fleet = Fleet::start(
        "ui-search-deeper",
        vec![Spec::new(1, "Alpha", 1001).dates(101, NEWEST, 600)],
    )
    .await;
    set_password(&fleet.stack);
    let visit = Visit::of(&fleet.stack).await;
    let second = page(&fleet, &visit, "type=search&q=&offset=50").await;
    assert_eq!(results(&second).len(), 50);
    let next = attrs(&second, "href")
        .into_iter()
        .find(|href| href.contains("offset=100"));
    assert!(
        next.is_some(),
        "no next page after {}",
        field(&second, "count")
    );
    let last = fleet
        .stack
        .serve
        .send(&visit.htmx_get(&unescape(&next.unwrap())))
        .await
        .text();
    assert_eq!(titles(&results(&last)), [fleet.spec(1).title(101)]);
    assert!(!last.contains("class=\"page-next "));
    assert_eq!(fleet.offsets(1), [0, 100]);
}

#[tokio::test]
async fn rss_rules_need_an_enabled_indexer_to_tell_which_releases_are_already_there() {
    for (name, sources) in [
        ("rss-empty", vec![]),
        (
            "rss-disabled",
            vec![Spec::new(1, "Alpha", 1001).config("enabled = false")],
        ),
    ] {
        let fleet = Fleet::start(name, sources).await;
        set_password(&fleet.stack);
        let visit = Visit::of(&fleet.stack).await;
        let send = |fields: &[(&str, &str)]| {
            visit
                .htmx(&fleet.stack, "/settings/downloads/rss")
                .form(fields)
        };
        for action in ["preview", "add"] {
            let request = send(&[("query", "Alpha"), ("interval", "30"), ("action", action)]);
            assert_eq!(
                fleet.stack.serve.send(&request).await.status,
                400,
                "{name} {action}"
            );
        }
        let check = send(&[("action", "check"), ("id", "1")]);
        assert_eq!(fleet.stack.serve.send(&check).await.status, 404);
        assert_eq!(fleet.jobs(), 0);
    }
}

#[tokio::test]
async fn rss_rules_preview_without_grabs_and_remember_each_match_after_activation() {
    let (fleet, visit) = start("rss-rules").await;
    let send = |fields: &[(&str, &str)]| {
        visit
            .htmx(&fleet.stack, "/settings/downloads/rss")
            .form(fields)
    };
    let mut rule = vec![
        ("query", "Alpha"),
        ("include", "s01e02, WEB"),
        ("exclude", "cam"),
        ("interval", "30"),
        ("action", "preview"),
    ];
    let preview = fleet.stack.serve.send(&send(&rule)).await;
    assert_eq!(preview.status, 200, "{}", preview.text());
    assert!(preview.text().contains("Alpha.S01E02.1080p"));
    assert!(!preview.text().contains("Alpha.S01E01.1080p"));
    rule.push(("current", "yes"));
    let checked = fleet.stack.serve.send(&send(&rule)).await;
    assert!(
        checked
            .text()
            .contains(r#"name="current" value="yes" checked"#)
    );
    assert_eq!(fleet.jobs(), 0);
    rule.pop();
    rule.pop();
    rule.push(("action", "add"));
    let save = fleet.stack.serve.send(&send(&rule)).await;
    assert_eq!(save.status, 200, "{}", save.text());
    assert_eq!(fleet.jobs(), 0);
    let check = [("action", "check"), ("id", "1")];
    assert_eq!(fleet.stack.serve.send(&send(&check)).await.status, 200);
    assert_eq!(fleet.jobs(), 0);
    rule.push(("current", "yes"));
    rule[1] = ("include", "s01e03, 1080p");
    let grab = fleet.stack.serve.send(&send(&rule)).await;
    assert_eq!(grab.status, 200, "{}", grab.text());
    assert_eq!(fleet.jobs(), 1);
    for _ in 0..2 {
        let checked = fleet
            .stack
            .serve
            .send(&send(&[("action", "check"), ("id", "2")]))
            .await;
        assert_eq!(checked.status, 200, "{}", checked.text());
    }
    assert_eq!(fleet.jobs(), 1);
    assert_eq!(
        fleet
            .stack
            .serve
            .send(&send(&[("action", "remove"), ("id", "2")]))
            .await
            .status,
        200
    );
    assert_eq!(
        fleet
            .stack
            .serve
            .send(&send(&[("action", "check"), ("id", "2")]))
            .await
            .status,
        404
    );
}

#[tokio::test]
async fn rss_rules_reach_new_matches_past_a_batch_of_broken_links() {
    let mut spec = Spec::new(1, "Alpha", 1001).dates(11, NEWEST, 3600);
    spec.faults.takedowns = (1..=10)
        .map(|n| (spec.guid(n), Takedown::NotFound))
        .collect();
    let fleet = Fleet::start("rss-retry", vec![spec]).await;
    set_password(&fleet.stack);
    let visit = Visit::of(&fleet.stack).await;
    let send = |fields: &[(&str, &str)]| {
        visit
            .htmx(&fleet.stack, "/settings/downloads/rss")
            .form(fields)
    };
    let add = send(&[
        ("query", "Alpha"),
        ("interval", "30"),
        ("current", "yes"),
        ("action", "add"),
    ]);
    let saved = fleet.stack.serve.send(&add).await;
    assert_eq!(saved.status, 200, "{}", saved.text());
    assert_eq!(fleet.jobs(), 0);
    let checked = fleet
        .stack
        .serve
        .send(&send(&[("action", "check"), ("id", "1")]))
        .await;
    assert_eq!(checked.status, 200, "{}", checked.text());
    assert_eq!(fleet.jobs(), 1);
}
