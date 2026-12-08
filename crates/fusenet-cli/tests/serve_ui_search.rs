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
use support::indexers::NEWEST;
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
        .send(&visit.get(&format!("/search?{query}")))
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
    for name in ["q", "type", "season", "ep", "cat", "indexer"] {
        assert!(
            html.contains(&format!("name=\"{name}\"")),
            "the form has no {name}"
        );
    }
    for kind in ["search", "tv", "movie", "music"] {
        assert!(
            html.contains(&format!("<option value=\"{kind}\"")),
            "{kind}"
        );
    }
    for category in ["tv", "movies", "music"] {
        assert!(
            html.contains(&format!("<option value=\"{category}\"")),
            "the category filter lists {category}"
        );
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
    assert_eq!(attrs(&html, "name").iter().filter(|n| *n == "q").count(), 1);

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
    assert!(first.contains("class=\"page-next\""), "{first}");
    assert!(!first.contains("class=\"page-prev\""));
    let next = attrs(&first, "href")
        .into_iter()
        .find(|href| href.contains("offset=50"))
        .expect("a link to the next page");
    let second = fleet
        .stack
        .serve
        .send(&visit.get(&unescape(&next)))
        .await
        .text();
    let more = results(&second);
    assert_eq!(more.len(), 10);
    assert!(second.contains("class=\"page-prev\""));
    assert!(!second.contains("class=\"page-next\""));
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
    assert_eq!(response.status, 409, "{}", response.text());
    assert!(!response.text().trim().is_empty());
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
async fn an_indexer_that_answers_with_a_server_error_is_paused_and_its_own_words_are_shown() {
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
        "Fake 2 is paused for 5 minutes. \
         The indexer answered with an error: Internal error, the database is down."
    );
}

#[tokio::test]
async fn an_indexer_that_does_not_answer_in_time_is_paused_and_not_called_limited() {
    let note = note_of_failing(
        "ui-search-timeout",
        IndexerFaults {
            api_delay: Some(Duration::from_secs(5)),
            ..IndexerFaults::default()
        },
        "timeout = \"1s\"",
    )
    .await;
    assert_eq!(note, "Fake 2 is paused for 5 minutes. No answer in 1 s.");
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
            href.starts_with('/') || href.starts_with("http://") || href.starts_with("https://"),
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
            .all(|row| !row.html.contains("details")),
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
    assert!(response.header("location").unwrap().ends_with("/login"));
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
async fn a_season_or_an_episode_makes_the_search_a_tv_search_and_the_form_says_so() {
    let (fleet, visit) = start("ui-search-season").await;
    let html = page(&fleet, &visit, "type=search&q=Alpha&season=1&ep=2").await;
    let rows = results(&html);
    assert_eq!(rows.len(), 1, "only S01E02: {:?}", titles(&rows));
    assert!(rows[0].title.contains("S01E02"), "{:?}", titles(&rows));
    assert!(
        html.contains("<option value=\"tv\" selected"),
        "the form shows TV afterwards: {html}"
    );
    assert_eq!(
        fleet.searches(1).last().unwrap().param("t").as_deref(),
        Some("tvsearch")
    );
    let html = page(&fleet, &visit, "type=movie&q=Alpha&season=1").await;
    assert!(html.contains("<option value=\"tv\" selected"), "{html}");
    let html = page(&fleet, &visit, "type=music&q=Alpha&season=one").await;
    assert!(
        field(&html, "problem").contains("Season"),
        "a season is checked whatever the type says: {html}"
    );
}

#[tokio::test]
async fn season_and_episode_are_shown_for_tv_only_and_the_categories_follow_the_type() {
    let (fleet, visit) = start("ui-search-by-type").await;
    for (query, shown) in [
        ("", false),
        ("type=search&q=x", false),
        ("type=movie&q=x", false),
        ("type=tv&q=x", true),
        ("type=search&q=x&season=1", true),
    ] {
        let html = page(&fleet, &visit, query).await;
        for id in ["search-season-field", "search-ep-field"] {
            assert_eq!(
                !has_word(tag_with(&html, &format!("id=\"{id}\"")), "hidden"),
                shown,
                "{id} for {query:?}"
            );
        }
    }
    let option = |html: &str, value: &str| {
        let from = html.find("id=\"search-cat\"").unwrap();
        tag_with(&html[from..], &format!("<option value=\"{value}\"")).to_owned()
    };
    let html = page(&fleet, &visit, "type=tv&q=x").await;
    assert!(!has_word(&option(&html, "tv"), "hidden"), "{html}");
    assert!(has_word(&option(&html, "music"), "hidden"));
    assert!(has_word(&option(&html, "movies"), "hidden"));
    let html = page(&fleet, &visit, "type=search&q=x").await;
    for value in ["tv", "movies", "music"] {
        assert!(!has_word(&option(&html, value), "hidden"), "{value}");
    }
    let html = page(&fleet, &visit, "type=tv&q=x&cat=music").await;
    assert!(
        !has_word(&option(&html, "music"), "hidden"),
        "the category that was asked stays offered, so that the form says what was searched"
    );
}

fn picker(html: &str) -> &str {
    let at = html.find("id=\"grab-into\"").unwrap();
    let rest = &html[at..];
    &rest[..rest.find("</select>").unwrap()]
}

#[tokio::test]
async fn the_category_a_grab_goes_in_is_picked_beside_the_count_and_automatic_is_the_first_choice()
{
    let (fleet, visit) = start("ui-search-picker").await;
    let blank = page(&fleet, &visit, "").await;
    assert!(
        !blank.contains("id=\"grab-into\""),
        "no results, nothing to grab, no picker"
    );
    let html = page(&fleet, &visit, "type=search&q=Beta").await;
    let bar = html
        .find("class=\"result-bar\"")
        .expect("a bar over the table");
    let table = html.find("<table").unwrap();
    let picker_at = html.find("id=\"grab-into\"").unwrap();
    assert!(
        bar < picker_at && picker_at < table,
        "the picker sits in the bar above the table, with the count"
    );
    assert!(
        html[bar..table].contains("data-f=\"count\""),
        "beside the result count"
    );
    assert!(html.contains("Grab into"), "{html}");
    assert!(!html.contains("Put a grab in"), "{html}");
    let options: Vec<(String, String)> = picker(&html)
        .split("<option value=\"")
        .skip(1)
        .map(|option| {
            let (value, rest) = option.split_once('"').unwrap();
            let label = rest.split_once('>').unwrap().1.split('<').next().unwrap();
            (value.to_owned(), label.to_owned())
        })
        .collect();
    assert_eq!(
        options.first(),
        Some(&(String::new(), "Automatic (from the release)".to_owned())),
        "{options:?}"
    );
    assert_eq!(
        options.last(),
        Some(&("*".to_owned(), "Default".to_owned())),
        "{options:?}"
    );
    assert!(
        options.iter().any(|(value, _)| value == "movies"),
        "{options:?}"
    );
}

#[tokio::test]
async fn the_note_under_the_picker_says_what_each_connected_app_watches_and_nothing_with_no_app() {
    let (fleet, visit) = start("ui-search-note-none").await;
    let html = page(&fleet, &visit, "type=search&q=Beta").await;
    assert!(
        !html.contains("category-note"),
        "no app is connected, so no note: {html}"
    );

    let apps = "[[app]]\nname = \"Sonarr 4K\"\nkind = \"sonarr\"\nurl = \"http://127.0.0.1:9\"\n\
                api_key = \"app-key-0123456789abcdef0123456789\"\nfusenet_url = \"http://fusenet:7272\"\n\
                category = \"tv\"\nsync = \"off\"\n\n\
                [[app]]\nname = \"Radarr\"\nkind = \"radarr\"\nurl = \"http://127.0.0.1:9\"\n\
                api_key = \"app-key-0123456789abcdef0123456789\"\nfusenet_url = \"http://fusenet:7272\"\n\
                category = \"movies\"\nsync = \"off\"\n";
    let fleet = Fleet::start_with(
        "ui-search-note",
        vec![Spec::new(3, "Beta", 1002)],
        support::stack::Make {
            downloads: apps.to_owned(),
            ..support::stack::Make::default()
        },
    )
    .await;
    set_password(&fleet.stack);
    let visit = Visit::of(&fleet.stack).await;
    let html = page(&fleet, &visit, "type=search&q=Beta").await;
    let lines = attrs(&html, "data-app");
    assert_eq!(lines, ["Sonarr 4K", "Radarr"], "{html}");
    let note = html.split("class=\"category-note").nth(1).unwrap();
    assert!(
        note.contains("Sonarr 4K watches tv: a grab into tv shows up in Sonarr 4K."),
        "{note}"
    );
    assert!(
        note.contains("Radarr watches movies: a grab into movies shows up in Radarr."),
        "{note}"
    );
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
    assert!(
        empty.starts_with("No releases found. Try other words, another type or another category."),
        "three answered with nothing, so there is just nothing: {empty}"
    );
    assert!(
        empty.contains("2 indexers could not be searched."),
        "{empty}"
    );
    assert!(!empty.contains("did not answer"), "{empty}");
    let head = said(&html, "failed-head");
    assert_eq!(head, "2 of 5 indexers could not be searched:", "{html}");
    let lines = notes(&html);
    assert_eq!(
        lines.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(),
        ["4", "5"],
        "{lines:?}"
    );
    assert!(
        html.contains("href=\"/indexers#indexer-5\""),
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
        "2 of 2 indexers could not be searched:"
    );
}

#[tokio::test]
async fn the_indexer_filter_says_which_indexers_are_off_paused_or_refused_and_a_search_of_one_that_is_off_says_so()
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
        (3, "Fake 3 (paused)"),
        (4, "Fake 4 (key refused)"),
    ] {
        assert!(
            select.contains(&format!("<option value=\"{id}\">{label}</option>")),
            "{label}: {select}"
        );
    }

    let html = page(&fleet, &visit, "type=search&q=Beta&indexer=2").await;
    assert_eq!(
        said(&html, "empty"),
        "Fake 2 is turned off. Turn it on on the Indexers page."
    );
    assert!(html.contains("href=\"/indexers\""), "{html}");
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
            "No indexer yet. Add an indexer",
            "{html}"
        );
        assert!(html.contains("href=\"/indexers\""), "{html}");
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
    assert_eq!(first.matches("class=\"page-next\"").count(), 2);
    let top = &first[first.find("<nav class=\"pages").unwrap()..first.find("<table").unwrap()];
    assert!(
        top.contains("1 to 50 of 60 releases") && top.contains(">Next 10<"),
        "the count sits between the links: {top}"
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
        .send(&visit.get(&unescape(&next)))
        .await
        .text();
    let top = &second[second.find("<nav class=\"pages").unwrap()..second.find("<table").unwrap()];
    assert!(
        top.contains(">Previous 50<") && top.contains("51 to 60 of 60 releases"),
        "{top}"
    );
    assert!(!top.contains("Next"), "{top}");
    assert_eq!(second.matches("class=\"page-prev\"").count(), 2);
}

#[tokio::test]
async fn each_row_links_to_its_details_and_the_page_can_be_filtered_by_title_words() {
    let fleet = Fleet::start("ui-search-words", vec![Spec::new(1, "Alpha", 1001)]).await;
    set_password(&fleet.stack);
    let visit = Visit::of(&fleet.stack).await;
    let html = page(&fleet, &visit, "type=search&q=").await;
    assert!(
        html.contains(">Details ↗</a>") && !html.contains(">Page</a>"),
        "{html}"
    );
    let input = tag_with(&html, "id=\"results-filter\"");
    assert!(input.contains("type=\"search\""), "{input}");
    assert!(
        html.contains("Filter these results"),
        "the box is named: {html}"
    );
    let blank = page(&fleet, &visit, "").await;
    assert!(
        !blank.contains("results-filter"),
        "nothing to filter before a search"
    );
    let none = page(&fleet, &visit, "type=search&q=zzzznotfound").await;
    assert!(!none.contains("results-filter"), "or with no result");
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
    assert!(
        fragment.contains("href=\"/history\""),
        "the chip of a finished job links to History: {fragment}"
    );
}
