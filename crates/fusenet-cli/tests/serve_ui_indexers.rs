//! The Indexers page through the real binary: the list with each indexer's health and limits,
//! adding one from a preset or by its address, editing, switching off, deleting (an id is never
//! given again), the test of an indexer, and what each change does to the file and to the running
//! server. What a browser makes of the page is in `serve_ui_browser.rs`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use fusenet_testserver::{ErrorReply, IndexerConfig, IndexerFaults, IndexerServer, dated_episodes};
use support::fleet::{Fleet, Spec};
use support::indexers::{NEWEST, World};
use support::markup::{IndexerRow, indexers, notes, results, unescape};
use support::serve::{Req, Resp};
use support::stack::{Make, Stack};
use support::ui::{HOSTILE, HOSTILE_ESCAPED, Visit, set_password};

const MASK: &str = "**********";

async fn start(name: &str, specs: Vec<Spec>) -> (Fleet, Visit) {
    let fleet = Fleet::start(name, specs).await;
    set_password(&fleet.stack);
    let visit = Visit::of(&fleet.stack).await;
    (fleet, visit)
}

async fn two(name: &str) -> (Fleet, Visit) {
    start(
        name,
        vec![
            Spec::new(1, "Alpha", 1001).priority(20),
            Spec::new(2, "Beta", 1002).config("query_limit = 100\ngrab_limit = 10"),
        ],
    )
    .await
}

async fn page(fleet: &Fleet, visit: &Visit) -> String {
    let response = fleet
        .stack
        .serve
        .send(&visit.get("/settings/indexers"))
        .await;
    assert_eq!(response.status, 200, "{}", response.text());
    response.text()
}

async fn act(fleet: &Fleet, visit: &Visit, path: &str, fields: &[(&str, &str)]) -> Resp {
    fleet
        .stack
        .serve
        .send(&visit.htmx(&fleet.stack, path).form(fields))
        .await
}

fn config(fleet: &Fleet) -> String {
    std::fs::read_to_string(&fleet.stack.serve.config).unwrap()
}

fn row(page: &str, id: u16) -> IndexerRow {
    indexers(page)
        .into_iter()
        .find(|row| row.id == id)
        .unwrap_or_else(|| panic!("no indexer {id} on the page"))
}

/// The `[[indexer]]` tables of a config text, each with the lines it has.
fn tables(config: &str) -> Vec<Vec<String>> {
    let mut found: Vec<Vec<String>> = Vec::new();
    let mut open = false;
    for line in config.lines() {
        let line = line.trim();
        if line == "[[indexer]]" {
            found.push(Vec::new());
            open = true;
        } else if line.starts_with('[') {
            open = false;
        } else if open && !line.is_empty() {
            found.last_mut().unwrap().push(line.to_owned());
        }
    }
    found
}

fn table_of(config: &str, id: u16) -> Vec<String> {
    tables(config)
        .into_iter()
        .find(|lines| lines.iter().any(|line| *line == format!("id = {id}")))
        .unwrap_or_else(|| panic!("no [[indexer]] with id {id} in\n{config}"))
}

fn has_line(lines: &[String], line: &str) -> bool {
    lines.iter().any(|have| have == line)
}

fn has_key(lines: &[String], key: &str) -> bool {
    lines
        .iter()
        .any(|line| line.starts_with(&format!("{key} =")))
}

async fn extra_indexer(fleet: &Fleet, show: &str, tvdb: u32) -> (IndexerServer, String) {
    let key = format!("extrakey-{tvdb}-0123456789abcdef0123456789abcdef");
    let server = IndexerServer::start(IndexerConfig::new(key.clone(), Vec::new()))
        .await
        .unwrap();
    server.set_releases(dated_episodes(
        show,
        tvdb,
        3,
        NEWEST,
        3600,
        fleet.stack.nzb.as_bytes(),
    ));
    (server, key)
}

#[tokio::test]
async fn the_list_shows_each_indexer_with_its_state_its_limits_and_never_its_key() {
    let (fleet, visit) = two("ui-indexers-list").await;
    let html = page(&fleet, &visit).await;
    assert!(
        html.contains("<h1>Settings</h1>") && html.contains("<h2 class=\"sr-only\">Indexers</h2>")
    );
    let rows = indexers(&html);
    assert_eq!(
        rows.iter().map(|r| r.id).collect::<Vec<_>>(),
        [1, 2],
        "the file's order"
    );
    assert_eq!(rows[0].name, "Fake 1");
    assert_eq!(rows[0].url, fleet.indexer(1).url());
    assert_eq!(
        rows[0].status, "Not tested yet",
        "nobody has asked it anything"
    );
    assert_eq!(
        rows[0].stats,
        [
            stat("Searches, last 24 h", "0", ""),
            stat("Grabs, last 24 h", "0", "")
        ],
        "the counts show whether or not there is a limit, and say nothing of no limit"
    );
    assert_eq!(
        rows[1].stats,
        [
            stat("Searches, last 24 h", "0 of 100", ""),
            stat("Grabs, last 24 h", "0 of 10", "")
        ]
    );
    assert!(
        rows.iter()
            .flat_map(|row| &row.stats)
            .all(|stat| !stat.value.contains("no limit") && !stat.warn.contains("no limit")),
        "{rows:?}"
    );
    for spec in &fleet.specs {
        assert!(
            !html.contains(&spec.key()),
            "the page shows indexer {}'s key",
            spec.id
        );
    }
    assert_eq!(
        html.matches(&format!("value=\"{MASK}\"")).count(),
        2,
        "each edit form shows the mask"
    );
    assert!(html.contains("name=\"api_key\""));

    fleet
        .stack
        .serve
        .send(&visit.htmx_get("/search?type=search&q="))
        .await;
    let html = page(&fleet, &visit).await;
    for row in indexers(&html) {
        assert_eq!(row.status, "Working", "{}", row.name);
        assert!(
            !row.html.contains("hx-trigger=\"load\""),
            "an indexer with caps is not tested again"
        );
    }
    let limited = row(&html, 2).stats[0].value.clone();
    assert!(
        limited != "0 of 100" && limited.ends_with(" of 100"),
        "the count of the searches it was asked is shown: {limited}"
    );
    let unlimited = &row(&html, 1).stats[0].value;
    assert!(
        unlimited != "0" && unlimited.chars().all(|c| c.is_ascii_digit()),
        "an indexer with no limit still counts what it was asked, as a number: {unlimited}"
    );
}

/// The opening tag of the element of the page with this id.
fn opening_tag<'a>(html: &'a str, id: &str) -> &'a str {
    let at = html
        .find(&format!("id=\"{id}\""))
        .unwrap_or_else(|| panic!("no element {id}"));
    let start = html[..at].rfind('<').unwrap();
    let rest = &html[start..];
    &rest[..rest.find('>').unwrap()]
}

fn is_open(tag: &str) -> bool {
    tag.split_whitespace().any(|word| word == "open")
}

#[tokio::test]
async fn the_forms_that_add_an_indexer_are_behind_one_button_and_each_indexers_form_is_closed() {
    let (fleet, visit) = two("ui-indexers-list-first").await;
    let html = page(&fleet, &visit).await;
    let add = opening_tag(&html, "indexer-new");
    assert!(add.starts_with("<details"), "{add}");
    assert!(
        !is_open(add),
        "the add forms are closed while there are indexers"
    );
    let after = html.split("id=\"indexer-new\"").nth(1).unwrap();
    assert!(
        after
            .trim_start_matches('>')
            .trim_start()
            .starts_with("<summary"),
        "the button is the first thing in the box"
    );
    assert!(
        after.contains(">Add indexer</summary>"),
        "the button says what it adds"
    );
    assert!(
        after.contains("id=\"add-preset\"") && after.contains("id=\"add-url\""),
        "both forms are in the page, behind the button"
    );
    assert!(!html.contains("<h2>Add an indexer</h2>"));
    for row in indexers(&html) {
        let edit = row
            .html
            .split("<details class=\"item-edit-box\"")
            .nth(1)
            .unwrap();
        let tag = edit.split('>').next().unwrap();
        assert!(
            !tag.split_whitespace().any(|word| word == "open"),
            "indexer {}'s form is closed: {tag}",
            row.id
        );
        let summary = edit.split("</summary>").next().unwrap();
        assert!(
            summary.contains("<summary") && summary.contains("data-act=\"edit\""),
            "and Edit opens it: {summary}"
        );
    }
}

#[tokio::test]
async fn with_no_indexer_the_add_forms_are_open_and_nothing_says_the_list_is_empty() {
    let (fleet, visit) = start("ui-indexers-none", Vec::new()).await;
    let html = page(&fleet, &visit).await;
    assert!(!html.contains("class=\"empty\""), "{html}");
    assert!(
        is_open(opening_tag(&html, "indexer-new")),
        "a first run has nothing to list, so the forms to add are the page"
    );
    assert!(indexers(&html).is_empty());
}

fn stat(label: &str, value: &str, warn: &str) -> support::markup::Stat {
    support::markup::Stat {
        label: label.to_owned(),
        value: value.to_owned(),
        warn: warn.to_owned(),
    }
}

#[tokio::test]
async fn an_indexer_that_is_held_says_so_with_its_last_error_and_a_test_lifts_it() {
    let (fleet, visit) = start(
        "ui-indexers-held",
        vec![
            Spec::new(1, "Alpha", 1001),
            Spec::new(2, "Beta", 1002).faults(IndexerFaults {
                rate_limit: Some(600),
                ..IndexerFaults::default()
            }),
        ],
    )
    .await;
    fleet
        .stack
        .serve
        .send(&visit.htmx_get("/search?type=search&q="))
        .await;
    let html = page(&fleet, &visit).await;
    assert_eq!(row(&html, 1).status, "Working");
    let held = row(&html, 2);
    assert_eq!(held.status, "Limit reached", "{}", held.html);
    assert!(held.html.contains("chip--wait"), "{}", held.html);
    assert_eq!(
        unescape(&held.error),
        "The indexer says its request limit is reached. fusenet asks it again in 10 minutes.",
        "the indexer's own limit is told apart from a failure"
    );

    let response = act(&fleet, &visit, "/settings/indexers/2/test", &[]).await;
    assert_eq!(response.status, 200, "{}", response.text());
    let tested = row(&response.text(), 2);
    assert!(
        tested.html.contains("failed"),
        "it still limits us, and the test says so: {}",
        tested.html
    );

    fleet.indexer(2).set_faults(IndexerFaults::default());
    let response = act(&fleet, &visit, "/settings/indexers/2/test", &[]).await;
    let tested = row(&response.text(), 2);
    assert_eq!(tested.status, "Working", "{}", tested.html);
    assert!(
        support::markup::field(&tested.html, "result") == "Test passed.",
        "{}",
        tested.html
    );
    let html = page(&fleet, &visit).await;
    assert_eq!(row(&html, 2).status, "Working", "the hold is gone for good");
}

#[tokio::test]
async fn a_test_with_the_search_limit_used_up_says_the_key_was_not_tried() {
    let (fleet, visit) = start(
        "ui-indexers-test-untried",
        vec![Spec::new(1, "Alpha", 1001).config("query_limit = 1\nlimits_unit = \"day\"")],
    )
    .await;
    let response = act(&fleet, &visit, "/settings/indexers/1/test", &[]).await;
    assert_eq!(response.status, 200, "{}", response.text());
    let tested = row(&response.text(), 1);
    assert_eq!(
        support::markup::field(&tested.html, "result"),
        "Test passed.",
        "{}",
        tested.html
    );
    assert_eq!(fleet.searches(1).len(), 1, "the test tried the key");

    let response = act(&fleet, &visit, "/settings/indexers/1/test", &[]).await;
    assert_eq!(response.status, 200, "{}", response.text());
    let tested = row(&response.text(), 1);
    assert_eq!(
        unescape(&support::markup::field(&tested.html, "result")),
        "The key was not tried: your limit of 1 search a day is used up.",
        "{}",
        tested.html
    );
    assert_eq!(fleet.searches(1).len(), 1, "no search past the limit");
}

#[tokio::test]
async fn a_test_tries_the_key_with_a_search_the_caps_offer() {
    let mut caps = fusenet_testserver::full_caps();
    caps.searching.search.available = false;
    caps.searching.tv.available = false;
    let (fleet, visit) = start(
        "ui-indexers-test-caps",
        vec![Spec::new(1, "Alpha", 1001).caps(caps)],
    )
    .await;
    let response = act(&fleet, &visit, "/settings/indexers/1/test", &[]).await;
    assert_eq!(response.status, 200, "{}", response.text());
    let tested = row(&response.text(), 1);
    assert_eq!(
        support::markup::field(&tested.html, "result"),
        "Test passed.",
        "{}",
        tested.html
    );
    let kinds: Vec<_> = fleet
        .searches(1)
        .into_iter()
        .map(|seen| seen.kind)
        .collect();
    assert_eq!(
        kinds,
        [fusenet_testserver::SeenKind::Search(
            fusenet_newznab::Function::Movie
        )],
        "the first search function the caps offer"
    );
}

#[tokio::test]
async fn an_indexer_whose_key_is_refused_says_so_until_it_is_tested_again() {
    let (fleet, visit) = two("ui-indexers-auth").await;
    fleet.indexer(1).set_faults(IndexerFaults {
        error: Some(ErrorReply {
            status: 200,
            code: 100,
            description: "Incorrect user credentials".to_owned(),
        }),
        ..IndexerFaults::default()
    });
    let response = act(&fleet, &visit, "/settings/indexers/1/test", &[]).await;
    let tested = row(&response.text(), 1);
    assert_eq!(tested.status, "Key refused", "{}", tested.html);
    assert_eq!(tested.error, "The API key was refused.", "{}", tested.html);
    assert_eq!(
        support::markup::field(&tested.html, "result"),
        "Test failed.",
        "the row says why once: {}",
        tested.html
    );
    fleet.indexer(1).set_faults(IndexerFaults::default());
    let html = page(&fleet, &visit).await;
    assert_eq!(
        row(&html, 1).status,
        "Key refused",
        "only an edit or a test lifts it"
    );
    let response = act(&fleet, &visit, "/settings/indexers/1/test", &[]).await;
    assert_eq!(row(&response.text(), 1).status, "Working");
}

/// What a page shows that is library text, an OS error or a config key, which no person should
/// have to read.
fn assert_no_raw_error(text: &str) {
    for raw in [
        "error sending request",
        "os error",
        "tcp connect error",
        "client error",
    ] {
        assert!(!text.contains(raw), "{raw:?} is shown: {text}");
    }
}

#[tokio::test]
async fn an_indexer_that_answers_with_a_server_error_shows_its_own_words_and_is_failing() {
    let (fleet, visit) = start(
        "ui-indexers-500",
        vec![
            Spec::new(1, "Alpha", 1001),
            Spec::new(2, "Beta", 1002).faults(IndexerFaults {
                error: Some(ErrorReply {
                    status: 500,
                    code: 900,
                    description: "Internal error, the database is down".to_owned(),
                }),
                ..IndexerFaults::default()
            }),
        ],
    )
    .await;
    fleet
        .stack
        .serve
        .send(&visit.htmx_get("/search?type=search&q="))
        .await;
    let html = page(&fleet, &visit).await;
    let held = row(&html, 2);
    assert_eq!(held.status, "Failing", "{}", held.html);
    assert!(held.html.contains("chip--bad"), "{}", held.html);
    assert_eq!(
        unescape(&held.error),
        "The indexer answered with an error: Internal error, the database is down. \
         fusenet asks it again in 5 minutes."
    );
    assert_no_raw_error(&html);

    let response = act(&fleet, &visit, "/settings/indexers/2/test", &[]).await;
    let tested = row(&response.text(), 2);
    assert!(
        unescape(&tested.error).starts_with(
            "The indexer answered with an error: Internal error, the database is down."
        ),
        "the test says what the indexer said, not that it did not answer: {}",
        tested.html
    );
    assert_eq!(
        support::markup::field(&tested.html, "result"),
        "Test failed.",
        "the error is on the row once: {}",
        tested.html
    );
}

#[tokio::test]
async fn an_indexer_that_nothing_answers_at_says_so_in_plain_words_on_every_page() {
    let closed = support::ClosedPort::new();
    let port = closed.port;
    let fleet = Fleet::start_with(
        "ui-indexers-refused",
        vec![Spec::new(1, "Alpha", 1001)],
        Make {
            downloads: format!(
                "\n[[indexer]]\nid = 9\nname = \"Dead\"\nurl = \"http://127.0.0.1:{port}\"\n\
                 api_key = \"dead-key-0123456789abcdef\"\nallow_private = true\n"
            ),
            ..Make::default()
        },
    )
    .await;
    set_password(&fleet.stack);
    let visit = Visit::of(&fleet.stack).await;
    let nothing = format!("Nothing answers at 127.0.0.1:{port}.");

    let response = act(&fleet, &visit, "/settings/indexers/9/test", &[]).await;
    assert_eq!(response.status, 200, "{}", response.text());
    let tested = row(&response.text(), 9);
    assert!(
        unescape(&tested.error).starts_with(&nothing),
        "{}",
        tested.html
    );
    assert_eq!(
        support::markup::field(&tested.html, "result"),
        "Test failed."
    );
    assert_eq!(tested.status, "Failing", "{}", tested.html);
    assert_no_raw_error(&response.text());

    let html = page(&fleet, &visit).await;
    assert_eq!(
        unescape(&row(&html, 9).error),
        format!("{nothing} fusenet asks it again in 5 minutes.")
    );
    assert_no_raw_error(&html);

    let found = fleet
        .stack
        .serve
        .send(&visit.htmx_get("/search?type=search&q="))
        .await
        .text();
    let notes = notes(&found);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert_eq!(
        unescape(&notes[0].1),
        format!("Dead is failing: {nothing} fusenet tries again in 5 minutes."),
        "a failure is not called a request limit"
    );
    assert_no_raw_error(&found);
}

#[tokio::test]
async fn an_indexer_whose_own_search_limit_is_used_up_says_limit_reached_and_when_the_next_may_go()
{
    let (fleet, visit) = start(
        "ui-indexers-own-limit",
        vec![Spec::new(1, "Alpha", 1001).config("query_limit = 2\nlimits_unit = \"hour\"")],
    )
    .await;
    for query in ["a", "b", "c"] {
        fleet
            .stack
            .serve
            .send(&visit.htmx_get(&format!("/search?type=search&q={query}")))
            .await;
    }
    assert_eq!(fleet.searches(1).len(), 2, "the third was not asked");
    let html = page(&fleet, &visit).await;
    let full = row(&html, 1);
    assert_eq!(full.status, "Limit reached", "{}", full.html);
    assert!(full.html.contains("chip--wait"), "{}", full.html);
    assert_eq!(full.stats[0].label, "Searches, last hour");
    assert_eq!(full.stats[0].value, "2 of 2");
    assert!(
        full.stats[0].warn.starts_with("resets in "),
        "the wait is said in the warning colour: {:?}",
        full.stats[0]
    );
    assert!(full.html.contains("stat-warn"), "{}", full.html);
    assert_eq!(
        full.stats[1],
        stat("Grabs, last hour", "0", ""),
        "an hourly limit says so on both counts, and a count with no limit has no warning"
    );
    assert!(
        full.stats
            .iter()
            .all(|stat| !stat.value.contains("no limit")),
        "{:?}",
        full.stats
    );
}

#[tokio::test]
async fn a_test_that_finds_no_api_at_the_path_leaves_test_failed_and_no_hold() {
    let (fleet, visit) = start(
        "ui-indexers-404",
        vec![Spec::new(1, "Alpha", 1001).config("api_path = \"/nope\"")],
    )
    .await;
    let response = act(&fleet, &visit, "/settings/indexers/1/test", &[]).await;
    assert_eq!(response.status, 200, "{}", response.text());
    let tested = row(&response.text(), 1);
    assert_eq!(tested.status, "Test failed", "{}", tested.html);
    assert!(tested.html.contains("chip--bad"), "{}", tested.html);
    assert!(
        unescape(&tested.error).contains("Check the API path"),
        "{}",
        tested.html
    );
    let html = page(&fleet, &visit).await;
    assert_eq!(
        row(&html, 1).status,
        "Test failed",
        "it stays until a test passes"
    );
}

#[tokio::test]
async fn an_indexer_whose_path_is_not_found_is_tested_once_and_its_answer_does_not_test_again() {
    let (fleet, visit) = start(
        "ui-indexers-no-loop",
        vec![Spec::new(1, "Alpha", 1001).config("api_path = \"/missing\"")],
    )
    .await;
    let load = "hx-trigger=\"load\"";
    let html = page(&fleet, &visit).await;
    assert!(
        row(&html, 1).html.contains(load),
        "an indexer never tested is tested when the page loads: {}",
        row(&html, 1).html
    );

    let response = act(&fleet, &visit, "/settings/indexers/1/test", &[]).await;
    assert_eq!(response.status, 200, "{}", response.text());
    let tested = row(&response.text(), 1);
    assert!(
        tested.html.contains("Test failed"),
        "the answer says it failed: {}",
        tested.html
    );
    assert!(
        !tested.html.contains(load),
        "an answer that tests again makes the page test for ever: {}",
        tested.html
    );
    assert_eq!(
        fleet.indexer(1).requests().len(),
        1,
        "one test, one request"
    );
}

#[tokio::test]
async fn an_indexer_added_by_its_address_is_written_to_the_file_and_works_at_once() {
    let (fleet, visit) = two("ui-indexers-add").await;
    let (server, key) = extra_indexer(&fleet, "Delta", 1004).await;
    let before = config(&fleet);
    let response = act(
        &fleet,
        &visit,
        "/settings/indexers/add",
        &[
            ("name", "Delta"),
            ("url", &server.url()),
            ("api_path", "/api"),
            ("api_key", &key),
            ("allow_private", "on"),
        ],
    )
    .await;
    assert_eq!(response.status, 200, "{}", response.text());
    let panel = response.text();
    assert!(!panel.contains(&key), "the answer never shows the key");
    assert!(
        !is_open(opening_tag(&panel, "indexer-new")),
        "the forms close once an indexer is added: the list shows it"
    );
    let added = row(&panel, 3);
    assert_eq!(added.name, "Delta");
    assert_eq!(added.status, "Working", "it was tested before it was added");
    assert!(
        unescape(&support::markup::field(&added.html, "result")).starts_with("Added."),
        "and its row says what was added: {}",
        added.html
    );

    let after = config(&fleet);
    let table = table_of(&after, 3);
    assert!(has_line(&table, "name = \"Delta\""), "{table:?}");
    assert!(
        has_line(&table, &format!("url = \"{}\"", server.url())),
        "{table:?}"
    );
    assert!(
        has_line(&table, &format!("api_key = \"{key}\"")),
        "{table:?}"
    );
    assert!(has_line(&table, "allow_private = true"), "{table:?}");
    let mut kept = after.lines();
    for line in before.lines().filter(|line| !line.trim().is_empty()) {
        assert!(
            kept.any(|have| have == line),
            "the edit lost or moved: {line}"
        );
    }

    let found = fleet
        .stack
        .serve
        .send(&visit.htmx_get("/search?type=search&q=Delta"))
        .await
        .text();
    assert_eq!(
        results(&found).len(),
        3,
        "searched at once, with no restart: {found}"
    );
    let feed = fleet.get("/3/api?t=search").await;
    assert_eq!(
        feed.status,
        200,
        "the per-indexer feed answers: {}",
        feed.text()
    );

    let response = act(&fleet, &visit, "/settings/indexers/3/test", &[]).await;
    let tested = row(&response.text(), 3);
    assert_eq!(tested.status, "Working", "{}", tested.html);
}

#[tokio::test]
async fn an_indexer_added_from_a_preset_takes_its_address_and_is_not_allowed_private_addresses() {
    let (fleet, visit) = two("ui-indexers-preset").await;
    let response = act(
        &fleet,
        &visit,
        "/settings/indexers/add",
        &[
            ("preset", "NZBgeek"),
            ("api_key", "k-1234567890abcdef"),
            ("anyway", "1"),
        ],
    )
    .await;
    assert_eq!(response.status, 200, "{}", response.text());
    let table = table_of(&config(&fleet), 3);
    assert!(has_line(&table, "name = \"NZBgeek\""), "{table:?}");
    assert!(
        has_line(&table, "url = \"https://api.nzbgeek.info\""),
        "{table:?}"
    );
    assert!(!has_line(&table, "allow_private = true"), "{table:?}");
    assert!(!response.text().contains("k-1234567890abcdef"));

    let response = act(
        &fleet,
        &visit,
        "/settings/indexers/add",
        &[
            ("preset", "Tabula Rasa"),
            ("api_key", "k-2"),
            ("anyway", "1"),
        ],
    )
    .await;
    assert_eq!(response.status, 200);
    let table = table_of(&config(&fleet), 4);
    assert!(has_line(&table, "api_path = \"/api/v1/api\""), "{table:?}");

    let response = act(
        &fleet,
        &visit,
        "/settings/indexers/add",
        &[("preset", "Nonesuch"), ("api_key", "k")],
    )
    .await;
    assert_eq!(response.status, 422, "{}", response.text());
    assert!(response.text().contains("preset"), "{}", response.text());
    let html = page(&fleet, &visit).await;
    assert!(
        html.contains("<option value=\"NZBgeek\""),
        "the form lists the presets"
    );
    assert!(html.contains("<option value=\"Tabula Rasa\""));
}

async fn add_delta(
    fleet: &Fleet,
    visit: &Visit,
    server: &IndexerServer,
    key: &str,
    name: &str,
) -> Resp {
    act(
        fleet,
        visit,
        "/settings/indexers/add",
        &[
            ("name", name),
            ("url", &server.url()),
            ("api_key", key),
            ("allow_private", "on"),
        ],
    )
    .await
}

#[tokio::test]
async fn an_id_that_was_used_is_never_given_to_another_indexer() {
    let (fleet, visit) = two("ui-indexers-ids").await;
    let (server, key) = extra_indexer(&fleet, "Delta", 1004).await;
    assert_eq!(
        add_delta(&fleet, &visit, &server, &key, "Third")
            .await
            .status,
        200
    );
    assert!(has_line(&table_of(&config(&fleet), 3), "name = \"Third\""));
    let response = act(&fleet, &visit, "/settings/indexers/3/delete", &[]).await;
    assert_eq!(response.status, 200, "{}", response.text());
    assert!(!response.text().contains("indexer-3"), "the row is gone");
    assert_eq!(tables(&config(&fleet)).len(), 2);
    assert_eq!(
        add_delta(&fleet, &visit, &server, &key, "Fourth")
            .await
            .status,
        200
    );
    let config = config(&fleet);
    assert!(
        has_line(&table_of(&config, 4), "name = \"Fourth\""),
        "3 is not given again:\n{config}"
    );
    assert!(
        !tables(&config)
            .iter()
            .any(|lines| has_line(lines, "id = 3"))
    );
    let feed = fleet.get("/3/api?t=search").await;
    assert_ne!(feed.status, 200, "a deleted indexer's feed is gone at once");
}

/// The form of an indexer's edit, as the page sends it.
fn edit_form<'a>(url: &'a str, key: &'a str) -> Vec<(&'a str, &'a str)> {
    vec![
        ("name", "Renamed"),
        ("url", url),
        ("api_path", "/api"),
        ("api_key", key),
        ("priority", "5"),
        ("query_limit", "50"),
        ("grab_limit", ""),
        ("limits_unit", "hour"),
        ("allow_private", "on"),
    ]
}

#[tokio::test]
async fn an_edit_changes_the_table_keeps_the_key_and_applies_at_once() {
    let (fleet, visit) = two("ui-indexers-edit").await;
    let before = config(&fleet);
    let url = fleet.indexer(2).url();
    let response = act(
        &fleet,
        &visit,
        "/settings/indexers/2/save",
        &edit_form(&url, MASK),
    )
    .await;
    assert_eq!(response.status, 200, "{}", response.text());
    let panel = response.text();
    assert_eq!(row(&panel, 2).name, "Renamed");
    assert!(
        row(&panel, 2).stats[0].value.ends_with(" of 50"),
        "{:?}",
        row(&panel, 2).stats
    );
    let table = table_of(&config(&fleet), 2);
    assert!(has_line(&table, "name = \"Renamed\""), "{table:?}");
    assert!(has_line(&table, "priority = 5"), "{table:?}");
    assert!(has_line(&table, "query_limit = 50"), "{table:?}");
    assert!(
        !has_key(&table, "grab_limit"),
        "an empty field is no limit: {table:?}"
    );
    assert!(has_line(&table, "limits_unit = \"hour\""), "{table:?}");
    assert!(
        has_line(&table, &format!("api_key = \"{}\"", fleet.spec(2).key())),
        "the mask keeps the key"
    );
    assert_eq!(
        table_of(&config(&fleet), 1),
        table_of(&before, 1),
        "the other indexer is as it was"
    );
    let found = fleet
        .stack
        .serve
        .send(&visit.htmx_get("/search?type=search&q=Beta"))
        .await
        .text();
    assert_eq!(results(&found).len(), 5, "still searched with its key");

    // The blank field keeps the key too; a key typed replaces it, and is used from the next
    // request on.
    assert_eq!(
        act(
            &fleet,
            &visit,
            "/settings/indexers/2/save",
            &edit_form(&url, "")
        )
        .await
        .status,
        200
    );
    assert!(has_line(
        &table_of(&config(&fleet), 2),
        &format!("api_key = \"{}\"", fleet.spec(2).key())
    ));

    let typed = "a-new-key-0123456789";
    let response = act(
        &fleet,
        &visit,
        "/settings/indexers/2/save",
        &edit_form(&url, typed),
    )
    .await;
    assert_eq!(response.status, 200);
    assert!(!response.text().contains(typed), "a key is never shown");
    assert!(has_line(
        &table_of(&config(&fleet), 2),
        &format!("api_key = \"{typed}\"")
    ));
    let found = fleet
        .stack
        .serve
        .send(&visit.htmx_get("/search?type=search&q=S01E02&indexer=2"))
        .await
        .text();
    let named = notes(&found);
    assert_eq!(
        named.len(),
        1,
        "the indexer was asked with the new key and refused it: {found}"
    );
    assert_eq!(
        unescape(&named[0].1),
        "Renamed refused the API key.",
        "{named:?}"
    );
    let html = page(&fleet, &visit).await;
    assert_eq!(row(&html, 2).status, "Key refused");
}

#[tokio::test]
async fn a_private_address_is_refused_until_the_indexer_is_allowed_it_and_the_page_warns() {
    let (fleet, visit) = two("ui-indexers-private").await;
    let html = page(&fleet, &visit).await;
    assert!(html.contains("Allow private address"), "{html}");
    assert!(
        html.contains("your own network"),
        "the warning says what ticking it lets the indexer reach"
    );
    let url = fleet.indexer(1).url();
    let off = [
        ("name", "Fake 1"),
        ("url", url.as_str()),
        ("api_path", "/api"),
        ("api_key", MASK),
        ("priority", "25"),
        ("limits_unit", "day"),
    ];
    let response = act(&fleet, &visit, "/settings/indexers/1/save", &off).await;
    assert_eq!(response.status, 200, "{}", response.text());
    assert!(!has_line(
        &table_of(&config(&fleet), 1),
        "allow_private = true"
    ));
    let response = act(&fleet, &visit, "/settings/indexers/1/test", &[]).await;
    let tested = row(&response.text(), 1);
    assert!(tested.html.contains("failed"), "{}", tested.html);
    assert!(
        tested.html.to_lowercase().contains("private"),
        "the test says why: {}",
        tested.html
    );
    let mut on = off.to_vec();
    on.push(("allow_private", "on"));
    assert_eq!(
        act(&fleet, &visit, "/settings/indexers/1/save", &on)
            .await
            .status,
        200
    );
    let response = act(&fleet, &visit, "/settings/indexers/1/test", &[]).await;
    assert_eq!(row(&response.text(), 1).status, "Working");
}

#[tokio::test]
async fn a_key_that_lives_in_the_environment_is_shown_as_such_and_an_edit_of_it_is_refused() {
    let key = "envkey-0123456789abcdef0123456789abcdef";
    let server = IndexerServer::start(IndexerConfig::new(key, Vec::new()))
        .await
        .unwrap();
    let stack = Stack::start(
        "ui-indexers-env",
        Make {
            files: vec![("a.bin", 3000)],
            part_size: 1000,
            downloads: format!(
                "\n[[indexer]]\nid = 1\nname = \"Env\"\nurl = \"{}\"\napi_key_env = \"IDX_KEY\"\nallow_private = true\n",
                server.url()
            ),
            env: vec![("IDX_KEY".to_owned(), key.to_owned())],
            ..Make::default()
        },
    )
    .await;
    set_password(&stack);
    let visit = Visit::of(&stack).await;
    let html = stack
        .serve
        .send(&visit.get("/settings/indexers"))
        .await
        .text();
    assert!(!html.contains(key));
    let found = row(&html, 1);
    assert!(
        found
            .html
            .contains("From the environment variable IDX_KEY. Change it there."),
        "the row says where the key is, in Settings' words: {}",
        found.html
    );
    assert!(
        found.html.contains("disabled"),
        "its field cannot be typed in"
    );
    let url = server.url();
    let before = std::fs::read_to_string(&stack.serve.config).unwrap();
    let send = |fields: Vec<(&'static str, String)>| {
        let stack = &stack;
        let visit = &visit;
        async move {
            let fields: Vec<(&str, &str)> = fields.iter().map(|(k, v)| (*k, v.as_str())).collect();
            stack
                .serve
                .send(&visit.htmx(stack, "/settings/indexers/1/save").form(&fields))
                .await
        }
    };
    let base = vec![
        ("name", "Env".to_owned()),
        ("url", url.clone()),
        ("api_path", "/api".to_owned()),
        ("priority", "7".to_owned()),
        ("limits_unit", "day".to_owned()),
        ("allow_private", "on".to_owned()),
    ];
    let mut typed = base.clone();
    typed.push(("api_key", "something-else-0123".to_owned()));
    let response = send(typed).await;
    assert_eq!(response.status, 422, "{}", response.text());
    assert!(
        response.text().contains("environment"),
        "{}",
        response.text()
    );
    assert_eq!(
        std::fs::read_to_string(&stack.serve.config).unwrap(),
        before,
        "nothing was written"
    );
    let mut masked = base;
    masked.push(("api_key", MASK.to_owned()));
    assert_eq!(
        send(masked).await.status,
        200,
        "the rest of the indexer can be edited"
    );
    let after = std::fs::read_to_string(&stack.serve.config).unwrap();
    assert!(after.contains("api_key_env = \"IDX_KEY\""), "{after}");
    assert!(after.contains("priority = 7"));
    assert!(!after.contains(key));

    // A variable that is not set. A reload refuses such a file, and a start takes it.
    let mut stack = stack;
    std::fs::write(
        &stack.serve.config,
        format!(
            "{after}\n[[indexer]]\nid = 2\nname = \"Unset\"\nurl = \"{url}\"\napi_key_env = \"IDX_KEY_NEVER_SET\"\nallow_private = true\n"
        ),
    )
    .unwrap();
    stack.serve.stop().await;
    stack.serve.restart().await;
    let visit = Visit::of(&stack).await;
    let html = stack
        .serve
        .send(&visit.get("/settings/indexers"))
        .await
        .text();
    let unset = row(&html, 2);
    assert!(
        unset.html.contains("IDX_KEY_NEVER_SET is not set."),
        "a variable that is not set is said as Settings says it: {}",
        unset.html
    );
    assert!(
        !unset.html.contains("From the environment variable"),
        "{}",
        unset.html
    );
}

#[tokio::test]
async fn an_indexer_whose_key_is_in_the_environment_is_moved_in_the_config_file_and_the_page_says_so()
 {
    let key = "envkey-0123456789abcdef0123456789abcdef";
    let server = IndexerServer::start(IndexerConfig::new(key, Vec::new()))
        .await
        .unwrap();
    let elsewhere = IndexerServer::start(IndexerConfig::new(key, Vec::new()))
        .await
        .unwrap();
    let stack = Stack::start(
        "ui-indexers-env-move",
        Make {
            files: vec![("a.bin", 3000)],
            part_size: 1000,
            downloads: format!(
                "\n[[indexer]]\nid = 1\nname = \"Env\"\nurl = \"{}\"\napi_key_env = \"IDX_KEY\"\nallow_private = true\n",
                server.url()
            ),
            env: vec![("IDX_KEY".to_owned(), key.to_owned())],
            ..Make::default()
        },
    )
    .await;
    set_password(&stack);
    let visit = Visit::of(&stack).await;
    let before = std::fs::read_to_string(&stack.serve.config).unwrap();
    let moved = elsewhere.url();
    let response = stack
        .serve
        .send(
            &visit
                .htmx(&stack, "/settings/indexers/1/save")
                .form(&edit_form(&moved, MASK)),
        )
        .await;
    assert_eq!(response.status, 422, "{}", response.text());
    assert!(
        unescape(&response.text()).contains(
            "This API key comes from the environment variable IDX_KEY, so the address is changed in the config file."
        ),
        "{}",
        response.text()
    );
    assert_eq!(
        std::fs::read_to_string(&stack.serve.config).unwrap(),
        before,
        "nothing was written"
    );
    assert!(
        elsewhere.requests().is_empty(),
        "the other address heard nothing"
    );
}

#[tokio::test]
async fn an_indexer_that_is_off_is_not_asked_and_one_that_is_on_again_is() {
    let (fleet, visit) = two("ui-indexers-enable").await;
    let response = act(&fleet, &visit, "/settings/indexers/2/disable", &[]).await;
    assert_eq!(response.status, 200, "{}", response.text());
    assert_eq!(row(&response.text(), 2).status, "Off");
    assert!(has_line(&table_of(&config(&fleet), 2), "enabled = false"));
    let found = fleet
        .stack
        .serve
        .send(&visit.htmx_get("/search?type=search&q="))
        .await
        .text();
    assert!(results(&found).iter().all(|r| r.indexer == "Fake 1"));
    assert!(
        fleet.searches(2).is_empty(),
        "an indexer that is off is asked nothing"
    );
    let response = act(&fleet, &visit, "/settings/indexers/2/enable", &[]).await;
    assert_ne!(row(&response.text(), 2).status, "Off");
    assert!(!has_line(&table_of(&config(&fleet), 2), "enabled = false"));
    let found = fleet
        .stack
        .serve
        .send(&visit.htmx_get("/search?type=search&q=Beta"))
        .await
        .text();
    assert_eq!(results(&found).len(), 5);
}

#[tokio::test]
async fn what_is_wrong_is_said_in_a_sentence_and_nothing_is_written() {
    let (fleet, visit) = two("ui-indexers-invalid").await;
    let before = config(&fleet);
    let url = fleet.indexer(1).url();
    let good = [
        ("name", "Fake 1"),
        ("url", url.as_str()),
        ("api_path", "/api"),
        ("api_key", MASK),
        ("priority", "25"),
        ("limits_unit", "day"),
        ("allow_private", "on"),
    ];
    let with = |name: &'static str, value: &'static str| {
        let mut fields: Vec<(&str, &str)> =
            good.iter().filter(|(k, _)| *k != name).copied().collect();
        fields.push((name, value));
        fields
    };
    for (path, fields, wanted) in [
        (
            "/settings/indexers/1/save",
            with("priority", "0"),
            "riority",
        ),
        (
            "/settings/indexers/1/save",
            with("priority", "51"),
            "riority",
        ),
        (
            "/settings/indexers/1/save",
            with("priority", "high"),
            "riority",
        ),
        (
            "/settings/indexers/1/save",
            with("query_limit", "0"),
            "imit",
        ),
        (
            "/settings/indexers/1/save",
            with("query_limit", "-3"),
            "imit",
        ),
        (
            "/settings/indexers/1/save",
            with("grab_limit", "many"),
            "imit",
        ),
        (
            "/settings/indexers/1/save",
            with("limits_unit", "week"),
            "nit",
        ),
        ("/settings/indexers/1/save", with("name", "  "), "ame"),
        (
            "/settings/indexers/1/save",
            with("url", "not a url"),
            "ddress",
        ),
        (
            "/settings/indexers/1/save",
            with("url", "ftp://x.example/"),
            "ddress",
        ),
        ("/settings/indexers/1/save", with("api_path", "api"), "path"),
        (
            "/settings/indexers/1/save",
            with("api_path", "/api?x=1"),
            "path",
        ),
        (
            "/settings/indexers/add",
            vec![("name", "X"), ("url", "nonsense"), ("api_key", "k")],
            "ddress",
        ),
        (
            "/settings/indexers/add",
            vec![("name", ""), ("url", "http://x.example"), ("api_key", "k")],
            "ame",
        ),
        (
            "/settings/indexers/add",
            vec![("name", "X"), ("url", "http://x.example"), ("api_key", "")],
            "key",
        ),
        ("/settings/indexers/add", vec![], "ame"),
    ] {
        let response = act(&fleet, &visit, path, &fields).await;
        assert_eq!(
            response.status,
            422,
            "{path} {fields:?}: {}",
            response.text()
        );
        assert!(
            response.text().contains(wanted),
            "{path} {fields:?}: {}",
            response.text()
        );
        assert_eq!(config(&fleet), before, "{path} {fields:?} wrote");
    }
}

#[tokio::test]
async fn an_indexer_that_is_not_there_is_not_found() {
    let (fleet, visit) = two("ui-indexers-missing").await;
    for path in [
        "/settings/indexers/0/test",
        "/settings/indexers/1000/test",
        "/settings/indexers/abc/test",
        "/settings/indexers/1/explode",
        "/settings/indexers/1",
        "/settings/indexers/add/1",
    ] {
        let response = act(&fleet, &visit, path, &[]).await;
        assert_eq!(response.status, 404, "{path}: {}", response.text());
    }
    for path in ["test", "delete", "enable", "disable", "save"] {
        let path = format!("/settings/indexers/99/{path}");
        let response = act(&fleet, &visit, &path, &[]).await;
        assert_eq!(
            (response.status, response.text().as_str()),
            (200, ""),
            "{path}: a row that is gone is swapped for nothing"
        );
    }
    let plain = fleet
        .stack
        .serve
        .send(
            &Req::post("/settings/indexers/99/test")
                .cookie(&visit.session)
                .header("Origin", &format!("http://{}", fleet.stack.serve.addr))
                .header("X-CSRF-Token", &visit.token),
        )
        .await;
    assert_eq!(plain.status, 404, "a plain post is told");
}

#[tokio::test]
async fn every_button_needs_the_visitors_token_and_the_same_site() {
    let (fleet, visit) = two("ui-indexers-csrf").await;
    let origin = format!("http://{}", fleet.stack.serve.addr);
    let other = Visit::another(&fleet.stack, "/settings/indexers").await;
    let before = config(&fleet);
    let url = fleet.indexer(1).url();
    for path in [
        "/settings/indexers/add",
        "/settings/indexers/1/save",
        "/settings/indexers/1/enable",
        "/settings/indexers/1/disable",
        "/settings/indexers/1/delete",
        "/settings/indexers/1/test",
    ] {
        let body = [
            ("name", "Evil"),
            ("url", url.as_str()),
            ("api_key", "k-0123456789"),
            ("preset", ""),
        ];
        let attempts = [
            (
                "no token",
                Req::post(path)
                    .cookie(&visit.session)
                    .header("Origin", &origin),
            ),
            (
                "another visitor's token",
                Req::post(path)
                    .cookie(&visit.session)
                    .header("Origin", &origin)
                    .header("X-CSRF-Token", &other.token),
            ),
            (
                "another site",
                Req::post(path)
                    .cookie(&visit.session)
                    .header("Origin", "http://evil.example")
                    .header("X-CSRF-Token", &visit.token),
            ),
        ];
        for (what, request) in attempts {
            let response = fleet.stack.serve.send(&request.form(&body)).await;
            assert_eq!(response.status, 403, "{path}, {what}: {}", response.text());
        }
        let signed_out = Req::post(path)
            .header("Origin", &origin)
            .header("X-CSRF-Token", &visit.token)
            .form(&body);
        assert_eq!(
            fleet.stack.serve.send(&signed_out).await.status,
            303,
            "{path}"
        );
    }
    assert_eq!(config(&fleet), before, "none of them wrote");
    assert!(fleet.searches(1).is_empty());
}

#[tokio::test]
async fn names_and_errors_that_hold_markup_or_quotes_are_text_and_the_file_stays_valid() {
    let (fleet, visit) = two("ui-indexers-hostile").await;
    let mut servers = Vec::new();
    for name in [HOSTILE, "a\"b\\c", "line\u{7}bell"] {
        let (server, key) = extra_indexer(&fleet, "Delta", 1004).await;
        let response = act(
            &fleet,
            &visit,
            "/settings/indexers/add",
            &[
                ("name", name),
                ("url", &server.url()),
                ("api_key", &key),
                ("allow_private", "on"),
            ],
        )
        .await;
        if name.contains('\u{7}') {
            assert_eq!(
                response.status,
                422,
                "a control character is refused: {}",
                response.text()
            );
            continue;
        }
        assert_eq!(response.status, 200, "{name}: {}", response.text());
        let text = response.text();
        assert!(!text.contains("<img"), "{text}");
        let id = tables(&config(&fleet)).len() as u16;
        assert_eq!(unescape(&row(&text, id).name), name);
        servers.push(server);
    }
    let html = page(&fleet, &visit).await;
    assert!(html.contains(HOSTILE_ESCAPED));
    assert!(!html.contains("<img"));
    // The server read its own file again and is running on it.
    let found = fleet
        .stack
        .serve
        .send(&visit.htmx_get("/search?type=search&q=Delta"))
        .await;
    assert_eq!(results(&found.text()).len(), 3);

    fleet.indexer(1).set_faults(IndexerFaults {
        error: Some(ErrorReply {
            status: 500,
            code: 900,
            description: HOSTILE.to_owned(),
        }),
        ..IndexerFaults::default()
    });
    let response = act(&fleet, &visit, "/settings/indexers/1/test", &[]).await;
    let text = response.text();
    assert!(text.contains(HOSTILE_ESCAPED), "{text}");
    assert!(!text.contains("<img"));
}

#[tokio::test]
async fn no_page_or_answer_of_the_indexers_shows_any_key() {
    let (fleet, visit) = two("ui-indexers-secrets").await;
    let (server, key) = extra_indexer(&fleet, "Delta", 1004).await;
    let mut seen = vec![page(&fleet, &visit).await];
    let url = fleet.indexer(1).url();
    let answers = [
        act(
            &fleet,
            &visit,
            "/settings/indexers/add",
            &[
                ("name", "Delta"),
                ("url", &server.url()),
                ("api_key", &key),
                ("allow_private", "on"),
            ],
        )
        .await,
        act(&fleet, &visit, "/settings/indexers/3/test", &[]).await,
        act(
            &fleet,
            &visit,
            "/settings/indexers/1/save",
            &[
                ("name", "Fake 1"),
                ("url", &url),
                ("api_path", "/api"),
                ("api_key", "typed-0123456789abcdef"),
                ("priority", "25"),
                ("limits_unit", "day"),
                ("allow_private", "on"),
            ],
        )
        .await,
        act(&fleet, &visit, "/settings/indexers/1/test", &[]).await,
        act(&fleet, &visit, "/settings/indexers/1/disable", &[]).await,
    ];
    for answer in &answers {
        seen.push(answer.everything());
    }
    seen.push(page(&fleet, &visit).await);
    let mut keys: Vec<String> = fleet.specs.iter().map(Spec::key).collect();
    keys.push(key);
    keys.push("typed-0123456789abcdef".to_owned());
    for text in &seen {
        for key in &keys {
            assert!(!text.contains(key.as_str()), "a key is on a page: {key}");
        }
    }
    assert!(seen.iter().any(|text| text.contains(MASK)));
}

#[tokio::test]
async fn the_indexers_page_is_for_a_session_only() {
    let (fleet, _visit) = two("ui-indexers-signed-out").await;
    let response = fleet
        .stack
        .serve
        .send(&Req::get("/settings/indexers"))
        .await;
    assert_eq!(response.status, 303);
    assert_eq!(
        response.header("location"),
        Some("/login?next=%2Fsettings%2Findexers")
    );
}

/// The row's group of actions, without the form behind its Edit.
fn actions_of(row: &IndexerRow) -> String {
    let from = row.html.find("class=\"item-actions\"").unwrap();
    let rest = &row.html[from..];
    let (head, tail) = rest.split_once("<form").unwrap();
    let after = tail.split_once("</form>").unwrap().1;
    format!("{head}{}", &after[..after.find("</div>").unwrap()])
}

#[tokio::test]
async fn a_toolbar_over_the_list_adds_and_tests_all_and_a_row_leads_with_edit_and_names_its_priority()
 {
    let (fleet, visit) = two("ui-indexers-toolbar").await;
    let html = page(&fleet, &visit).await;
    let bar = html.find("class=\"indexers-bar\"").expect("a toolbar");
    let list = html.find("id=\"indexers\"").unwrap();
    assert!(bar < list, "the toolbar is above the list");
    let toolbar = &html[bar..list];
    assert!(toolbar.contains("id=\"indexer-new\""), "{toolbar}");
    assert!(toolbar.contains(">Add indexer</summary>"), "{toolbar}");
    assert!(
        toolbar.contains("hx-post=\"/settings/indexers/test-all\"")
            && toolbar.contains("data-busy=\"Testing…\"")
            && toolbar.contains(">Test all</button>"),
        "{toolbar}"
    );
    let alpha = row(&html, 1);
    let actions = actions_of(&alpha);
    let order: Vec<usize> = [
        "data-act=\"test\"",
        "data-act=\"edit\"",
        "data-act=\"disable\"",
    ]
    .iter()
    .map(|part| {
        actions
            .find(part)
            .unwrap_or_else(|| panic!("{part}: {actions}"))
    })
    .collect();
    assert!(
        order.windows(2).all(|pair| pair[0] < pair[1]),
        "Test, Edit, Turn off, as on every list of Settings: {actions}"
    );
    assert!(
        !actions.contains("delete"),
        "Delete lives in the edit form: {actions}"
    );
    assert!(
        alpha.html.contains("data-f=\"priority\">Priority 20<"),
        "{}",
        alpha.html
    );
    assert!(
        row(&html, 2)
            .html
            .contains("data-f=\"priority\">Priority 25<")
    );
    let edit = alpha.html.split("item-edit-box\"").nth(1).unwrap();
    assert!(
        !edit.contains("data-act=\"cancel\"") && !edit.contains(">Cancel<"),
        "Close and Escape cancel: {edit}"
    );
    let form_end = edit.find("</form>").unwrap();
    let last_button = edit[..form_end].rfind("<button").unwrap();
    assert!(
        edit[last_button..form_end].contains("data-act=\"delete\""),
        "Delete is the form's last button: {edit}"
    );
    assert!(
        edit.contains("data-act=\"delete\"")
            && edit.contains("hx-confirm=\"Delete Fake 1? Sonarr, Radarr and Lidarr stop searching it through fusenet.\""),
        "the confirmation names the indexer and who loses it: {edit}"
    );
    assert!(edit.contains("data-busy=\"Deleting…\""));
    for part in ["test", "disable"] {
        assert!(
            actions.contains("hx-target=\"#indexer-1\""),
            "{part} swaps the row by its id: {actions}"
        );
    }
}

#[tokio::test]
async fn a_delete_says_what_it_deleted_and_a_row_that_is_already_gone_goes_quietly() {
    let (fleet, visit) = two("ui-indexers-delete-words").await;
    let response = act(&fleet, &visit, "/settings/indexers/1/delete", &[]).await;
    assert_eq!(response.status, 200, "{}", response.text());
    assert_eq!(response.text(), "");
    let trigger = response.header("hx-trigger").expect("a notice");
    let trigger: serde_json::Value = serde_json::from_str(trigger).unwrap();
    assert_eq!(
        trigger["notice"],
        serde_json::json!({"kind": "ok", "text": "Deleted Fake 1."})
    );
    for path in [
        "/settings/indexers/1/test",
        "/settings/indexers/1/delete",
        "/settings/indexers/1/disable",
        "/settings/indexers/1/enable",
    ] {
        let response = act(&fleet, &visit, path, &[]).await;
        assert_eq!(
            (
                response.status,
                response.text().as_str(),
                response.header("hx-trigger")
            ),
            (200, "", None),
            "{path}: a row that is gone is taken off the page and nothing is said"
        );
    }
}

#[tokio::test]
async fn test_all_asks_every_indexer_that_is_on_and_answers_the_list_with_each_result() {
    let (fleet, visit) = start(
        "ui-indexers-test-all",
        vec![
            Spec::new(1, "Alpha", 1001),
            Spec::new(2, "Beta", 1002).faults(IndexerFaults {
                error: Some(ErrorReply {
                    status: 500,
                    code: 900,
                    description: "Internal error, the database is down".to_owned(),
                }),
                ..IndexerFaults::default()
            }),
            Spec::new(3, "Gamma", 1003).config("enabled = false"),
        ],
    )
    .await;
    let response = act(&fleet, &visit, "/settings/indexers/test-all", &[]).await;
    assert_eq!(response.status, 200, "{}", response.text());
    let html = response.text();
    let rows = indexers(&html);
    assert_eq!(rows.len(), 3, "the whole list comes back");
    assert_eq!(row_result(&html, 1), "Test passed.", "{html}");
    assert_eq!(row_result(&html, 2), "Test failed.", "{html}");
    assert!(
        !rows[2].html.contains("data-f=\"result\""),
        "an indexer that is off is not asked"
    );
    assert_eq!(fleet.indexer(3).requests().len(), 0);
    let trigger: serde_json::Value =
        serde_json::from_str(response.header("hx-trigger").unwrap()).unwrap();
    assert_eq!(
        trigger["notice"]["text"],
        "Tested 2 indexers: 1 working, 1 failed."
    );
    assert!(
        !html.contains("hx-trigger=\"load\""),
        "an answer never tests by itself"
    );
}

fn row_result(html: &str, id: u16) -> String {
    let row = row(html, id);
    support::markup::field(&row.html, "result")
}

#[tokio::test]
async fn the_refresh_of_the_list_never_tests_an_indexer_that_nobody_has_asked() {
    let (fleet, visit) = two("ui-indexers-refresh").await;
    let plain = page(&fleet, &visit).await;
    assert!(
        plain.contains("hx-trigger=\"load\""),
        "the page tests a new indexer once, as it always did"
    );
    let refreshed = fleet
        .stack
        .serve
        .send(&visit.get("/settings/indexers").header("HX-Request", "true"))
        .await
        .text();
    assert_eq!(indexers(&refreshed).len(), 2);
    assert!(!refreshed.contains("hx-trigger=\"load\""), "{refreshed}");
}

fn address_form<'a>(url: &'a str, key: &'a str, name: &'a str) -> Vec<(&'a str, &'a str)> {
    vec![
        ("form", "add-url"),
        ("name", name),
        ("url", url),
        ("api_path", "/api"),
        ("api_key", key),
        ("allow_private", "on"),
    ]
}

#[tokio::test]
async fn an_indexer_is_tested_before_it_is_added_and_a_failure_keeps_the_form_with_add_anyway() {
    let (fleet, visit) = two("ui-indexers-add-tests").await;
    let (server, key) = extra_indexer(&fleet, "Delta", 1004).await;
    let before = config(&fleet);

    // A wrong path: the test fails, and nothing is written.
    let server_url = server.url();
    let mut wrong = address_form(&server_url, &key, "Delta");
    wrong[3] = ("api_path", "/nope");
    let response = act(&fleet, &visit, "/settings/indexers/add", &wrong).await;
    assert_eq!(response.status, 200, "{}", response.text());
    assert_eq!(response.header("hx-retarget"), Some("#add-url-result"));
    assert_eq!(response.header("hx-reswap"), Some("innerHTML"));
    let said = unescape(&response.text());
    assert!(said.contains("Test failed:"), "{said}");
    assert!(said.contains("Check the API path"), "{said}");
    assert!(said.contains("Add anyway"), "{said}");
    assert!(
        said.contains("hx-vals=") && said.contains("anyway"),
        "the button adds with what the form holds: {said}"
    );
    assert!(!said.contains(&key), "the key is not in the answer");
    assert_eq!(config(&fleet), before, "a failed test writes nothing");

    // Add anyway: it is written, and the page tests it when it shows it.
    let mut anyway = wrong.clone();
    anyway.push(("anyway", "1"));
    let response = act(&fleet, &visit, "/settings/indexers/add", &anyway).await;
    assert_eq!(response.status, 200, "{}", response.text());
    let panel = response.text();
    assert_eq!(row(&panel, 3).name, "Delta");
    assert!(
        !panel.contains("as indexer 3"),
        "an internal number is not for a person: {panel}"
    );
    assert!(has_line(
        &table_of(&config(&fleet), 3),
        "api_path = \"/nope\""
    ));
}

#[tokio::test]
async fn an_indexer_that_answers_is_added_and_its_row_says_so() {
    let (fleet, visit) = two("ui-indexers-add-ok").await;
    let (server, key) = extra_indexer(&fleet, "Delta", 1004).await;
    let response = act(
        &fleet,
        &visit,
        "/settings/indexers/add",
        &address_form(&server.url(), &key, "Delta"),
    )
    .await;
    assert_eq!(response.status, 200, "{}", response.text());
    assert_eq!(
        response.header("hx-retarget"),
        None,
        "the list is the answer"
    );
    let panel = response.text();
    let added = row(&panel, 3);
    assert_eq!(added.status, "Working", "{}", added.html);
    let result = unescape(&support::markup::field(&added.html, "result"));
    assert!(result == "Added. Test passed.", "{result}");
    assert!(!added.html.contains("hx-trigger=\"load\""));
    assert!(!panel.contains("as indexer"), "{panel}");
}

#[tokio::test]
async fn a_private_address_that_is_not_allowed_says_so_in_plain_words_before_anything_is_written() {
    let (fleet, visit) = two("ui-indexers-add-private").await;
    let (server, key) = extra_indexer(&fleet, "Delta", 1004).await;
    let before = config(&fleet);
    let server_url = server.url();
    let mut form = address_form(&server_url, &key, "Delta");
    form.retain(|(name, _)| *name != "allow_private");
    let response = act(&fleet, &visit, "/settings/indexers/add", &form).await;
    let said = unescape(&response.text());
    assert!(
        said.contains("127.0.0.1 is on your own network. Tick Allow private address to reach it."),
        "{said}"
    );
    assert!(!said.contains("allow_private ="), "{said}");
    assert_eq!(config(&fleet), before);
}

#[tokio::test]
async fn a_name_in_use_and_an_address_and_key_in_use_are_refused_on_every_form() {
    let (fleet, visit) = two("ui-indexers-clash").await;
    let url = fleet.indexer(1).url();
    let key = fleet.spec(1).key();
    let before = config(&fleet);

    let response = act(
        &fleet,
        &visit,
        "/settings/indexers/add",
        &address_form(&url, "other-key", "Fake 1"),
    )
    .await;
    assert_eq!(response.status, 422, "{}", response.text());
    assert!(
        unescape(&response.text()).contains("There is already an indexer called Fake 1."),
        "{}",
        response.text()
    );
    let response = act(
        &fleet,
        &visit,
        "/settings/indexers/add",
        &address_form(&url, &key, "Another"),
    )
    .await;
    assert_eq!(response.status, 422, "{}", response.text());
    assert!(
        unescape(&response.text()).contains("Fake 1 already has this address and key."),
        "{}",
        response.text()
    );
    let response = act(
        &fleet,
        &visit,
        "/settings/indexers/add",
        &[
            ("form", "add-preset"),
            ("preset", "NZBgeek"),
            ("api_key", "k"),
            ("anyway", "1"),
        ],
    )
    .await;
    assert_eq!(response.status, 200, "a preset that is not in use is added");
    let response = act(
        &fleet,
        &visit,
        "/settings/indexers/add",
        &[
            ("form", "add-preset"),
            ("preset", "NZBgeek"),
            ("api_key", "k"),
            ("anyway", "1"),
        ],
    )
    .await;
    assert_eq!(response.status, 422, "{}", response.text());
    assert!(
        unescape(&response.text()).contains("There is already an indexer called NZBgeek."),
        "{}",
        response.text()
    );

    // An edit may keep its own name and address, and may not take another's.
    let own = [
        ("name", "Fake 1"),
        ("url", url.as_str()),
        ("api_path", "/api"),
        ("api_key", MASK),
        ("priority", "20"),
        ("limits_unit", "day"),
        ("allow_private", "on"),
    ];
    assert_eq!(
        act(&fleet, &visit, "/settings/indexers/1/save", &own)
            .await
            .status,
        200
    );
    let mut taken = own.to_vec();
    taken[0] = ("name", "Fake 2");
    let response = act(&fleet, &visit, "/settings/indexers/1/save", &taken).await;
    assert_eq!(response.status, 422, "{}", response.text());
    assert!(
        unescape(&response.text()).contains("There is already an indexer called Fake 2."),
        "{}",
        response.text()
    );
    assert!(
        has_line(&table_of(&config(&fleet), 1), "name = \"Fake 1\""),
        "nothing was written"
    );
    assert!(config(&fleet).starts_with(before.trim_end().lines().next().unwrap()));
}

#[tokio::test]
async fn a_bad_value_in_the_edit_form_answers_the_row_with_the_form_open_and_the_message_on_its_field()
 {
    let (fleet, visit) = two("ui-indexers-edit-422").await;
    let url = fleet.indexer(1).url();
    let typed = "a-key-just-pasted-0123456789";
    let bad = [
        ("name", "Fake 1"),
        ("url", url.as_str()),
        ("api_path", "/api"),
        ("api_key", typed),
        ("priority", "99"),
        ("query_limit", "7"),
        ("limits_unit", "day"),
    ];
    let response = act(&fleet, &visit, "/settings/indexers/1/save", &bad).await;
    assert_eq!(response.status, 422, "{}", response.text());
    assert_eq!(response.header("x-fragment"), Some("1"));
    let html = response.text();
    let shown = row(&html, 1);
    let form = shown.html.split("item-edit-box\"").nth(1).unwrap();
    assert!(
        form.split('>')
            .next()
            .unwrap()
            .split_whitespace()
            .any(|word| word == "open"),
        "the form stays open: {form}"
    );
    assert!(
        opening_tag(&shown.html, "priority-1").contains("aria-invalid=\"true\""),
        "the field is marked: {form}"
    );
    assert!(
        unescape(form).contains("Priority is a whole number from 1 to 50."),
        "the sentence is under the field: {form}"
    );
    assert!(
        form.contains("value=\"99\"") && form.contains("value=\"7\""),
        "what was typed is still there: {form}"
    );
    assert_eq!(
        opening_tag(&shown.html, "key-1")
            .matches(&format!("value=\"{typed}\""))
            .count(),
        1,
        "the key too: it is not pasted twice for a typo in the priority"
    );
    assert_eq!(response.header("cache-control"), Some("no-store"));
    assert!(
        !page(&fleet, &visit).await.contains(typed),
        "only the refused answer has it"
    );
    assert!(!fleet.stack.serve.log().contains(typed), "no log has it");
    assert_eq!(
        form.matches("aria-invalid").count(),
        1,
        "only the field at fault is marked"
    );

    let mut spaced = bad;
    spaced[3] = ("api_key", "two words");
    spaced[4] = ("priority", "10");
    let response = act(&fleet, &visit, "/settings/indexers/1/save", &spaced).await;
    assert_eq!(response.status, 422, "{}", response.text());
    assert!(
        opening_tag(&row(&response.text(), 1).html, "key-1").contains("value=\"two words\""),
        "a key at fault is mended where it is"
    );

    let mut masked = bad;
    masked[3] = ("api_key", MASK);
    let html = act(&fleet, &visit, "/settings/indexers/1/save", &masked)
        .await
        .text();
    assert!(
        opening_tag(&row(&html, 1).html, "key-1").contains(&format!("value=\"{MASK}\"")),
        "a key nobody typed is still the mask"
    );
    assert!(!html.contains(&fleet.spec(1).key()));
    assert!(
        !html.contains("data-f=\"result\""),
        "no result line on a refusal"
    );
}

#[tokio::test]
async fn a_good_save_says_saved_and_one_that_changes_the_address_says_what_the_test_found() {
    let (fleet, visit) = two("ui-indexers-saved").await;
    let url = fleet.indexer(1).url();
    let mut form = vec![
        ("name", "Fake 1"),
        ("url", url.as_str()),
        ("api_path", "/api"),
        ("api_key", MASK),
        ("priority", "10"),
        ("limits_unit", "day"),
        ("allow_private", "on"),
    ];
    let response = act(&fleet, &visit, "/settings/indexers/1/save", &form).await;
    assert_eq!(response.status, 200, "{}", response.text());
    let result = support::markup::field(&row(&response.text(), 1).html, "result");
    assert_eq!(result, "Saved.");
    form[2] = ("api_path", "/nope");
    let response = act(&fleet, &visit, "/settings/indexers/1/save", &form).await;
    let result = unescape(&support::markup::field(
        &row(&response.text(), 1).html,
        "result",
    ));
    assert_eq!(result, "Saved. Test failed.");
    form[2] = ("api_path", "/api");
    let response = act(&fleet, &visit, "/settings/indexers/1/save", &form).await;
    let result = unescape(&support::markup::field(
        &row(&response.text(), 1).html,
        "result",
    ));
    assert_eq!(result, "Saved. Test passed.");
}

#[tokio::test]
async fn test_connection_in_a_form_tries_what_is_typed_and_leaves_the_row_alone() {
    let (fleet, visit) = two("ui-indexers-check").await;
    let url = fleet.indexer(1).url();
    let seen = fleet.indexer(1).requests().len();
    let response = act(
        &fleet,
        &visit,
        "/settings/indexers/1/check",
        &[
            ("url", url.as_str()),
            ("api_path", "/nope"),
            ("api_key", MASK),
            ("allow_private", "on"),
        ],
    )
    .await;
    assert_eq!(response.status, 200, "{}", response.text());
    let said = unescape(&response.text());
    assert!(
        said.contains("Test failed:") && said.contains("Check the API path"),
        "{said}"
    );
    assert_eq!(fleet.indexer(1).requests().len(), seen + 1);
    assert!(
        has_line(&table_of(&config(&fleet), 1), "id = 1") && !config(&fleet).contains("/nope"),
        "nothing was written"
    );
    let html = page(&fleet, &visit).await;
    assert_eq!(
        row(&html, 1).status,
        "Not tested yet",
        "a trial of what is typed is not a test of the indexer"
    );
    let response = act(
        &fleet,
        &visit,
        "/settings/indexers/1/check",
        &[
            ("url", url.as_str()),
            ("api_path", "/api"),
            ("api_key", MASK),
            ("allow_private", "on"),
        ],
    )
    .await;
    assert!(
        unescape(&response.text()).contains("Test passed."),
        "{}",
        response.text()
    );
}

#[tokio::test]
async fn the_mask_is_no_key_at_an_address_the_key_was_not_stored_for() {
    let (fleet, visit) = two("ui-indexers-mask-elsewhere").await;
    let elsewhere = fleet.indexer(2).url();
    let stored_key = fleet.spec(1).key();
    let leaked = |fleet: &Fleet| {
        fleet
            .indexer(2)
            .requests()
            .iter()
            .any(|seen| seen.param("apikey").as_deref() == Some(stored_key.as_str()))
    };

    let checked = act(
        &fleet,
        &visit,
        "/settings/indexers/1/check",
        &[
            ("url", elsewhere.as_str()),
            ("api_path", "/api"),
            ("api_key", MASK),
            ("allow_private", "on"),
        ],
    )
    .await;
    assert!(
        !leaked(&fleet),
        "a check at another address is not sent the stored key"
    );
    assert!(
        unescape(&checked.text()).contains("Type the API key again for the new address."),
        "{}",
        checked.text()
    );

    let before = config(&fleet);
    let refused = act(
        &fleet,
        &visit,
        "/settings/indexers/1/save",
        &edit_form(&elsewhere, MASK),
    )
    .await;
    assert!(!leaked(&fleet), "nor is a save");
    assert_eq!(refused.status, 422, "{}", refused.text());
    assert!(
        unescape(&refused.text()).contains("Type the API key again for the new address."),
        "{}",
        refused.text()
    );
    assert_eq!(config(&fleet), before, "nothing was written");
}

#[tokio::test]
async fn a_link_listed_before_an_indexer_moved_never_takes_the_new_key_to_the_old_address() {
    let (fleet, visit) = two("ui-indexers-moved-link").await;
    let listed = fleet.get("/1/api?t=search&q=Alpha").await;
    assert_eq!(listed.status, 200, "{}", listed.text());
    let feed = fusenet_newznab::read_feed(&listed.body).unwrap();
    let link = World::local(&feed.items[0].download_url);

    let new_key = "the-new-indexer-s-key-0123";
    let moved = fleet.indexer(2).url();
    let saved = act(
        &fleet,
        &visit,
        "/settings/indexers/1/save",
        &edit_form(&moved, new_key),
    )
    .await;
    assert_eq!(saved.status, 200, "{}", saved.text());

    let grabbed = fleet.stack.serve.get(&link).await;
    assert!(
        fleet
            .indexer(1)
            .requests()
            .iter()
            .all(|seen| seen.param("apikey").as_deref() != Some(new_key)),
        "the new key never reached the old address"
    );
    assert_eq!(grabbed.status, 410, "{}", grabbed.text());
}

#[tokio::test]
async fn the_forms_that_add_offer_no_default_indexer_and_take_a_priority_and_limits() {
    let (fleet, visit) = two("ui-indexers-add-forms").await;
    let html = page(&fleet, &visit).await;
    let from = html.find("id=\"preset\"").unwrap();
    let select = &html[from..html[from..].find("</select>").unwrap() + from];
    assert!(
        select.contains("<option value=\"\" selected>Choose an indexer…</option>"),
        "{select}"
    );
    for form in ["add-preset", "add-url"] {
        let part = html.split(&format!("id=\"{form}\"")).nth(1).unwrap();
        let part = part.split("</form>").next().unwrap();
        for name in ["priority", "query_limit", "grab_limit", "limits_unit"] {
            assert!(
                part.contains(&format!("name=\"{name}\"")),
                "{form} has no {name}"
            );
        }
        assert!(part.contains(&format!("id=\"{form}-result\"")), "{form}");
        assert!(part.contains("Test connection"), "{form}");
    }
    let response = act(
        &fleet,
        &visit,
        "/settings/indexers/add",
        &[("form", "add-preset"), ("preset", ""), ("api_key", "k")],
    )
    .await;
    assert_eq!(response.status, 422, "{}", response.text());
    assert!(
        unescape(&response.text()).contains("Choose an indexer"),
        "{}",
        response.text()
    );
    let response = act(
        &fleet,
        &visit,
        "/settings/indexers/add",
        &[
            ("form", "add-preset"),
            ("preset", "NZBgeek"),
            ("api_key", "k"),
            ("anyway", "1"),
            ("priority", "7"),
            ("query_limit", "50"),
            ("grab_limit", "5"),
            ("limits_unit", "hour"),
        ],
    )
    .await;
    assert_eq!(response.status, 200, "{}", response.text());
    let table = table_of(&config(&fleet), 3);
    for line in [
        "priority = 7",
        "query_limit = 50",
        "grab_limit = 5",
        "limits_unit = \"hour\"",
    ] {
        assert!(has_line(&table, line), "{line}: {table:?}");
    }
}

#[tokio::test]
async fn the_page_explains_nothing_above_the_list_and_a_hint_is_kept_only_where_a_field_goes_wrong_without_it()
 {
    let (fleet, visit) = two("ui-indexers-no-help").await;
    let html = page(&fleet, &visit).await;
    assert!(
        !html.contains("class=\"lede\""),
        "no sentence under the heading: {html}"
    );
    assert!(!html.contains("A change applies at once"));
    assert!(
        !html.contains("Leave it as it is to keep the key."),
        "the mask says it"
    );
    assert!(
        !html.contains("1 to 50. A lower number is asked first."),
        "the error says it when it matters"
    );
    assert!(
        html.contains("Only for an indexer on your own network, such as NZBHydra2."),
        "the one hint that is a consequence: {html}"
    );
    assert!(!html.contains("A public indexer that has it ticked"));
    for example in ["NZBHydra2\"", "indexer.example\"", "account page"] {
        assert!(
            !html.contains(&format!("placeholder=\"{example}"))
                && !html.contains(&format!("placeholder=\"From the indexer's {example}")),
            "a placeholder is no example: {example}"
        );
    }
    let empty = start("ui-indexers-no-help-empty", Vec::new()).await;
    let html = page(&empty.0, &empty.1).await;
    assert!(
        !html.contains("No indexer yet"),
        "the add form is open above, so an empty list says nothing: {html}"
    );
}

#[tokio::test]
async fn a_phone_row_keeps_its_counts_in_two_columns_under_its_name() {
    let (fleet, visit) = two("ui-indexers-stats-markup").await;
    let html = page(&fleet, &visit).await;
    let alpha = row(&html, 1);
    assert!(
        alpha.html.contains("<dl class=\"item-facts\""),
        "the counts are a label over a number, as the Servers rows are: {}",
        alpha.html
    );
    assert_eq!(alpha.html.matches("<dt").count(), 2);
}

#[tokio::test]
async fn a_test_sends_one_search_with_the_key_so_a_wrong_key_is_refused_at_once() {
    let (fleet, visit) = two("ui-indexers-test-key").await;
    let asked = fleet.searches(1).len();
    let response = act(&fleet, &visit, "/settings/indexers/1/test", &[]).await;
    assert_eq!(row(&response.text(), 1).status, "Working");
    let searched = &fleet.searches(1)[asked..];
    assert_eq!(searched.len(), 1, "a test is one search: {searched:?}");
    assert_eq!(searched[0].param("apikey"), Some(fleet.spec(1).key()));
    assert_eq!(searched[0].param("limit").as_deref(), Some("1"));

    let url = fleet.indexer(2).url();
    let wrong = "not-the-right-key-0123456789";
    let response = act(
        &fleet,
        &visit,
        "/settings/indexers/2/save",
        &edit_form(&url, wrong),
    )
    .await;
    assert_eq!(response.status, 200, "{}", response.text());
    let saved = row(&response.text(), 2);
    assert_eq!(saved.status, "Key refused", "{}", saved.html);
    assert!(!saved.html.contains("Working"), "{}", saved.html);

    let asked = fleet.searches(2).len();
    let response = act(&fleet, &visit, "/settings/indexers/2/test", &[]).await;
    assert_eq!(row(&response.text(), 2).status, "Key refused");
    assert_eq!(
        fleet.searches(2).len() - asked,
        1,
        "the test asked one search with the key"
    );

    let response = act(
        &fleet,
        &visit,
        "/settings/indexers/2/check",
        &edit_form(&url, wrong),
    )
    .await;
    assert!(
        response.text().contains("The API key was refused."),
        "Test connection tries the key: {}",
        response.text()
    );

    let response = act(
        &fleet,
        &visit,
        "/settings/indexers/add",
        &[
            ("form", "add-url"),
            ("name", "Third"),
            ("url", &fleet.indexer(1).url()),
            ("api_path", "/api"),
            ("api_key", wrong),
            ("allow_private", "on"),
        ],
    )
    .await;
    let text = response.text();
    assert!(text.contains("The API key was refused."), "{text}");
    assert!(!text.contains("Working"), "{text}");
    assert!(
        !config(&fleet).contains("Third"),
        "an indexer whose key is refused is not added without Add anyway"
    );
}

#[tokio::test]
async fn a_test_spends_no_search_the_users_own_limit_does_not_allow() {
    let (fleet, visit) = start(
        "ui-indexers-test-limit",
        vec![Spec::new(1, "Alpha", 1001).config("query_limit = 1")],
    )
    .await;
    fleet
        .stack
        .serve
        .send(&visit.htmx_get("/search?q=Alpha"))
        .await;
    let asked = fleet.searches(1).len();
    assert_eq!(asked, 1);
    let response = act(&fleet, &visit, "/settings/indexers/1/test", &[]).await;
    assert_eq!(response.status, 200, "{}", response.text());
    assert_eq!(fleet.searches(1).len(), asked, "the limit is used up");
}

#[tokio::test]
async fn the_test_the_page_runs_by_itself_says_nothing_under_the_row() {
    let (fleet, visit) = two("ui-indexers-auto-test").await;
    let html = page(&fleet, &visit).await;
    assert!(
        row(&html, 1).html.contains("hx-vals='{\"auto\":\"1\"}'"),
        "{}",
        row(&html, 1).html
    );
    let response = act(
        &fleet,
        &visit,
        "/settings/indexers/1/test",
        &[("auto", "1")],
    )
    .await;
    let tested = row(&response.text(), 1);
    assert_eq!(tested.status, "Working");
    assert!(
        !tested.html.contains("data-f=\"result\""),
        "{}",
        tested.html
    );
}

#[tokio::test]
async fn every_form_names_the_limit_window_one_way_and_holds_no_placeholder() {
    let (fleet, visit) = two("ui-indexers-form-words").await;
    let html = page(&fleet, &visit).await;
    assert!(!html.contains("placeholder="), "{html}");
    assert!(!html.contains("Limits reset") && !html.contains("Limits count"));
    assert_eq!(
        html.matches(">Limits per</label>").count(),
        4,
        "two add forms and two edits"
    );
    assert_eq!(html.matches(">24 hours</option>").count(), 4);
    assert_eq!(html.matches(">Hour</option>").count(), 4);
    assert_eq!(html.matches("Empty: no limit.").count(), 8);
    assert_eq!(html.matches("Empty: 25.").count(), 4);

    let url = fleet.indexer(2).url();
    let mut form = edit_form(&url, MASK);
    form[4] = ("priority", "");
    let response = act(&fleet, &visit, "/settings/indexers/2/save", &form).await;
    assert_eq!(response.status, 200, "{}", response.text());
    assert!(
        has_line(&table_of(&config(&fleet), 2), "priority = 25"),
        "an empty priority is 25"
    );
}

#[tokio::test]
async fn a_save_refused_for_the_key_empties_the_key_field_and_leaves_the_row_as_saved() {
    let (fleet, visit) = two("ui-indexers-refused-key-field").await;
    let elsewhere = fleet.indexer(2).url();
    let mut form = edit_form(&elsewhere, MASK);
    form[0] = ("name", "Alpha Moved");
    let refused = act(&fleet, &visit, "/settings/indexers/1/save", &form).await;
    assert_eq!(refused.status, 422, "{}", refused.text());
    let shown = row(&refused.text(), 1);
    let key = opening_tag(&shown.html, "key-1");
    assert!(key.contains("value=\"\""), "the mask is no key here: {key}");
    assert!(key.contains("autofocus"), "{key}");
    assert!(
        key.contains("aria-invalid=\"true\""),
        "the sentence is on it: {key}"
    );
    assert_eq!(shown.name, "Fake 1", "the heading is what is saved");
    assert_eq!(shown.url, fleet.indexer(1).url());
    let name = opening_tag(&shown.html, "name-1");
    assert!(
        name.contains("value=\"Alpha Moved\""),
        "the form keeps what was typed: {name}"
    );
    let url = opening_tag(&shown.html, "url-1");
    assert!(url.contains(&format!("value=\"{elsewhere}\"")), "{url}");
    assert!(
        shown
            .html
            .contains("<details class=\"item-edit-box\" id=\"edit-1\" open>"),
        "the form stays open: {}",
        shown.html
    );
}
