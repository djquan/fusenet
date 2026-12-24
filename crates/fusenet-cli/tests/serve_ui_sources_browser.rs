//! A release with several sources on the Search page, in a real browser: headless Chrome against
//! the real `fusenet serve` with three fake indexers that list the same episodes. The page loads
//! with no CSP violation and no script error in light and dark, on a desktop and on a phone, its
//! disclosure opens and a copy of it can be grabbed, what an indexer sends stays text, and the
//! page is photographed closed and open in each of the four for `target/verify-evidence/`.
//!
//! A machine with no Chrome or no Node 22 skips them with a message, and `FUSENET_REQUIRE_BROWSER`
//! turns that into a failure (CI sets it).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::path::PathBuf;

use fusenet_testserver::{IndexerFaults, dated_episodes};
use serde_json::{Value, json};
use support::browser::Browser;
use support::fleet::{Fleet, Spec};
use support::ui::{HOSTILE, Visit, set_password};

/// Where the photographs go: `target/verify-evidence/search-sources/`, beside the journeys'.
fn evidence() -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/verify-evidence/search-sources");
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

/// Four indexers: Paper.Comets is listed by Fake 1, 2 and 3 a little differently,
/// Glass.Harbor.Part.Two by Fake 4 alone.
async fn fleet(name: &str) -> (Fleet, Visit) {
    let at = now();
    let fleet = Fleet::start(
        name,
        vec![
            Spec::new(1, "Paper.Comets", 1001).dates(4, at - 4 * 3600, 86_400),
            Spec::new(2, "Paper.Comets", 1001)
                .priority(10)
                .dates(4, at - 3 * 3600, 86_400),
            Spec::new(3, "Paper.Comets", 1001)
                .priority(20)
                .dates(4, at - 2 * 3600 - 600, 86_400),
            Spec::new(4, "Glass.Harbor.Part.Two", 1002).dates(4, at - 3600, 86_400),
        ],
    )
    .await;
    for (id, mebibytes, grabs) in [(1, 5120, 112), (2, 5150, 4), (3, 5130, 37)] {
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

/// What the page's results hold, for what the browser made of them.
const DOM: &str = "JSON.stringify({
  titles: Array.from(document.querySelectorAll('#results .row-name')).map((e) => e.textContent),
  badges: Array.from(document.querySelectorAll('#results [data-f=sources]')).map((e) => e.textContent),
  names: Array.from(document.querySelectorAll('#results [data-f=source-names]')).map((e) => e.textContent),
  copies: document.querySelectorAll('#results tr.copy').length,
  images: document.querySelectorAll('img').length,
  svgs: document.querySelectorAll('svg:not(#nav > a > svg.nav-icon)').length,
  scripts: Array.from(document.scripts).filter((s) => !s.src).length,
  handlers: Array.from(document.querySelectorAll('*')).filter((e) => e.hasAttribute('onerror') || e.hasAttribute('onload') || e.hasAttribute('onmouseover')).length,
  jslinks: Array.from(document.querySelectorAll('a')).filter((a) => a.href.toLowerCase().startsWith('javascript:')).length,
  foreign: Array.from(document.querySelectorAll('#results *')).map((e) => e.tagName).filter((t) => !['DIV', 'SPAN', 'B', 'A', 'BUTTON', 'P', 'DETAILS', 'SUMMARY', 'TABLE', 'CAPTION', 'THEAD', 'TBODY', 'TR', 'TH', 'TD', 'WBR'].includes(t)),
  wide: document.documentElement.scrollWidth > innerWidth,
  xss: window.__xss ?? null,
})";

async fn dom(browser: &Browser) -> Value {
    let text = browser.eval(DOM).await;
    serde_json::from_str(text.as_str().unwrap()).unwrap()
}

async fn open_search(browser: &Browser, fleet: &Fleet, visit: &Visit) {
    let url = base(fleet);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/search?type=search&q=")).await;
    browser
        .wait_for(
            "document.querySelectorAll('#results tr.release').length === 8",
            30,
        )
        .await;
}

#[tokio::test]
async fn a_release_with_several_sources_loads_clean_and_is_photographed_open_and_closed() {
    let (fleet, visit) = fleet("sources-browser-looks").await;
    let evidence = evidence();
    for (device, width, height, mobile) in
        [("desktop", 1280, 900, false), ("phone", 390, 844, true)]
    {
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
            open_search(&browser, &fleet, &visit).await;
            let page = dom(&browser).await;
            assert_eq!(
                page["badges"],
                json!(vec!["3 sources"; 4]),
                "{what}: the four episodes have three sources each: {page}"
            );
            assert_eq!(
                page["names"],
                json!(vec!["Fake 2, Fake 3, Fake 1"; 4]),
                "{what}"
            );
            assert_eq!(page["copies"], 12, "{what}");
            assert_eq!(page["wide"], false, "{what}: no sideways scrolling: {page}");
            assert_eq!(page["foreign"], json!([]), "{what}: {page}");
            browser
                .assert_clean(&format!("{what}: the page closed"))
                .await;
            assert_eq!(
                browser
                    .eval("document.querySelector('#results details').open")
                    .await,
                false,
                "{what}: the disclosure starts closed"
            );
            browser
                .eval("document.querySelector('#results details').closest('tr').scrollIntoView(); true")
                .await;
            browser
                .call(json!({"cmd": "screenshot", "path": evidence.join(format!("closed-{device}-{scheme}.png"))}))
                .await;

            browser.click("#results details summary").await;
            browser
                .wait_for(
                    "document.querySelector('#results details').open === true",
                    10,
                )
                .await;
            let shown = browser
                .eval(
                    "(() => { const t = document.querySelector('#results details table.copies'); \
                     const r = t.getBoundingClientRect(); \
                     return JSON.stringify({ shown: r.height > 0, within: r.right <= innerWidth + 1, \
                       wide: document.documentElement.scrollWidth > innerWidth, \
                       rows: t.querySelectorAll('tr.copy').length }); })()",
                )
                .await;
            let shown: Value = serde_json::from_str(shown.as_str().unwrap()).unwrap();
            assert_eq!(
                shown,
                json!({"shown": true, "within": true, "wide": false, "rows": 3}),
                "{what}: the table of copies fits the window"
            );
            browser
                .eval("document.querySelector('#results details').closest('tr').scrollIntoView(); true")
                .await;
            browser
                .call(json!({"cmd": "screenshot", "path": evidence.join(format!("open-{device}-{scheme}.png"))}))
                .await;
            browser
                .assert_clean(&format!("{what}: the disclosure open"))
                .await;
        }
    }
}

#[tokio::test]
async fn the_disclosure_opens_a_copy_grabs_alone_and_the_row_follows_it_with_no_script_error() {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let (fleet, visit) = fleet("sources-browser-grab").await;
    open_search(&browser, &fleet, &visit).await;
    let title = fleet.spec(1).title(2);
    let row = format!(
        "Array.from(document.querySelectorAll('#results tr.release')).find((li) => li.querySelector('.row-name').textContent === {})",
        serde_json::to_string(&title).unwrap()
    );
    assert_eq!(
        browser
            .eval(&format!(
                "{row}.querySelectorAll('[data-copy-grab]').length"
            ))
            .await,
        3,
        "a Grab for each of the three copies"
    );
    browser
        .eval(&format!("{row}.querySelector('summary').click(); true"))
        .await;
    browser
        .wait_for(&format!("{row}.querySelector('details').open"), 10)
        .await;
    // The Grab of the third copy: Fake 1's.
    browser
        .eval(&format!(
            "{row}.querySelectorAll('[data-copy-grab]')[2].click(); true"
        ))
        .await;
    browser
        .wait_for(
            &format!(
                "{row}.querySelector('.result-state [data-f=via]')?.textContent === 'from Fake 1'"
            ),
            30,
        )
        .await;
    browser
        .wait_for(
            &format!("{row}.querySelector('[data-f=mark]')?.textContent === 'Completed'"),
            60,
        )
        .await;
    assert_eq!(fleet.jobs(), 1);
    assert_eq!(
        (fleet.downloads(1), fleet.downloads(2), fleet.downloads(3)),
        (1, 0, 0),
        "the copy that was picked was the only one asked for"
    );
    let after = browser
        .eval(&format!(
            "JSON.stringify({{ open: {row}.querySelector('details').open, \
               rowGrab: {row}.querySelector('.result-state [data-grab]') !== null, \
               copyGrabs: Array.from({row}.querySelectorAll('[data-copy-grab]')).filter((b) => getComputedStyle(b).display !== 'none').length }})"
        ))
        .await;
    let after: Value = serde_json::from_str(after.as_str().unwrap()).unwrap();
    assert_eq!(
        after,
        json!({"open": true, "rowGrab": false, "copyGrabs": 0}),
        "the disclosure stays open and the copies of a release that has a job offer no Grab"
    );
    browser.assert_clean("a copy grabbed in the browser").await;

    // The one-click Grab of another episode, with the best copy taken down.
    let second = fleet.spec(1).title(3);
    let row = format!(
        "Array.from(document.querySelectorAll('#results tr.release')).find((li) => li.querySelector('.row-name').textContent === {})",
        serde_json::to_string(&second).unwrap()
    );
    fleet.indexer(2).set_faults(IndexerFaults {
        takedowns: [(
            fleet.spec(1).guid(3),
            fusenet_testserver::Takedown::NotFound,
        )]
        .into(),
        ..IndexerFaults::default()
    });
    browser
        .eval(&format!(
            "{row}.querySelector('.result-state [data-grab]').click(); true"
        ))
        .await;
    browser
        .wait_for(
            &format!(
                "{row}.querySelector('.result-state [data-f=via]')?.textContent === 'from Fake 3'"
            ),
            30,
        )
        .await;
    browser
        .assert_clean("a grab that fell back, in the browser")
        .await;

    // Every copy of episode 4 refused: the answer is a notice with a line for each source.
    let guid = fleet.spec(1).guid(4);
    for id in [1, 2, 3] {
        fleet.indexer(id).set_faults(IndexerFaults {
            takedowns: [(guid.clone(), fusenet_testserver::Takedown::NotFound)].into(),
            ..IndexerFaults::default()
        });
    }
    let fourth = format!(
        "Array.from(document.querySelectorAll('#results tr.release')).find((li) => li.querySelector('.row-name').textContent === {})",
        serde_json::to_string(&fleet.spec(1).title(4)).unwrap()
    );
    browser
        .eval(&format!(
            "{fourth}.querySelector('.result-state [data-grab]').click(); true"
        ))
        .await;
    let cell = format!("{fourth}.querySelector('.result-state')");
    browser
        .wait_for(
            &format!("{cell}.querySelector('[data-f=refused]') !== null"),
            30,
        )
        .await;
    let lines = browser
        .eval(&format!(
            "JSON.stringify(Array.from({cell}.querySelectorAll('[data-source]')).map((e) => e.textContent))"
        ))
        .await;
    let lines: Vec<String> = serde_json::from_str(lines.as_str().unwrap()).unwrap();
    assert_eq!(
        lines.len(),
        3,
        "a line for each of the three sources: {lines:?}"
    );
    for (line, name) in lines.iter().zip(["Fake 2 ", "Fake 3 ", "Fake 1 "]) {
        assert!(line.starts_with(name), "{line}");
    }
    assert_eq!(
        browser
            .eval("document.getElementById('notice').hidden")
            .await,
        true,
        "a refusal is in the row, not in a notice that goes away"
    );
    assert_eq!(fleet.jobs(), 2, "nothing was added by the refused grab");
    assert_eq!(
        browser
            .eval(&format!(
                "{fourth}.querySelector('.result-state [data-grab]') !== null"
            ))
            .await,
        true,
        "the row still offers its Grab"
    );
    browser
        .call(json!({"cmd": "screenshot", "path": evidence().join("refused-desktop-light.png")}))
        .await;
    browser.assert_clean("every copy refused").await;
}

#[tokio::test]
async fn what_indexers_send_is_text_in_the_badge_the_copies_and_the_buttons() {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let (fleet, visit) = fleet("sources-browser-hostile").await;
    for id in [2, 3] {
        fleet.indexer(id).set_faults(IndexerFaults {
            hostile_strings: true,
            ..IndexerFaults::default()
        });
    }
    let config = std::fs::read_to_string(&fleet.stack.serve.config).unwrap();
    let renamed = config.replacen("name = \"Fake 3\"", &format!("name = \"{HOSTILE}\""), 1);
    std::fs::write(&fleet.stack.serve.config, renamed).unwrap();
    assert_eq!(fleet.stack.serve.reload().await.status, 200);

    let url = base(&fleet);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/search?type=search&q=")).await;
    browser
        .wait_for(
            "document.querySelectorAll('#results tr.release').length >= 8",
            30,
        )
        .await;
    let page = dom(&browser).await;
    assert_eq!(page["images"], 0, "an element was made of a name: {page}");
    assert_eq!(page["svgs"], 0, "{page}");
    assert_eq!(page["scripts"], 0, "{page}");
    assert_eq!(page["handlers"], 0, "{page}");
    assert_eq!(page["jslinks"], 0, "{page}");
    assert_eq!(page["foreign"], json!([]), "{page}");
    assert_eq!(page["xss"], Value::Null, "something ran as code: {page}");
    assert!(
        page["names"]
            .as_array()
            .unwrap()
            .iter()
            .any(|names| names.as_str() == Some(&format!("Fake 2, {HOSTILE}"))),
        "the indexer's name is text in the badge: {page}"
    );
    assert!(
        page["titles"].as_array().unwrap().iter().any(|title| title
            .as_str()
            .unwrap()
            .contains("<script>alert(1)</script>")),
        "and a title's markup is text: {page}"
    );
    browser.click("#results details summary").await;
    browser
        .wait_for(
            "document.querySelector('#results details').open === true",
            10,
        )
        .await;
    assert_eq!(
        browser
            .eval("Array.from(document.querySelectorAll('#results tr.copy td:first-child')).map((e) => e.textContent).includes('<img src=x onerror=alert(1)>')")
            .await,
        true,
        "a copy's indexer name is text in the disclosure too"
    );
    browser.assert_clean("hostile sources").await;
}

#[tokio::test]
async fn a_grab_into_menu_on_each_row_grabs_there_and_the_goes_in_cell_says_where_it_went() {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let (fleet, visit) = fleet("sources-browser-grab-into").await;
    open_search(&browser, &fleet, &visit).await;
    let row = "document.querySelector('#results tr.release')";
    assert_eq!(
        browser
            .eval(&format!(
                "{row}.querySelector('[data-f=lands]').textContent"
            ))
            .await,
        "tv"
    );
    assert_eq!(
        browser
            .eval(&format!(
                "{row}.querySelector('.grab-menu .menu-items').checkVisibility()"
            ))
            .await,
        false,
        "the menu is shut"
    );
    browser
        .eval(&format!(
            "{row}.querySelector('.grab-menu > summary').click(); true"
        ))
        .await;
    browser
        .wait_for(
            &format!("{row}.querySelector('.grab-menu .menu-items').checkVisibility()"),
            5,
        )
        .await;
    assert_eq!(
        browser
            .eval(&format!(
                "Array.from({row}.querySelectorAll('.grab-menu [data-grab-into]')).map((b) => b.textContent).join(',')"
            ))
            .await,
        "tv,movies,music,Default"
    );
    browser
        .eval(&format!(
            "Array.from({row}.querySelectorAll('.grab-menu [data-grab-into]')).find((b) => b.textContent === 'movies').click(); true"
        ))
        .await;
    browser
        .wait_for(
            &format!("{row}.querySelector('[data-f=into]')?.textContent === 'in movies'"),
            30,
        )
        .await;
    assert_eq!(
        browser
            .eval(&format!(
                "{row}.querySelector('[data-f=lands]').textContent"
            ))
            .await,
        "movies",
        "the cell says where the grab went"
    );
    // Another row is untouched, and a click elsewhere shuts a menu.
    assert_eq!(
        browser
            .eval("document.querySelectorAll('#results tr.release')[1].querySelector('[data-f=lands]').textContent")
            .await,
        "tv"
    );
    // The menu is one of the frame's menus: Escape shuts it and puts the focus back on its
    // button, and a click elsewhere shuts it.
    let second = "document.querySelectorAll('#results tr.release')[1]";
    let shown = format!("{second}.querySelector('.grab-menu .menu-items').checkVisibility()");
    let summary = format!("{second}.querySelector('.grab-menu > summary')");
    browser
        .eval(&format!("{summary}.focus(); {summary}.click(); true"))
        .await;
    browser.wait_for(&shown, 5).await;
    browser.press("Escape").await;
    assert_eq!(browser.eval(&shown).await, false, "Escape shuts the menu");
    assert_eq!(
        browser
            .eval(&format!("document.activeElement === {summary}"))
            .await,
        true,
        "and the focus is back on its button"
    );
    browser.eval(&format!("{summary}.click(); true")).await;
    browser.wait_for(&shown, 5).await;
    browser
        .eval("document.querySelector('h1').click(); true")
        .await;
    assert_eq!(
        browser.eval(&shown).await,
        false,
        "a click elsewhere shuts it"
    );
    browser.assert_clean("the grab-into menu").await;
}

#[tokio::test]
async fn season_and_episode_show_only_when_the_category_is_tv_and_the_form_is_one_row() {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let (fleet, visit) = fleet("sources-browser-tv-fields").await;
    let url = base(&fleet);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/search")).await;
    let shown = |id: &str| format!("document.getElementById('{id}').checkVisibility()");
    let pick = |value: &str| {
        format!(
            "(() => {{ const s = document.getElementById('search-cat'); s.value = {}; s.dispatchEvent(new Event('change', {{ bubbles: true }})); return s.value; }})()",
            serde_json::to_string(value).unwrap()
        )
    };
    for (value, tv) in [
        ("", false),
        ("5000", true),
        ("5040", true),
        ("2000", false),
        ("5000", true),
    ] {
        browser.eval(&pick(value)).await;
        for id in ["search-season", "search-ep"] {
            assert_eq!(
                browser.eval(&shown(id)).await,
                tv,
                "{id} with the category {value:?}"
            );
        }
    }
    browser.eval(&pick("")).await;
    let tops = browser
        .eval(
            "JSON.stringify(['search-q', 'search-cat', 'search-indexer'].map((id) => Math.round(document.getElementById(id).getBoundingClientRect().top)).concat([Math.round(document.querySelector('#search-form button[type=submit]').getBoundingClientRect().top)]))",
        )
        .await;
    let tops: Vec<i64> = serde_json::from_str(tops.as_str().unwrap()).unwrap();
    let spread = tops.iter().max().unwrap() - tops.iter().min().unwrap();
    assert!(
        spread < 20,
        "the box, the category, the indexer and the button share a row: {tops:?}"
    );

    // A hidden Season does not ride along with a search for another category.
    browser.eval(&pick("5000")).await;
    browser
        .eval("document.getElementById('search-season').value = '3'; true")
        .await;
    browser.eval(&pick("2000")).await;
    browser
        .eval("document.getElementById('search-q').value = 'Harbor'; document.querySelector('#search-form button[type=submit]').click(); true")
        .await;
    browser
        .wait_for("location.search.includes('cat=2000')", 30)
        .await;
    assert!(
        !browser
            .eval("location.search")
            .await
            .as_str()
            .unwrap()
            .contains("season="),
        "the hidden field is not sent"
    );
    browser.assert_clean("the TV fields").await;
}

/// Whether each of the named elements is on one line, and cut with its whole text on its cell
/// when it is too long, for what the browser made of them.
const ONE_LINE: &str = "JSON.stringify(Array.from(document.querySelectorAll('#results tr.release')).flatMap((row) => \
    ['indexer', 'category', 'lands'].map((f) => { \
      const span = row.querySelector('[data-f=' + f + ']'); \
      const cell = span.closest('td'); \
      return { f, lines: span.getClientRects().length, title: cell.title, text: span.textContent, wrap: getComputedStyle(cell).whiteSpace }; })))";

#[tokio::test]
async fn no_indexer_or_category_cell_is_more_than_one_line_at_1280_and_2000_pixels() {
    for (width, height) in [(1280, 900), (2000, 1000)] {
        let Some(browser) = Browser::start(width, height, "light").await else {
            return;
        };
        let (fleet, visit) = fleet(&format!("sources-browser-oneline-{width}")).await;
        open_search(&browser, &fleet, &visit).await;
        let cells: Value =
            serde_json::from_str(browser.eval(ONE_LINE).await.as_str().unwrap()).unwrap();
        let cells = cells.as_array().unwrap();
        assert_eq!(cells.len(), 24, "{width}");
        for cell in cells {
            assert_eq!(
                cell["lines"], 1,
                "{width}: {} is on one line: {cell}",
                cell["f"]
            );
            assert_eq!(
                cell["wrap"], "nowrap",
                "{width}: a name is cut with an ellipsis, never broken: {cell}"
            );
            if cell["f"] != "lands" {
                assert_eq!(
                    cell["title"], cell["text"],
                    "{width}: the cell holds its whole text in its title: {cell}"
                );
            }
        }
        browser.assert_clean(&format!("{width}: one line")).await;
    }
}

#[tokio::test]
async fn on_a_phone_the_filters_are_behind_a_disclosure_that_says_what_is_set() {
    let Some(browser) = Browser::start(390, 844, "light").await else {
        return;
    };
    let (fleet, visit) = fleet("sources-browser-filters").await;
    let url = base(&fleet);
    browser.sign_in(&url, &visit.session).await;
    browser
        .call(json!({"cmd": "viewport", "width": 390, "height": 844, "mobile": true}))
        .await;
    browser
        .goto(&format!("{url}/search?cat=5000&q=Comets&season=1&ep=3"))
        .await;
    browser
        .wait_for("document.querySelector('#results') !== null", 30)
        .await;
    let state = |expr: &str| format!("document.querySelector('details.search-filters').{expr}");
    assert_eq!(
        browser.eval(&state("open")).await,
        false,
        "closed on a phone"
    );
    assert_eq!(
        browser
            .eval("document.querySelector('details.search-filters > summary').textContent.trim()")
            .await,
        "Filters: TV · S1E3"
    );
    assert_eq!(
        browser
            .eval("document.getElementById('search-cat').checkVisibility()")
            .await,
        false,
        "the category is behind the disclosure"
    );
    assert_eq!(
        browser
            .eval("document.getElementById('search-q').checkVisibility()")
            .await,
        true,
        "the box and the button are not"
    );
    browser
        .eval("document.querySelector('details.search-filters > summary').click(); true")
        .await;
    assert_eq!(
        browser
            .eval("document.getElementById('search-cat').checkVisibility()")
            .await,
        true
    );
    for face in support::browser::FACES {
        browser.face(face).await;
        let aligned = browser
            .eval(
                r"(() => {
              const box = (s) => document.querySelector(s).getBoundingClientRect();
              const query = box('#search-q'), indexer = box('#search-indexer');
              return Math.abs(query.left - indexer.left) < 1 &&
                Math.abs(box('#search-form button[type=submit]').right - indexer.right) < 1 &&
                Math.abs(box('#search-season').top - box('#search-ep').top) < 1;
            })()",
            )
            .await;
        assert_eq!(aligned, true, "the episode pair and the indexer, {face}");
    }
    browser.face("own").await;
    browser.assert_clean("the phone's filters").await;

    // A desktop shows them all, and no summary.
    browser
        .call(json!({"cmd": "viewport", "width": 1280, "height": 900, "mobile": false}))
        .await;
    browser
        .goto(&format!("{url}/search?cat=5000&q=Comets"))
        .await;
    assert_eq!(
        browser
            .eval("document.getElementById('search-cat').checkVisibility()")
            .await,
        true
    );
    assert_eq!(
        browser
            .eval("document.querySelector('details.search-filters > summary').checkVisibility()")
            .await,
        false,
        "nothing to open on a desktop"
    );
}

#[tokio::test]
async fn on_a_phone_an_indexer_with_a_long_error_keeps_its_name_and_address_on_one_line() {
    let Some(browser) = Browser::start(390, 844, "light").await else {
        return;
    };
    let (fleet, visit) = fleet("sources-browser-phone-indexers").await;
    open_search(&browser, &fleet, &visit).await;
    fleet.indexer(1).set_faults(IndexerFaults {
        error: Some(fusenet_testserver::ErrorReply {
            status: 500,
            code: 900,
            description: "Internal error, the database is down and will be for a long time yet"
                .to_owned(),
        }),
        ..IndexerFaults::default()
    });
    browser
        .call(json!({"cmd": "viewport", "width": 390, "height": 844, "mobile": true}))
        .await;
    browser
        .goto(&format!("{}/settings/indexers", base(&fleet)))
        .await;
    browser
        .eval("document.querySelector('#indexer-1 button[data-act=test]').click(); true")
        .await;
    browser
        .wait_for(
            "document.querySelector('#indexer-1 [data-f=error]')?.textContent.includes('database is down')",
            30,
        )
        .await;
    let lines = browser
        .eval(
            "JSON.stringify(['name', 'url'].map((f) => { const e = document.querySelector('#indexer-1 [data-f=' + f + ']'); \
             return [f, e.getClientRects().length, Math.round(e.getBoundingClientRect().height)]; }))",
        )
        .await;
    let lines: Vec<(String, u64, u64)> = serde_json::from_str(lines.as_str().unwrap()).unwrap();
    for (field, rects, height) in lines {
        assert_eq!(rects, 1, "{field} is on one line");
        assert!(height < 40, "{field} is {height} px tall");
    }
    assert_eq!(
        browser
            .eval("document.documentElement.scrollWidth > innerWidth")
            .await,
        false
    );
    browser.assert_clean("a phone's indexer row").await;
}

#[tokio::test]
async fn find_lists_only_the_releases_whose_titles_have_every_word_typed_and_keeps_them_in_the_address()
 {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let (fleet, visit) = fleet("sources-browser-filter").await;
    open_search(&browser, &fleet, &visit).await;
    let rows = "document.querySelectorAll('#results tr.release').length";
    let find = |text: &str| {
        format!(
            "(() => {{ const i = document.getElementById('results-find'); i.value = {}; i.form.requestSubmit(); return true; }})()",
            serde_json::to_string(text).unwrap()
        )
    };
    let found = |param: &str, count: usize| {
        format!(
            "new URL(location.href).searchParams.get('find') === {} && document.getElementById('results') !== null && {rows} === {count}",
            serde_json::to_string(param).unwrap()
        )
    };
    assert_eq!(browser.eval(rows).await, 8);
    browser.eval(&find("harbor part")).await;
    browser.wait_for(&found("harbor part", 4), 30).await;
    assert_eq!(
        browser
            .eval("document.querySelector('[data-f=count]').textContent")
            .await,
        "4 releases"
    );
    browser.eval(&find("HARBOR s01e02")).await;
    browser.wait_for(&found("HARBOR s01e02", 1), 30).await;
    // On a phone a row is a card, and Find is the same.
    browser
        .call(json!({"cmd": "viewport", "width": 390, "height": 844, "mobile": true}))
        .await;
    browser.eval(&find("harbor")).await;
    browser.wait_for(&found("harbor", 4), 30).await;
    browser.assert_clean("Find").await;
}

#[tokio::test]
async fn edit_opens_from_the_row_and_the_delete_inside_it_asks_by_name_and_says_what_it_deleted() {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let (fleet, visit) = fleet("sources-browser-delete").await;
    let url = base(&fleet);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/settings/indexers")).await;
    browser
        .wait_for(
            "[1, 2, 3, 4].every((id) => document.querySelector('#indexer-' + id + ' [data-f=status]')?.textContent === 'Working')",
            30,
        )
        .await;
    let edit = "#indexer-4 [data-act=edit]";
    let form = "document.querySelector('#indexer-4 .item-edit-box form')";
    let place = format!(
        "JSON.stringify((() => {{ const r = document.querySelector('{edit}').getBoundingClientRect(); return [Math.round(r.left), Math.round(r.top)]; }})())"
    );
    let word = format!(
        "Array.from(document.querySelectorAll('{edit} .edit-word, {edit} .close-word')).filter((e) => getComputedStyle(e).visibility === 'visible').map((e) => e.textContent).join()"
    );
    assert_eq!(
        browser.eval(&format!("{form}.checkVisibility()")).await,
        false
    );
    assert_eq!(browser.eval(&word).await, "Edit");
    let before = browser.eval(&place).await;
    browser.click(edit).await;
    assert_eq!(
        browser.eval(&format!("{form}.checkVisibility()")).await,
        true
    );
    assert_eq!(browser.eval(&word).await, "Close");
    assert_eq!(
        browser.eval(&place).await,
        before,
        "Edit keeps its place when it opens"
    );
    assert_eq!(
        browser
            .eval(&format!(
                "{form}.getBoundingClientRect().top >= document.querySelector('{edit}').getBoundingClientRect().bottom \
                 && {form}.getBoundingClientRect().width > document.querySelector('#indexer-4').getBoundingClientRect().width * 0.9"
            ))
            .await,
        true,
        "the form is under the row, as wide as it"
    );
    assert_eq!(
        browser
            .eval("document.querySelector('#indexer-4 details.item-edit-box').open")
            .await,
        true
    );
    // The row refreshes by itself, but not under a form that is open.
    browser
        .eval("document.querySelector('#indexer-4 input[name=name]').value = 'Typed'; true")
        .await;

    browser
        .click("#indexer-4 .item-edit-box [data-act=delete]")
        .await;
    assert_eq!(
        browser.question().await,
        "Delete Fake 4? Sonarr, Radarr and Lidarr stop searching it through fusenet."
    );
    browser.decline().await;
    assert_eq!(
        browser
            .eval("document.querySelector('#indexer-4 input[name=name]').value")
            .await,
        "Typed",
        "No leaves the form as it was"
    );
    browser
        .click("#indexer-4 .item-edit-box [data-act=delete]")
        .await;
    browser.confirm().await;
    browser
        .wait_for("document.getElementById('indexer-4') === null", 30)
        .await;
    assert_eq!(
        browser
            .eval("document.getElementById('notice-text').textContent")
            .await,
        "Deleted Fake 4."
    );
    assert_eq!(
        browser
            .eval("document.getElementById('notice').dataset.kind")
            .await,
        "ok"
    );
    browser.assert_clean("delete from the edit form").await;
}

#[tokio::test]
async fn test_all_tests_every_indexer_and_says_how_many_work() {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let (fleet, visit) = fleet("sources-browser-test-all").await;
    let url = base(&fleet);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/settings/indexers")).await;
    browser
        .wait_for(
            "[1, 2, 3, 4].every((id) => document.querySelector('#indexer-' + id + ' [data-f=status]')?.textContent === 'Working')",
            30,
        )
        .await;
    browser.click("button[data-act=test-all]").await;
    browser
        .wait_for(
            "document.getElementById('notice-text').textContent === 'Tested 4 indexers: 4 working.'",
            30,
        )
        .await;
    assert_eq!(
        browser
            .eval("document.querySelectorAll('#indexers [data-f=result]').length")
            .await,
        4,
        "each row says what its test found"
    );
    browser.assert_clean("test all").await;
}

#[tokio::test]
async fn a_refused_edit_marks_its_field_and_a_failed_add_offers_add_anyway_in_a_real_browser() {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let (fleet, visit) = fleet("sources-browser-forms").await;
    let url = base(&fleet);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/settings/indexers")).await;
    browser
        .wait_for(
            "[1, 2, 3, 4].every((id) => document.querySelector('#indexer-' + id + ' [data-f=status]')?.textContent === 'Working')",
            30,
        )
        .await;
    browser.click("#indexer-1 [data-act=edit]").await;
    browser
        .eval("document.querySelector('#indexer-1 [name=priority]').value = '99'; document.querySelector('#indexer-1 .item-edit-box form button[type=submit]').click(); true")
        .await;
    browser
        .wait_for(
            "document.querySelector('#indexer-1 [name=priority]')?.getAttribute('aria-invalid') === 'true'",
            15,
        )
        .await;
    assert_eq!(
        browser
            .eval("document.querySelector('#indexer-1 .item-edit-box form').checkVisibility()")
            .await,
        true,
        "the form is open with the message under the field"
    );
    assert!(
        browser
            .eval("document.querySelector('#indexer-1 .field-error').textContent")
            .await
            .as_str()
            .unwrap()
            .starts_with("Priority is a whole number from 1 to 50."),
    );

    browser.click("#indexer-new > summary").await;
    let server = fleet.indexer(1).url();
    browser
        .eval(&format!(
            "(() => {{ const f = document.getElementById('add-url'); f.elements.name.value = 'Delta'; f.elements.url.value = {}; f.elements.api_key.value = 'any-key'; f.elements.api_path.value = '/nope'; f.elements.allow_private.checked = true; return true; }})()",
            serde_json::to_string(&server).unwrap()
        ))
        .await;
    browser
        .eval("document.querySelector('#add-url button[type=submit]').click(); true")
        .await;
    browser
        .wait_for(
            "document.querySelector('#add-url-result button[data-anyway]') !== null",
            15,
        )
        .await;
    assert!(
        browser
            .eval("document.getElementById('add-url-result').textContent")
            .await
            .as_str()
            .unwrap()
            .contains("Test failed:")
    );
    assert_eq!(
        browser
            .eval("document.getElementById('add-url').elements.name.value")
            .await,
        "Delta",
        "the form kept what was typed"
    );
    browser.click("#add-url-result button[data-anyway]").await;
    browser
        .wait_for("document.getElementById('indexer-5') !== null", 15)
        .await;
    browser
        .assert_clean_but("the forms", &["status of 422", "status of 200"])
        .await;
}

fn ux_evidence() -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/verify-evidence/ux-l3");
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The page as it is at 1280, 2000 and 390 wide, in the light and the dark scheme, named
/// `{name}-{size}-{scheme}.png`. The window ends as it began.
async fn photograph(browser: &Browser, name: &str, tall: u32) {
    for (size, w, h, mobile) in [
        ("desktop", 1280, tall.min(900), false),
        ("wide", 2000, tall.min(1000), false),
        ("phone", 390, tall.max(844), true),
    ] {
        for scheme in ["light", "dark"] {
            browser
                .call(json!({"cmd": "scheme", "value": scheme}))
                .await;
            browser
                .call(json!({"cmd": "viewport", "width": w, "height": h, "mobile": mobile}))
                .await;
            tokio::time::sleep(std::time::Duration::from_millis(400)).await;
            browser
                .call(json!({"cmd": "screenshot", "path": ux_evidence().join(format!("{name}-{size}-{scheme}.png"))}))
                .await;
        }
    }
    browser
        .call(json!({"cmd": "scheme", "value": "light"}))
        .await;
    browser
        .call(json!({"cmd": "viewport", "width": 1280, "height": 800, "mobile": false}))
        .await;
}

#[tokio::test]
async fn the_search_and_indexers_pages_are_photographed_for_a_person_to_look_at() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let (fleet, visit) = fleet("sources-browser-photos").await;
    let url = base(&fleet);
    browser.sign_in(&url, &visit.session).await;

    browser.goto(&format!("{url}/search")).await;
    photograph(&browser, "search-empty", 600).await;
    browser.goto(&format!("{url}/search?q=")).await;
    browser
        .wait_for(
            "document.querySelectorAll('#results tr.release').length === 8",
            30,
        )
        .await;
    photograph(&browser, "search-results", 900).await;
    browser
        .eval("document.querySelector('#results tr.release .grab-menu > summary').click(); true")
        .await;
    photograph(&browser, "search-grab-menu", 900).await;
    browser
        .goto(&format!("{url}/search?q=&sort=size&order=desc"))
        .await;
    photograph(&browser, "search-sorted", 900).await;
    browser.goto(&format!("{url}/search?q=Comets+S01E02")).await;
    photograph(&browser, "search-sxe", 700).await;

    // An indexer that fails: a note above the results, and its row on Indexers.
    fleet.indexer(3).set_faults(IndexerFaults {
        error: Some(fusenet_testserver::ErrorReply {
            status: 500,
            code: 900,
            description: "Internal error, the database is down".to_owned(),
        }),
        ..IndexerFaults::default()
    });
    browser.goto(&format!("{url}/search?q=Comets")).await;
    browser
        .wait_for("document.getElementById('search-notes') !== null", 30)
        .await;
    photograph(&browser, "search-note", 900).await;

    browser.goto(&format!("{url}/settings/indexers")).await;
    browser
        .wait_for(
            "document.querySelector('#indexer-3 [data-f=status]')?.textContent === 'Failing'",
            30,
        )
        .await;
    photograph(&browser, "indexers-list", 800).await;
    browser.click("#indexer-1 [data-act=edit]").await;
    browser.click("#indexer-new > summary").await;
    photograph(&browser, "indexers-forms", 1500).await;
    browser.assert_clean("the photographs").await;
}

#[tokio::test]
async fn searching_from_a_closed_filter_keeps_the_season_and_episode() {
    let Some(browser) = Browser::start(416, 657, "dark").await else {
        return;
    };
    let (fleet, visit) = fleet("cover-search-tv").await;
    let url = base(&fleet);
    browser.sign_in(&url, &visit.session).await;
    browser
        .goto(&format!("{url}/search?cat=5000&q=Comets&season=1&ep=3"))
        .await;
    browser
        .wait_for("document.querySelector('#results') !== null", 30)
        .await;
    assert_eq!(
        browser
            .eval("document.querySelector('.search-filters').open")
            .await,
        false
    );
    browser
        .eval("document.querySelector('#search-q').value = 'Paper'; true")
        .await;
    browser.click("#search-form button[type=submit]").await;
    browser
        .wait_for(
            "new URL(location.href).searchParams.get('q') === 'Paper'",
            15,
        )
        .await;
    let chosen = browser
        .eval("['cat', 'season', 'ep'].map(k => new URL(location.href).searchParams.get(k))")
        .await;
    assert_eq!(chosen, json!(["5000", "1", "3"]));
    browser.assert_clean("submitting folded TV filters").await;
}

#[tokio::test]
async fn the_filter_being_edited_stays_open_when_folding_and_the_summary_follows_the_edit() {
    let Some(browser) = Browser::start(924, 698, "light").await else {
        return;
    };
    let (fleet, visit) = fleet("inner-search-tv").await;
    // The parentheses belong to the name, even when they resemble a status.
    let config = &fleet.stack.serve.config;
    let renamed = std::fs::read_to_string(config).unwrap().replacen(
        "name = \"Fake 1\"",
        "name = \"Library (West)\"",
        1,
    );
    std::fs::write(config, renamed).unwrap();
    assert_eq!(fleet.stack.serve.reload().await.status, 200);
    let url = base(&fleet);
    browser.sign_in(&url, &visit.session).await;
    browser
        .goto(&format!(
            "{url}/search?cat=5000&q=Comets&season=1&ep=3&indexer=1"
        ))
        .await;
    browser
        .wait_for("document.querySelector('#results') !== null", 30)
        .await;
    browser.eval("(() => { const ep = document.querySelector('#search-ep'); ep.focus(); ep.value = '4'; ep.dispatchEvent(new Event('input', {bubbles: true})); return true; })()").await;
    for (w, h) in [(416, 657), (924, 698), (416, 657)] {
        browser
            .call(json!({"cmd":"viewport", "width":w, "height":h, "mobile":true}))
            .await;
        let kept = browser.eval(
            "new Promise(done => requestAnimationFrame(() => requestAnimationFrame(() => \
             done([document.activeElement.id, document.querySelector('#search-ep').checkVisibility()]))))"
        ).await;
        assert_eq!(kept, json!(["search-ep", true]), "{w}×{h}");
    }
    browser.click(".search-filters > summary").await;
    assert_eq!(
        browser
            .eval("document.querySelector('.search-filters > summary').textContent.trim()")
            .await,
        "Filters: TV · S1E4 · Library (West)"
    );
    browser.assert_clean("a filter edit while folding").await;
}
