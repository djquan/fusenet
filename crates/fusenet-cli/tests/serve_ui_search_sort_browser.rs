//! The Search page's table in a real browser: headless Chrome against the real `fusenet serve`.
//! The table spans the page's width on a wide window, a click on a header reorders the rows and
//! writes the sort in the address, a click again reverses it, a reload keeps it, the sort links
//! are still there on a phone, and the page has no CSP violation or script error. It is
//! photographed at 2000 and 1280 pixels and on a phone, light and dark, into
//! `target/verify-evidence/search-sort/`.
//!
//! A machine with no Chrome or no Node 22 skips them with a message, and `FUSENET_REQUIRE_BROWSER`
//! turns that into a failure (CI sets it).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::path::PathBuf;

use fusenet_testserver::dated_episodes;
use serde_json::{Value, json};
use support::browser::{Browser, FACES};
use support::fleet::{Fleet, Spec};
use support::ui::{Visit, set_password};

fn evidence() -> PathBuf {
    let dir =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/verify-evidence/search-sort");
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn now() -> i64 {
    i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs(),
    )
    .unwrap()
}

/// Alpha is listed by Fake 1, 2 and 3 (sizes 596, 600 and 602 MiB, grabs 12, 0 and 7, so the
/// row adds up to 19 and its best copy says 0), Aardvark by Fake 4 alone with 30, 3, 25 and 8
/// grabs. The newest first is Aardvark 1, Alpha 1, Aardvark 2, Alpha 2, and so on.
async fn fleet(name: &str) -> (Fleet, Visit) {
    let at = now();
    let fleet = Fleet::start(
        name,
        vec![
            Spec::new(1, "Alpha", 1001).dates(4, at - 4 * 3600, 86_400),
            Spec::new(2, "Alpha", 1001)
                .priority(10)
                .dates(4, at - 3 * 3600, 86_400),
            Spec::new(3, "Alpha", 1001)
                .priority(20)
                .dates(4, at - 2 * 3600 - 600, 86_400),
            Spec::new(4, "Aardvark", 1002).dates(4, at - 3600, 86_400),
        ],
    )
    .await;
    for (id, mebibytes, grabs) in [
        (1, 596, [12; 4]),
        (2, 600, [0; 4]),
        (3, 602, [7; 4]),
        (4, 50, [30, 3, 25, 8]),
    ] {
        let spec = fleet.spec(id);
        let mut releases = dated_episodes(
            spec.show,
            spec.tvdb,
            spec.count,
            spec.newest,
            spec.step,
            fleet.stack.nzb.as_bytes(),
        );
        for (release, grabs) in releases.iter_mut().zip(grabs) {
            release.item.size = Some(mebibytes * 1_048_576);
            release.item.grabs = Some(grabs);
        }
        fleet.indexer(id).set_releases(releases);
    }
    set_password(&fleet.stack);
    let visit = Visit::of(&fleet.stack).await;
    (fleet, visit)
}

fn base(fleet: &Fleet) -> String {
    format!("http://{}", fleet.stack.serve.addr)
}

/// The titles of the rows, as the browser shows them, in order.
const TITLES: &str = "JSON.stringify(Array.from(document.querySelectorAll('#results tr.release .row-name')).map((e) => e.textContent))";

async fn titles(browser: &Browser) -> Vec<String> {
    let text = browser.eval(TITLES).await;
    serde_json::from_str(text.as_str().unwrap()).unwrap()
}

fn expected(fleet: &Fleet, codes: &[(usize, usize)]) -> Vec<String> {
    codes
        .iter()
        .map(|(indexer, number)| fleet.spec(*indexer as u16).title(*number))
        .collect()
}

/// Alpha's episode `n` (`a(n)`) and Aardvark's.
const fn a(n: usize) -> (usize, usize) {
    (1, n)
}
const fn r(n: usize) -> (usize, usize) {
    (4, n)
}

/// The results of `query`, once the page has settled on them: until then a scroll is not a visitor's.
async fn open(browser: &Browser, fleet: &Fleet, visit: &Visit, query: &str) {
    let url = base(fleet);
    browser.sign_in(&url, &visit.session).await;
    browser
        .goto(&format!("{url}/search?type=search&q={query}"))
        .await;
    browser
        .wait_for(
            "document.querySelectorAll('#results tr.release').length === 8 \
             && document.querySelector('.htmx-added, .htmx-settling') === null",
            30,
        )
        .await;
}

async fn sorted_by(browser: &Browser, sort: &str, order: &str) {
    browser
        .wait_for(
            &format!(
                "new URL(location.href).searchParams.get('sort') === {} && \
                 new URL(location.href).searchParams.get('order') === {} && \
                 document.querySelectorAll('#results tr.release').length === 8",
                serde_json::to_string(sort).unwrap(),
                serde_json::to_string(order).unwrap()
            ),
            30,
        )
        .await;
}

/// How the table sits in the page, for what the browser made of it.
async fn layout(browser: &Browser) -> Value {
    let text = browser
        .eval(
            "(() => { const table = document.querySelector('#results'); \
             const page = document.querySelector('main.page'); \
             const style = getComputedStyle(page); \
             const inner = page.clientWidth - parseFloat(style.paddingLeft) - parseFloat(style.paddingRight); \
             const title = table.querySelector('tr.release td:first-child').getBoundingClientRect().width; \
             return JSON.stringify({ table: table.getBoundingClientRect().width, inner, title, \
               wide: document.documentElement.scrollWidth > innerWidth, \
               tag: table.tagName }); })()",
        )
        .await;
    serde_json::from_str(text.as_str().unwrap()).unwrap()
}

#[tokio::test]
async fn the_table_spans_the_pages_width_and_a_click_on_a_header_sorts_and_again_reverses() {
    let Some(browser) = Browser::start(2000, 1000, "light").await else {
        return;
    };
    let (fleet, visit) = fleet("sort-browser-click").await;
    open(&browser, &fleet, &visit, "").await;

    let page = layout(&browser).await;
    assert_eq!(page["tag"], "TABLE", "{page}");
    let (table, inner) = (
        page["table"].as_f64().unwrap(),
        page["inner"].as_f64().unwrap(),
    );
    assert!(
        (table - inner).abs() <= 1.0,
        "the table is as wide as the page's content, which is {inner}: {page}"
    );
    assert!(
        table > 1000.0,
        "on a 2000 pixel window the table is no 44 rem column: {page}"
    );
    assert_eq!(page["wide"], false, "{page}");

    let newest = expected(&fleet, &[r(1), a(1), r(2), a(2), r(3), a(3), r(4), a(4)]);
    assert_eq!(titles(&browser).await, newest);
    assert_eq!(
        browser
            .eval("document.querySelector('th[aria-sort]').textContent.trim()")
            .await,
        "Age"
    );

    // Grabs: a click gives the most first, and a release several indexers list is the sum of
    // them (12 + 0 + 7), not its best copy's 0.
    browser.click("th a[data-sort=grabs]").await;
    sorted_by(&browser, "grabs", "desc").await;
    assert_eq!(
        titles(&browser).await,
        expected(&fleet, &[r(1), r(3), a(1), a(2), a(3), a(4), r(4), r(2)])
    );
    assert_eq!(
        browser
            .eval("document.querySelector('th[aria-sort]').textContent.trim()")
            .await,
        "Grabs"
    );
    assert_eq!(
        browser
            .eval("document.querySelector('th[aria-sort]').getAttribute('aria-sort')")
            .await,
        "descending"
    );
    assert_eq!(
        browser
            .eval("Array.from(document.querySelectorAll('#results tr.release [data-f=grabs]')).map((e) => e.textContent).join(',')")
            .await,
        "30,25,19,19,19,19,8,3"
    );
    browser.assert_clean("sorted by grabs").await;

    // Again: the other way.
    browser.click("th a[data-sort=grabs]").await;
    sorted_by(&browser, "grabs", "asc").await;
    assert_eq!(
        titles(&browser).await,
        expected(&fleet, &[r(2), r(4), a(1), a(2), a(3), a(4), r(3), r(1)])
    );
    assert_eq!(
        browser
            .eval("document.querySelector('th[aria-sort]').getAttribute('aria-sort')")
            .await,
        "ascending"
    );

    // A reload is the same page. The one that is left has all that is waited for, until it is gone.
    browser
        .eval("window.__left = true; location.reload(); true")
        .await;
    browser.wait_for("window.__left === undefined", 30).await;
    sorted_by(&browser, "grabs", "asc").await;
    assert_eq!(
        titles(&browser).await,
        expected(&fleet, &[r(2), r(4), a(1), a(2), a(3), a(4), r(3), r(1)]),
        "a reload keeps the sort"
    );

    // Another column, then Age, which is the default and has nothing in its address.
    browser.click("th a[data-sort=size]").await;
    sorted_by(&browser, "size", "desc").await;
    let by_size = titles(&browser).await;
    assert!(
        by_size[..4].iter().all(|title| title.starts_with("Alpha")),
        "the 600 MB posts come before the 50 MB ones: {by_size:?}"
    );
    browser.click("th a[data-sort=title]").await;
    sorted_by(&browser, "title", "asc").await;
    assert_eq!(
        titles(&browser).await,
        expected(&fleet, &[r(1), r(2), r(3), r(4), a(1), a(2), a(3), a(4)])
    );
    browser.click("th a[data-sort=age]").await;
    browser
        .wait_for(
            "!new URL(location.href).searchParams.has('sort') && \
             document.querySelectorAll('#results tr.release').length === 8",
            30,
        )
        .await;
    assert_eq!(titles(&browser).await, newest);
    browser.assert_clean("every sort of the table").await;

    browser
        .call(json!({"cmd": "screenshot", "path": evidence().join("wide-2000-click-light.png")}))
        .await;
}

#[tokio::test]
async fn a_grab_in_a_sorted_table_leaves_the_rows_where_they_are() {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let (fleet, visit) = fleet("sort-browser-grab").await;
    open(&browser, &fleet, &visit, "&sort=grabs&order=desc").await;
    sorted_by(&browser, "grabs", "desc").await;
    let order = titles(&browser).await;
    browser.click("#results tr.release [data-grab]").await;
    browser
        .wait_for(
            "document.querySelector('#results tr.release [data-f=mark]')?.textContent === 'Completed'",
            60,
        )
        .await;
    assert_eq!(titles(&browser).await, order, "a grab does not move a row");
    assert_eq!(fleet.jobs(), 1);
    browser.assert_clean("a grab in a sorted table").await;
}

#[tokio::test]
async fn the_table_fits_a_laptop_with_its_title_wide_and_every_sort_link_works_on_a_phone() {
    let (fleet, visit) = fleet("sort-browser-sizes").await;
    for (device, width, height, mobile) in [
        ("wide-2000", 2000, 1000, false),
        ("laptop-1280", 1280, 900, false),
        ("phone", 390, 844, true),
    ] {
        for scheme in ["light", "dark"] {
            let Some(browser) = Browser::start(width, height, scheme).await else {
                return;
            };
            if mobile {
                browser
                    .call(json!({"cmd": "viewport", "width": width, "height": height, "mobile": true}))
                    .await;
            }
            let what = format!("{device}, {scheme}");
            open(&browser, &fleet, &visit, "").await;
            let page = layout(&browser).await;
            assert_eq!(page["wide"], false, "{what}: no sideways scrolling: {page}");
            let (table, inner) = (
                page["table"].as_f64().unwrap(),
                page["inner"].as_f64().unwrap(),
            );
            assert!(
                (table - inner).abs() <= 1.0,
                "{what}: the table is the page's width: {page}"
            );
            if !mobile {
                assert!(
                    page["title"].as_f64().unwrap() >= 300.0,
                    "{what}: the title column is wide enough to read: {page}"
                );
            }
            // Every sort link can be seen and reached, and a row shows what the columns say.
            let seen = browser
                .eval(
                    "JSON.stringify(Array.from(document.querySelectorAll('#results th a[data-sort]')).map((a) => { \
                       const r = a.getBoundingClientRect(); \
                       return { column: a.dataset.sort, shown: r.width > 0 && r.height > 0 && r.right <= innerWidth + 1 }; }))",
                )
                .await;
            let seen: Value = serde_json::from_str(seen.as_str().unwrap()).unwrap();
            let columns: Vec<&str> = seen
                .as_array()
                .unwrap()
                .iter()
                .map(|link| link["column"].as_str().unwrap())
                .collect();
            assert_eq!(
                columns,
                ["title", "indexer", "age", "size", "grabs", "category"],
                "{what}"
            );
            assert!(
                seen.as_array()
                    .unwrap()
                    .iter()
                    .all(|link| link["shown"] == true),
                "{what}: every sort link is on screen: {seen}"
            );
            let cells = browser
                .eval(
                    "(() => { const row = document.querySelector('#results tr.release'); \
                       const shown = Array.from(row.querySelectorAll('span, a, td')).filter((e) => { const r = e.getBoundingClientRect(); \
                         return e.childElementCount === 0 && r.width > 0 && r.height > 0 && r.right <= innerWidth + 1; }).map((e) => e.textContent.trim()); \
                       return JSON.stringify(['title', 'indexer', 'age', 'size', 'grabs'].map((f) => { \
                         const text = row.querySelector('[data-f=' + f + ']').textContent; \
                         return [f, f === 'title' ? row.querySelector('.row-name').getBoundingClientRect().width > 0 : shown.some((s) => s === text || s === text + ' ' + f)]; })); })()",
                )
                .await;
            let cells: Value = serde_json::from_str(cells.as_str().unwrap()).unwrap();
            assert!(
                cells.as_array().unwrap().iter().all(|cell| cell[1] == true),
                "{what}: title, indexer, age, size and grabs are all on screen: {cells}"
            );
            browser.assert_clean(&format!("{what}: the table")).await;
            browser
                .eval("document.querySelector('.list-head .count').scrollIntoView(); true")
                .await;
            browser
                .call(json!({"cmd": "screenshot", "path": evidence().join(format!("{device}-{scheme}.png"))}))
                .await;

            browser.click("th a[data-sort=size]").await;
            sorted_by(&browser, "size", "desc").await;
            assert_eq!(
                titles(&browser).await[..4]
                    .iter()
                    .filter(|t| t.starts_with("Alpha"))
                    .count(),
                4,
                "{what}: a click on Size sorts"
            );
            browser
                .eval("document.querySelector('.list-head .count').scrollIntoView(); true")
                .await;
            browser
                .call(json!({"cmd": "screenshot", "path": evidence().join(format!("{device}-sorted-{scheme}.png"))}))
                .await;
            browser.assert_clean(&format!("{what}: sorted")).await;
        }
    }
}

#[tokio::test]
async fn a_search_says_it_is_searching_and_the_button_is_off_while_the_slowest_indexer_answers() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let (fleet, visit) = fleet("search-busy").await;
    let url = base(&fleet);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/search")).await;
    assert_eq!(
        browser
            .eval("document.activeElement?.id")
            .await
            .as_str()
            .unwrap(),
        "search-q",
        "the cursor is in the box"
    );
    fleet
        .indexer(2)
        .set_faults(fusenet_testserver::IndexerFaults {
            api_delay: Some(std::time::Duration::from_secs(4)),
            ..fusenet_testserver::IndexerFaults::default()
        });
    browser
        .eval("document.getElementById('search-q').value = 'Alpha'; true")
        .await;
    // Posted to an iframe, so that the page stays for the test to look at while it waits.
    browser
        .eval(
            "(() => { document.querySelector('main').insertAdjacentHTML('beforeend', '<iframe name=\"sink\" hidden></iframe>'); \
             document.getElementById('search-form').target = 'sink'; \
             document.querySelector('#search-form button[type=submit]').click(); return true; })()",
        )
        .await;
    browser
        .wait_for(
            "document.getElementById('search-status')?.textContent.trim() === 'Searching 4 indexers…'",
            5,
        )
        .await;
    assert_eq!(
        browser
            .eval("document.querySelector('#search-form button[type=submit]').textContent")
            .await,
        "Searching…"
    );
    assert_eq!(
        browser
            .eval("document.querySelector('#search-form button[type=submit]').disabled")
            .await,
        true
    );
    browser
        .wait_for(
            "document.querySelector('iframe[name=sink]').contentDocument?.querySelectorAll('tr.release').length > 0",
            30,
        )
        .await;
    browser.assert_clean("a search that waits").await;
}

#[tokio::test]
async fn a_long_dotted_name_breaks_at_its_dots_so_the_table_fits_a_desktop_and_grab_is_in_view() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let show = "Copper.Valley.Ranch.Hands.Extended.Directors.Cut.Remastered";
    let fleet = Fleet::start(
        "search-long-name-browser",
        vec![Spec::new(1, show, 1001).dates(3, now() - 3600, 3600)],
    )
    .await;
    set_password(&fleet.stack);
    let visit = Visit::of(&fleet.stack).await;
    let title = fleet.spec(1).title(1);
    assert!(title.len() >= 85, "{title}");
    let url = base(&fleet);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/search?q=")).await;
    browser
        .wait_for(
            "document.querySelectorAll('#results tr.release').length === 3",
            30,
        )
        .await;
    let fit = browser
        .eval(
            "(() => { const grab = document.querySelector('#results tr.release [data-grab]').getBoundingClientRect(); \
             return JSON.stringify({ wide: document.documentElement.scrollWidth, inner: innerWidth, \
               right: grab.right, title: document.querySelector('#results .row-name').textContent }); })()",
        )
        .await;
    let fit: Value = serde_json::from_str(fit.as_str().unwrap()).unwrap();
    assert!(
        fit["wide"].as_f64().unwrap() <= fit["inner"].as_f64().unwrap(),
        "the page is no wider than the window: {fit}"
    );
    assert!(
        fit["right"].as_f64().unwrap() <= fit["inner"].as_f64().unwrap(),
        "the Grab button is in view: {fit}"
    );
    assert_eq!(fit["title"], title, "the name reads whole: {fit}");
    browser.assert_clean("a long name").await;
}

#[tokio::test]
async fn on_a_phone_the_failures_fold_into_one_line_and_the_first_result_is_above_the_bottom_bar() {
    let Some(browser) = Browser::start(390, 844, "light").await else {
        return;
    };
    let down = || fusenet_testserver::IndexerFaults {
        error: Some(fusenet_testserver::ErrorReply {
            status: 500,
            code: 900,
            description: "Internal error, the database is down".to_owned(),
        }),
        ..fusenet_testserver::IndexerFaults::default()
    };
    let at = now();
    let fleet = Fleet::start(
        "search-phone-failures",
        vec![
            Spec::new(1, "Alpha", 1001).dates(4, at - 3600, 3600),
            Spec::new(2, "Beta", 1002).faults(down()),
            Spec::new(3, "Gamma", 1003).faults(down()),
            Spec::new(4, "Delta", 1004).faults(down()),
            Spec::new(5, "Epsilon", 1005).faults(down()),
        ],
    )
    .await;
    set_password(&fleet.stack);
    let visit = Visit::of(&fleet.stack).await;
    let url = base(&fleet);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/search?q=")).await;
    browser
        .wait_for(
            "document.querySelectorAll('#results tr.release').length === 4 \
             && document.getElementById('search-notes')?.open === false",
            30,
        )
        .await;
    let seen = browser
        .eval(
            "(() => { const notes = document.getElementById('search-notes'); \
             const first = document.querySelector('#results tr.release').getBoundingClientRect(); \
             const bar = document.querySelector('nav.nav').getBoundingClientRect(); \
             return JSON.stringify({ open: notes.open, tag: notes.tagName, head: notes.querySelector('summary').textContent.trim(), \
               first: first.top, bar: bar.top }); })()",
        )
        .await;
    let seen: Value = serde_json::from_str(seen.as_str().unwrap()).unwrap();
    assert_eq!(seen["tag"], "DETAILS", "{seen}");
    assert_eq!(seen["open"], false, "{seen}");
    assert_eq!(
        seen["head"], "4 of 5 indexers could not be searched",
        "{seen}"
    );
    assert!(
        seen["first"].as_f64().unwrap() < seen["bar"].as_f64().unwrap(),
        "the first result shows above the bottom bar: {seen}"
    );
    browser.assert_clean("failures on a phone").await;
}

#[tokio::test]
async fn back_and_reload_return_to_the_release_that_was_on_the_screen() {
    let Some(browser) = Browser::start(390, 500, "light").await else {
        return;
    };
    let (fleet, visit) = fleet("search-place").await;
    open(&browser, &fleet, &visit, "S01").await;
    let loaded = "document.querySelectorAll('#results tr.release').length === 8";
    browser.eval("scrollTo(0, 400); true").await;
    browser
        .wait_for("scrollY === 400 && history.state?.top === 400", 15)
        .await;
    browser
        .eval("window.__left = true; document.querySelector('.nav a[href$=\"/history\"]').click(); true")
        .await;
    browser
        .wait_for("location.pathname === '/history' && !window.__left", 15)
        .await;
    browser.eval("history.back(); true").await;
    browser
        .wait_for(&format!("location.pathname === '/search' && {loaded}"), 30)
        .await;
    browser.wait_for("scrollY === 400", 5).await;

    browser
        .eval("window.__left = true; location.reload(); true")
        .await;
    browser
        .wait_for(&format!("!window.__left && {loaded}"), 30)
        .await;
    browser.wait_for("scrollY === 400", 5).await;

    // Another search is another page, which starts at its top.
    browser.click("th a[data-sort=size]").await;
    sorted_by(&browser, "size", "desc").await;
    assert_eq!(browser.eval("scrollY").await, 0);
    browser.assert_clean("the place in the results").await;
}

/// A phone's results: how far down the first release starts, the size of the text, and of each row its
/// height, whether several indexers list it, the lines of its name, and the height of its buttons.
const ROWS: &str = "(() => { const rows = Array.from(document.querySelectorAll('#results tr.release')); \
    return { first: rows[0].getBoundingClientRect().top + scrollY, wide: document.documentElement.scrollWidth > innerWidth, \
      rem: parseFloat(getComputedStyle(document.documentElement).fontSize), \
      rows: rows.map((row) => { const name = document.createRange(); name.selectNodeContents(row.querySelector('.row-name')); \
        return { height: row.getBoundingClientRect().height, copies: row.querySelector('.result-sources') !== null, \
          lines: new Set(Array.from(name.getClientRects()).map((r) => Math.round(r.top))).size, \
          small: Array.from(row.querySelectorAll('.col-state .btn')).filter((b) => b.checkVisibility() && b.getBoundingClientRect().height < 44).length, \
          says: row.innerText.replace(/\\s+/g, ' ') }; }) }; })()";

#[tokio::test]
async fn on_a_phone_the_results_start_near_the_top_and_a_release_is_a_short_row() {
    let Some(browser) = Browser::start(390, 844, "light").await else {
        return;
    };
    let (fleet, visit) = fleet("search-phone-rows").await;
    browser
        .call(json!({"cmd": "viewport", "width": 390, "height": 844, "mobile": true}))
        .await;
    open(&browser, &fleet, &visit, "S01").await;
    // The word for a job's state is said whole, and the headers to sort by stand apart.
    let cut = "(() => { const box = (e) => e.getBoundingClientRect(); \
        const heads = Array.from(document.querySelectorAll('#results thead a')).map(box); \
        return [...Array.from(document.querySelectorAll('#results [data-f=mark]')).filter((e) => box(e).right > box(e.closest('.result-job')).right + 0.5).map((e) => e.textContent), \
          ...heads.slice(1).filter((r, n) => r.left < heads[n].right).map((r) => r.left)]; })()";
    // One release that a job has, whose row offers it again, among the ones nobody has.
    browser.click("#results [data-grab]").await;
    browser
        .wait_for(
            "document.querySelector('#results [data-f=mark]')?.textContent === 'Completed'",
            60,
        )
        .await;
    for face in FACES {
        browser.face(face).await;
        let seen = browser.eval(ROWS).await;
        assert_eq!(seen["wide"], false, "{face}: {seen}");
        let rem = seen["rem"].as_f64().unwrap();
        let mut alone = Vec::new();
        for row in seen["rows"].as_array().unwrap() {
            let most = if row["lines"] == 1 { 6.0 } else { 7.5 };
            let height = row["height"].as_f64().unwrap();
            assert!(height <= most * rem, "{face}: {row}");
            assert_eq!(row["small"], 0, "{face}: {row}");
            if row["copies"] == false {
                alone.push(height);
            }
        }
        assert!(
            alone.iter().all(|height| (height - alone[0]).abs() < 0.5),
            "{face}: the row of a release that a job has is as tall as the rest: {seen}"
        );
        assert_eq!(browser.eval(cut).await, json!([]), "{face}");
        browser.assert_on_screen(face).await;
    }
    browser.face("own").await;
    let seen = browser.eval(ROWS).await;
    assert!(seen["first"].as_f64().unwrap() <= 360.0, "{seen}");
    let says = |text: &str| {
        seen["rows"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["says"].as_str().unwrap().contains(text))
            .count()
    };
    assert_eq!(says("Goes in tv"), 7, "where a grab would land: {seen}");
    assert_eq!(says("Completed in tv"), 1, "where the job is: {seen}");
    assert_eq!(says("30 grabs"), 1, "{seen}");
    // What a line cuts is in its title.
    assert_eq!(
        browser
            .eval("(() => { const line = document.querySelector('.release-facts'); line.dispatchEvent(new PointerEvent('pointerover', { bubbles: true })); return line.title; })()")
            .await,
        "Fake 4, 1h, 50.0 MB, 30 grabs"
    );
    browser.assert_clean("a phone's results").await;
}

#[tokio::test]
async fn on_a_desktop_a_release_a_job_has_is_as_tall_as_the_rest_and_its_line_is_one() {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let (fleet, visit) = fleet("search-row-heights").await;
    open(&browser, &fleet, &visit, "S01").await;
    browser
        .wait_for(
            "document.querySelector('#results [data-grab]') !== null",
            30,
        )
        .await;
    browser.click("#results [data-grab]").await;
    browser
        .wait_for(
            "document.querySelector('#results [data-regrab]') !== null",
            60,
        )
        .await;
    let seen = browser
        .eval(
            "(() => { const mid = (e) => { const r = e.getBoundingClientRect(); return (r.top + r.bottom) / 2; }; \
             const row = document.querySelector('tr.release:has([data-regrab])'); \
             const alone = Array.from(document.querySelectorAll('tr.release:not(:has(.result-sources))')); \
             return { heights: [...new Set(alone.map((e) => Math.round(e.getBoundingClientRect().height)))], \
               apart: Math.abs(mid(row.querySelector('[data-f=mark]')) - mid(row.querySelector('[data-regrab]'))), \
               name: Math.abs(mid(row.querySelector('.row-name')) - mid(row.querySelector('[data-regrab]'))), \
               lands: row.querySelector('[data-f=lands]').textContent }; })()",
        )
        .await;
    assert_eq!(seen["heights"].as_array().unwrap().len(), 1, "{seen}");
    assert!(seen["apart"].as_f64().unwrap() <= 3.0, "{seen}");
    assert!(seen["name"].as_f64().unwrap() <= 3.0, "{seen}");
    assert_eq!(seen["lands"], "tv", "Goes in says where the job is");
    browser.assert_clean("the heights of the rows").await;
}

#[tokio::test]
async fn changing_screen_keeps_the_release_being_read_in_place() {
    let Some(browser) = Browser::start(1600, 900, "light").await else {
        return;
    };
    let fleet = Fleet::start(
        "search-fold",
        vec![Spec::new(1, "Northlight", 1001).dates(40, now() - 3600, 86_400)],
    )
    .await;
    set_password(&fleet.stack);
    let visit = Visit::of(&fleet.stack).await;
    let url = base(&fleet);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/search?q=Northlight")).await;
    browser.wait_for("document.querySelectorAll('#results tr.release').length === 40 && !document.querySelector('.htmx-settling')", 30).await;
    for face in FACES {
        browser.face(face).await;
        browser
            .eval("document.querySelectorAll('#results tr.release')[19].scrollIntoView(); true")
            .await;
        browser
            .wait_for("history.state?.top === scrollY && scrollY > 0", 10)
            .await;
        for (width, height) in [(416, 657), (924, 698), (704, 932), (1600, 900)] {
            browser
                .call(json!({"cmd": "viewport", "width": width, "height": height, "mobile": true}))
                .await;
            let at = browser.eval(
                "new Promise(done => requestAnimationFrame(() => requestAnimationFrame(() => { \
                 const row = document.querySelectorAll('#results tr.release')[19]; \
                 done(row.getBoundingClientRect().top / parseFloat(getComputedStyle(document.documentElement).fontSize)); })))"
            ).await;
            assert!(
                at.as_f64().unwrap().abs() < 0.25,
                "{face}, {width}×{height}: row starts at {at} rem"
            );
        }
    }
    browser.assert_clean("changing screen in Search").await;
}
