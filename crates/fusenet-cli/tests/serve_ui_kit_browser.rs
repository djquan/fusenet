//! The kit every page is drawn with, in headless Chrome against a real `fusenet serve`: the one
//! header line of a list, the rules between the parts of a page, the boxes of a row, the order of
//! a row's actions, the one filled button of a page, and the readouts a phone folds. Each test
//! asserts what a person sees, on the desktop's width and on the phone's, and not which class
//! draws it.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::{serve_ui_series, support};

use serde_json::{Value, json};
use support::browser::Browser;
use support::fleet::{Fleet, Spec};
use support::sab::nzb;
use support::stack::Make;
use support::ui::{Visit, set_password};

const DESKTOP: (u32, u32, bool) = (1280, 900, false);
const PHONE: (u32, u32, bool) = (390, 844, true);

async fn size(browser: &Browser, (width, height, mobile): (u32, u32, bool)) {
    browser
        .call(json!({"cmd": "viewport", "width": width, "height": height, "mobile": mobile}))
        .await;
}

/// A server with everything its lists hold: a job that finished and one that failed, two that
/// wait in a paused queue, an indexer with releases, a news server and an app.
struct Full {
    fleet: Fleet,
    visit: Visit,
    url: String,
    done: String,
    failed: String,
}

impl Full {
    async fn start(name: &str) -> Self {
        let app = "\n[[app]]\nname = \"Sonarr\"\nkind = \"sonarr\"\nurl = \"http://127.0.0.1:9\"\napi_key = \"0123456789abcdef0123456789abcdef\"\nfusenet_url = \"http://fusenet:7272\"\ncategory = \"tv\"\nsync = \"off\"\n";
        let fleet = Fleet::start_with(
            name,
            vec![Spec::new(1, "Alpha", 1001)],
            Make {
                downloads: app.to_owned(),
                ..Make::default()
            },
        )
        .await;
        let stack = &fleet.stack;
        set_password(stack);
        let done = stack.add("Copper.Valley.S02E06.1080p.WEB-DL-GRP").await;
        stack.completed(&done).await;
        let failed = stack
            .add_nzb("Glass.Orchard.2024.2160p-GRP", &nzb("gone", None), "")
            .await;
        stack.failed(&failed).await;
        stack.call("mode=pause").await;
        for n in 0..2 {
            stack
                .add_nzb(
                    &format!("Paper.Comets.S06E0{n}.1080p-GRP"),
                    &nzb(&format!("waits{n}"), None),
                    "",
                )
                .await;
        }
        let visit = Visit::of(stack).await;
        let url = format!("http://{}", stack.serve.addr);
        Self {
            fleet,
            visit,
            url,
            done,
            failed,
        }
    }

    async fn open(&self, browser: &Browser, path: &str) {
        browser.goto(&format!("{}{path}", self.url)).await;
        if path.starts_with("/search?") {
            browser
                .wait_for("document.querySelector('#results') !== null", 30)
                .await;
        }
    }
}

/// What a page draws from top to bottom: `rules`, the heights of its horizontal lines, and
/// `ink`, the vertical span of each text and control. A line is a border at least half as wide as
/// the page, or one of a table's cells, and not the edge of a control.
const DRAWN: &str = r"
  const main = document.querySelector('main');
  const clipped = (e) => { for (let a = e; a && a !== main; a = a.parentElement) if (a.offsetWidth <= 1 && getComputedStyle(a).position === 'absolute') return true; return false; };
  const lines = [], ink = [];
  for (const e of main.querySelectorAll('*')) {
    if (!e.checkVisibility() || clipped(e)) continue;
    const r = e.getBoundingClientRect();
    if (e.closest('.btn, input, select, textarea, progress')) { ink.push([r.top, r.bottom]); continue; }
    if (r.width < main.clientWidth / 2 && !e.matches('td, th')) continue;
    const s = getComputedStyle(e);
    for (const [side, y] of [['Top', r.top], ['Bottom', r.bottom]]) {
      const drawn = parseFloat(s[`border${side}Width`]) > 0 && !s[`border${side}Color`].endsWith(', 0)');
      if (drawn && r.height > 0) lines.push(y);
    }
  }
  const walker = document.createTreeWalker(main, NodeFilter.SHOW_TEXT);
  while (walker.nextNode()) {
    const e = walker.currentNode.parentElement;
    if (walker.currentNode.data.trim() === '' || !e.checkVisibility() || clipped(e)) continue;
    const range = document.createRange();
    range.selectNodeContents(walker.currentNode);
    for (const r of range.getClientRects()) ink.push([r.top, r.bottom]);
  }
  const rules = [];
  for (const y of lines.sort((a, b) => a - b)) if (rules.length === 0 || y - rules.at(-1) > 2) rules.push(y);
";

#[tokio::test(flavor = "multi_thread")]
async fn no_page_draws_two_rules_with_nothing_between_them() {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let full = Full::start("kit-browser-rules").await;
    browser.sign_in(&full.url, &full.visit.session).await;
    let mut doubled = Vec::new();
    for (name, viewport) in [("desktop", DESKTOP), ("phone", PHONE)] {
        size(&browser, viewport).await;
        for path in [
            "/",
            "/more",
            "/queue",
            "/history",
            "/search?q=Alpha",
            "/series",
            "/settings/servers",
            "/settings/indexers",
            "/settings/categories",
            "/settings/apps",
            "/settings/downloads",
            "/settings/security",
            "/system/status",
            "/system/log",
            "/system/orphans",
        ] {
            full.open(&browser, path).await;
            let pairs = browser
                .eval(&format!(
                    "(() => {{ {DRAWN} const pairs = []; \
                     for (let i = 1; i < rules.length; i += 1) \
                       if (!ink.some(([top, bottom]) => bottom > rules[i - 1] && top < rules[i])) pairs.push([rules[i - 1], rules[i]]); \
                     return pairs; }})()"
                ))
                .await;
            if pairs != json!([]) {
                doubled.push(format!("{name} {path}: {pairs}"));
            }
        }
    }
    assert!(doubled.is_empty(), "{}", doubled.join("\n"));
    browser.assert_clean("the rules of every page").await;
}

/// The lines between a list's header and its first row, and what the header holds from left to
/// right and from top to bottom.
async fn header(browser: &Browser, first_row: &str) -> Value {
    browser
        .eval(&format!(
            "(() => {{ {DRAWN} \
             const head = document.querySelector('.list-head'); \
             if (!head) return {{ missing: true }}; \
             const row = document.querySelector({first_row:?}).getBoundingClientRect(); \
             const text = ink.filter(([top]) => top >= row.top).reduce((min, [top]) => Math.min(min, top), Infinity); \
             const from = head.getBoundingClientRect(); \
             const pick = head.querySelector(':scope > label.job-pick:first-child')?.getBoundingClientRect(); \
             const start = pick ? pick.right + parseFloat(getComputedStyle(head).columnGap) : from.left; \
             const count = head.querySelector('.count').getBoundingClientRect(); \
             const starts = Math.max(Math.abs(count.left - start), pick ? Math.abs(pick.left - from.left) : 0); \
             return {{ under: rules.filter((y) => y > from.bottom - 3 && y < text).length, within: rules.filter((y) => y >= from.top && y < from.bottom - 3).length, starts }}; }})()"
        ))
        .await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_list_has_one_header_that_starts_with_its_count_and_one_rule_under_it() {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let full = Full::start("kit-browser-header").await;
    let series = serve_ui_series::World::start("kit-browser-header-series").await;
    series.add(526, "any", "all").await;
    let shows = format!("http://{}", series.stack.serve.addr);
    for (name, viewport) in [("desktop", DESKTOP), ("phone", PHONE)] {
        size(&browser, viewport).await;
        for (path, row) in [
            ("/queue", "#queue > li"),
            ("/history", "#history > li"),
            ("/search?q=Alpha", "#results tbody > tr"),
            ("/system/log", "#log-lines > li"),
            ("/series", "#shows tbody > tr"),
        ] {
            if path == "/series" {
                browser.sign_in(&shows, &series.visit.session).await;
                browser.goto(&format!("{shows}{path}")).await;
            } else {
                browser.sign_in(&full.url, &full.visit.session).await;
                full.open(&browser, path).await;
            }
            let seen = header(&browser, row).await;
            assert_eq!(seen["under"], 1, "{name} {path}: {seen}");
            assert_eq!(seen["within"], 0, "{name} {path}: {seen}");
            // The Queue's count follows the actual touch target by one column gap.
            assert!(
                seen["starts"].as_f64().unwrap() <= 1.0,
                "{name} {path}: the count is first: {seen}"
            );
        }
    }
    browser.assert_clean("the header of every list").await;
}

/// The boxes and buttons of the page's forms and list header, as `[text, top, bottom]`.
const BOXES: &str = "Array.from(document.querySelectorAll('.list-head, form[role=search], #search-form, #series-search')) \
    .flatMap((part) => Array.from(part.querySelectorAll('input:not([type=hidden], [type=checkbox]), select, button, .btn')) \
      .filter((e) => e.checkVisibility()) \
      .map((e) => { const r = e.getBoundingClientRect(); return [e.id || e.textContent.trim(), r.top, r.bottom]; }))";

#[tokio::test(flavor = "multi_thread")]
async fn boxes_in_one_row_have_one_top_and_one_bottom() {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let full = Full::start("kit-browser-boxes").await;
    browser.sign_in(&full.url, &full.visit.session).await;
    let mut uneven = Vec::new();
    for (name, viewport) in [("desktop", DESKTOP), ("phone", PHONE)] {
        size(&browser, viewport).await;
        for (path, least) in [
            ("/queue", 2),
            ("/history", 3),
            ("/search?q=Alpha", 3),
            ("/search", 2),
            ("/series/add", 2),
            ("/system/log", 4),
        ] {
            full.open(&browser, path).await;
            let boxes: Vec<(String, f64, f64)> =
                serde_json::from_value(browser.eval(BOXES).await).unwrap();
            assert!(boxes.len() >= least, "{name} {path}: {boxes:?}");
            for (n, (one, top, bottom)) in boxes.iter().enumerate() {
                for (other, top_2, bottom_2) in &boxes[n + 1..] {
                    let beside = top_2 < bottom && top < bottom_2;
                    if beside && ((top - top_2).abs() > 1.0 || (bottom - bottom_2).abs() > 1.0) {
                        uneven.push(format!(
                            "{name} {path}: {one} is {top} to {bottom}, {other} {top_2} to {bottom_2}"
                        ));
                    }
                }
            }
        }
    }
    assert!(uneven.is_empty(), "{}", uneven.join("\n"));
    browser.assert_clean("the boxes").await;
}

/// The labels of a row's actions as the eye meets them: line by line, from left to right.
fn actions(row: &str) -> String {
    format!(
        "Array.from(document.querySelectorAll('{row} button, {row} summary')).filter((e) => e.checkVisibility()) \
         .map((e) => {{ const r = e.getBoundingClientRect(); const text = e.querySelector('.edit-word') ?? e.firstChild; return [Math.round(r.top / 8), r.left, text.textContent.trim()]; }}) \
         .sort((a, b) => a[0] - b[0] || a[1] - b[1]).map((e) => e[2]).join(', ')"
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rows_actions_have_one_order_on_a_desktop_and_on_a_phone_and_each_has_a_shape() {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let full = Full::start("kit-browser-actions").await;
    browser.sign_in(&full.url, &full.visit.session).await;
    for (name, viewport, least) in [("desktop", DESKTOP, 32.0), ("phone", PHONE, 44.0)] {
        size(&browser, viewport).await;
        for (path, row, order) in [
            ("/settings/servers", "#server-0", "Test, Edit, Turn off"),
            ("/settings/indexers", "#indexer-1", "Test, Edit, Turn off"),
            ("/settings/apps", "#app-0", "Sync now, Test, Edit"),
        ] {
            full.open(&browser, path).await;
            assert_eq!(browser.eval(&actions(row)).await, order, "{name} {path}");
        }
        for (path, row) in [
            ("/settings/servers", "#server-0"),
            ("/settings/indexers", "#indexer-1"),
            ("/queue", "#queue > li"),
            ("/history", "#history > li"),
        ] {
            full.open(&browser, path).await;
            let plain = browser
                .eval(&format!(
                    "Array.from(document.querySelectorAll('{row} button, {row} summary')).filter((e) => e.checkVisibility()) \
                     .filter((e) => getComputedStyle(e).backgroundColor === 'rgba(0, 0, 0, 0)' || e.getBoundingClientRect().height < {least} - 0.5) \
                     .map((e) => [e.textContent.trim(), getComputedStyle(e).backgroundColor, e.getBoundingClientRect().height])"
                ))
                .await;
            assert_eq!(
                plain,
                json!([]),
                "{name} {path}: actions that look like facts"
            );
        }
    }
    browser.assert_clean("the actions of the rows").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_fills_one_button_and_a_list_of_one_act_fills_the_one_that_is_pointed_at() {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let full = Full::start("kit-browser-primary").await;
    browser.sign_in(&full.url, &full.visit.session).await;
    let filled = "(() => { const probe = document.createElement('i'); probe.style.color = 'var(--signal)'; document.body.append(probe); \
        const signal = getComputedStyle(probe).color; probe.remove(); \
        return Array.from(document.querySelectorAll('main .btn')).filter((e) => e.checkVisibility() && getComputedStyle(e).backgroundColor === signal).map((e) => e.textContent.trim()); })()";
    for (path, primary) in [
        ("/queue", json!(["Add NZB"])),
        ("/history", json!([])),
        ("/search?q=Alpha", json!(["Search"])),
        ("/series", json!(["Add"])),
        ("/settings/servers", json!(["Add server"])),
        ("/settings/indexers", json!(["Add indexer"])),
    ] {
        full.open(&browser, path).await;
        assert_eq!(browser.eval(filled).await, primary, "{path}");
    }

    full.open(&browser, "/search?q=Alpha").await;
    browser
        .eval("document.querySelector('#results [data-grab]').focus(); true")
        .await;
    browser.press("Tab").await;
    browser
        .eval("document.querySelector('#results [data-grab]').focus({ focusVisible: true }); true")
        .await;
    browser
        .wait_for(&format!("{filled}.join() === 'Search,Grab'"), 5)
        .await;

    // With the form that adds one open, its own submit is the page's one act.
    full.open(&browser, "/settings/servers").await;
    browser.click("#server-new > summary").await;
    browser
        .wait_for(&format!("{filled}.join() === 'Add'"), 5)
        .await;
    browser.assert_clean("the filled buttons").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_job_has_a_red_edge_a_finished_one_none_and_the_bulk_acts_are_last_and_not_red() {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let full = Full::start("kit-browser-history").await;
    browser.sign_in(&full.url, &full.visit.session).await;
    full.open(&browser, "/history").await;
    let look = browser
        .eval(&format!(
            "(() => {{ const edge = (id) => {{ const s = getComputedStyle(document.getElementById('job-' + id)); return parseFloat(s.borderLeftWidth) > 0 ? s.borderLeftColor : 'none'; }}; \
             const red = getComputedStyle(document.querySelector('#job-{failed} [data-f=status]')).color; \
             const status = getComputedStyle(document.querySelector('#job-{done} [data-f=status]')).color; \
             const facts = getComputedStyle(document.querySelector('#job-{done} [data-f=size]')).color; \
             const bulk = Array.from(document.querySelectorAll('[data-bulk]')); \
             const boxes = Array.from(document.querySelectorAll('#history-filter input:not([type=hidden]), #history-filter select')).filter(e => e.getClientRects().length); \
             const place = (e) => e.getBoundingClientRect(); \
             return {{ fields: boxes.length, done: edge('{done}'), failed: edge('{failed}') === red, quiet: status === facts, \
               bulk: bulk.map((e) => e.textContent.trim()), \
               calm: bulk.every((e) => getComputedStyle(e).color !== red), \
               last: bulk.every((b) => boxes.every((e) => place(b).left > place(e).right)), \
               line: bulk.every((b) => Math.abs(place(b).bottom - place(boxes[0]).bottom) <= 1), \
               count: document.querySelector('[data-f=total]').getBoundingClientRect().left < Math.min(...boxes.map((e) => place(e).left)) }}; }})()",
            done = full.done,
            failed = full.failed,
        ))
        .await;
    assert_eq!(
        look,
        json!({
            "fields": 3, "done": "none", "failed": true, "quiet": true,
            "bulk": ["Retry all failed (1)…", "Delete all failed (1)…", "Remove completed (1)…"],
            "calm": true, "last": true, "line": true, "count": true,
        })
    );

    // The count and the bulk acts are of the list the filters leave, though the form stays.
    browser
        .eval("document.getElementById('history-failed').click(); true")
        .await;
    browser
        .wait_for(
            "document.querySelector('[data-f=total]').textContent.startsWith('1 job') && document.querySelectorAll('#history > li').length === 1",
            15,
        )
        .await;
    browser.click("[data-bulk=failed]").await;
    assert!(browser.question().await.contains("failed"));
    browser.confirm().await;
    browser
        .wait_for(
            "document.querySelector('[data-bulk=failed]') === null && document.querySelector('[data-f=total]').textContent.startsWith('0 jobs')",
            15,
        )
        .await;
    browser.assert_clean("the header of the history").await;
    drop(full.fleet);
}

#[tokio::test(flavor = "multi_thread")]
async fn on_a_phone_each_readout_names_its_own_value_and_borrows_no_words() {
    let Some(browser) = Browser::start(390, 844, "light").await else {
        return;
    };
    let full = Full::start("kit-browser-readouts").await;
    browser.sign_in(&full.url, &full.visit.session).await;
    size(&browser, PHONE).await;
    for (path, names) in [
        (
            "/system/status",
            json!(["Version", "Running for", "Downloader", "Queue"]),
        ),
        (
            "/queue",
            json!([
                "Speed",
                "Time left",
                "To download",
                "Free space (downloads)"
            ]),
        ),
    ] {
        full.open(&browser, path).await;
        let seen = browser
            .eval(
                "(() => { const all = Array.from(document.querySelectorAll('.readout')); \
                 const drawn = (e) => ['::before', '::after'].map((p) => getComputedStyle(e, p).content).filter((c) => c !== 'none' && c !== 'normal'); \
                 return { names: all.filter((e) => e.querySelector('dt').getBoundingClientRect().width > 1).map((e) => e.querySelector('dt').textContent), \
                   borrowed: all.flatMap((e) => [...e.querySelectorAll('*'), e].flatMap(drawn)), \
                   wide: document.documentElement.scrollWidth > innerWidth }; })()",
            )
            .await;
        assert_eq!(seen["names"], names, "{path}: {seen}");
        assert_eq!(seen["borrowed"], json!([]), "{path}: {seen}");
        assert_eq!(seen["wide"], false, "{path}: {seen}");
    }
    browser.assert_clean("the folded readouts").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn cover_and_inner_screens_keep_the_navigation_and_tables_in_reach() {
    let Some(browser) = Browser::start(924, 698, "light").await else {
        return;
    };
    let full = Full::start("kit-inner").await;
    let series = serve_ui_series::World::start("kit-inner-series").await;
    series.add(526, "any", "all").await;
    let shows = format!("http://{}", series.stack.serve.addr);
    for path in [
        "/search?q=Alpha",
        "/settings/servers",
        "/settings/apps",
        "/settings/security",
        "/history",
        "/series",
    ] {
        if path == "/series" {
            browser.sign_in(&shows, &series.visit.session).await;
            browser.goto(&format!("{shows}{path}")).await;
        } else {
            browser.sign_in(&full.url, &full.visit.session).await;
            full.open(&browser, path).await;
        }
        for face in support::browser::FACES {
            browser.face(face).await;
            for (w, h) in [
                (320, 690),
                (360, 740),
                (416, 657),
                (704, 932),
                (768, 1018),
                (924, 698),
                (1024, 768),
            ] {
                size(&browser, (w, h, true)).await;
                let what = format!("{path} at {w}×{h}, {face}");
                browser.assert_on_screen(&what).await;
                let fits = browser.eval(
                    "document.documentElement.scrollWidth <= innerWidth && \
                     [...document.querySelectorAll('.shows .col-network, .shows .col-status, .shows .col-aired')] \
                       .every(e => e.scrollWidth <= e.clientWidth + 1) && \
                     [...document.querySelectorAll('.nav a')].filter(a => a.checkVisibility()).every(a => { \
                       const r = a.getBoundingClientRect(); \
                       return r.height >= 44 && r.width >= 44 && a.scrollWidth <= a.clientWidth; \
                     })",
                ).await;
                assert_eq!(fits, true, "{what}");
            }
        }
    }
    browser
        .assert_clean("navigation and tables on a foldable")
        .await;
}
