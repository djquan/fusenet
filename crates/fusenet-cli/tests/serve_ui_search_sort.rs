//! The columns of the Search page's table, through the real binary: the order each sort gives, the
//! query string that holds it through a reload, a link and a page, what a sort covers when the
//! indexers hold more than was read, a bad value, and the feed and `/api/v1/search`, which the
//! sort does not touch. What a browser makes of the header links is in
//! `serve_ui_search_sort_browser.rs`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::collections::BTreeMap;

use fusenet_testserver::{Release, dated_episodes};
use support::fleet::{Fleet, Spec};
use support::markup::{attr, field, name_field, unescape};
use support::ui::{HOSTILE, HOSTILE_ESCAPED, Visit, set_password};

const MIB: u64 = 1_048_576;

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

/// What an episode of the scene lists: its number, size in MiB, grabs and category.
type Facts = [(usize, Option<u64>, Option<u32>, u32); 5];

/// Alpha on Fake 1 and Aardvark on Fake 2, five episodes each, four hours apart and interleaved:
/// Alpha 1 an hour ago, Aardvark 1 three hours ago, Alpha 2 five hours ago, and so on. Their
/// sizes, grabs and categories are written so that every column has a different order, a tie
/// (Alpha 2 and Aardvark 2 have 50 grabs) and a missing value (Aardvark 3 has no size, Alpha 5
/// and Aardvark 4 no grabs).
const ALPHA: Facts = [
    (1, Some(500), Some(10), 5040),
    (2, Some(100), Some(50), 5040),
    (3, Some(400), Some(0), 5040),
    (4, Some(200), Some(30), 5040),
    (5, Some(300), None, 5040),
];
const AARDVARK: Facts = [
    (1, Some(250), Some(20), 5040),
    (2, Some(450), Some(50), 5030),
    (3, None, Some(5), 5030),
    (4, Some(350), None, 5030),
    (5, Some(150), Some(40), 5030),
];

fn list(fleet: &Fleet, id: u16, facts: &Facts) {
    let spec = fleet.spec(id);
    let mut releases = dated_episodes(
        spec.show,
        spec.tvdb,
        spec.count,
        spec.newest,
        spec.step,
        fleet.stack.nzb.as_bytes(),
    );
    for (release, (_, size, grabs, category)) in releases.iter_mut().zip(facts) {
        release.item.size = size.map(|mib| mib * MIB);
        release.item.grabs = *grabs;
        release.item.categories = vec![*category];
    }
    fleet.indexer(id).set_releases(releases);
}

async fn scene(name: &str) -> (Fleet, Visit) {
    let at = now();
    let fleet = Fleet::start(
        name,
        vec![
            Spec::new(1, "Alpha", 1001).dates(5, at - 3600, 4 * 3600),
            Spec::new(2, "Aardvark", 1002).dates(5, at - 3 * 3600, 4 * 3600),
        ],
    )
    .await;
    list(&fleet, 1, &ALPHA);
    list(&fleet, 2, &AARDVARK);
    set_password(&fleet.stack);
    let visit = Visit::of(&fleet.stack).await;
    (fleet, visit)
}

/// The title of Alpha's or Aardvark's episode `number` (`a1`, `r3`).
fn name(code: &str) -> String {
    let (show, number) = code.split_at(1);
    let show = if show == "a" { "Alpha" } else { "Aardvark" };
    format!(
        "{show}.S01E{:02}.1080p.WEB.h264-FUSE",
        number.parse::<u32>().unwrap()
    )
}

fn names(codes: &[&str]) -> Vec<String> {
    codes.iter().map(|code| name(code)).collect()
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

/// One row of the table, as the page wrote it.
#[derive(Debug)]
struct Shown {
    title: String,
    indexer: String,
    size: String,
    grabs: String,
}

/// The rows of a page in the page's order: each starts at its `id="release-N"`, whatever element
/// carries it.
fn rows(html: &str) -> Vec<Shown> {
    html.split("id=\"release-")
        .skip(1)
        .map(|chunk| Shown {
            title: unescape(&name_field(chunk, "title")),
            indexer: field(chunk, "indexer"),
            size: field(chunk, "size"),
            grabs: field(chunk, "grabs"),
        })
        .collect()
}

fn titles(html: &str) -> Vec<String> {
    rows(html).into_iter().map(|row| row.title).collect()
}

/// A header of the table: the column its link sorts by, where it goes, and `aria-sort`.
#[derive(Debug, PartialEq)]
struct Head {
    column: String,
    query: BTreeMap<String, String>,
    sorted: Option<String>,
}

fn query_of(href: &str) -> BTreeMap<String, String> {
    unescape(href)
        .split_once('?')
        .map(|(_, query)| query)
        .unwrap_or("")
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            (key.to_owned(), value.to_owned())
        })
        .collect()
}

fn heads(html: &str) -> Vec<Head> {
    html.split("<th ")
        .skip(1)
        .filter_map(|chunk| {
            let chunk = chunk.split("</th>").next().unwrap();
            let column = attr(chunk, "data-sort")?;
            let tag = chunk.split('>').next().unwrap();
            Some(Head {
                column,
                query: query_of(&attr(chunk, "href").unwrap()),
                sorted: attr(tag, "aria-sort"),
            })
        })
        .collect()
}

fn head(html: &str, column: &str) -> Head {
    heads(html)
        .into_iter()
        .find(|head| head.column == column)
        .unwrap_or_else(|| panic!("no sortable header for {column}"))
}

fn pairs(items: &[(&str, &str)]) -> BTreeMap<String, String> {
    items
        .iter()
        .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
        .collect()
}

const ALL: &str = "type=search&q=";

#[tokio::test]
async fn with_no_sort_the_newest_release_is_first_as_before() {
    let (fleet, visit) = scene("sort-default").await;
    let newest = names(&["a1", "r1", "a2", "r2", "a3", "r3", "a4", "r4", "a5", "r5"]);
    assert_eq!(titles(&page(&fleet, &visit, ALL).await), newest);
    for explicit in [
        "sort=age&order=asc",
        "sort=age",
        "order=asc",
        "sort=&order=",
    ] {
        assert_eq!(
            titles(&page(&fleet, &visit, &format!("{ALL}&{explicit}")).await),
            newest,
            "{explicit} is the default"
        );
    }
}

#[tokio::test]
async fn every_column_sorts_both_ways_with_what_is_missing_last_and_a_tie_by_the_newer() {
    let (fleet, visit) = scene("sort-columns").await;
    let cases: [(&str, [&str; 10]); 12] = [
        // Oldest first.
        (
            "sort=age&order=desc",
            ["r5", "a5", "r4", "a4", "r3", "a3", "r2", "a2", "r1", "a1"],
        ),
        // Largest first, the release with no size last.
        (
            "sort=size",
            ["a1", "r2", "a3", "r4", "a5", "r1", "a4", "r5", "a2", "r3"],
        ),
        (
            "sort=size&order=desc",
            ["a1", "r2", "a3", "r4", "a5", "r1", "a4", "r5", "a2", "r3"],
        ),
        // Smallest first, and the release with no size is still last.
        (
            "sort=size&order=asc",
            ["a2", "r5", "a4", "r1", "a5", "r4", "a3", "r2", "a1", "r3"],
        ),
        // Most grabs first: a tie goes to the newer, 0 grabs is more than none, none is last.
        (
            "sort=grabs",
            ["a2", "r2", "r5", "a4", "r1", "a1", "r3", "a3", "r4", "a5"],
        ),
        (
            "sort=grabs&order=asc",
            ["a3", "r3", "a1", "r1", "a4", "r5", "a2", "r2", "r4", "a5"],
        ),
        // The title in letters and digits: Aardvark before Alpha.
        (
            "sort=title",
            ["r1", "r2", "r3", "r4", "r5", "a1", "a2", "a3", "a4", "a5"],
        ),
        (
            "sort=title&order=desc",
            ["a5", "a4", "a3", "a2", "a1", "r5", "r4", "r3", "r2", "r1"],
        ),
        // The indexer's name: Fake 1 (Alpha) before Fake 2, each newest first.
        (
            "sort=indexer",
            ["a1", "a2", "a3", "a4", "a5", "r1", "r2", "r3", "r4", "r5"],
        ),
        (
            "sort=indexer&order=desc",
            ["r1", "r2", "r3", "r4", "r5", "a1", "a2", "a3", "a4", "a5"],
        ),
        // The category by name: TV/HD (5040) before TV/SD (5030), each newest first.
        (
            "sort=category",
            ["a1", "r1", "a2", "a3", "a4", "a5", "r2", "r3", "r4", "r5"],
        ),
        (
            "sort=category&order=desc",
            ["r2", "r3", "r4", "r5", "a1", "r1", "a2", "a3", "a4", "a5"],
        ),
    ];
    for (query, expected) in cases {
        let html = page(&fleet, &visit, &format!("{ALL}&{query}")).await;
        assert_eq!(titles(&html), names(&expected), "{query}");
    }
}

#[tokio::test]
async fn a_column_with_no_direction_given_starts_where_its_values_are_most_wanted() {
    let (fleet, visit) = scene("sort-natural").await;
    for (column, other) in [
        ("size", "desc"),
        ("grabs", "desc"),
        ("title", "asc"),
        ("indexer", "asc"),
        ("category", "asc"),
        ("age", "asc"),
    ] {
        let bare = page(&fleet, &visit, &format!("{ALL}&sort={column}")).await;
        let named = page(
            &fleet,
            &visit,
            &format!("{ALL}&sort={column}&order={other}"),
        )
        .await;
        assert_eq!(titles(&bare), titles(&named), "{column} starts {other}");
        let newest = titles(&page(&fleet, &visit, ALL).await);
        assert_eq!(
            titles(&bare) == newest,
            column == "age",
            "{column} is a sort of its own, and only Age is the default order"
        );
    }
}

#[tokio::test]
async fn the_sort_is_as_exact_as_the_numbers_the_page_shows() {
    let (fleet, visit) = scene("sort-numbers").await;
    let html = page(&fleet, &visit, &format!("{ALL}&sort=size")).await;
    let sizes: Vec<String> = rows(&html).into_iter().map(|row| row.size).collect();
    assert_eq!(sizes[0], "500.0 MB", "{sizes:?}");
    assert_eq!(sizes[1], "450.0 MB", "{sizes:?}");
    assert_eq!(sizes[9], "", "no size is shown as nothing: {sizes:?}");
    let html = page(&fleet, &visit, &format!("{ALL}&sort=grabs")).await;
    let grabs: Vec<String> = rows(&html).into_iter().map(|row| row.grabs).collect();
    assert_eq!(
        grabs,
        ["50", "50", "40", "30", "20", "10", "5", "0", "", ""],
        "0 is shown, none is nothing"
    );
}

#[tokio::test]
async fn each_header_links_to_its_sort_the_one_in_use_links_to_the_reverse_and_says_which_way() {
    let (fleet, visit) = scene("sort-heads").await;
    let search = "type=search&q=&cat=&indexer=2";
    let html = page(&fleet, &visit, search).await;
    let columns: Vec<String> = heads(&html).into_iter().map(|head| head.column).collect();
    assert_eq!(
        columns,
        ["title", "indexer", "age", "size", "grabs", "category"],
        "the sortable headers, in the table's order"
    );
    let mark = |column: &str, sort: &str, order: &str| {
        pairs(&[
            ("q", ""),
            ("cat", ""),
            ("indexer", "2"),
            ("sort", sort),
            ("order", order),
        ])
        .into_iter()
        .filter(|(key, _)| {
            !(column == "age" && order == "asc" && (key == "sort" || key == "order"))
        })
        .collect::<BTreeMap<_, _>>()
    };
    // The newest first is the default: Age links to its reverse, and the others to their first.
    assert_eq!(head(&html, "age").sorted.as_deref(), Some("ascending"));
    assert_eq!(head(&html, "age").query, mark("age", "age", "desc"));
    assert_eq!(head(&html, "size").sorted, None);
    assert_eq!(head(&html, "size").query, mark("size", "size", "desc"));
    assert_eq!(head(&html, "grabs").query, mark("grabs", "grabs", "desc"));
    assert_eq!(head(&html, "title").query, mark("title", "title", "asc"));
    assert_eq!(
        head(&html, "indexer").query,
        mark("indexer", "indexer", "asc")
    );
    assert_eq!(
        head(&html, "category").query,
        mark("category", "category", "asc")
    );

    let html = page(&fleet, &visit, &format!("{search}&sort=grabs&order=desc")).await;
    assert_eq!(head(&html, "grabs").sorted.as_deref(), Some("descending"));
    assert_eq!(head(&html, "grabs").query, mark("grabs", "grabs", "asc"));
    assert_eq!(head(&html, "age").sorted, None);
    assert_eq!(
        head(&html, "age").query,
        mark("age", "age", "asc"),
        "Age from another sort goes to the default, which has no sort in its address"
    );
    let html = page(&fleet, &visit, &format!("{search}&sort=grabs&order=asc")).await;
    assert_eq!(head(&html, "grabs").sorted.as_deref(), Some("ascending"));
    assert_eq!(head(&html, "grabs").query, mark("grabs", "grabs", "desc"));
    let html = page(&fleet, &visit, &format!("{search}&sort=age&order=desc")).await;
    assert_eq!(head(&html, "age").sorted.as_deref(), Some("descending"));
    assert_eq!(head(&html, "age").query, mark("age", "age", "asc"));
}

#[tokio::test]
async fn a_header_link_starts_again_at_the_first_page_and_keeps_the_whole_search() {
    let (fleet, visit) = scene("sort-heads-search").await;
    let html = page(
        &fleet,
        &visit,
        "type=tv&q=Alpha&season=1&ep=&cat=&indexer=1&offset=0&sort=size",
    )
    .await;
    let query = head(&html, "title").query;
    assert_eq!(query.get("q").map(String::as_str), Some("Alpha"));
    assert_eq!(query.get("cat").map(String::as_str), Some("5000"));
    assert_eq!(query.get("season").map(String::as_str), Some("1"));
    assert_eq!(query.get("indexer").map(String::as_str), Some("1"));
    assert_eq!(query.get("sort").map(String::as_str), Some("title"));
    assert!(!query.contains_key("offset"), "{query:?}");
}

#[tokio::test]
async fn the_form_keeps_the_sort_so_that_a_new_search_is_sorted_the_same_way() {
    let (fleet, visit) = scene("sort-form").await;
    let html = page(&fleet, &visit, &format!("{ALL}&sort=size&order=asc")).await;
    let form = html
        .split("<form id=\"search-form\"")
        .nth(1)
        .unwrap()
        .split("</form>")
        .next()
        .unwrap();
    assert!(
        form.contains("<input type=\"hidden\" name=\"sort\" value=\"size\">")
            && form.contains("<input type=\"hidden\" name=\"order\" value=\"asc\">"),
        "{form}"
    );
    let plain = page(&fleet, &visit, ALL).await;
    assert!(
        !plain.contains("name=\"sort\"") && !plain.contains("name=\"order\""),
        "the default has nothing to keep"
    );
}

/// An indexer that lists `count` episodes a minute apart, the size of episode `n` being a
/// different number of MiB for each `n` (a permutation of 1 to `count`, so nothing ties) and its
/// grabs `grabs(n)`.
async fn deep(name: &str, count: usize, grabs: impl Fn(usize) -> u32) -> (Fleet, Visit) {
    let at = now();
    let fleet = Fleet::start(
        name,
        vec![Spec::new(1, "Deep", 1001).dates(count, at - 600, 60)],
    )
    .await;
    let spec = fleet.spec(1);
    let mut releases: Vec<Release> = dated_episodes(
        spec.show,
        spec.tvdb,
        spec.count,
        spec.newest,
        spec.step,
        fleet.stack.nzb.as_bytes(),
    );
    for (index, release) in releases.iter_mut().enumerate() {
        let number = index + 1;
        let prime = if count == 120 { 37 } else { 7 };
        release.item.size = Some(u64::try_from((number * prime) % count + 1).unwrap() * MIB);
        release.item.grabs = Some(grabs(number));
    }
    fleet.indexer(1).set_releases(releases);
    set_password(&fleet.stack);
    let visit = Visit::of(&fleet.stack).await;
    (fleet, visit)
}

fn deep_title(number: usize) -> String {
    format!("Deep.S01E{number:02}.1080p.WEB.h264-FUSE")
}

#[tokio::test]
async fn a_sorted_search_pages_through_the_sorted_list_and_every_link_keeps_the_sort() {
    let (fleet, visit) = deep("sort-paging", 120, |number| u32::try_from(number).unwrap()).await;
    let mut expected: Vec<usize> = (1..=120).collect();
    expected.sort_by_key(|number| std::cmp::Reverse((number * 37) % 120 + 1));
    let expected: Vec<String> = expected.into_iter().map(deep_title).collect();

    let mut seen = Vec::new();
    let mut query = format!("{ALL}&sort=size&order=desc");
    for (index, count) in [50, 50, 20].into_iter().enumerate() {
        let html = page(&fleet, &visit, &query).await;
        let here = titles(&html);
        assert_eq!(here.len(), count, "page {index}: {query}");
        assert_eq!(
            field(&html, "count"),
            format!(
                "{} to {} of 120 releases",
                seen.len() + 1,
                seen.len() + count
            ),
            "the whole search is sorted, so the total is its size"
        );
        assert!(
            !html.contains("data-f=\"sort-note\""),
            "120 is all the indexer has, so there is nothing to say of what was left out"
        );
        seen.extend(here);
        if index > 0 {
            let newer = html
                .split("class=\"page-prev btn btn--quiet\" href=\"")
                .nth(1)
                .unwrap_or_else(|| panic!("a page after the first has Newer: {html}"))
                .split('"')
                .next()
                .unwrap();
            assert!(
                newer.contains("sort=size") && newer.contains("order=desc"),
                "Newer keeps the sort: {newer}"
            );
        }
        match html
            .split("class=\"page-next btn btn--quiet\" href=\"")
            .nth(1)
        {
            Some(rest) => {
                let href = unescape(rest.split('"').next().unwrap());
                assert!(
                    href.contains("sort=size") && href.contains("order=desc"),
                    "Older keeps the sort: {href}"
                );
                query = href.split_once("/search?").unwrap().1.to_owned();
            }
            None => assert_eq!(index, 2, "only the last page has no Older"),
        }
    }
    assert_eq!(
        seen, expected,
        "the three pages are the list sorted by size, once"
    );
    let past = page(&fleet, &visit, &format!("{ALL}&sort=size&offset=120")).await;
    assert!(past.contains("There are no more releases."), "{past}");
    assert_eq!(
        fleet.offsets(1),
        [0, 100],
        "120 releases are two pages of the indexer"
    );
}

#[tokio::test]
async fn a_sort_covers_the_newest_three_hundred_and_says_so_whatever_the_indexer_holds_beyond() {
    // 400 releases: the 100 oldest have more grabs than any other.
    let (fleet, visit) = deep("sort-window", 400, |number| {
        if number > 300 {
            100_000 + u32::try_from(number).unwrap()
        } else {
            u32::try_from(number).unwrap()
        }
    })
    .await;

    let plain = page(&fleet, &visit, ALL).await;
    assert_eq!(titles(&plain).len(), 50);
    assert_eq!(
        fleet.offsets(1),
        [0],
        "the newest first reads only what the page needs"
    );
    assert!(!plain.contains("data-f=\"sort-note\""), "{plain}");

    let first = page(&fleet, &visit, &format!("{ALL}&sort=grabs&order=desc")).await;
    assert_eq!(
        fleet.offsets(1),
        [0, 100, 200],
        "a sort reads on to 300 releases, from what the first page had read: three pages of the indexer"
    );
    assert_eq!(field(&first, "count"), "1 to 50 of 300 releases");
    assert_eq!(
        field(&first, "sort-note"),
        "Sorted among the newest 300 releases.",
        "the page says what the sort covers"
    );

    let mut sorted = Vec::new();
    for offset in (0..300).step_by(50) {
        let html = page(
            &fleet,
            &visit,
            &format!("{ALL}&sort=grabs&order=desc&offset={offset}"),
        )
        .await;
        assert_eq!(titles(&html).len(), 50, "offset {offset}");
        sorted.extend(titles(&html));
    }
    let expected: Vec<String> = (1..=300).rev().map(deep_title).collect();
    assert_eq!(
        sorted, expected,
        "the 300 newest, most grabs first; the 100 older ones that have more are not in it"
    );
    let past = page(&fleet, &visit, &format!("{ALL}&sort=grabs&offset=300")).await;
    assert!(past.contains("There are no more releases."), "{past}");

    let another = page(&fleet, &visit, &format!("{ALL}&sort=size")).await;
    assert_eq!(titles(&another).len(), 50);
    assert_eq!(
        fleet.offsets(1),
        [0, 100, 200],
        "another sort, and every page of the first, come from what was read: no query"
    );
    let oldest_first = page(&fleet, &visit, &format!("{ALL}&sort=age&order=desc")).await;
    assert_eq!(
        titles(&oldest_first)[0],
        deep_title(300),
        "the oldest of the newest 300, not of the 400"
    );
}

#[tokio::test]
async fn a_search_the_indexers_have_less_than_the_window_of_is_sorted_whole_with_nothing_left_out()
{
    let (fleet, visit) = scene("sort-whole").await;
    let html = page(&fleet, &visit, &format!("{ALL}&sort=size")).await;
    assert_eq!(field(&html, "count"), "10 releases");
    assert!(!html.contains("data-f=\"sort-note\""), "{html}");
}

#[tokio::test]
async fn a_sort_that_is_not_one_is_a_sentence_and_asks_no_indexer() {
    let (fleet, visit) = scene("sort-bad").await;
    for (query, word) in [
        ("sort=date", "Sort by"),
        ("sort=SIZE", "Sort by"),
        ("sort=size%27", "Sort by"),
        ("sort=%3Cimg%20src=x%3E", "Sort by"),
        ("sort=size&order=up", "Order"),
        ("order=ASC", "Order"),
        ("sort=age&order=1", "Order"),
        ("sort=size&sort=grabs&order=sideways", "Order"),
    ] {
        let html = page(&fleet, &visit, &format!("{ALL}&{query}")).await;
        let problem = field(&html, "problem");
        assert!(
            problem.contains(word),
            "{query}: {problem:?} should say {word}"
        );
        assert!(
            !problem.contains('<'),
            "{query}: the value is not echoed as markup"
        );
        assert!(rows(&html).is_empty(), "{query}: no rows");
        assert!(!html.contains("<img"), "{query}");
    }
    assert!(
        fleet.searches(1).is_empty() && fleet.searches(2).is_empty(),
        "no indexer was asked"
    );
    let html = page(&fleet, &visit, "type=search&q=Alpha&sort=nope").await;
    assert!(
        html.contains("value=\"Alpha\""),
        "the form shows what was typed"
    );
    assert!(
        !html.contains("value=\"nope\""),
        "and does not carry the bad sort to the next search"
    );
}

#[tokio::test]
async fn a_release_several_indexers_list_shows_the_grabs_of_all_its_sources_added_up() {
    let at = now();
    let fleet = Fleet::start(
        "sort-sources",
        vec![
            Spec::new(1, "Alpha", 1001).dates(3, at - 4 * 3600, 86_400),
            Spec::new(2, "Alpha", 1001)
                .priority(10)
                .dates(3, at - 3 * 3600, 86_400),
            Spec::new(3, "Alpha", 1001)
                .priority(20)
                .dates(3, at - 2 * 3600 - 600, 86_400),
            Spec::new(4, "Beta", 1002).dates(3, at - 3600, 86_400),
        ],
    )
    .await;
    for (id, mib, grabs) in [(1, 596, 12), (2, 600, 0), (3, 602, 7), (4, 600, 5)] {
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
            release.item.size = Some(mib * MIB);
            release.item.grabs = Some(grabs);
        }
        fleet.indexer(id).set_releases(releases);
    }
    set_password(&fleet.stack);
    let visit = Visit::of(&fleet.stack).await;

    let html = page(&fleet, &visit, &format!("{ALL}&sort=grabs")).await;
    let shown = rows(&html);
    assert_eq!(shown.len(), 6, "three posts of Alpha, three of Beta");
    assert_eq!(
        shown
            .iter()
            .map(|row| row.grabs.as_str())
            .collect::<Vec<_>>(),
        ["19", "19", "19", "5", "5", "5"],
        "Alpha's best copy is Fake 2's, which has 0 grabs; the row says 12 + 0 + 7, and the sort follows it"
    );
    assert!(
        shown[..3].iter().all(|row| row.title.starts_with("Alpha")),
        "{shown:?}"
    );
    assert_eq!(
        shown[0].indexer, "Fake 2",
        "the row is still the best copy's"
    );
    assert!(
        html.contains("title=\"The sum of what each source reports\""),
        "the cell of a release with sources says what it adds up"
    );
    assert!(!html.contains("grabs-note"), "no paragraph about it");
    let copies: Vec<String> = html
        .split("data-f=\"copy-grabs\">")
        .skip(1)
        .take(3)
        .map(|rest| rest.split('<').next().unwrap().to_owned())
        .collect();
    assert_eq!(
        copies,
        ["0", "7", "12"],
        "each source's own count is in the disclosure"
    );
}

#[tokio::test]
async fn a_hostile_title_stays_text_in_a_sorted_table() {
    let (fleet, visit) = scene("sort-hostile").await;
    let spec = fleet.spec(1);
    let mut releases = dated_episodes(
        spec.show,
        spec.tvdb,
        spec.count,
        spec.newest,
        spec.step,
        fleet.stack.nzb.as_bytes(),
    );
    releases[0].item.title = HOSTILE.to_owned();
    fleet.indexer(1).set_releases(releases);
    for column in ["title", "grabs", "indexer"] {
        let html = page(&fleet, &visit, &format!("{ALL}&sort={column}")).await;
        assert!(!html.contains("<img"), "{column}: {html}");
        assert!(html.contains(HOSTILE_ESCAPED), "{column}");
        assert!(
            !html.contains(" style=\"") && !html.contains(" onclick"),
            "{column}"
        );
        assert_eq!(
            html.matches("<script").count(),
            3,
            "{column}: only the page's own"
        );
    }
}

#[tokio::test]
async fn the_feed_and_the_api_keep_their_order_whatever_the_page_is_asked() {
    let (fleet, visit) = scene("sort-api").await;
    let newest = names(&["a1", "r1", "a2", "r2", "a3", "r3", "a4", "r4", "a5", "r5"]);
    let feed = fleet.items("t=search&sort=grabs&order=desc").await;
    let in_feed: Vec<String> = feed.items.iter().map(|item| item.title.clone()).collect();
    assert_eq!(in_feed, newest);
    let api = fleet.search("query=&sort=size&order=asc").await;
    let in_api: Vec<String> = api
        .iter()
        .map(|release| release["title"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(in_api, newest);
    // And the page sorted by grabs did not change what they serve afterwards.
    page(&fleet, &visit, &format!("{ALL}&sort=grabs")).await;
    let again: Vec<String> = fleet
        .items("t=search")
        .await
        .items
        .iter()
        .map(|item| item.title.clone())
        .collect();
    assert_eq!(again, newest);
}
