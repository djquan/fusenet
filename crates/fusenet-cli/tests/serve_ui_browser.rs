//! The UI in a real browser: headless Chrome, driven over the DevTools protocol, against the
//! real `fusenet serve`. What these prove is what a request-level test cannot: that the CSP
//! blocks nothing a page needs, that the scripts run without an error, that a hostile name is text
//! in the DOM and not an element, that htmx sends the token with every button, and that the page
//! finds its way back after a session ends or the server restarts.
//!
//! A machine with no Chrome or no Node 22 skips them with a message, and `FUSENET_REQUIRE_BROWSER`
//! turns that into a failure (CI sets it).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::time::Duration;

use fusenet_testserver::{
    Faults, IndexerConfig, IndexerFaults, IndexerServer, Release, dated_episodes,
};
use serde_json::{Value, json};
use support::browser::Browser;
use support::fleet::{Fleet, Spec};
use support::indexers::NEWEST;
use support::sab::nzb;
use support::serve::{Opts, Req, Serve};
use support::stack::{Make, Stack};
use support::ui::{Visit, set_password, stack};

/// Every kind of hostile text a name can hold: an element with a handler, a script, markup that
/// closes the page's own, and entities that must stay as typed.
///
/// None has a slash: a name that does is read as `name / password`, as SABnzbd reads it, and
/// the rest of it never reaches a page.
const NAMES: [&str; 4] = [
    "<img src=x onerror=\"window.__xss=1\">",
    "\"><script>window.__xss=2;<",
    "a<li>b&amp;c&lt;i&gt;<b>x",
    "<svg onload=window.__xss=3>",
];

fn base(stack: &Stack) -> String {
    format!("http://{}", stack.serve.addr)
}

/// What the DOM of the queue holds: each name as the page's text, and anything that is not
/// the markup the template writes.
const QUEUE_DOM: &str = "JSON.stringify({
  names: Array.from(document.querySelectorAll('#queue [data-f=name]')).map((e) => e.textContent),
  ids: Array.from(document.querySelectorAll('#queue > li')).map((e) => e.id),
  images: document.querySelectorAll('img').length,
  svgs: document.querySelectorAll('svg').length,
  scripts: Array.from(document.scripts).filter((s) => !s.src).length,
  handlers: Array.from(document.querySelectorAll('*')).filter((e) => e.hasAttribute('onerror') || e.hasAttribute('onload')).length,
  foreign: Array.from(document.querySelectorAll('#queue *')).map((e) => e.tagName).filter((t) => !['LI', 'DIV', 'SPAN', 'PROGRESS', 'B', 'DETAILS', 'SUMMARY', 'BUTTON', 'P'].includes(t)),
  xss: window.__xss ?? null,
})";

async fn dom(browser: &Browser) -> Value {
    let text = browser.eval(QUEUE_DOM).await;
    serde_json::from_str(text.as_str().unwrap()).unwrap()
}

/// The names `dom` found, to compare with what the jobs were called.
fn names(dom: &Value) -> Vec<String> {
    dom["names"]
        .as_array()
        .unwrap()
        .iter()
        .map(|name| name.as_str().unwrap().to_owned())
        .collect()
}

fn assert_text_only(dom: &Value, what: &str) {
    assert_eq!(
        dom["images"], 0,
        "{what}: an element was made of a name: {dom}"
    );
    assert_eq!(dom["svgs"], 0, "{what}: {dom}");
    assert_eq!(dom["scripts"], 0, "{what}: an inline script: {dom}");
    assert_eq!(dom["handlers"], 0, "{what}: {dom}");
    assert_eq!(dom["foreign"], json!([]), "{what}: {dom}");
    assert_eq!(dom["xss"], Value::Null, "{what}: a name ran as code: {dom}");
}

fn row_of(id: &str) -> String {
    format!("document.querySelector('#job-{id}')")
}

#[tokio::test]
async fn every_page_loads_with_no_csp_violation_and_no_script_error_in_light_and_dark() {
    for scheme in ["light", "dark"] {
        let Some(browser) = Browser::start(1280, 800, scheme).await else {
            return;
        };
        let stack = stack(&format!("browser-pages-{scheme}"), true, "").await;
        stack.add_nzb(NAMES[0], &nzb("one", None), "").await;
        stack
            .add_nzb("Fine.Name.S01E01", &nzb("two", None), "")
            .await;
        let visit = Visit::of(&stack).await;
        let url = base(&stack);

        browser.goto(&format!("{url}/login")).await;
        browser.assert_clean("the login page").await;
        let gate = browser
            .eval("getComputedStyle(document.querySelector('.gate')).maxWidth")
            .await;
        assert_eq!(gate, "384px", "the stylesheet applies to the login page");

        browser.sign_in(&url, &visit.session).await;
        let mut backgrounds = Vec::new();
        for (path, heading) in [
            ("/", "Queue"),
            ("/queue", "Queue"),
            ("/history", "History"),
            ("/search", "Search"),
            ("/indexers", "Indexers"),
            ("/settings/servers", "Settings"),
            ("/system/status", "System"),
            ("/settings/nothing", "Not found"),
        ] {
            browser.goto(&format!("{url}{path}")).await;
            let seen = browser
                .eval(
                    "JSON.stringify({ h1: document.querySelector('h1').textContent, \
                     shell: getComputedStyle(document.querySelector('.shell')).display, \
                     bg: getComputedStyle(document.body).backgroundColor, \
                     nav: document.querySelectorAll('.nav a').length, \
                     current: document.querySelectorAll('.nav a[aria-current=page]').length })",
                )
                .await;
            let seen: Value = serde_json::from_str(seen.as_str().unwrap()).unwrap();
            assert_eq!(seen["h1"], heading, "{path}: {seen}");
            assert_eq!(
                seen["shell"], "grid",
                "{path}: the stylesheet applies: {seen}"
            );
            assert_eq!(seen["nav"], 6, "{path}");
            if heading == "Queue" {
                // The empty-queue sentence is for an empty queue: it shows when the list has no row
                // and not when it has some.
                let empty = browser
                    .eval("getComputedStyle(document.querySelector('.empty')).display")
                    .await;
                assert_eq!(empty, "none", "{path}: two jobs are listed");
            }
            assert_eq!(
                seen["current"],
                u32::from(path != "/settings/nothing"),
                "{path}"
            );
            backgrounds.push(seen["bg"].as_str().unwrap().to_owned());
            if path == "/settings/nothing" {
                browser.assert_clean_but(path, &["status of 404"]).await;
            } else {
                browser.assert_clean(path).await;
            }
        }
        let want = if scheme == "light" {
            "rgb(237, 240, 241)"
        } else {
            "rgb(17, 23, 27)"
        };
        assert!(
            backgrounds.iter().all(|bg| bg == want),
            "{scheme}: the page follows prefers-color-scheme: {backgrounds:?}"
        );
    }
}

#[tokio::test]
async fn the_first_run_page_loads_with_no_csp_violation_and_no_script_error() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let serve = Serve::start("browser-setup", Opts::default()).await;
    let url = format!("http://{}", serve.addr);
    browser.goto(&format!("{url}/setup")).await;
    browser.assert_clean("the setup page").await;
    let styled = browser
        .eval("getComputedStyle(document.querySelector('.gate')).maxWidth")
        .await;
    assert_eq!(styled, "544px");
    browser.goto(&format!("{url}/queue")).await;
    let landed = browser.eval("location.pathname").await;
    assert_eq!(landed, "/setup", "every page goes to the first run");
    let refused = serve.send(&Req::get("/").host("evil.example.com")).await;
    assert_eq!(refused.status, 403);
}

#[tokio::test]
async fn the_login_form_signs_in_and_log_out_everywhere_ends_this_browsers_session() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let stack = stack("browser-login", true, "").await;
    let url = base(&stack);
    browser.goto(&format!("{url}/login")).await;
    browser
        .eval(&format!(
            "document.querySelector('#password').value = {:?}; document.querySelector('form').requestSubmit(); true",
            support::ui::PASSWORD
        ))
        .await;
    browser.wait_for("location.pathname === '/'", 15).await;
    assert_eq!(
        browser
            .eval("document.querySelector('h1').textContent")
            .await,
        "Queue"
    );
    browser.assert_clean("after the login").await;

    // The menu is two forms, each with the token, which a browser posts from the page's own origin.
    browser.click(".account summary").await;
    browser
        .click("form[action$='/logout/everywhere'] button")
        .await;
    browser.wait_for("location.pathname === '/login'", 15).await;
    let status = browser
        .eval("fetch('/native/v1/status', {credentials: 'same-origin'}).then((r) => r.status)")
        .await;
    assert_eq!(
        status, 401,
        "the cookie the browser holds is no session any more"
    );
    browser
        .assert_clean_but("after logging out everywhere", &["status of 401"])
        .await;
}

#[tokio::test]
async fn hostile_names_from_an_nzb_and_from_an_indexer_are_text_in_the_dom_on_every_path_in() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let fleet = Fleet::start("browser-xss", vec![Spec::new(1, "Alpha", 1001)]).await;
    set_password(&fleet.stack);
    let stack = &fleet.stack;
    // Nothing downloads: every job sits in the queue for the browser to read.
    let _ = stack.call("mode=pause").await;
    fleet.indexers[0].set_releases(vec![
        Release::new(
            NAMES[2],
            "hostile-release",
            NEWEST,
            3000,
            stack.nzb.as_bytes(),
        ),
        Release::new(
            "Fine.S01E01",
            "fine-release",
            NEWEST - 1,
            3000,
            stack.nzb.as_bytes(),
        ),
    ]);
    fleet.search("query=&type=tvsearch").await;
    let grabbed = fleet.grab(1, "hostile-release").await;
    assert_eq!(grabbed.status, 200, "{}", grabbed.text());
    stack.add_nzb(NAMES[0], &nzb("zero", None), "").await;
    let visit = Visit::of(stack).await;
    let url = base(stack);
    browser.sign_in(&url, &visit.session).await;

    browser.goto(&format!("{url}/queue")).await;
    browser
        .wait_for("document.querySelectorAll('#queue > li').length === 2", 15)
        .await;
    let page = dom(&browser).await;
    assert_text_only(&page, "rendered with the page");
    let seen = names(&page);
    assert!(
        seen.contains(&NAMES[2].to_owned()),
        "an indexer's title is text: {seen:?}"
    );
    assert!(
        seen.contains(&NAMES[0].to_owned()),
        "an NZB's name is text: {seen:?}"
    );

    // Each kind of update the stream makes: a row appended, a row replaced, the list sent again.
    let one = stack.add_nzb(NAMES[1], &nzb("one", None), "").await;
    browser
        .wait_for("document.querySelectorAll('#queue > li').length === 3", 15)
        .await;
    assert_text_only(
        &dom(&browser).await,
        "after a row was appended by the stream",
    );
    let _ = stack
        .call(&format!("mode=queue&name=pause&value={one}"))
        .await;
    browser
        .wait_for(
            &format!(
                "{}?.querySelector('[data-f=status]').textContent === 'Paused'",
                row_of(&one)
            ),
            15,
        )
        .await;
    assert_text_only(
        &dom(&browser).await,
        "after a row was replaced by the stream",
    );
    let last = stack.add_nzb(NAMES[3], &nzb("three", None), "").await;
    let _ = stack
        .call(&format!("mode=queue&name=priority&value={last}&value2=1"))
        .await;
    browser
        .wait_for(
            &format!("document.querySelector('#queue > li').id === 'job-{last}'"),
            15,
        )
        .await;
    let after = dom(&browser).await;
    assert_text_only(&after, "after the whole list was sent again");
    for name in NAMES {
        assert!(
            names(&after).contains(&name.to_owned()),
            "{name} is text: {after}"
        );
    }
    // The same names in the answer of a button.
    browser
        .click(&format!("#job-{one} button[data-post$='/resume']"))
        .await;
    browser
        .wait_for(
            &format!(
                "{}?.querySelector('[data-f=status]').textContent === 'Queued'",
                row_of(&one)
            ),
            15,
        )
        .await;
    assert_text_only(&dom(&browser).await, "after a button replaced a row");
    browser.assert_clean("the hostile queue").await;
}

#[tokio::test]
async fn a_running_job_moves_in_the_page_as_text_and_in_its_progress_element() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let stack = Stack::start(
        "browser-progress",
        Make {
            files: vec![("a.bin", 1_000_000)],
            part_size: 20_000,
            faults: Faults {
                slow_bytes_per_sec: Some(20_000),
                ..Faults::default()
            },
            ..Make::default()
        },
    )
    .await;
    set_password(&stack);
    let id = stack.add("Alpha").await;
    stack
        .until(&id, "downloading", |list, slot| {
            list == "queue" && slot.get("status").str() == "Downloading"
        })
        .await;
    let visit = Visit::of(&stack).await;
    let url = base(&stack);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/queue")).await;
    let row = row_of(&id);
    let read_expr = format!(
        "JSON.stringify({{ bar: {row}.querySelector('progress').value, pct: {row}.querySelector('[data-f=pct]').textContent, \
         done: {row}.querySelector('[data-f=done]').textContent, speed: {row}.querySelector('[data-f=speed]').textContent, \
         eta: {row}.querySelector('[data-f=eta]').textContent, header: document.querySelector('#queue-readouts [data-f=speed]').textContent, \
         status: {row}.querySelector('[data-f=status]').textContent }})"
    );
    let parse = |text: Value| -> Value { serde_json::from_str(text.as_str().unwrap()).unwrap() };
    let first = parse(browser.eval(&read_expr).await);
    // Wait for the numbers to move: the bar, its text, and the speed readout, from the stream.
    browser
        .wait_for(
            &format!("{row}.querySelector('progress').value > {}", first["bar"]),
            20,
        )
        .await;
    let later = parse(browser.eval(&read_expr).await);
    assert_eq!(later["status"], "Downloading", "{later}");
    assert!(
        later["bar"].as_u64() > first["bar"].as_u64(),
        "{first} then {later}"
    );
    assert!(later["pct"].as_str().unwrap().ends_with('%'), "{later}");
    assert_ne!(later["pct"], first["pct"], "{first} then {later}");
    assert!(later["speed"].as_str().unwrap().ends_with("/s"), "{later}");
    assert!(later["eta"].as_str().unwrap().contains(':'), "{later}");
    assert!(later["header"].as_str().unwrap().ends_with("/s"), "{later}");
    assert_ne!(later["header"], "0 B/s", "{later}");
    browser.assert_clean("a page with a job that moves").await;
}

#[tokio::test]
async fn the_buttons_of_the_page_act_with_the_token_htmx_sends() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let stack = stack("browser-buttons", true, "").await;
    let a = stack.add_nzb("Alpha", &nzb("alpha", None), "").await;
    let b = stack.add_nzb("Bravo", &nzb("bravo", None), "").await;
    let c = stack.add_nzb("Charlie", &nzb("charlie", None), "").await;
    let visit = Visit::of(&stack).await;
    let url = base(&stack);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/queue")).await;
    browser
        .wait_for("document.querySelectorAll('#queue > li').length === 3", 15)
        .await;
    let text = |id: &str, field: &str| {
        format!(
            "{}?.querySelector('[data-f={field}]').textContent",
            row_of(id)
        )
    };
    let status_of = |id: String| {
        let stack = &stack;
        async move {
            stack
                .call("mode=queue")
                .await
                .get("queue")
                .get("slots")
                .arr()
                .iter()
                .find(|slot| slot.get("nzo_id").str() == id)
                .map(|slot| slot.get("status").str().to_owned())
        }
    };

    browser
        .click(&format!("#job-{b} button[data-post$='/pause']"))
        .await;
    browser
        .wait_for(&format!("{} === 'Paused'", text(&b, "status")), 10)
        .await;
    assert_eq!(status_of(b.clone()).await.as_deref(), Some("Paused"));
    browser
        .click(&format!("#job-{b} button[data-post$='/resume']"))
        .await;
    browser
        .wait_for(&format!("{} === 'Queued'", text(&b, "status")), 10)
        .await;

    browser.click(&format!("#job-{c} button[data-menu]")).await;
    browser
        .click("#row-menu button[data-act='priority/1']")
        .await;
    browser
        .wait_for(&format!("{} === 'High'", text(&c, "priority")), 10)
        .await;
    browser
        .wait_for(
            &format!("document.querySelector('#queue > li').id === 'job-{c}'"),
            15,
        )
        .await;

    browser.click(&format!("#job-{a} button[data-menu]")).await;
    browser
        .click("#row-menu button[data-act='move/last']")
        .await;
    browser
        .wait_for(
            &format!("document.querySelector('#queue > li:last-child').id === 'job-{a}'"),
            15,
        )
        .await;

    // The whole queue.
    browser
        .click("#queue-controls button[hx-post$='/queue/pause']")
        .await;
    browser
        .wait_for(
            "document.querySelector('#queue-controls .state--paused') !== null",
            10,
        )
        .await;
    assert!(
        stack
            .call("mode=queue")
            .await
            .get("queue")
            .get("paused")
            .bool()
    );
    browser
        .click("#queue-controls button[hx-post$='/queue/resume']")
        .await;
    browser
        .wait_for(
            "document.querySelector('#queue-controls .state--paused') === null",
            10,
        )
        .await;

    // A link: the row arrives by the stream, and the form is empty again.
    browser
        .eval("document.querySelector('#add-url').value = 'http://127.0.0.1:9/nope.nzb'; document.querySelector('#add-form').requestSubmit(); true")
        .await;
    browser
        .wait_for(
            "document.querySelector('#add-result').textContent.startsWith('Added')",
            10,
        )
        .await;
    browser
        .wait_for(
            "Array.from(document.querySelectorAll('#queue [data-f=status]')).some((e) => e.textContent === 'Grabbing')",
            15,
        )
        .await;
    assert_eq!(
        browser
            .eval("document.querySelector('#add-url').value")
            .await,
        ""
    );
    let refused = browser
        .eval("document.querySelector('#add-url').value = 'not a link'; document.querySelector('#add-form').requestSubmit(); true")
        .await;
    assert_eq!(refused, true);

    // Deleting asks first, and the browser here says yes.
    browser.click(&format!("#job-{b} button[data-menu]")).await;
    browser
        .click("#row-menu button[data-act='delete/files']")
        .await;
    browser
        .wait_for(&format!("{} === null", row_of(&b)), 10)
        .await;
    assert_eq!(status_of(b.clone()).await, None);
    // The stream then says the same job is gone, which is no error for a row that is not there.
    tokio::time::sleep(Duration::from_secs(3)).await;
    browser
        .assert_clean_but("the buttons of a page", &["status of 400"])
        .await;
}

#[tokio::test]
async fn the_page_goes_to_the_login_when_its_session_ends_and_finds_the_server_again_after_a_restart()
 {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let mut stack = stack("browser-reconnect", true, "").await;
    let visit = Visit::of(&stack).await;
    let other = Visit::of(&stack).await;
    let url = base(&stack);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/queue")).await;
    let first = stack
        .add_nzb("Before the restart", &nzb("before", None), "")
        .await;
    browser
        .wait_for(&format!("{} !== null", row_of(&first)), 15)
        .await;

    // The server goes away and comes back, and a job is added while the page is waiting.
    stack.serve.stop().await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    stack.serve.restart().await;
    let second = stack
        .add_nzb("After the restart", &nzb("after", None), "")
        .await;
    browser
        .wait_for(&format!("{} !== null", row_of(&second)), 60)
        .await;
    assert_eq!(
        browser.eval("location.pathname").await,
        "/queue",
        "the session outlived the restart, and so did the page"
    );

    // A session that ends sends the page to the login.
    let ended = stack
        .serve
        .send(
            &Req::post("/logout/everywhere")
                .cookie(&other.session)
                .header("Origin", &url)
                .form(&[("csrf", &other.token)]),
        )
        .await;
    assert_eq!(ended.status, 303);
    browser.wait_for("location.pathname === '/login'", 40).await;
}

#[tokio::test]
async fn the_page_fits_a_phone_and_keeps_the_navigation_in_reach_of_a_thumb() {
    let Some(browser) = Browser::start(390, 844, "dark").await else {
        return;
    };
    browser
        .call(json!({"cmd": "viewport", "width": 390, "height": 844, "mobile": true}))
        .await;
    let stack = stack("browser-phone", true, "").await;
    for (n, name) in [
        "The.Expanse.S06E03.1080p.WEB-DL.DDP5.1.H.264-NTb",
        "Dune.Part.Two.2024.2160p.UHD.BluRay.REMUX.HDR.HEVC.Atmos-FraMeSToR",
    ]
    .iter()
    .enumerate()
    {
        stack.add_nzb(name, &nzb(&format!("p{n}"), None), "").await;
    }
    let visit = Visit::of(&stack).await;
    let url = base(&stack);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/queue")).await;
    browser
        .wait_for("document.querySelectorAll('#queue > li').length === 2", 15)
        .await;
    let layout = browser
        .eval(
            "JSON.stringify({ wide: document.documentElement.scrollWidth > innerWidth, \
             nav: getComputedStyle(document.querySelector('.nav')).position, \
             bottom: Math.round(document.querySelector('.nav').getBoundingClientRect().bottom) === innerHeight, \
             bg: getComputedStyle(document.body).backgroundColor })",
        )
        .await;
    let layout: Value = serde_json::from_str(layout.as_str().unwrap()).unwrap();
    assert_eq!(layout["wide"], false, "no sideways scrolling: {layout}");
    assert_eq!(layout["nav"], "fixed", "{layout}");
    assert_eq!(
        layout["bottom"], true,
        "the tabs sit at the bottom edge: {layout}"
    );
    assert_eq!(
        layout["bg"], "rgb(17, 23, 27)",
        "dark by the browser's preference: {layout}"
    );
    browser.assert_clean("the queue on a phone").await;
}

/// What the DOM of the Search page holds: each title as the page's text, and anything that is not
/// the markup the template writes.
const SEARCH_DOM: &str = "JSON.stringify({
  titles: Array.from(document.querySelectorAll('#results .result-title')).map((e) => e.textContent),
  rows: document.querySelectorAll('#results li.result').length,
  images: document.querySelectorAll('img').length,
  svgs: document.querySelectorAll('svg').length,
  scripts: Array.from(document.scripts).filter((s) => !s.src).length,
  handlers: Array.from(document.querySelectorAll('*')).filter((e) => e.hasAttribute('onerror') || e.hasAttribute('onload') || e.hasAttribute('onmouseover')).length,
  jslinks: Array.from(document.querySelectorAll('a')).filter((a) => a.href.toLowerCase().startsWith('javascript:')).length,
  foreign: Array.from(document.querySelectorAll('#results *')).map((e) => e.tagName).filter((t) => !['LI', 'DIV', 'SPAN', 'B', 'A', 'BUTTON', 'P'].includes(t)),
  xss: window.__xss ?? null,
})";

async fn search_dom(browser: &Browser) -> Value {
    let text = browser.eval(SEARCH_DOM).await;
    serde_json::from_str(text.as_str().unwrap()).unwrap()
}

fn assert_search_text_only(dom: &Value, what: &str) {
    assert_eq!(
        dom["images"], 0,
        "{what}: an element was made of a title: {dom}"
    );
    assert_eq!(dom["svgs"], 0, "{what}: {dom}");
    assert_eq!(dom["scripts"], 0, "{what}: an inline script: {dom}");
    assert_eq!(dom["handlers"], 0, "{what}: {dom}");
    assert_eq!(dom["jslinks"], 0, "{what}: a javascript: link: {dom}");
    assert_eq!(dom["foreign"], json!([]), "{what}: {dom}");
    assert_eq!(
        dom["xss"],
        Value::Null,
        "{what}: a title ran as code: {dom}"
    );
}

/// Clicks the element once htmx has set it up. A swap shows its markup first and sets it up some
/// milliseconds later, which no person is fast enough to meet and a script is.
async fn wait_ready(browser: &Browser, selector: &str) {
    browser
        .wait_for(
            &format!(
                "(() => {{ const e = document.querySelector({}); return e !== null && Object.getOwnPropertyNames(e).some((k) => k.includes('htmx')); }})()",
                serde_json::to_string(selector).unwrap()
            ),
            15,
        )
        .await;
}

async fn click_when_ready(browser: &Browser, selector: &str) {
    wait_ready(browser, selector).await;
    browser.click(selector).await;
}

/// The row of the Search page titled `title`, as an expression.
fn result_of(title: &str) -> String {
    format!(
        "Array.from(document.querySelectorAll('#results li.result')).find((li) => li.querySelector('.result-title').textContent === {})",
        serde_json::to_string(title).unwrap()
    )
}

#[tokio::test]
async fn hostile_titles_and_comments_an_indexer_sends_are_text_on_the_search_page_and_a_grab_works_in_the_browser()
 {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let fleet = Fleet::start(
        "browser-search-xss",
        vec![
            Spec::new(1, "Alpha", 1001),
            Spec::new(2, "Beta", 1002).faults(IndexerFaults {
                hostile_strings: true,
                ..IndexerFaults::default()
            }),
        ],
    )
    .await;
    set_password(&fleet.stack);
    let stack = &fleet.stack;
    let mut releases: Vec<Release> = NAMES
        .iter()
        .enumerate()
        .map(|(n, name)| {
            Release::new(
                name,
                &format!("hostile-{n}"),
                NEWEST - n as i64,
                3000,
                stack.nzb.as_bytes(),
            )
        })
        .collect();
    releases.push(Release::new(
        "Fine.S01E01",
        "fine-release",
        NEWEST - 10,
        3000,
        stack.nzb.as_bytes(),
    ));
    fleet.indexers[0].set_releases(releases);
    let visit = Visit::of(stack).await;
    let url = base(stack);
    browser.sign_in(&url, &visit.session).await;

    browser.goto(&format!("{url}/search")).await;
    browser.assert_clean("the empty Search page").await;
    browser
        .eval("document.querySelector('#search-form [name=q]').value = ''; document.querySelector('#search-form').requestSubmit(); true")
        .await;
    browser
        .wait_for(
            "document.querySelectorAll('#results li.result').length >= 10",
            20,
        )
        .await;
    let page = search_dom(&browser).await;
    assert_search_text_only(&page, "rendered by a search");
    let titles: Vec<String> = page["titles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|title| title.as_str().unwrap().to_owned())
        .collect();
    for name in NAMES {
        assert!(
            titles.contains(&name.to_owned()),
            "{name} is text: {titles:?}"
        );
    }
    assert!(
        titles
            .iter()
            .any(|title| title.contains("<script>alert(1)</script>")),
        "the other indexer's hostile title is text too: {titles:?}"
    );
    assert!(
        browser.eval("location.search.includes('type=')").await == Value::Bool(true),
        "the search is in the address, so that it can be bookmarked and the back button works"
    );

    // One click: the token goes with it, the answer is the row's state, and the state follows the job.
    browser
        .eval(&format!(
            "{}.querySelector('button[data-grab]').click(); true",
            result_of("Fine.S01E01")
        ))
        .await;
    browser
        .wait_for(
            &format!(
                "{}?.querySelector('[data-f=mark]')?.textContent === 'Completed'",
                result_of("Fine.S01E01")
            ),
            60,
        )
        .await;
    assert_eq!(fleet.jobs(), 1);
    assert!(
        browser
            .eval(&format!(
                "{}.querySelector('button[data-grab]') === null",
                result_of("Fine.S01E01")
            ))
            .await
            == Value::Bool(true),
        "a grabbed row offers no second grab"
    );
    // A hostile title in the answer of a button.
    browser
        .eval(&format!(
            "{}.querySelector('button[data-grab]').click(); true",
            result_of(NAMES[2])
        ))
        .await;
    browser
        .wait_for(
            &format!(
                "{}?.querySelector('[data-f=mark]') !== null",
                result_of(NAMES[2])
            ),
            30,
        )
        .await;
    assert_search_text_only(
        &search_dom(&browser).await,
        "after a button replaced a state",
    );
    browser.assert_clean("the hostile search").await;
}

#[tokio::test]
async fn the_indexers_page_tests_adds_edits_switches_and_deletes_in_the_browser() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let fleet = Fleet::start(
        "browser-indexers",
        vec![Spec::new(1, "Alpha", 1001), Spec::new(2, "Beta", 1002)],
    )
    .await;
    set_password(&fleet.stack);
    let stack = &fleet.stack;
    let extra = IndexerServer::start(IndexerConfig::new("extra-key-0123456789abcdef", Vec::new()))
        .await
        .unwrap();
    extra.set_releases(dated_episodes(
        "Delta",
        1004,
        3,
        NEWEST,
        3600,
        stack.nzb.as_bytes(),
    ));
    let visit = Visit::of(stack).await;
    let url = base(stack);
    browser.sign_in(&url, &visit.session).await;
    let status =
        |id: u16| format!("document.querySelector('#indexer-{id} [data-f=status]')?.textContent");

    browser.goto(&format!("{url}/indexers")).await;
    for id in [1, 2] {
        browser
            .wait_for(&format!("{} === 'Working'", status(id)), 20)
            .await;
    }
    assert!(
        !fleet.searches(1).is_empty() || !fleet.indexer(1).requests().is_empty(),
        "the page asked the indexer for its caps by itself"
    );

    // Add by address.
    browser
        .eval(&format!(
            "(() => {{ const f = document.querySelector('#add-url'); f.querySelector('[name=name]').value = 'Delta'; \
             f.querySelector('[name=url]').value = {}; f.querySelector('[name=api_key]').value = 'extra-key-0123456789abcdef'; \
             f.querySelector('[name=allow_private]').checked = true; f.requestSubmit(); return true; }})()",
            serde_json::to_string(&extra.url()).unwrap()
        ))
        .await;
    browser
        .wait_for("document.querySelector('#indexer-3') !== null", 15)
        .await;
    browser
        .wait_for(&format!("{} === 'Working'", status(3)), 20)
        .await;
    assert_eq!(
        browser
            .eval("document.querySelector('#indexer-3 [data-f=name]').textContent")
            .await,
        "Delta"
    );

    // Off and on.
    click_when_ready(&browser, "#indexer-3 button[data-act=disable]").await;
    browser
        .wait_for(&format!("{} === 'Off'", status(3)), 15)
        .await;
    click_when_ready(&browser, "#indexer-3 button[data-act=enable]").await;
    browser
        .wait_for(&format!("{} !== 'Off'", status(3)), 15)
        .await;

    // A bad edit says what is wrong in the notice and keeps the form as it was typed.
    wait_ready(&browser, "#indexer-3 form.indexer-edit").await;
    browser
        .eval("(() => { const f = document.querySelector('#indexer-3 form.indexer-edit'); f.closest('details').open = true; f.querySelector('[name=priority]').value = '0'; f.requestSubmit(); return true; })()")
        .await;
    browser
        .wait_for("document.getElementById('notice').hidden === false && document.getElementById('notice').textContent.includes('riority')", 15)
        .await;
    assert_eq!(
        browser
            .eval("document.querySelector('#indexer-3 form.indexer-edit [name=priority]').value")
            .await,
        "0",
        "the form keeps what was typed"
    );
    browser
        .eval("(() => { const f = document.querySelector('#indexer-3 form.indexer-edit'); f.querySelector('[name=priority]').value = '7'; f.querySelector('[name=name]').value = 'Delta 7'; f.requestSubmit(); return true; })()")
        .await;
    browser
        .wait_for(
            "document.querySelector('#indexer-3 [data-f=name]')?.textContent === 'Delta 7'",
            15,
        )
        .await;
    let file = std::fs::read_to_string(&stack.serve.config).unwrap();
    assert!(file.contains("priority = 7"), "{file}");

    // Delete: the browser says yes.
    click_when_ready(&browser, "#indexer-3 button[data-act=delete]").await;
    browser
        .wait_for("document.querySelector('#indexer-3') === null", 15)
        .await;
    assert!(
        !std::fs::read_to_string(&stack.serve.config)
            .unwrap()
            .contains("Delta 7")
    );
    browser
        .assert_clean_but("the Indexers page", &["status of 422", "Error Code 422"])
        .await;
}
