//! The UI in a real browser: headless Chrome, driven over the DevTools protocol, against the
//! real `fusenet serve`. What these prove is what a request-level test cannot: that the CSP
//! blocks nothing a page needs, that the scripts run without an error, that a hostile name is text
//! in the DOM and not an element, that htmx sends the token with every button, and that the page
//! finds its way back after a session ends or the server restarts.
//!
//! A machine with no Chrome or no Node 22 skips them with a message, and `FUSENET_REQUIRE_BROWSER`
//! turns that into a failure (CI sets it).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::time::Duration;

use fusenet_testserver::{
    Faults, IndexerConfig, IndexerFaults, IndexerServer, Release, dated_episodes,
};
use serde_json::{Value, json};
use support::browser::{Browser, FACES};
use support::fleet::{Fleet, Spec};
use support::indexers::NEWEST;
use support::origin::{Origin, Page};
use support::sab::{added, nzb, upload, urlencode};
use support::serve::{Opts, Req, Serve};
use support::stack::{Make, Stack};
use support::ui::{Visit, set_password, stack};

use crate::serve_ui_series::World;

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
  svgs: document.querySelectorAll('svg:not(#nav > a > svg.nav-icon)').length,
  scripts: Array.from(document.scripts).filter((s) => !s.src).length,
  handlers: Array.from(document.querySelectorAll('*')).filter((e) => e.hasAttribute('onerror') || e.hasAttribute('onload')).length,
  picks: Array.from(document.querySelectorAll('#queue > li > label.job-pick > input.pick[data-pick]'), e => e.getAttribute('aria-label')),
  foreign: Array.from(document.querySelectorAll('#queue *'))
    .filter(e => !(e.matches('#queue > li > label.job-pick') && e.childNodes.length === 1 &&
      e.firstChild.matches?.('input.pick[type=checkbox][data-pick]')))
    .map((e) => e.tagName).filter((t) => !['LI', 'DIV', 'SPAN', 'PROGRESS', 'B', 'DETAILS', 'SUMMARY', 'BUTTON', 'P', 'INPUT', 'WBR'].includes(t)),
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
    if let Some(picks) = dom.get("picks") {
        let labels: Vec<_> = names(dom)
            .iter()
            .map(|name| format!("Select {name}"))
            .collect();
        assert_eq!(*picks, json!(labels), "{what}: checkbox names");
    }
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
            ("/", "Home"),
            ("/queue", "Queue"),
            ("/history", "History"),
            ("/search", "Search"),
            ("/series", "Series"),
            ("/movies", "Movies"),
            ("/settings/indexers", "Settings"),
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
                     nav: [...document.querySelectorAll('.nav a')].filter((a) => a.checkVisibility()).length, \
                     current: document.querySelectorAll('.nav a[aria-current=page]').length })",
                )
                .await;
            let seen: Value = serde_json::from_str(seen.as_str().unwrap()).unwrap();
            assert_eq!(seen["h1"], heading, "{path}: {seen}");
            assert_eq!(
                seen["shell"], "grid",
                "{path}: the stylesheet applies: {seen}"
            );
            assert_eq!(seen["nav"], 8, "{path}");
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
            "rgb(255, 255, 255)"
        } else {
            "rgb(16, 22, 30)"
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

/// Types into the first-run form the way a person does: a value in each field, and the page
/// marked, so that a page that was replaced (a reload) shows as a page with no mark.
const TYPE_SETUP: &str = "(SETUP_FIELDS) => {
  const type = (name, value) => { document.querySelector(`[name=${name}]`).value = value; };
  for (const [name, value] of Object.entries(SETUP_FIELDS)) type(name, value);
  document.querySelector('[name=server_tls]').checked = false;
  window.__typed = 'the page the person typed into';
  return true;
}";

/// What the first-run form holds now, and whether it is still the page that was typed into.
const SETUP_NOW: &str = "JSON.stringify({
  typed_into: window.__typed ?? null,
  tls: document.querySelector('[name=server_tls]').checked,
  ...Object.fromEntries(['setup_token', 'password', 'confirm', 'server_host', 'server_port',
    'server_username', 'server_password', 'work_dir', 'complete_dir']
    .map((name) => [name, document.querySelector(`[name=${name}]`).value])),
})";

const UI_PASSWORD: &str = "the first password 77";

/// A first run: a server that is not started yet, and a news server it can reach.
struct FirstRun {
    serve: Serve,
    _news: fusenet_testserver::TestServer,
    token: String,
    typed: Value,
}

impl FirstRun {
    async fn start(name: &str) -> Self {
        let source = support::files_source(&[("a.bin", 1000)], 500);
        let news = support::another_server(&source, Faults::default()).await;
        let serve = Serve::start(name, Opts::default()).await;
        let token = serve.token().await;
        let root = serve.scratch.root.clone();
        let typed = json!({
            "setup_token": token,
            "password": UI_PASSWORD,
            "confirm": UI_PASSWORD,
            "server_host": "127.0.0.1",
            "server_port": news.addr().port().to_string(),
            "server_username": support::USER,
            "server_password": support::PASSWORD,
            "work_dir": root.join("typed/incomplete").display().to_string(),
            "complete_dir": root.join("typed/complete").display().to_string(),
        });
        Self {
            serve,
            _news: news,
            token,
            typed,
        }
    }

    /// Opens the page and types into every field.
    async fn type_into(&self, browser: &Browser) {
        let url = format!("http://{}", self.serve.addr);
        browser.goto(&format!("{url}/setup")).await;
        browser
            .eval(&format!("({TYPE_SETUP})({})", self.typed))
            .await;
    }

    /// The form as it stands, which is what was typed when nothing was lost.
    async fn typed_still(&self, browser: &Browser, what: &str) {
        let now: Value =
            serde_json::from_str(browser.eval(SETUP_NOW).await.as_str().unwrap()).unwrap();
        let mut want = self.typed.clone();
        want["typed_into"] = json!("the page the person typed into");
        want["tls"] = json!(false);
        assert_eq!(now, want, "{what}");
    }
}

#[tokio::test]
async fn testing_the_news_server_on_the_first_run_page_keeps_everything_that_was_typed() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let first = FirstRun::start("browser-setup-test-keeps").await;
    first.type_into(&browser).await;
    assert_eq!(
        browser
            .eval("document.querySelector('button[value=test]').dataset.busy")
            .await,
        "Testing\u{2026}"
    );
    assert_eq!(
        browser
            .eval("!!(document.querySelector('.actions').compareDocumentPosition(document.querySelector('#setup-result')) & Node.DOCUMENT_POSITION_FOLLOWING)")
            .await,
        true,
        "the result sits under the buttons, where the eye is after pressing Test"
    );
    browser.click("button[value=test]").await;
    browser
        .wait_for(
            "document.body.innerText.includes('Connected and logged in (')",
            15,
        )
        .await;
    assert_eq!(
        browser
            .eval("document.querySelector('#setup-result .alert--ok') !== null")
            .await,
        true,
        "a pass is green"
    );
    first
        .typed_still(
            &browser,
            "after Test: the token, both passwords, the server and the folders",
        )
        .await;
    let page = browser.eval("document.documentElement.outerHTML").await;
    let page = page.as_str().unwrap();
    for secret in [first.token.as_str(), UI_PASSWORD, support::PASSWORD] {
        assert!(!page.contains(secret), "the page echoes a secret: {secret}");
    }
    browser
        .assert_clean("after Test on the first-run page")
        .await;

    browser.click("button[value=save]").await;
    browser.wait_for("location.pathname === '/'", 30).await;
    assert_eq!(
        browser
            .eval("document.querySelector('h1').textContent")
            .await,
        "Home"
    );
    let engine = first.serve.status().await.get("engine").clone();
    assert!(engine.get("running").bool(), "{engine:?}");
    browser.assert_clean("after Save and start").await;
}

#[tokio::test]
async fn the_navigation_deadline_includes_waiting_for_response_headers() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let origin = Origin::start().await;
    let page = Page::ok(b"Ready".to_vec());
    origin.set("/held", page.clone().held());
    let navigation = browser.try_call(json!({
        "cmd": "goto", "url": origin.url("/held"), "timeoutMs": 250
    }));
    tokio::pin!(navigation);
    let reply = tokio::time::timeout(support::PATIENCE, &mut navigation).await;
    // Let the driver finish even if it failed to start its own timer.
    origin.set("/held", page);
    let Ok(reply) = reply else {
        let _ = navigation.await;
        panic!("the driver never reported a navigation timeout");
    };
    assert!(reply.unwrap_err().contains("navigation timed out"));
    support::eventually("Chrome asks for the held page", || {
        origin
            .requests()
            .iter()
            .any(|r| r.starts_with("GET /held "))
    })
    .await;
}

#[tokio::test]
async fn a_test_that_fails_on_the_first_run_page_says_why_and_keeps_everything_typed_too() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let first = FirstRun::start("browser-setup-test-fails").await;
    first.type_into(&browser).await;

    browser
        .eval("document.querySelector('[name=server_password]').value = 'not the password'; true")
        .await;
    browser.click("button[value=test]").await;
    browser
        .wait_for(
            "document.body.innerText.includes('Wrong user name or password.')",
            15,
        )
        .await;
    browser
        .eval(&format!(
            "document.querySelector('[name=server_password]').value = {:?}; true",
            support::PASSWORD
        ))
        .await;
    first
        .typed_still(&browser, "after a test the news server refused")
        .await;

    browser
        .eval("document.querySelector('[name=setup_token]').value = 'a wrong token'; true")
        .await;
    browser.click("button[value=test]").await;
    browser
        .wait_for(
            "document.body.innerText.includes('That is not the setup token')",
            15,
        )
        .await;
    browser
        .eval(&format!(
            "document.querySelector('[name=setup_token]').value = {:?}; true",
            first.token
        ))
        .await;
    first
        .typed_still(&browser, "after a test with a wrong token")
        .await;
}

/// flows-01: with a script the first-run page marks the field too.
#[tokio::test]
async fn a_test_on_the_first_run_page_marks_the_field_it_fails_on_until_the_next_one() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let first = FirstRun::start("browser-setup-test-login").await;
    first.type_into(&browser).await;
    let login = async |user: &str, password: &str| {
        browser
            .eval(&format!(
                "document.getElementById('server_username').value = {user:?}; \
                 document.getElementById('server_password').value = {password:?}; true"
            ))
            .await;
        browser.click("button[value=test]").await;
    };
    let marked = crate::serve_ui_settings_browser::marked("server_username");
    login("", "").await;
    browser
        .wait_for("document.activeElement.id === 'server_username'", 15)
        .await;
    assert_eq!(
        browser.eval(&marked).await,
        json!([
            "The server needs a user name and password.",
            true,
            true,
            true
        ])
    );
    login(support::USER, support::PASSWORD).await;
    browser
        .wait_for(
            "document.body.innerText.includes('Connected and logged in (')",
            15,
        )
        .await;
    let after = browser.eval(&marked).await;
    assert_eq!((&after[0], &after[2]), (&json!(""), &json!(false)));
    first
        .typed_still(&browser, "after a test that marked a field")
        .await;
    browser.assert_clean("a mark on the first-run page").await;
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
        "Home"
    );
    browser.assert_clean("after the login").await;

    // The rail's one Log out button logs this browser out and nothing else. Log out everywhere is
    // on Security.
    assert_eq!(
        browser
            .eval("document.querySelectorAll('.rail form[action$=\"/logout\"]').length")
            .await,
        1
    );
    browser
        .goto(&format!("{}/settings/security", base(&stack)))
        .await;
    browser
        .click("form[action$='/logout/everywhere'] button")
        .await;
    browser.confirm().await;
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

    // Each kind of update the stream makes: a row appended, a row replaced, a row placed.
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
    assert_text_only(&after, "after a row was placed by the stream");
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

/// What the DOM of the History list holds.
const HISTORY_DOM: &str = "JSON.stringify({
  names: Array.from(document.querySelectorAll('#history [data-f=name]')).map((e) => e.textContent),
  sources: Array.from(document.querySelectorAll('#history [data-f=source]')).map((e) => e.textContent),
  ids: Array.from(document.querySelectorAll('#history > li')).map((e) => e.id.slice(4)),
  images: document.querySelectorAll('img').length,
  svgs: document.querySelectorAll('svg:not(#nav > a > svg.nav-icon)').length,
  scripts: Array.from(document.scripts).filter((s) => !s.src).length,
  handlers: Array.from(document.querySelectorAll('*')).filter((e) => e.hasAttribute('onerror') || e.hasAttribute('onload')).length,
  foreign: Array.from(document.querySelectorAll('#history *'))
    .filter((e) => !(e.matches('.entry--failed .entry-detail > a.btn') && e.textContent === 'Search similar'
      && e.origin === location.origin && e.pathname === '/search'))
    .filter((e) => !(e.matches('.entry--failed .entry-detail > a.btn') && e.textContent === 'Same cause'
      && e.origin === location.origin && e.pathname === '/history'
      && /^[?]failed=1&cause=[a-z0-9_]+$/.test(e.search) && !e.hash))
    .map((e) => e.tagName).filter((t) => !['LI', 'DIV', 'SPAN', 'CODE', 'TIME', 'BUTTON', 'P', 'B', 'DETAILS', 'SUMMARY', 'PRE', 'DL', 'DT', 'DD', 'OL', 'WBR'].includes(t)),
  xss: window.__xss ?? null,
  marker: window.__marker ?? null,
})";

async fn history_dom(browser: &Browser) -> Value {
    let text = browser.eval(HISTORY_DOM).await;
    serde_json::from_str(text.as_str().unwrap()).unwrap()
}

/// A job that ends `Completed`, uploaded from a file called `file`.
async fn finished_from(stack: &Stack, name: &str, file: &str) -> String {
    let query = format!("mode=addfile&cat=tv&nzbname={}", urlencode(name));
    let id = added(
        &upload(
            &stack.serve,
            &query,
            &stack.key(),
            &[("name", file, stack.nzb.as_bytes())],
        )
        .await,
    );
    stack.completed(&id).await;
    id
}

/// A job whose articles are not on the news server, so that it ends `Failed`.
async fn failed_from(stack: &Stack, name: &str, tag: &str) -> String {
    let id = stack.add_nzb(name, &nzb(tag, None), "").await;
    stack.failed(&id).await;
    id
}

#[tokio::test]
async fn the_history_page_is_text_only_changes_in_place_and_shows_a_finished_job_without_a_reload()
{
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let stack = stack("browser-history", false, "").await;
    let hostile = finished_from(&stack, NAMES[0], &format!("{}.nzb", NAMES[3])).await;
    let broken = failed_from(&stack, NAMES[2], "brokenone").await;
    let visit = Visit::of(&stack).await;
    let url = base(&stack);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/history")).await;
    browser
        .wait_for(
            "document.querySelectorAll('#history > li').length === 2",
            15,
        )
        .await;
    browser.eval("window.__marker = 'same page'").await;
    let page = history_dom(&browser).await;
    assert_text_only(&page, "the history as the page was rendered");
    assert_eq!(names(&page).len(), 2);
    assert!(names(&page).contains(&NAMES[0].to_owned()), "{page}");
    assert!(names(&page).contains(&NAMES[2].to_owned()), "{page}");
    assert!(
        page["sources"]
            .as_array()
            .unwrap()
            .iter()
            .any(|source| source.as_str().unwrap().contains(NAMES[3])),
        "the file a job was uploaded from is text: {page}"
    );

    // A job finishes while the page is open: its row comes in at the top, with no reload.
    let live = finished_from(&stack, "Live.One", "live.nzb").await;
    browser
        .wait_for(
            &format!("document.querySelector('#history > li').id === 'job-{live}'"),
            20,
        )
        .await;
    let after = history_dom(&browser).await;
    assert_eq!(after["marker"], "same page", "the page was not reloaded");
    assert_text_only(&after, "after a finished job arrived by the stream");
    assert_eq!(after["ids"].as_array().unwrap().len(), 3);

    // The filters change the list in place and the address with it.
    browser
        .eval("document.querySelector('#history-search').value = 'live'; document.querySelector('#history-filter').requestSubmit(); true")
        .await;
    browser
        .wait_for(
            "document.querySelectorAll('#history > li').length === 1",
            15,
        )
        .await;
    assert_eq!(
        browser.eval("location.search").await,
        "?search=live",
        "the form's address is the page's"
    );
    let filtered = history_dom(&browser).await;
    assert_eq!(filtered["marker"], "same page", "a filter is no navigation");
    assert_eq!(names(&filtered), ["Live.One"]);
    browser
        .eval("document.querySelector('#history-search').value = ''; document.querySelector('#history-failed').click(); true")
        .await;
    browser
        .wait_for(
            &format!(
                "document.querySelector('#history [data-f=name]')?.textContent === {:?}",
                NAMES[2]
            ),
            15,
        )
        .await;
    assert_eq!(names(&history_dom(&browser).await), [NAMES[2]]);
    browser
        .eval("document.querySelector('#history-failed').click(); true")
        .await;
    browser
        .wait_for(
            "document.querySelectorAll('#history > li').length === 3",
            15,
        )
        .await;

    // A job finishes while a filter is on: the list is the filtered list, with the new row in it.
    browser
        .eval("document.querySelector('#history-search').value = 'live'; document.querySelector('#history-filter').requestSubmit(); true")
        .await;
    browser
        .wait_for(
            "document.querySelectorAll('#history > li').length === 1",
            15,
        )
        .await;
    let second = finished_from(&stack, "Live.Two", "second.nzb").await;
    browser
        .wait_for(
            &format!("document.querySelector('#history > li').id === 'job-{second}'"),
            20,
        )
        .await;
    assert_eq!(
        browser
            .eval("document.querySelectorAll('#history > li').length")
            .await,
        2
    );
    assert_eq!(history_dom(&browser).await["marker"], "same page");

    // The buttons, with the token htmx sends.
    browser
        .eval("document.querySelector('#history-search').value = ''; document.querySelector('#history-filter').requestSubmit(); true")
        .await;
    browser
        .wait_for(
            "document.querySelectorAll('#history > li').length === 4",
            15,
        )
        .await;
    browser
        .click(&format!("#job-{broken} button[data-post$='/retry']"))
        .await;
    browser
        .wait_for(&format!("{} === null", row_of(&broken)), 15)
        .await;
    assert!(
        stack.find(&broken).await.is_none(),
        "retry replaced the job"
    );

    browser
        .click(&format!("#job-{hostile} button[data-menu]"))
        .await;
    browser.click("#row-menu button[data-act='archive']").await;
    browser
        .wait_for(&format!("{} === null", row_of(&hostile)), 15)
        .await;
    let archived = stack.call("mode=history&archive=1&limit=0").await;
    assert_eq!(
        archived.get("history").get("slots").arr()[0]
            .get("nzo_id")
            .str(),
        hostile
    );

    let folder = std::path::PathBuf::from(stack.find(&live).await.unwrap().1.get("storage").str());
    assert!(folder.is_dir());
    browser
        .click(&format!("#job-{live} button[data-menu]"))
        .await;
    browser
        .click("#row-menu button[data-act='delete/files']")
        .await;
    browser.confirm().await;
    browser
        .wait_for(&format!("{} === null", row_of(&live)), 15)
        .await;
    assert!(stack.find(&live).await.is_none());
    // The stream can report the committed deletion while the dispatch
    // task is still removing the directory.
    let started = std::time::Instant::now();
    while folder.try_exists().unwrap() {
        assert!(
            started.elapsed() < support::PATIENCE,
            "the files did not go with the row"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_text_only(
        &history_dom(&browser).await,
        "after the buttons replaced rows",
    );
    browser.assert_clean("the History page").await;
}

/// What a script writes: markup that would make an element, close the page's own, and run, then
/// a line on its standard error.
const SCRIPT_OUTPUT: &str = "<img src=x onerror=\"window.__xss=1\">\n\
    </pre></details><script>window.__xss=2;</script>\n\
    <svg onload=window.__xss=3> &amp; &lt;b&gt;\n\
    a line on stderr";

#[tokio::test]
async fn a_finished_jobs_script_output_is_text_in_a_row_of_the_history_page() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let stack = stack(
        "browser-script-log",
        false,
        "scripts_dir = \"scripts\"\n\n[[category]]\nname = \"tv\"\ndir = \"tv\"\nscript = \"probe.sh\"\n",
    )
    .await;
    let scripts = stack.serve.config.parent().unwrap().join("scripts");
    std::fs::create_dir_all(&scripts).unwrap();
    let probe = scripts.join("probe.sh");
    support::write_executable(
        &probe,
        &format!(
            "#!/bin/sh\ncat <<'EOF'\n{}\nEOF\ncase \"$3\" in *Broken*) echo 'a line on stderr' >&2; exit 2;; esac\n",
            SCRIPT_OUTPUT.rsplit_once('\n').unwrap().0
        ),
        0o755,
    );

    let ran = stack.add_nzb("Ran.Fine", stack.nzb.as_bytes(), "").await;
    stack.completed(&ran).await;
    let broken = stack.add_nzb("Ran.Broken", stack.nzb.as_bytes(), "").await;
    stack.failed(&broken).await;
    let silent = stack
        .add_nzb("Ran.Nothing", stack.nzb.as_bytes(), "&script=None")
        .await;
    stack.completed(&silent).await;

    let visit = Visit::of(&stack).await;
    let url = base(&stack);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/history")).await;
    browser
        .wait_for(
            "document.querySelectorAll('#history > li').length === 3",
            15,
        )
        .await;

    let facts = |id: &str| {
        format!(
            "JSON.stringify((() => {{ const d = document.querySelector('#job-{id} details.entry-script'); \
             return d && {{ open: d.open, summary: d.querySelector('summary').textContent, \
             log: d.querySelector('pre[data-f=script-log]').textContent, \
             shown: d.querySelector('pre').checkVisibility() }}; }})())"
        )
    };
    let read = |text: Value| -> Value { serde_json::from_str(text.as_str().unwrap()).unwrap() };

    let fine = read(browser.eval(&facts(&ran)).await);
    assert!(
        !fine.is_null(),
        "the row of a job that ran a script has no output to open"
    );
    assert_eq!(
        fine["log"].as_str().unwrap().trim_end(),
        SCRIPT_OUTPUT.rsplit_once('\n').unwrap().0,
        "{fine}"
    );
    assert!(
        fine["summary"].as_str().unwrap().contains("Script"),
        "{fine}"
    );
    assert_eq!(fine["open"], false, "the output is behind its summary");
    assert_eq!(fine["shown"], false);

    let bad = read(browser.eval(&facts(&broken)).await);
    assert!(
        !bad.is_null(),
        "the row of a failed script has no output to open"
    );
    assert_eq!(
        bad["log"].as_str().unwrap().trim_end(),
        SCRIPT_OUTPUT,
        "a failed script's output is shown too, standard error after standard output: {bad}"
    );
    assert!(
        bad["summary"].as_str().unwrap().contains("Exit(2)"),
        "{bad}"
    );

    assert_eq!(
        browser
            .eval(&format!(
                "{}.querySelector('details.entry-script')",
                row_of(&silent)
            ))
            .await,
        Value::Null,
        "a job that ran no script has no output to show"
    );

    browser
        .click(&format!("#job-{ran} details.entry-panel > summary"))
        .await;
    browser
        .click(&format!("#job-{ran} details.entry-script > summary"))
        .await;
    browser
        .wait_for(
            &format!(
                "{}.querySelector('details.entry-script').open",
                row_of(&ran)
            ),
            5,
        )
        .await;
    assert_eq!(read(browser.eval(&facts(&ran)).await)["shown"], true);

    assert_text_only(
        &history_dom(&browser).await,
        "with a script's output in the rows",
    );
    browser
        .assert_clean("the History page with script output")
        .await;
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
    browser
        .wait_for(
            &format!("{row}.querySelector('[data-f=done]').textContent.length > 0"),
            20,
        )
        .await;
    browser
        .eval(&format!(
            "window.doneNode = {row}.querySelector('[data-f=done]').firstChild; true"
        ))
        .await;
    let first = parse(browser.eval(&read_expr).await);
    // Wait for the numbers to move: the bar, its text, and the speed readout, from the stream.
    // The job says Starting… until the engine has measured its speed, so the wait covers that.
    browser
        .wait_for(
            &format!(
                "{row}.querySelector('progress').value > {} && {row}.querySelector('[data-f=speed]').textContent.endsWith('/s')",
                first["bar"]
            ),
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
    assert_eq!(
        browser
            .eval(&format!(
                "doneNode !== null && doneNode === {row}.querySelector('[data-f=done]').firstChild"
            ))
            .await,
        true,
        "a progress tick updates the text in place"
    );
    assert!(later["speed"].as_str().unwrap().ends_with("/s"), "{later}");
    assert!(later["eta"].as_str().unwrap().contains(':'), "{later}");
    assert!(later["header"].as_str().unwrap().ends_with("/s"), "{later}");
    assert_ne!(later["header"], "0 B/s", "{later}");
    browser.assert_clean("a page with a job that moves").await;
}

/// Waits until the page's rows are `ids`, in that order.
async fn settled(browser: &Browser, ids: Vec<String>) {
    let expr = format!(
        "JSON.stringify(Array.from(document.querySelectorAll('#queue > li')).map((e) => e.id.slice(4))) === {:?}",
        serde_json::to_string(&ids).unwrap()
    );
    browser.wait_for(&expr, 20).await;
}

/// The ids of the queue's rows in the page, in order.
const DOM_ORDER: &str = "JSON.stringify(Array.from(document.querySelectorAll('#queue > li')).map((e) => e.id.slice(4)))";

async fn dom_order(browser: &Browser) -> Vec<String> {
    serde_json::from_str(browser.eval(DOM_ORDER).await.as_str().unwrap()).unwrap()
}

async fn api_order(stack: &Stack) -> Vec<String> {
    stack
        .call("mode=queue")
        .await
        .get("queue")
        .get("slots")
        .arr()
        .iter()
        .map(|slot| slot.get("nzo_id").str().to_owned())
        .collect()
}

#[tokio::test]
async fn a_reorder_moves_the_rows_that_changed_place_and_leaves_every_other_row_alone() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let stack = stack("browser-reorder", true, "").await;
    let mut ids = Vec::new();
    for n in 0..12 {
        ids.push(
            stack
                .add_nzb(&format!("Job.{n:02}"), &nzb(&format!("r{n}"), None), "")
                .await,
        );
    }
    let visit = Visit::of(&stack).await;
    let url = base(&stack);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/queue")).await;
    browser
        .wait_for("document.querySelectorAll('#queue > li').length === 12", 20)
        .await;
    // Every row is marked, so that a row the page made again is a row without the mark.
    browser
        .eval("document.querySelectorAll('#queue > li').forEach((e) => { e.dataset.kept = e.id; })")
        .await;

    // A change of order does not change the totals. Watch the actual DOM writes, since
    // replacing an identical text node still invalidates layout and announces it again.
    browser
        .eval(
            r"(() => {
                window.countWrites = 0;
                window.queueSwaps = 0;
                document.body.addEventListener('htmx:oobBeforeSwap', ({detail}) => {
                    if (detail.target.closest('#queue')) window.queueSwaps++;
                });
                const observer = new MutationObserver(changes => { window.countWrites += changes.length; });
                for (const id of ['queue-count', 'bulk-count']) {
                    observer.observe(document.getElementById(id), {childList: true, subtree: true, characterData: true});
                }
                return true;
            })()",
        )
        .await;

    // Whether each of `ids` is the element the page had at the start. A row whose priority
    // changed is sent again, and is a new element in the same place.
    let kept = |ids: Vec<String>| {
        format!(
            "JSON.stringify({ids:?}.map((id) => document.getElementById('job-' + id)?.dataset.kept === 'job-' + id))"
        )
    };
    let untouched = |changed: &[&String]| -> String {
        let ids: Vec<String> = ids
            .iter()
            .filter(|id| !changed.contains(id))
            .cloned()
            .collect();
        kept(ids)
    };

    // A row moves up and a row moves down.
    let _ = stack
        .call(&format!(
            "mode=queue&name=priority&value={}&value2=2",
            ids[9]
        ))
        .await;
    settled(&browser, api_order(&stack).await).await;
    let moved = stack
        .serve
        .send(&visit.htmx(&stack, &format!("/queue/{}/move/last", ids[2])))
        .await;
    assert_eq!(moved.status, 200);
    settled(&browser, api_order(&stack).await).await;
    let order = dom_order(&browser).await;
    assert_eq!(order[0], ids[9]);
    assert_eq!(order[11], ids[2]);
    assert_eq!(
        browser.eval("window.countWrites").await,
        0,
        "moving a row leaves the queue and selection counts untouched"
    );
    assert_eq!(
        browser.eval(&untouched(&[&ids[9]])).await.as_str().unwrap(),
        serde_json::to_string(&vec![true; 11]).unwrap(),
        "no other row was made again: the page moved the nodes it had"
    );

    // A job joins in the middle, and two rows swap sides, in one second.
    let high = stack
        .add_nzb("High.One", &nzb("high", None), "&priority=1")
        .await;
    for (id, priority) in [(&ids[4], 2), (&ids[5], -1)] {
        let _ = stack
            .call(&format!(
                "mode=queue&name=priority&value={id}&value2={priority}"
            ))
            .await;
    }
    settled(&browser, api_order(&stack).await).await;
    let order = dom_order(&browser).await;
    assert!(order.contains(&high));
    assert_eq!(
        browser.eval("window.queueSwaps").await,
        0,
        "streamed rows with delegated actions need no htmx setup or teardown"
    );
    assert_eq!(
        browser
            .eval(&untouched(&[&ids[9], &ids[4], &ids[5]]))
            .await
            .as_str()
            .unwrap(),
        serde_json::to_string(&vec![true; 9]).unwrap(),
        "the rows that did not change are the elements they were"
    );
    browser
        .assert_clean("a page whose queue was reordered")
        .await;

    // A placement after a row the page does not have is no reason to show a wrong order: the page
    // asks for the list again. A placement of a row it does not have is nothing to do.
    let order = api_order(&stack).await;
    let (row, anchor) = (&order[3], &order[8]);
    browser
        .eval(&format!("document.getElementById('job-{anchor}').remove()"))
        .await;
    let sent = |steps: String| {
        format!(
            "document.body.dispatchEvent(new CustomEvent('htmx:sseBeforeMessage', {{ bubbles: true, cancelable: true, detail: {{ type: 'place', data: {:?} }} }}))",
            steps
        )
    };
    browser
        .eval(&sent("[[\"SABnzbd_nzo_nothere\", null]]".to_owned()))
        .await;
    assert_eq!(dom_order(&browser).await.len(), 12, "nothing was fetched");
    browser
        .eval(&sent(format!("[[\"{row}\", \"{anchor}\"]]")))
        .await;
    settled(&browser, order).await;
    browser
        .eval("(() => { const box = document.getElementById('queue-search'); box.value = 'Job.07'; box.dispatchEvent(new Event('input', { bubbles: true })); return true; })()")
        .await;
    browser
        .wait_for(
            "document.querySelectorAll('#queue > li:not([hidden])').length === 1",
            10,
        )
        .await;
    browser
        .assert_clean("a placement after a row the page lacks")
        .await;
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
        .eval("document.querySelector('.add-link').open = true; document.querySelector('#add-url').value = 'http://127.0.0.1:9/nope.nzb'; document.querySelector('#add-form').requestSubmit(); true")
        .await;
    browser
        .wait_for(
            "document.getElementById('notice-text').textContent.startsWith('Fetching the NZB from ')",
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
        .eval("document.querySelector('.add-link').open = true; document.querySelector('#add-url').value = 'not a link'; document.querySelector('#add-form').requestSubmit(); true")
        .await;
    assert_eq!(refused, true);

    // Deleting asks first, in the page's dialog, and the answer is yes.
    browser.click(&format!("#job-{b} button[data-menu]")).await;
    browser.click("#row-menu button[data-act='delete']").await;
    browser.confirm().await;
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
        "Paper.Comets.S06E03.1080p.WEB-DL.DDP5.1.H.264-FUSE",
        "Glass.Harbor.Part.Two.2024.2160p.UHD.BluRay.REMUX.HDR.HEVC.Atmos-FUSE",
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
        layout["bg"], "rgb(16, 22, 30)",
        "dark by the browser's preference: {layout}"
    );
    browser.assert_clean("the queue on a phone").await;
}

/// What the Add NZB control shows: each result line as text and its look, and whether the drop
/// state is up.
const UPLOAD_DOM: &str = "JSON.stringify({
  results: Array.from(document.querySelectorAll('#upload-answers li')).map((e) => [e.textContent, e.className]),
  dropping: !document.getElementById('drop-hint').hidden,
  linkShown: document.querySelector('.add-link').open && document.getElementById('add-url').checkVisibility(),
  picked: document.getElementById('add-file').files.length,
  images: document.querySelectorAll('img').length,
  handlers: Array.from(document.querySelectorAll('*')).filter((e) => e.hasAttribute('onerror') || e.hasAttribute('onload')).length,
  xss: window.__xss ?? null,
})";

async fn upload_dom(browser: &Browser) -> Value {
    let text = browser.eval(UPLOAD_DOM).await;
    serde_json::from_str(text.as_str().unwrap()).unwrap()
}

fn results(dom: &Value) -> Vec<String> {
    dom["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|line| line[0].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn files_chosen_in_the_picker_or_dropped_on_the_page_are_added_and_each_answer_is_text() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let stack = stack("browser-upload", true, "").await;
    let dir = stack.serve.scratch.root.join("files");
    std::fs::create_dir_all(&dir).unwrap();
    let write = |name: &str, bytes: Vec<u8>| {
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        path.to_str().unwrap().to_owned()
    };
    let hostile = "<img src=x onerror=window.__xss=1>";
    let one = write("Pick.One.nzb", nzb("pick1", None));
    let two = write("Pick.Two.nzb.gz", support::sab::gzip(&nzb("pick2", None)));
    let notes = write("notes.txt", b"not an nzb\n".to_vec());
    let markup = write(&format!("{hostile}.nzb"), nzb("pick3", None));
    let dropped = write("Dropped.nzb", nzb("drop1", None));
    let big = write("Too.Big.nzb", vec![b' '; 4096]);

    let visit = Visit::of(&stack).await;
    let url = base(&stack);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/queue")).await;
    browser
        .wait_for("document.getElementById('add-file') !== null", 15)
        .await;
    let before = upload_dom(&browser).await;
    assert_eq!(
        before["linkShown"], false,
        "the link field is behind its disclosure"
    );
    assert_eq!(before["dropping"], false);
    assert_eq!(
        browser
            .eval("getComputedStyle(document.getElementById('add-pick')).display !== 'none'")
            .await,
        true,
        "the Add NZB button is on the page"
    );

    // The picker: four files at once. One notice says how many were added, and the one that is no
    // NZB waits behind a disclosure, as text.
    browser
        .call(json!({"cmd": "files", "selector": "#add-file", "paths": [one, two, notes, markup]}))
        .await;
    browser
        .wait_for(
            "document.getElementById('notice-text').textContent.startsWith('3 added')",
            20,
        )
        .await;
    let after = upload_dom(&browser).await;
    let lines = results(&after);
    assert_eq!(lines, ["notes.txt is not an NZB file."], "{after}");
    assert_eq!(
        browser
            .eval("document.getElementById('notice-text').textContent")
            .await,
        "3 added, 1 is not an NZB file"
    );
    assert_eq!(after["images"], 0);
    assert_eq!(after["handlers"], 0);
    assert_eq!(after["xss"], Value::Null);
    assert_eq!(
        after["picked"], 0,
        "the picker is empty again, so the same file can be chosen twice"
    );

    // The rows arrive by the live stream, with no reload.
    browser
        .wait_for("document.querySelectorAll('#queue > li').length === 3", 20)
        .await;
    let page = dom(&browser).await;
    assert_text_only(&page, "after a pick");
    let mut shown = names(&page);
    shown.sort();
    let mut want = vec!["Pick.One", "Pick.Two", hostile];
    want.sort();
    assert_eq!(shown, want);
    let jobs: Vec<String> = stack
        .call("mode=queue")
        .await
        .get("queue")
        .get("slots")
        .arr()
        .iter()
        .map(|slot| slot.get("filename").str().to_owned())
        .collect();
    assert_eq!(jobs.len(), 3, "{jobs:?}");

    // A drag of files over the page raises the drop state, and leaving it takes it down.
    browser
        .call(json!({"cmd": "drag", "phase": "dragEnter", "paths": [dropped]}))
        .await;
    browser
        .wait_for("!document.getElementById('drop-hint').hidden", 5)
        .await;
    // Chrome's protocol sends no dragleave for a cancelled drag, which a real one does.
    browser
        .eval("document.body.dispatchEvent(new DragEvent('dragleave', { bubbles: true })); true")
        .await;
    browser
        .wait_for("document.getElementById('drop-hint').hidden", 5)
        .await;
    assert_eq!(
        upload_dom(&browser).await["results"]
            .as_array()
            .unwrap()
            .len(),
        1,
        "a drag that is not dropped changes nothing"
    );

    // A drop anywhere on the page adds the file, and the lines of the last batch go.
    for phase in ["dragEnter", "dragOver"] {
        browser
            .call(json!({"cmd": "drag", "phase": phase, "paths": [dropped], "x": 900, "y": 600}))
            .await;
    }
    browser
        .call(json!({"cmd": "drag", "phase": "drop", "paths": [dropped], "x": 900, "y": 600}))
        .await;
    browser
        .wait_for(
            "document.getElementById('notice-text').textContent === '1 NZB added'",
            20,
        )
        .await;
    assert_eq!(
        upload_dom(&browser).await["dropping"],
        false,
        "the drop state ends with the drop"
    );
    browser
        .wait_for("document.querySelectorAll('#queue > li').length === 4", 20)
        .await;

    // A file over the cap the page was given is refused where it stands, with no request.
    browser
        .eval("document.getElementById('upload').dataset.max = '1024'; true")
        .await;
    browser
        .call(json!({"cmd": "files", "selector": "#add-file", "paths": [big]}))
        .await;
    browser
        .wait_for(
            "document.getElementById('notice-text').textContent.startsWith('Too.Big.nzb is larger than')",
            10,
        )
        .await;
    assert_eq!(
        stack
            .call("mode=queue")
            .await
            .get("queue")
            .get("noofslots")
            .uint(),
        4
    );

    // The link is still a way in, behind its disclosure, and the form is empty after it.
    browser.click(".add-link > summary").await;
    browser
        .wait_for("document.getElementById('add-url').checkVisibility()", 5)
        .await;
    browser
        .eval("document.querySelector('#add-url').value = 'http://127.0.0.1:9/nope.nzb'; document.querySelector('#add-form').requestSubmit(); true")
        .await;
    browser
        .wait_for(
            "document.getElementById('notice-text').textContent.startsWith('Fetching the NZB from ')",
            10,
        )
        .await;
    browser
        .wait_for("document.querySelector('.add-link').open === false", 5)
        .await;

    // A dragged page is no way to change what a link or text drag does: a drag with no file is
    // left to the browser.
    browser
        .eval("(() => { const e = new DragEvent('dragenter', { bubbles: true, cancelable: true, dataTransfer: new DataTransfer() }); document.body.dispatchEvent(e); return e.defaultPrevented; })()")
        .await;
    assert_eq!(upload_dom(&browser).await["dropping"], false);

    browser
        .assert_clean_but("the Add NZB control", &["status of 422"])
        .await;
}

/// What the DOM of the Search page holds: each title as the page's text, and anything that is not
/// the markup the template writes.
const SEARCH_DOM: &str = "JSON.stringify({
  titles: Array.from(document.querySelectorAll('#results .row-name')).map((e) => e.textContent),
  rows: document.querySelectorAll('#results tr.release').length,
  images: document.querySelectorAll('img').length,
  svgs: document.querySelectorAll('svg:not(#nav > a > svg.nav-icon)').length,
  scripts: Array.from(document.scripts).filter((s) => !s.src).length,
  handlers: Array.from(document.querySelectorAll('*')).filter((e) => e.hasAttribute('onerror') || e.hasAttribute('onload') || e.hasAttribute('onmouseover')).length,
  jslinks: Array.from(document.querySelectorAll('a')).filter((a) => a.href.toLowerCase().startsWith('javascript:')).length,
  foreign: Array.from(document.querySelectorAll('#results *')).map((e) => e.tagName).filter((t) => !['DIV', 'SPAN', 'B', 'A', 'BUTTON', 'P', 'TABLE', 'THEAD', 'TBODY', 'TR', 'TH', 'TD', 'DETAILS', 'SUMMARY', 'WBR'].includes(t)),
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

/// Waits until htmx has set the element up. A swap shows its markup first and sets it up some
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

/// The row of the Search page titled `title`, as an expression.
fn result_of(title: &str) -> String {
    format!(
        "Array.from(document.querySelectorAll('#results tr.release')).find((li) => li.querySelector('.row-name').textContent === {})",
        serde_json::to_string(title).unwrap()
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn on_a_wide_screen_the_search_results_use_the_pages_width_and_carry_no_upload_look() {
    let Some(browser) = Browser::start(2000, 900, "light").await else {
        return;
    };
    let fleet = Fleet::start("browser-search-wide", vec![Spec::new(1, "Alpha", 1001)]).await;
    set_password(&fleet.stack);
    let stack = &fleet.stack;
    let releases: Vec<Release> = (0..4)
        .map(|n| {
            Release::new(
                &format!("Wide.Show.S01E0{n}"),
                &format!("wide-{n}"),
                NEWEST - n,
                3000,
                stack.nzb.as_bytes(),
            )
        })
        .collect();
    fleet.indexers[0].set_releases(releases);
    let visit = Visit::of(stack).await;
    let url = base(stack);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/search")).await;
    browser
        .eval("document.querySelector('#search-form [name=q]').value = ''; document.querySelector('#search-form').requestSubmit(); true")
        .await;
    browser
        .wait_for(
            "document.querySelectorAll('#results tr.release').length >= 4",
            20,
        )
        .await;
    let layout = browser
        .eval(
            "(() => { const list = document.getElementById('results'); const parent = getComputedStyle(list.parentElement); \
             const room = list.parentElement.clientWidth - parseFloat(parent.paddingLeft) - parseFloat(parent.paddingRight); \
             const row = getComputedStyle(list.querySelector('tr.release')); \
             return JSON.stringify({ list: list.getBoundingClientRect().width, room, edge: row.borderLeftWidth, tint: row.backgroundColor }); })()",
        )
        .await;
    let layout: Value = serde_json::from_str(layout.as_str().unwrap()).unwrap();
    let list = layout["list"].as_f64().unwrap();
    let room = layout["room"].as_f64().unwrap();
    assert!(
        room > 1000.0 && (room - list).abs() < 1.0,
        "the results span the page's content width, not a narrow column: {layout}"
    );
    assert_eq!(layout["edge"], "0px", "a row has no upload edge: {layout}");
    assert_eq!(
        layout["tint"], "rgba(0, 0, 0, 0)",
        "a row has no upload tint: {layout}"
    );
    browser
        .assert_clean("the search page on a wide screen")
        .await;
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
            "document.querySelectorAll('#results tr.release').length >= 10",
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
        browser.eval("location.search.includes('q=')").await == Value::Bool(true),
        "the search is in the address, so that it can be bookmarked and the back button works"
    );

    // One click: the token goes with it, the answer is the row's state, and the state follows the job.
    browser
        .click("#results button[data-grab][aria-label='Grab Fine.S01E01']")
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

    browser.goto(&format!("{url}/settings/indexers")).await;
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
    browser.click("#indexer-3 button[data-act=disable]").await;
    browser
        .wait_for(&format!("{} === 'Off'", status(3)), 15)
        .await;
    browser.click("#indexer-3 button[data-act=enable]").await;
    browser
        .wait_for(&format!("{} !== 'Off'", status(3)), 15)
        .await;

    // A bad edit says what is wrong on the field and keeps the form as it was typed.
    wait_ready(&browser, "#indexer-3 .item-edit-box form").await;
    browser.click("#indexer-3 summary[data-act=edit]").await;
    browser
        .eval("(() => { const f = document.querySelector('#indexer-3 .item-edit-box form'); f.querySelector('[name=priority]').value = '0'; f.requestSubmit(); return true; })()")
        .await;
    browser
        .wait_for(
            "document.querySelector('#indexer-3 .field-error')?.textContent.includes('riority')",
            15,
        )
        .await;
    assert_eq!(
        browser
            .eval("document.querySelector('#indexer-3 .item-edit-box form [name=priority]').value")
            .await,
        "0",
        "the form keeps what was typed"
    );
    // The answer replaced the row: its form is sent by htmx once htmx has taken it up, and a
    // form sent before that would post by itself, with no token in the answer to carry.
    wait_ready(&browser, "#indexer-3 .item-edit-box form").await;
    browser
        .eval("(() => { const f = document.querySelector('#indexer-3 .item-edit-box form'); f.querySelector('[name=priority]').value = '7'; f.querySelector('[name=name]').value = 'Delta 7'; f.requestSubmit(); return true; })()")
        .await;
    browser
        .wait_for(
            "document.querySelector('#indexer-3 [data-f=name]')?.textContent === 'Delta 7'",
            15,
        )
        .await;
    let file = std::fs::read_to_string(&stack.serve.config).unwrap();
    assert!(file.contains("priority = 7"), "{file}");

    // Delete asks in the page's own dialog, and the answer is yes.
    browser.click("#indexer-3 summary[data-act=edit]").await;
    browser.click("#indexer-3 button[data-act=delete]").await;
    browser.confirm().await;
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

#[tokio::test]
async fn a_link_added_in_the_browser_goes_into_the_category_picked_under_it() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let stack = stack(
        "browser-link-category",
        true,
        "\n[[category]]\nname = \"music\"\ndir = \"music\"\n",
    )
    .await;
    let origin = Origin::start().await;
    origin.set("/album.nzb", Page::ok(nzb("album", None)));
    let visit = Visit::of(&stack).await;
    let url = base(&stack);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/queue")).await;
    browser
        .wait_for("document.getElementById('add-cat') !== null", 15)
        .await;

    browser
        .eval("(() => { const pick = document.getElementById('add-cat'); pick.value = 'music'; pick.dispatchEvent(new Event('change', { bubbles: true })); return pick.value; })()")
        .await;
    browser.click("details.add-link summary").await;
    browser
        .eval(&format!(
            "(() => {{ const f = document.getElementById('add-form'); f.querySelector('[name=url]').value = {}; f.requestSubmit(); return true; }})()",
            serde_json::to_string(&origin.url("/album.nzb")).unwrap()
        ))
        .await;
    browser
        .wait_for("document.querySelectorAll('#queue > li').length === 1", 20)
        .await;
    let queue = stack.call("mode=queue").await;
    let slots = queue.get("queue").get("slots");
    assert_eq!(slots.arr().len(), 1, "{queue:?}");
    assert_eq!(slots.arr()[0].get("cat").str(), "music", "{queue:?}");
    assert_eq!(
        browser
            .eval("document.querySelector('#queue [data-f=category]').textContent")
            .await,
        "music",
        "the row says the same"
    );
    assert_eq!(
        browser
            .eval("document.getElementById('add-cat').value")
            .await,
        "",
        "the choice is for one add: the next one, out of sight behind its button, does not take it"
    );
    browser.assert_clean("adding a link into a category").await;
}

#[tokio::test]
async fn an_indexer_that_answers_not_found_is_asked_once_by_the_open_indexers_page() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let fleet = Fleet::start(
        "browser-indexers-no-loop",
        vec![Spec::new(1, "Alpha", 1001).config("api_path = \"/missing\"")],
    )
    .await;
    set_password(&fleet.stack);
    let visit = Visit::of(&fleet.stack).await;
    let url = base(&fleet.stack);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/settings/indexers")).await;
    browser
        .wait_for(
            "document.querySelector('#indexer-1')?.textContent.includes('Test failed')",
            15,
        )
        .await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(
        fleet.indexer(1).requests().len(),
        1,
        "the page asked the indexer again and again: {:?}",
        fleet.indexer(1).requests()
    );
    browser
        .assert_clean("the Indexers page with an indexer that is not found")
        .await;
}

#[tokio::test]
async fn a_delete_in_the_queue_and_in_history_asks_in_the_dialog_that_names_the_job() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let stack = stack("browser-delete-asks", false, "").await;
    let done = finished_from(&stack, "Whole.One.S01E01", "whole.nzb").await;
    let broken = failed_from(&stack, "Broken.One.S01E02", "brokenone").await;
    let visit = Visit::of(&stack).await;
    let url = base(&stack);
    browser.sign_in(&url, &visit.session).await;

    // History: a completed row's menu has "Remove from history" and "Delete with files", a
    // failed row's has the first alone; each question names the job.
    browser.goto(&format!("{url}/history")).await;
    browser
        .wait_for(
            "document.querySelectorAll('#history > li').length === 2",
            15,
        )
        .await;
    let visible = |what: &str| {
        format!(
            "Array.from(document.querySelectorAll('#row-menu button[data-act]')).filter((b) => !b.hidden).map((b) => b.textContent.trim()).join('|') === {what:?}"
        )
    };
    browser
        .click(&format!("#job-{broken} button[data-menu]"))
        .await;
    browser
        .wait_for(&visible("Archive|Remove from history"), 5)
        .await;
    browser
        .click("#row-menu button[data-act='delete']:not([hidden])")
        .await;
    let question = browser.question().await;
    assert_eq!(
        question,
        "Remove Broken.One.S01E02 from history? Its partial download is deleted."
    );
    browser.decline().await;
    assert!(stack.find(&broken).await.is_some(), "No keeps the job");
    browser
        .click(&format!("#job-{done} button[data-menu]"))
        .await;
    browser
        .wait_for(&visible("Archive|Remove from history|Delete with files"), 5)
        .await;
    browser
        .click("#row-menu button[data-act='delete/files']")
        .await;
    let question = browser.question().await;
    assert!(
        question.starts_with("Delete Whole.One.S01E01 and its folder ")
            && question.contains(stack.folder("Whole.One.S01E01").to_str().unwrap()),
        "{question}"
    );
    assert_eq!(
        browser
            .eval("document.getElementById('confirm-yes').textContent")
            .await,
        "Delete with files"
    );
    browser.confirm().await;
    browser
        .wait_for(&format!("{} === null", row_of(&done)), 10)
        .await;
    // The row goes first, and its folder after it.
    support::eventually("the folder goes too", || {
        !stack.folder("Whole.One.S01E01").exists()
    })
    .await;
    browser
        .click(&format!("#job-{broken} button[data-menu]"))
        .await;
    browser
        .click("#row-menu button[data-act='delete']:not([hidden])")
        .await;
    browser.confirm().await;
    browser
        .wait_for(&format!("{} === null", row_of(&broken)), 10)
        .await;
    assert!(stack.find(&broken).await.is_none());

    // The queue: one Delete item, and it asks with the job's name. The queue is paused so that
    // the job, whose articles the news server lacks, stays.
    stack.call("mode=pause").await;
    let alpha = stack.add_nzb("Alpha.S01E01", &nzb("alpha", None), "").await;
    browser.goto(&format!("{url}/queue")).await;
    browser
        .wait_for(&format!("{} !== null", row_of(&alpha)), 15)
        .await;
    browser
        .click(&format!("#job-{alpha} button[data-menu]"))
        .await;
    assert_eq!(
        browser
            .eval("Array.from(document.querySelectorAll('#row-menu button[data-act]')).filter((b) => !b.hidden && b.dataset.act.startsWith('delete')).map((b) => b.textContent.trim()).join('|')")
            .await,
        "Delete…"
    );
    browser.click("#row-menu button[data-act='delete']").await;
    assert_eq!(
        browser.question().await,
        "Delete Alpha.S01E01? What it downloaded so far is deleted too."
    );
    browser.decline().await;
    assert!(stack.find(&alpha).await.is_some(), "No keeps the job");
    browser
        .click(&format!("#job-{alpha} button[data-menu]"))
        .await;
    browser.click("#row-menu button[data-act='delete']").await;
    browser.confirm().await;
    browser
        .wait_for(&format!("{} === null", row_of(&alpha)), 10)
        .await;
    assert!(stack.find(&alpha).await.is_none());
    browser
        .assert_clean("the deletes of Queue and History")
        .await;
}

#[tokio::test]
async fn a_batch_of_files_gives_one_notice_and_the_failures_wait_behind_one_disclosure() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let stack = stack("browser-upload-summary", true, "").await;
    let dir = stack.serve.scratch.root.join("batch");
    std::fs::create_dir_all(&dir).unwrap();
    let write = |name: &str, bytes: Vec<u8>| {
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        path.to_str().unwrap().to_owned()
    };
    let good: Vec<String> = (0..24)
        .map(|n| {
            write(
                &format!("Batch.S01E{n:02}.nzb"),
                nzb(&format!("batch{n}"), None),
            )
        })
        .collect();
    let notes = write("notes.txt", b"not an nzb\n".to_vec());
    let empty = write("empty.nzb", Vec::new());
    let more = write("Extra.nzb", nzb("extra", None));

    let visit = Visit::of(&stack).await;
    let url = base(&stack);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/queue")).await;
    browser
        .wait_for("document.getElementById('add-file') !== null", 15)
        .await;
    browser
        .eval("(() => { const pick = document.getElementById('add-cat'); pick.value = 'tv'; return pick.value; })()")
        .await;

    // 24 files, all good: one notice, no line for each file, and the rows that arrive are lit.
    browser
        .eval("window.__lit = new Set(); new MutationObserver((list) => { for (const row of document.querySelectorAll('#queue > li.job--new')) window.__lit.add(row.id); }).observe(document.getElementById('queue'), { subtree: true, childList: true, attributes: true }); true")
        .await;
    browser
        .call(json!({"cmd": "files", "selector": "#add-file", "paths": good}))
        .await;
    browser
        .wait_for(
            "document.getElementById('notice').hidden === false && document.getElementById('notice-text').textContent.includes('added')",
            30,
        )
        .await;
    assert_eq!(
        browser
            .eval("document.getElementById('notice-text').textContent")
            .await,
        "24 NZBs added to tv"
    );
    assert_eq!(
        browser
            .eval("document.getElementById('notice').dataset.kind")
            .await,
        "ok"
    );
    assert_eq!(
        browser
            .eval("document.querySelectorAll('#upload-answers li').length")
            .await,
        0,
        "a file that went well has no line of its own"
    );
    assert_eq!(
        browser
            .eval("document.getElementById('upload-problems').hidden")
            .await,
        true
    );
    browser
        .wait_for("document.querySelectorAll('#queue > li').length === 24", 30)
        .await;
    assert!(
        browser.eval("window.__lit.size").await.as_u64().unwrap() >= 1,
        "the rows that arrived are lit for a moment"
    );
    browser
        .wait_for(
            "document.querySelectorAll('#queue > li.job--new').length === 0",
            10,
        )
        .await;

    // Two that are no NZB and one that is: the summary says so, and the two are behind a
    // disclosure that names how many.
    browser
        .call(json!({"cmd": "files", "selector": "#add-file", "paths": [notes, empty, more]}))
        .await;
    browser
        .wait_for(
            "document.getElementById('notice-text').textContent.startsWith('1 added')",
            20,
        )
        .await;
    assert_eq!(
        browser
            .eval("document.getElementById('notice-text').textContent")
            .await,
        "1 added, 2 are not NZB files"
    );
    assert_eq!(
        browser
            .eval("document.getElementById('notice').dataset.kind")
            .await,
        "error",
        "a refusal stays until it is closed"
    );
    assert_eq!(
        browser
            .eval("document.querySelector('#upload-problems summary').textContent")
            .await,
        "Show 2 problems"
    );
    browser.click("#upload-problems summary").await;
    let lines = browser
        .eval("JSON.stringify(Array.from(document.querySelectorAll('#upload-answers li')).map((e) => e.textContent))")
        .await;
    let lines: Vec<String> = serde_json::from_str(lines.as_str().unwrap()).unwrap();
    assert_eq!(
        lines,
        ["notes.txt is not an NZB file.", "empty.nzb is empty."]
    );
    // A second batch that goes well takes the old problems away.
    browser
        .click("#upload-problems .upload-problems-close")
        .await;
    assert_eq!(
        browser
            .eval("document.getElementById('upload-problems').hidden")
            .await,
        true
    );
    browser
        .assert_clean_but("a batch of uploads", &["status of 422"])
        .await;
}

#[tokio::test]
async fn a_link_and_a_file_take_the_options_of_the_panel_and_the_link_says_so_in_a_notice() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let stack = stack("browser-add-options", true, "").await;
    let origin = Origin::start().await;
    origin.set("/opts.nzb", Page::ok(nzb("opts", None)));
    let dir = stack.serve.scratch.root.join("opts");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("Picked.nzb");
    std::fs::write(&file, nzb("picked", None)).unwrap();
    let visit = Visit::of(&stack).await;
    let url = base(&stack);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/queue")).await;
    browser
        .wait_for("document.getElementById('add-cat') !== null", 15)
        .await;
    assert_eq!(
        browser
            .eval("document.querySelector('#add-cat option').textContent")
            .await,
        "Automatic"
    );
    assert_eq!(
        browser
            .eval("document.getElementById('add-cat').checkVisibility()")
            .await,
        false,
        "the options are behind their disclosure"
    );
    browser.click("details.add-link > summary").await;
    assert_eq!(
        browser
            .eval("(() => { const cat = document.getElementById('add-cat'); const r = cat.getBoundingClientRect(); return document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2) === cat; })()")
            .await,
        true,
        "the category is in the panel with the link, not under it"
    );
    browser
        .eval("(() => { document.getElementById('add-priority').value = '1'; document.getElementById('add-password').value = 'hunter2'; document.getElementById('add-name').value = 'Chosen.Name'; return true; })()")
        .await;
    browser
        .call(json!({"cmd": "files", "selector": "#add-file", "paths": [file.to_str().unwrap()]}))
        .await;
    browser
        .wait_for("document.querySelectorAll('#queue > li').length === 1", 20)
        .await;
    let slot =
        |queue: &support::json::Json, at: usize| queue.get("queue").get("slots").arr()[at].clone();
    let queue = stack.call("mode=queue").await;
    let first = slot(&queue, 0);
    assert_eq!(first.get("priority").str(), "High", "{queue:?}");
    assert_eq!(first.get("password").str(), "hunter2");
    assert_eq!(first.get("filename").str(), "Chosen.Name");

    assert_eq!(
        browser
            .eval("document.getElementById('add-priority').value + document.getElementById('add-password').value + document.getElementById('add-name').value")
            .await,
        "",
        "the options are for one add: the next one, out of sight behind the button, does not take them"
    );
    browser
        .eval(&format!(
            "(() => {{ document.getElementById('add-priority').value = '1'; document.getElementById('add-password').value = 'hunter2'; const f = document.getElementById('add-form'); f.querySelector('[name=url]').value = {}; f.requestSubmit(); return true; }})()",
            serde_json::to_string(&origin.url("/opts.nzb")).unwrap()
        ))
        .await;
    browser
        .wait_for(
            "document.getElementById('notice').hidden === false && document.getElementById('notice-text').textContent.startsWith('Fetching the NZB from ')",
            10,
        )
        .await;
    assert_eq!(
        browser.eval("document.getElementById('add-result')").await,
        Value::Null,
        "there is one place for what happened: the notice"
    );
    browser
        .wait_for("document.querySelectorAll('#queue > li').length === 2", 20)
        .await;
    let queue = stack.call("mode=queue").await;
    let linked = queue
        .get("queue")
        .get("slots")
        .arr()
        .iter()
        .find(|slot| slot.get("filename").str() != "Chosen.Name")
        .cloned()
        .unwrap();
    assert_eq!(linked.get("priority").str(), "High", "{queue:?}");
    assert_eq!(linked.get("password").str(), "hunter2");

    // A link that answers 404 is not in the queue: the notice says so.
    origin.set("/dead.nzb", Page::status(404));
    browser
        .eval(&format!(
            "(() => {{ const f = document.getElementById('add-form'); f.closest('details').open = true; f.querySelector('[name=url]').value = {}; f.requestSubmit(); return true; }})()",
            serde_json::to_string(&origin.url("/dead.nzb")).unwrap()
        ))
        .await;
    browser
        .wait_for(
            "document.getElementById('notice-text').textContent.startsWith('Could not fetch the NZB from ') && document.getElementById('notice-text').textContent.endsWith('404 Not Found.')",
            20,
        )
        .await;
    browser.assert_clean("the add options").await;
}

#[tokio::test]
async fn a_rename_from_the_queue_keeps_every_password_the_job_has() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let stack = stack("browser-rename-passwords", true, "").await;
    let id = stack
        .add_nzb(
            "Two.Passwords {{second}}",
            &nzb("twopasswords", None),
            "&password=first",
        )
        .await;
    let stored = || -> String {
        let conn = rusqlite::Connection::open(stack.serve.data_dir().join("fusenet.db")).unwrap();
        conn.query_row(
            "SELECT passwords FROM job WHERE nzo_id = ?1",
            [&id],
            |row| row.get(0),
        )
        .unwrap()
    };
    assert_eq!(stored(), "[\"first\",\"second\"]");
    let visit = Visit::of(&stack).await;
    let url = base(&stack);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/queue")).await;
    browser
        .wait_for(&format!("{} !== null", row_of(&id)), 15)
        .await;

    browser.click(&format!("#job-{id} button[data-menu]")).await;
    browser.click("#row-menu [data-open=edit-job]").await;
    browser
        .wait_for("document.getElementById('edit-job').open === true", 5)
        .await;
    assert_eq!(
        browser
            .eval("document.getElementById('edit-password').value")
            .await,
        "first"
    );
    browser
        .eval("(() => { document.getElementById('edit-name').value = 'Renamed.Keeps.Both'; return true; })()")
        .await;
    browser.click("#edit-job button[type=submit]").await;
    browser
        .wait_for(
            &format!(
                "{}.querySelector('[data-f=name]').textContent === 'Renamed.Keeps.Both'",
                row_of(&id)
            ),
            10,
        )
        .await;
    let slot = stack
        .call("mode=queue")
        .await
        .get("queue")
        .get("slots")
        .arr()[0]
        .clone();
    assert_eq!(slot.get("password").str(), "first");
    assert_eq!(
        stored(),
        "[\"first\",\"second\"]",
        "a rename that left the password alone keeps both"
    );
    browser
        .assert_clean("a rename that keeps the passwords")
        .await;
}

#[tokio::test]
async fn a_job_is_recategorised_renamed_and_given_a_password_from_its_row_menu() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let stack = stack("browser-row-edits", true, "").await;
    let id = stack
        .add_nzb("Edit.Me.S01E01", &nzb("editme", None), "")
        .await;
    let visit = Visit::of(&stack).await;
    let url = base(&stack);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/queue")).await;
    browser
        .wait_for(&format!("{} !== null", row_of(&id)), 15)
        .await;
    let more = format!("#job-{id} button[data-menu]");

    // Category: the one the job has is checked, and choosing another changes the row at once.
    browser.click(&more).await;
    browser
        .click("#row-menu details.submenu--category > summary")
        .await;
    assert_eq!(
        browser
            .eval("document.querySelector('#row-menu [data-act=category][data-value=tv]').getAttribute('aria-checked')")
            .await,
        "true",
        "the current category is marked"
    );
    browser
        .click("#row-menu [data-act=category][data-value=movies]")
        .await;
    browser
        .wait_for(
            &format!(
                "{}.querySelector('[data-f=category]').textContent === 'movies'",
                row_of(&id)
            ),
            10,
        )
        .await;
    let queue = stack.call("mode=queue").await;
    assert_eq!(
        queue.get("queue").get("slots").arr()[0].get("cat").str(),
        "movies",
        "{queue:?}"
    );
    browser.click(&more).await;
    browser
        .click("#row-menu details.submenu--category > summary")
        .await;
    assert_eq!(
        browser
            .eval("document.querySelector('#row-menu [data-act=category][data-value=movies]').getAttribute('aria-checked')")
            .await,
        "true"
    );
    assert_eq!(
        browser
            .eval("document.querySelector('#row-menu [data-act=category][data-value=tv]').getAttribute('aria-checked')")
            .await,
        "false"
    );

    // The dialog: its name starts as the job's, and Save changes the name and the password.
    browser.click("#row-menu [data-open=edit-job]").await;
    browser
        .wait_for("document.getElementById('edit-job').open === true", 5)
        .await;
    assert_eq!(
        browser
            .eval("document.getElementById('edit-name').value")
            .await,
        "Edit.Me.S01E01"
    );
    browser
        .eval("(() => { document.getElementById('edit-name').value = 'Renamed.S01E01'; document.getElementById('edit-password').value = 'hunter2'; return true; })()")
        .await;
    browser.click("#edit-job button[type=submit]").await;
    browser
        .wait_for(
            &format!(
                "{}.querySelector('[data-f=name]').textContent === 'Renamed.S01E01'",
                row_of(&id)
            ),
            10,
        )
        .await;
    assert_eq!(
        browser
            .eval("document.getElementById('edit-job').open")
            .await,
        false
    );
    let queue = stack.call("mode=queue").await;
    let slot = queue.get("queue").get("slots").arr()[0].clone();
    assert_eq!(slot.get("filename").str(), "Renamed.S01E01");
    assert_eq!(slot.get("password").str(), "hunter2");

    // The dialog opens with the password the job has, so a new name alone keeps it.
    browser.click(&more).await;
    browser.click("#row-menu [data-open=edit-job]").await;
    browser
        .wait_for("document.getElementById('edit-job').open === true", 5)
        .await;
    assert_eq!(
        browser
            .eval("document.getElementById('edit-password').value")
            .await,
        "hunter2"
    );
    browser
        .eval("(() => { document.getElementById('edit-name').value = 'Again.S01E01'; return true; })()")
        .await;
    browser.click("#edit-job button[type=submit]").await;
    browser
        .wait_for(
            &format!(
                "{}.querySelector('[data-f=name]').textContent === 'Again.S01E01'",
                row_of(&id)
            ),
            10,
        )
        .await;
    let queue = stack.call("mode=queue").await;
    assert_eq!(
        queue.get("queue").get("slots").arr()[0]
            .get("password")
            .str(),
        "hunter2",
        "renaming kept the password"
    );

    // The arrows walk past a closed submenu to the last item.
    browser
        .eval(&format!(
            "document.querySelector({}).focus(); true",
            serde_json::to_string(&more).unwrap()
        ))
        .await;
    browser.press("Enter").await;
    browser
        .wait_for("document.getElementById('row-menu').hidden === false", 5)
        .await;
    let mut walked = Vec::new();
    for _ in 0..20 {
        browser.press("ArrowDown").await;
        let at = browser
            .eval("document.activeElement.textContent.trim()")
            .await;
        let at = at.as_str().unwrap_or_default().to_owned();
        let done = at == "Delete…";
        walked.push(at);
        if done {
            break;
        }
    }
    assert_eq!(
        walked.last().map(String::as_str),
        Some("Delete…"),
        "{walked:?}"
    );
    assert!(
        !walked
            .iter()
            .any(|item| item == "Default" || item == "Repair"),
        "an item of a closed submenu is not walked: {walked:?}"
    );
    browser.press("Escape").await;

    // Post-processing is another submenu.
    browser.click(&more).await;
    browser
        .click("#row-menu details.submenu--pp > summary")
        .await;
    browser
        .click("#row-menu [data-act=pp][data-value='0']")
        .await;
    browser
        .wait_for(
            &format!("document.querySelector('#job-{id} button[data-menu]').dataset.pp === '0'"),
            10,
        )
        .await;
    let queue = stack.call("mode=queue").await;
    assert_eq!(
        queue.get("queue").get("slots").arr()[0]
            .get("unpackopts")
            .str(),
        "0"
    );
    browser.assert_clean("the row edits").await;
}

#[tokio::test]
async fn the_queue_counts_its_jobs_filters_them_and_acts_on_a_selection() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let stack = stack("browser-queue-select", true, "").await;
    let mut ids = Vec::new();
    for name in [
        "Alpha.S01E01",
        "Bravo.S01E02",
        "Charlie.S01E03",
        "Delta.S01E04",
    ] {
        ids.push(stack.add_nzb(name, &nzb(name, None), "").await);
    }
    stack
        .call(&format!("mode=change_cat&value={}&value2=movies", ids[1]))
        .await;
    let visit = Visit::of(&stack).await;
    let url = base(&stack);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/queue")).await;
    browser
        .wait_for("document.querySelectorAll('#queue > li').length === 4", 15)
        .await;
    let count = || "document.getElementById('queue-count').textContent";
    let visible = "Array.from(document.querySelectorAll('#queue > li')).filter((li) => !li.hidden).map((li) => li.querySelector('[data-f=name]').textContent).join(',')";
    assert_eq!(
        browser.eval(count()).await,
        "4 jobs",
        "the count, and no size beside the header's"
    );
    assert_eq!(
        browser.eval("document.getElementById('bulk').hidden").await,
        true,
        "no selection, no bar"
    );

    // Search: as you type, on the name.
    browser
        .eval("(() => { const box = document.getElementById('queue-search'); box.value = 'rav'; box.dispatchEvent(new Event('input', { bubbles: true })); return true; })()")
        .await;
    assert_eq!(browser.eval(visible).await, "Bravo.S01E02");
    assert_eq!(browser.eval(count()).await, "1 of 4 jobs");
    browser
        .eval("(() => { const box = document.getElementById('queue-search'); box.value = ''; box.dispatchEvent(new Event('input', { bubbles: true })); return true; })()")
        .await;
    // The category filter.
    browser
        .eval("(() => { const pick = document.getElementById('queue-cat'); pick.value = 'tv'; pick.dispatchEvent(new Event('change', { bubbles: true })); return true; })()")
        .await;
    assert_eq!(
        browser.eval(visible).await,
        "Alpha.S01E01,Charlie.S01E03,Delta.S01E04"
    );
    assert_eq!(browser.eval(count()).await, "3 of 4 jobs");

    // Select all picks what is shown, and the bar says how many.
    browser.click("#pick-all").await;
    browser
        .wait_for("document.getElementById('bulk').hidden === false", 5)
        .await;
    assert_eq!(
        browser
            .eval("document.getElementById('bulk-count').textContent")
            .await,
        "3 selected"
    );
    assert_eq!(
        browser
            .eval(&format!(
                "document.querySelector('#job-{} .pick').checked",
                ids[1]
            ))
            .await,
        false,
        "a job the filter hides is not selected"
    );
    // One off: two selected. Pause them.
    browser.click(&format!("#job-{} .pick", ids[0])).await;
    assert_eq!(
        browser
            .eval("document.getElementById('bulk-count').textContent")
            .await,
        "2 selected"
    );
    browser.click("#bulk [data-bulk=pause]").await;
    browser
        .wait_for(
            "document.getElementById('notice-text').textContent === 'Paused 2 jobs.'",
            10,
        )
        .await;
    for (id, status) in [
        (&ids[0], "Queued"),
        (&ids[2], "Paused"),
        (&ids[3], "Paused"),
    ] {
        assert_eq!(
            stack.find(id).await.unwrap().1.get("status").str(),
            status,
            "{id}"
        );
    }
    // The selection survives the rows being swapped for the paused ones.
    browser
        .wait_for(
            &format!(
                "document.querySelector('#job-{} [data-f=status]').textContent === 'Paused'",
                ids[2]
            ),
            10,
        )
        .await;
    assert_eq!(
        browser
            .eval("document.getElementById('bulk-count').textContent")
            .await,
        "2 selected"
    );
    browser.click("#bulk [data-bulk=resume]").await;
    browser
        .wait_for(
            "document.getElementById('notice-text').textContent === 'Resumed 2 jobs.'",
            10,
        )
        .await;

    // Delete asks first, with the number, and No keeps them.
    browser.click("#bulk [data-bulk=delete]").await;
    assert_eq!(
        browser.question().await,
        "Delete Charlie.S01E03 and Delta.S01E04? What they downloaded so far is deleted too."
    );
    browser.decline().await;
    assert!(stack.find(&ids[2]).await.is_some());
    browser.click("#bulk [data-bulk=delete]").await;
    browser.confirm().await;
    browser
        .wait_for("document.querySelectorAll('#queue > li').length === 2", 10)
        .await;
    assert!(stack.find(&ids[2]).await.is_none() && stack.find(&ids[3]).await.is_none());
    assert_eq!(
        browser.eval("document.getElementById('bulk').hidden").await,
        true,
        "what was selected is gone, so the bar is"
    );
    browser.assert_clean("selecting in the queue").await;
}

#[tokio::test]
async fn a_failed_download_can_be_searched_dismissed_or_retried_from_home_on_a_phone() {
    let Some(browser) = Browser::start(344, 800, "dark").await else {
        return;
    };
    let stack = stack("browser-failure", false, "").await;
    let name = "Night.Harbor.S02E03.1080p.WEB-GROUP";
    let first = failed_from(&stack, name, "harbor").await;
    let second = failed_from(&stack, "Other.Film.2023.720p", "film").await;
    let visit = Visit::of(&stack).await;
    let url = base(&stack);
    browser.sign_in(&url, &visit.session).await;
    for path in ["/system/status", "/"] {
        browser.goto(&format!("{url}{path}")).await;
        for face in FACES {
            browser.face(face).await;
            browser.assert_on_screen(&format!("{path}: {face}")).await;
            let fit = browser
                .eval(
                    r"(() => {
              const buttons = [...document.querySelectorAll('.failure-actions .btn')];
              return buttons.length === 6 && buttons.every(b => {
                const box = b.getBoundingClientRect();
                return box.height >= 44 && box.left >= 0 && box.right <= innerWidth;
              });
            })()",
                )
                .await;
            assert_eq!(fit, true, "{path}: {face}");
        }
        browser.face("own").await;
    }
    browser
        .click(&format!("form[action$='/{first}/retry'] + a"))
        .await;
    browser.wait_for("location.pathname === '/search' && new URLSearchParams(location.search).get('q') === 'Night Harbor'", 15).await;
    browser.goto(&format!("{url}/")).await;
    browser
        .click(&format!("form[action$='/{first}/dismiss'] button"))
        .await;
    browser
        .wait_for(
            "document.querySelectorAll('.failure-notice').length === 1",
            15,
        )
        .await;
    stack.call("mode=pause").await;
    browser
        .click(&format!("form[action$='/{second}/retry'] button"))
        .await;
    browser.wait_for("location.pathname === '/' && document.querySelector('#home-attention .count')?.textContent === '0'", 15).await;
    browser.goto(&format!("{url}/history")).await;
    browser
        .wait_for(
            &format!(
                "document.querySelector('#job-{first}') && !document.querySelector('#job-{second}')"
            ),
            15,
        )
        .await;
    browser
        .assert_clean("recovering failed downloads on a phone")
        .await;
}

#[tokio::test]
async fn retrying_a_failed_job_says_so_in_a_line_with_a_link() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let stack = stack("browser-retry", false, "").await;
    let first = failed_from(&stack, "Retry.One", "retryone").await;
    let visit = Visit::of(&stack).await;
    let url = base(&stack);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/history")).await;
    browser
        .wait_for(
            "document.querySelectorAll('#history > li').length === 1",
            15,
        )
        .await;
    // The line goes once the retried job is in History, so the paused queue holds the job
    // waiting while the line is read.
    stack.call("mode=pause").await;
    browser
        .click(&format!("#job-{first} button[data-post$='/retry']"))
        .await;
    browser
        .wait_for(
            "document.querySelector('#retrying li') !== null && document.querySelector('#retrying li').textContent.startsWith('Retrying Retry.One')",
            10,
        )
        .await;
    assert_eq!(
        browser
            .eval("document.querySelector('#retrying li a').getAttribute('href')")
            .await,
        "/queue"
    );
    assert!(
        browser.eval(&row_of(&first)).await.is_null(),
        "the failed row left the list"
    );
    stack.call("mode=resume").await;
    browser
        .wait_for("document.querySelectorAll('#retrying li').length === 0", 20)
        .await;
    browser.assert_clean("the retry line").await;
}

#[tokio::test]
async fn an_nzb_dropped_on_the_history_page_is_added_and_the_notice_links_to_the_queue() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let stack = stack("browser-drop-history", true, "").await;
    let dir = stack.serve.scratch.root.join("drop");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("Dropped.Anywhere.nzb");
    std::fs::write(&file, nzb("dropany", None)).unwrap();
    let path = file.to_str().unwrap();
    let visit = Visit::of(&stack).await;
    let url = base(&stack);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/history")).await;
    browser
        .wait_for("document.getElementById('drop-hint') !== null", 15)
        .await;
    browser
        .call(json!({"cmd": "drag", "phase": "dragEnter", "paths": [path]}))
        .await;
    browser
        .wait_for("!document.getElementById('drop-hint').hidden", 5)
        .await;
    for phase in ["dragOver", "drop"] {
        browser
            .call(json!({"cmd": "drag", "phase": phase, "paths": [path], "x": 600, "y": 400}))
            .await;
    }
    browser
        .wait_for(
            "document.getElementById('notice-text').textContent === '1 NZB added'",
            20,
        )
        .await;
    assert_eq!(
        browser
            .eval("document.querySelector('#notice a').getAttribute('href')")
            .await,
        "/queue"
    );
    assert_eq!(
        browser
            .eval("document.querySelector('#notice a').textContent")
            .await,
        "View in queue"
    );
    assert_eq!(
        browser
            .eval("document.getElementById('drop-hint').hidden")
            .await,
        true
    );
    let queue = stack.call("mode=queue").await;
    assert_eq!(
        queue.get("queue").get("slots").arr()[0]
            .get("filename")
            .str(),
        "Dropped.Anywhere"
    );
    browser.assert_clean("a drop on History").await;
}

#[tokio::test]
async fn at_two_thousand_pixels_a_long_name_is_not_cut_and_the_tab_says_what_the_queue_does() {
    let Some(browser) = Browser::start(2000, 1000, "light").await else {
        return;
    };
    let stack = stack("browser-wide-names", true, "").await;
    let long = "A.Very.Long.Release.Name.S01E01.The.Whole.Title.2160p.WEB-DL.DDP5.1-GRP";
    assert!(long.len() >= 60);
    stack.add_nzb(long, &nzb("longname", None), "").await;
    let visit = Visit::of(&stack).await;
    let url = base(&stack);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/queue")).await;
    browser
        .wait_for("document.querySelector('#queue .row-name') !== null", 15)
        .await;
    assert_eq!(
        browser
            .eval("(() => { const e = document.querySelector('#queue .row-name'); return e.scrollWidth <= e.clientWidth; })()")
            .await,
        true,
        "the whole name is on the page at 2000 px"
    );
    assert_eq!(
        browser.eval("document.title").await,
        "Queue - fusenet",
        "an idle queue says nothing more"
    );
    browser
        .click("#queue-controls button[hx-post$='/queue/pause']")
        .await;
    browser
        .wait_for("document.title === 'Paused - fusenet'", 10)
        .await;
    browser
        .click("#queue-controls button[hx-post$='/queue/resume']")
        .await;
    browser
        .wait_for("document.title === 'Queue - fusenet'", 10)
        .await;
    browser.assert_clean("a long name on a wide screen").await;
}

#[tokio::test]
async fn two_passwords_that_differ_are_caught_before_the_form_is_posted() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let first = FirstRun::start("browser-setup-mismatch").await;
    first.type_into(&browser).await;
    // A click in the second password's field is a click in a field: the frame's confirmation
    // dialog shares its id and is not on this page.
    browser.click("[name=confirm]").await;
    browser
        .eval("document.querySelector('[name=confirm]').value = 'not the same one'; document.querySelector('[name=confirm]').dispatchEvent(new Event('input', { bubbles: true })); true")
        .await;
    assert_eq!(
        browser
            .eval("document.querySelector('[name=confirm]').validationMessage")
            .await,
        "The two passwords are not the same."
    );
    browser.click("button[value=save]").await;
    assert_eq!(
        browser.eval("window.__typed").await,
        "the page the person typed into",
        "the page was not replaced: nothing was posted"
    );
    assert!(
        !first
            .serve
            .status()
            .await
            .get("auth")
            .get("password_set")
            .bool()
    );
    browser
        .eval("document.querySelector('[name=confirm]').value = document.querySelector('[name=password]').value; document.querySelector('[name=confirm]').dispatchEvent(new Event('input', { bubbles: true })); true")
        .await;
    assert_eq!(
        browser
            .eval("document.querySelector('[name=confirm]').validationMessage")
            .await,
        ""
    );
    browser
        .assert_clean("a mismatch on the first-run page")
        .await;
}

#[tokio::test]
async fn the_selection_is_what_the_filters_show_and_the_filters_live_in_the_address() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let stack = stack("browser-queue-selection", true, "").await;
    let mut ids = Vec::new();
    for name in [
        "Amber.Signal.S01E01",
        "Brass.and.Thunder.S01E02",
        "Copper.Harbor.S01E03",
        "Dusk.Harbor.S01E04",
        "Ember.Road.S01E05",
    ] {
        ids.push(stack.add_nzb(name, &nzb(name, None), "").await);
    }
    stack
        .call(&format!("mode=change_cat&value={}&value2=movies", ids[3]))
        .await;
    let visit = Visit::of(&stack).await;
    let url = base(&stack);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/queue")).await;
    browser
        .wait_for("document.querySelectorAll('#queue > li').length === 5", 15)
        .await;
    let bulk_count = "document.getElementById('bulk-count').textContent";
    let type_find = |text: &str| {
        format!(
            "(() => {{ const box = document.getElementById('queue-search'); box.value = {}; box.dispatchEvent(new Event('input', {{ bubbles: true }})); return true; }})()",
            serde_json::to_string(text).unwrap()
        )
    };

    // Three ticked, then a filter that shows one other: the three leave the selection.
    for id in &ids[..3] {
        browser.click(&format!("#job-{id} .pick")).await;
    }
    assert_eq!(browser.eval(bulk_count).await, "3 selected");
    browser.eval(&type_find("Dusk")).await;
    browser
        .wait_for("document.getElementById('bulk').hidden === true", 5)
        .await;
    browser.click("#pick-all").await;
    assert_eq!(browser.eval(bulk_count).await, "1 selected");
    browser.click("#bulk [data-bulk=delete]").await;
    assert_eq!(
        browser.question().await,
        "Delete Dusk.Harbor.S01E04? What it downloaded so far is deleted too."
    );
    browser.decline().await;
    browser.eval(&type_find("")).await;

    // Clear and Escape empty the selection; Select all with some ticked clears them.
    browser.click(&format!("#job-{} .pick", ids[0])).await;
    browser.click("#bulk [data-bulk=clear]").await;
    assert_eq!(
        browser.eval("document.getElementById('bulk').hidden").await,
        true
    );
    browser.click(&format!("#job-{} .pick", ids[0])).await;
    browser.press("Escape").await;
    assert_eq!(
        browser.eval("document.getElementById('bulk').hidden").await,
        true
    );
    browser.click(&format!("#job-{} .pick", ids[0])).await;
    assert_eq!(
        browser
            .eval("document.getElementById('pick-all').indeterminate")
            .await,
        true
    );
    browser.click("#pick-all").await;
    assert_eq!(
        browser.eval("document.getElementById('bulk').hidden").await,
        true
    );

    // Four named in a question: three, and how many more.
    browser.click("#pick-all").await;
    assert_eq!(browser.eval(bulk_count).await, "5 selected");
    browser.click("#bulk [data-bulk=delete]").await;
    assert_eq!(
        browser.question().await,
        "Delete Amber.Signal.S01E01, Brass.and.Thunder.S01E02, Copper.Harbor.S01E03 and 2 more? What they downloaded so far is deleted too."
    );
    browser.decline().await;
    browser.click("#bulk [data-bulk=clear]").await;

    // Find and the category are in the address, and a reload keeps them.
    browser.eval(&type_find("harbor")).await;
    browser
        .eval("(() => { const pick = document.getElementById('queue-cat'); pick.value = 'tv'; pick.dispatchEvent(new Event('change', { bubbles: true })); return true; })()")
        .await;
    assert_eq!(
        browser.eval("location.search").await,
        "?search=harbor&category=tv"
    );
    browser
        .goto(&format!("{url}/queue?search=harbor&category=tv"))
        .await;
    browser
        .wait_for("document.querySelectorAll('#queue > li').length === 5", 15)
        .await;
    assert_eq!(
        browser
            .eval("[document.getElementById('queue-search').value, document.getElementById('queue-cat').value, document.getElementById('queue-count').textContent].join('|')")
            .await,
        "harbor|tv|1 of 5 jobs"
    );
    browser.assert_clean("the selection and the filters").await;
}

/// Where the photographs of the Series pages go: `target/verify-evidence/series-s5/`.
fn series_evidence() -> std::path::PathBuf {
    let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/verify-evidence/series-s5");
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The page as it is at a desktop's size, at twice the pixels.
async fn photograph_series(browser: &Browser, name: &str) {
    browser
        .call(json!({"cmd": "viewport", "width": 1280, "height": 900, "scale": 2, "mobile": false}))
        .await;
    browser
        .call(json!({"cmd": "screenshot", "path": series_evidence().join(format!("{name}.png"))}))
        .await;
}

/// The page on a phone, at twice the pixels. The window goes back to a desktop's size.
async fn photograph_series_on_a_phone(browser: &Browser, name: &str) {
    browser
        .call(json!({"cmd": "viewport", "width": 390, "height": 844, "scale": 2, "mobile": true}))
        .await;
    assert_eq!(
        browser
            .eval("document.documentElement.scrollWidth <= innerWidth")
            .await,
        true,
        "{name}: nothing is wider than the phone"
    );
    browser
        .call(json!({"cmd": "screenshot", "path": series_evidence().join(format!("{name}-phone.png"))}))
        .await;
    browser
        .call(json!({"cmd": "viewport", "width": 1280, "height": 900, "scale": 1, "mobile": false}))
        .await;
}

#[tokio::test]
async fn a_show_is_added_with_nothing_set_first_and_its_episodes_are_listed_and_followed_in_the_browser()
 {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let world = World::fresh_with_indexer("browser-series").await;
    let url = base(&world.stack);
    browser.sign_in(&url, &world.visit.session).await;

    browser.goto(&format!("{url}/series")).await;
    assert_eq!(
        browser
            .eval("document.querySelector('h1').textContent")
            .await,
        "Series"
    );
    assert_eq!(
        browser
            .eval("Array.from(document.querySelectorAll('.nav a')).filter((a) => a.checkVisibility()).map((a) => a.firstChild.textContent).join(',')")
            .await,
        "Home,Queue,Search,Series,Movies,History,Settings,System"
    );
    browser
        .assert_clean("the Series page of a fresh server")
        .await;

    browser.click("a[href=\"/series/add\"]").await;
    browser
        .wait_for("location.pathname === '/series/add'", 15)
        .await;
    browser
        .eval("document.getElementById('series-q').value = 'office'")
        .await;
    browser.click("#series-search button[type=submit]").await;
    browser
        .wait_for("document.querySelectorAll('#hits tr.hit').length === 2", 15)
        .await;
    assert_eq!(
        browser.eval("location.pathname + location.search").await,
        "/series/add?q=office",
        "a search changes the list and the address in place"
    );
    assert_eq!(
        browser
            .eval("document.querySelector('#hits thead a').href")
            .await,
        "https://www.tvmaze.com/"
    );
    photograph_series(&browser, "add-results").await;
    photograph_series_on_a_phone(&browser, "add-results").await;
    browser
        .eval("document.querySelector('#hit-526 select[name=resolution]').value = '720p'")
        .await;
    browser.click("#add-526 button").await;
    browser
        .wait_for(
            "location.pathname === '/series/1' && document.querySelector('h1')?.textContent === 'The Office (2005)'",
            20,
        )
        .await;
    browser.assert_clean("after Add").await;
    assert_eq!(
        browser
            .eval("Array.from(document.querySelectorAll('#show-facts dd, #numbering-form')).map((e) => e.querySelector('select')?.selectedOptions[0].label ?? e.textContent).join('|')")
            .await,
        "NBC|Ended|0/3|526|By season"
    );
    assert_eq!(
        browser
            .eval("document.getElementById('show-resolution').value")
            .await,
        "720p"
    );
    assert_eq!(
        browser
            .eval("Array.from(document.querySelectorAll('.season h2')).map((e) => e.textContent).join(',')")
            .await,
        "Season 2,Season 1"
    );
    let state = |id: i64| format!("document.querySelector('#episode-{id} .state')?.textContent");

    let (pilot, diversity, dundies) = (
        world.episode(1, 1, 1),
        world.episode(1, 1, 2),
        world.episode(1, 2, 1),
    );
    world.give_file(pilot, "1080p WEB-DL");
    let release = world.paused_job("Release").await;
    world.grab(1, diversity, &release);
    browser.goto(&format!("{url}/series/1")).await;
    assert_eq!(browser.eval(&state(pilot)).await, "Have");
    assert_eq!(browser.eval(&state(diversity)).await, "Paused");
    assert_eq!(browser.eval(&state(dundies)).await, "Wanted");
    photograph_series(&browser, "show").await;
    photograph_series_on_a_phone(&browser, "show").await;

    world.give_file(diversity, "720p");
    world.settle(&release);
    browser
        .wait_for(&format!("{} === 'Have'", state(diversity)), 20)
        .await;
    assert_eq!(
        browser
            .eval("document.querySelector('#season-1-head .season-count').textContent")
            .await,
        "2/2",
        "the heading of the season follows the row that stopped asking"
    );
    browser
        .assert_clean("after the poll of a grabbed row")
        .await;

    browser.click(&format!("#monitor-{dundies}")).await;
    browser
        .wait_for(&format!("{} === 'Unmonitored'", state(dundies)), 15)
        .await;
    assert_eq!(
        browser
            .eval("document.getElementById('monitor-season-2').getAttribute('aria-pressed')")
            .await,
        "false",
        "the season's toggle follows its episode"
    );
    assert_eq!(
        browser
            .eval("document.getElementById('show-count').textContent")
            .await,
        "2/3",
        "the show's count is of what aired, monitored or not"
    );
    assert_eq!(
        browser
            .eval("document.getElementById('monitor-show').getAttribute('aria-pressed')")
            .await,
        "true"
    );
    browser.click("#monitor-season-2").await;
    browser
        .wait_for(&format!("{} === 'Wanted'", state(dundies)), 15)
        .await;
    browser.click("#monitor-show").await;
    browser
        .wait_for(
            "document.getElementById('monitor-show').getAttribute('aria-pressed') === 'false'",
            15,
        )
        .await;
    assert_eq!(browser.eval(&state(dundies)).await, "Unmonitored");
    assert_eq!(browser.eval(&state(pilot)).await, "Have", "a file stays");
    browser.click("#monitor-show").await;
    browser
        .wait_for(&format!("{} === 'Wanted'", state(dundies)), 15)
        .await;

    browser
        .click(&format!("#episode-{dundies} button[hx-post$=\"/search\"]"))
        .await;
    browser
        .wait_for(
            &format!("document.querySelector('#episode-{dundies} .col-act button')?.textContent === 'Searching…'"),
            15,
        )
        .await;
    browser.assert_clean("the buttons of a show").await;

    browser.goto(&format!("{url}/series")).await;
    assert_eq!(
        browser
            .eval("Array.from(document.querySelectorAll('#shows tbody tr:first-child td')).map((td) => td.textContent.trim()).slice(0, 4).join('|')")
            .await,
        "The Office (2005)|NBC|Ended|2/3"
    );
    photograph_series(&browser, "list").await;
    photograph_series_on_a_phone(&browser, "list").await;

    browser.goto(&format!("{url}/series/1")).await;
    browser.click("button[hx-post$=\"/remove\"]").await;
    assert_eq!(
        browser.question().await,
        "Remove The Office? Its files stay."
    );
    browser.confirm().await;
    browser
        .wait_for(
            "location.pathname === '/series' && document.querySelector('[data-f=total]')?.textContent === '0 series'",
            15,
        )
        .await;
    browser.assert_clean("after Remove").await;
}

/// The pressed state of each episode's toggle on the page, in the page's order: the newest
/// season first.
const EPISODE_TOGGLES: &str = "Array.from(document.querySelectorAll('tr.episode')).map((tr) => tr.querySelector('.toggle')?.getAttribute('aria-pressed') ?? '-').join(',')";

/// The word of each episode's state on the page, in the page's order.
const EPISODE_STATES: &str = "Array.from(document.querySelectorAll('tr.episode .state')).map((e) => e.textContent).join(',')";

#[tokio::test]
async fn the_shows_toggle_keeps_the_episodes_it_was_added_to_watch_in_the_browser() {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let world = World::start("browser-series-toggle").await;
    let id = world.add(526, "any", "future").await;
    let url = base(&world.stack);
    browser.sign_in(&url, &world.visit.session).await;
    browser.goto(&format!("{url}/series/{id}")).await;
    assert_eq!(
        browser.eval(EPISODE_TOGGLES).await,
        "false,true,false,false"
    );

    browser.click("#monitor-show").await;
    browser
        .wait_for(
            "document.getElementById('monitor-show').getAttribute('aria-pressed') === 'false'",
            15,
        )
        .await;
    browser.click("#monitor-show").await;
    browser
        .wait_for(
            "document.getElementById('monitor-show').getAttribute('aria-pressed') === 'true'",
            15,
        )
        .await;
    assert_eq!(
        browser.eval(EPISODE_TOGGLES).await,
        "false,true,false,false",
        "the show's toggle left each episode's own"
    );
    assert_eq!(
        browser.eval(EPISODE_STATES).await,
        "Unmonitored,Unaired,Unmonitored,Unmonitored"
    );
    browser.goto(&format!("{url}/series/{id}")).await;
    assert_eq!(
        browser.eval(EPISODE_TOGGLES).await,
        "false,true,false,false"
    );
    browser.assert_clean("the show's toggle").await;
}

#[tokio::test]
async fn the_newest_season_is_first_and_a_season_with_nothing_to_do_opens_on_a_click_in_the_browser()
 {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let world = World::start("browser-series-seasons").await;
    let id = world.add(526, "any", "all").await;
    let pilot = world.episode(id, 1, 1);
    world.give_file(pilot, "1080p WEB-DL");
    world.give_file(world.episode(id, 1, 2), "720p");
    let url = base(&world.stack);
    browser.sign_in(&url, &world.visit.session).await;
    browser.goto(&format!("{url}/series/{id}")).await;
    assert_eq!(
        browser
            .eval("Array.from(document.querySelectorAll('.season h2')).map((h) => h.textContent + ':' + h.closest('details').open).join(',')")
            .await,
        "Season 2:true,Season 1:false"
    );
    let shown = format!("document.getElementById('episode-{pilot}').checkVisibility()");
    assert_eq!(
        browser.eval(&shown).await,
        false,
        "a folded season hides its rows"
    );

    browser.click("#season-1-head h2").await;
    browser.wait_for(&shown, 15).await;
    browser.click("#monitor-season-1").await;
    browser
        .wait_for(
            "document.getElementById('monitor-season-1').getAttribute('aria-pressed') === 'false'",
            15,
        )
        .await;
    assert_eq!(
        browser
            .eval("document.getElementById('season-1').open")
            .await,
        true,
        "the season's toggle neither folds nor unfolds it"
    );
    assert_eq!(browser.eval(&shown).await, true);
    browser.assert_clean("the seasons of a show").await;
}

/// The auditor folded a season and opened another, and both the show's own toggle and a reload undid it
/// (series-12). A link to an episode of a folded season opened the show at its top (series-17).
#[tokio::test]
async fn a_season_stays_as_it_was_left_and_a_link_to_an_episode_opens_its_season() {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let world = World::start("browser-series-folds").await;
    let id = world.add(526, "any", "all").await;
    let (pilot, diversity) = (world.episode(id, 1, 1), world.episode(id, 1, 2));
    world.give_file(pilot, "1080p WEB-DL");
    world.give_file(diversity, "720p");
    let url = base(&world.stack);
    let show = format!("{url}/series/{id}");
    browser.sign_in(&url, &world.visit.session).await;
    let folds =
        "[...document.querySelectorAll('.season')].map((s) => `${s.id}:${s.open}`).join(' ')";
    browser.goto(&show).await;
    assert_eq!(browser.eval(folds).await, "season-2:true season-1:false");

    // Nothing is wanted once the show is off, which would fold season 2 on a page drawn afresh.
    browser.click("#monitor-show").await;
    let off = "document.getElementById('monitor-show').getAttribute('aria-pressed') === 'false'";
    browser.wait_for(off, 15).await;
    assert_eq!(browser.eval(folds).await, "season-2:true season-1:false");

    browser.click("#season-2-head h2").await;
    browser.click("#season-1-head h2").await;
    let left = "season-2:false season-1:true";
    assert_eq!(browser.eval(folds).await, left);
    browser.click("#monitor-show").await;
    browser.wait_for(&off.replace("false", "true"), 15).await;
    assert_eq!(
        browser.eval(folds).await,
        left,
        "the show's toggle keeps them"
    );
    browser.goto(&show).await;
    assert_eq!(browser.eval(folds).await, left, "and so does a load");

    let dundies = world.episode(id, 2, 1);
    browser.goto(&format!("{url}/series")).await;
    browser.goto(&format!("{show}#episode-{dundies}")).await;
    let there = format!(
        "(() => {{ const r = document.getElementById('episode-{dundies}').getBoundingClientRect(); return r.height > 0 && r.top >= 0 && r.bottom <= innerHeight; }})()"
    );
    browser.wait_for(&there, 15).await;
    assert_eq!(
        browser
            .eval("document.getElementById('season-2').open")
            .await,
        true
    );
    // Incomplete or stale state from another page on the same origin.
    browser.eval("sessionStorage.setItem('returning', '{'); sessionStorage.setItem('fusenet.positions:', '{'); sessionStorage.setItem('folds ' + location.pathname, '7'); true").await;
    browser.goto(&format!("{url}/series")).await;
    browser.goto(&format!("{show}#episode-{diversity}")).await;
    browser
        .wait_for("document.getElementById('season-1').open", 10)
        .await;
    browser.assert_clean("the folds of a show").await;
}

/// htmx says that the body is loaded once the page is there, and each time of a long list was written
/// a second time then.
#[tokio::test]
async fn the_times_of_a_page_are_written_once_and_those_that_are_swapped_in_too() {
    let Some(browser) = Browser::start(390, 844, "light").await else {
        return;
    };
    let world = World::start("browser-times").await;
    let id = world.add(526, "any", "all").await;
    let url = base(&world.stack);
    browser.sign_in(&url, &world.visit.session).await;
    browser.goto(&format!("{url}/series/{id}")).await;
    let titled =
        "[...document.querySelectorAll('.episode time')].filter((time) => time.title).length";
    assert_eq!(browser.eval(titled).await, 4);
    browser
        .eval("(() => { for (const time of document.querySelectorAll('.episode time')) time.title = ''; htmx.trigger(document.body, 'htmx:load'); return true; })()")
        .await;
    assert_eq!(browser.eval(titled).await, 0, "the body's own are written");
    browser.click("#monitor-season-2").await;
    browser.wait_for(&format!("{titled} === 2"), 15).await;
    browser.assert_clean("the times of a show").await;
}

/// How far, in pixels, the height a page takes for a row of `rows` that is not laid out is from the
/// one it has once it is. A guess that is off moves what Back and a link go to.
pub(crate) fn guessed_wrong(rows: &str) -> String {
    format!(
        "(() => {{ const rows = [...document.querySelectorAll('{rows}')]; \
         const tall = () => rows.map((row) => row.getBoundingClientRect().height); \
         const guessed = tall(); \
         for (const row of rows) row.style.contentVisibility = 'visible'; \
         const off = tall().map((height, at) => Math.abs(height - guessed[at])); \
         for (const row of rows) row.style.contentVisibility = ''; \
         return Math.max(...off); }})()"
    )
}

/// A long show is sent without the rows of its older seasons, which come when one is opened, and only
/// the rows on the screen are laid out.
#[tokio::test]
async fn a_season_of_a_long_show_has_its_rows_once_it_is_opened_and_a_link_to_one_of_them_opens_it()
{
    let Some(browser) = Browser::start(390, 844, "light").await else {
        return;
    };
    let world = World::start("browser-series-long").await;
    let id = world.add(4100, "any", "all").await;
    let url = base(&world.stack);
    let show = format!("{url}/series/{id}");
    browser.sign_in(&url, &world.visit.session).await;
    browser.goto(&show).await;
    let rows = "document.querySelectorAll('tr.episode').length";
    assert_eq!(browser.eval(rows).await, 200);
    let drawn = "[...document.querySelectorAll('tr.episode > .col-title')]\
        .filter((cell) => cell.checkVisibility({ contentVisibilityAuto: true })).length";
    let drawn = browser.eval(drawn).await.as_u64().unwrap();
    assert!(drawn < 100, "{drawn} of 200 rows are laid out");
    let off = browser.eval(&guessed_wrong("tr.episode")).await;
    assert!(off.as_f64().unwrap() < 2.0, "{off} px");

    browser.click("#season-4-head h2").await;
    browser.wait_for(&format!("{rows} === 225"), 15).await;
    browser.click("#season-4-head h2").await;
    browser.click("#season-4-head h2").await;
    assert_eq!(browser.eval(rows).await, 225, "they came once");
    let toggle = "document.getElementById('monitor-season-4').getAttribute('aria-pressed')";
    browser.click("#monitor-season-4").await;
    browser.wait_for(&format!("{toggle} === 'false'"), 15).await;
    assert_eq!(browser.eval(rows).await, 225);

    // The show's own toggle draws the seasons again, and the one that was opened has its rows.
    browser.click("#monitor-show").await;
    browser
        .wait_for(
            "document.getElementById('monitor-show').getAttribute('aria-pressed') === 'false'",
            15,
        )
        .await;
    browser
        .wait_for(
            "document.querySelectorAll('#season-4-rows > .episode').length === 25",
            15,
        )
        .await;

    let old = world.episode(id, 1, 20);
    browser.goto(&format!("{url}/series")).await;
    browser.goto(&format!("{show}#episode-{old}")).await;
    let there = format!(
        "(() => {{ const r = document.getElementById('episode-{old}')?.getBoundingClientRect(); return r && r.height > 0 && r.top >= 0 && r.bottom <= innerHeight; }})()"
    );
    browser.wait_for(&there, 15).await;
    browser.assert_clean("a long show").await;
}

/// A page that is loaded again is where the person left it, whichever season they were reading: the
/// rows of one that a long show is sent without come after the browser has put the page back.
#[tokio::test]
async fn a_reload_of_a_long_show_stays_at_the_episode_of_the_season_that_was_opened() {
    let Some(browser) = Browser::start(390, 844, "light").await else {
        return;
    };
    let world = World::start("browser-series-long-reload").await;
    let id = world.add(4100, "any", "all").await;
    let row = world.episode(id, 4, 15);
    let url = base(&world.stack);
    browser.sign_in(&url, &world.visit.session).await;
    browser.goto(&format!("{url}/series/{id}")).await;
    browser
        .eval("document.querySelector('#season-4:not([open]) h2')?.click(); true")
        .await;
    let there = format!("!!document.getElementById('episode-{row}')");
    browser.wait_for(&there, 15).await;
    browser
        .eval(&format!(
            "document.getElementById('episode-{row}').scrollIntoView({{ block: 'center' }})"
        ))
        .await;
    let on_screen = format!(
        "(() => {{ const r = document.getElementById('episode-{row}').getBoundingClientRect(); return r.height > 0 && r.top >= 0 && r.bottom <= innerHeight; }})()"
    );
    browser.wait_for(&on_screen, 15).await;
    browser
        .eval("window.left = true; setTimeout(() => location.reload(), 0); true")
        .await;
    browser
        .wait_for(
            &format!("!window.left && document.readyState === 'complete' && {there}"),
            15,
        )
        .await;
    browser.wait_for(&on_screen, 5).await;
    browser
        .eval("document.querySelector('a[href$=\"/series\"]').click(); true")
        .await;
    browser
        .wait_for("location.pathname === '/series'", 15)
        .await;
    browser.eval("history.back(); true").await;
    browser.wait_for(&there, 15).await;
    browser.wait_for(&on_screen, 5).await;
    browser
        .assert_clean("a long show that is loaded again")
        .await;
}

/// Waits until the browser keeps `count` requests back (`hold`).
pub async fn held(browser: &Browser, count: u64) {
    let started = std::time::Instant::now();
    while browser.call(json!({"cmd": "held"})).await.as_u64().unwrap() < count {
        assert!(
            started.elapsed() < support::PATIENCE,
            "{count} requests are not made"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// A person who moves on while the rows of an opened season are on their way stays where they went.
#[tokio::test]
async fn a_long_show_that_is_loaded_again_does_not_take_a_person_back_who_has_moved_on() {
    let Some(browser) = Browser::start(390, 844, "light").await else {
        return;
    };
    let world = World::start("browser-series-long-moved").await;
    let id = world.add(4100, "any", "all").await;
    let row = world.episode(id, 4, 15);
    let url = base(&world.stack);
    browser.sign_in(&url, &world.visit.session).await;
    browser.goto(&format!("{url}/series/{id}")).await;
    browser.click("#season-4-head h2").await;
    let there = format!("document.getElementById('episode-{row}')");
    browser.wait_for(&format!("!!{there}"), 15).await;
    browser
        .eval(&format!("{there}.scrollIntoView({{ block: 'center' }})"))
        .await;
    browser.wait_for("scrollY > 1000", 15).await;
    browser
        .call(json!({"cmd": "hold", "pattern": "*open=*"}))
        .await;
    browser
        .eval("window.left = true; setTimeout(() => location.reload(), 0); true")
        .await;
    browser
        .wait_for("!window.left && document.readyState === 'complete'", 15)
        .await;
    held(&browser, 1).await;
    browser.call(json!({"cmd": "press", "key": "Home"})).await;
    browser.wait_for("scrollY === 0", 15).await;
    browser.call(json!({"cmd": "release"})).await;
    browser.wait_for(&format!("!!{there}"), 15).await;
    browser
        .eval("new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(() => done(true))))")
        .await;
    assert_eq!(browser.eval("scrollY").await, 0);
    browser.assert_clean("a long show that is left").await;
}

/// The reviewer opened a season whose episode a job had begun to fetch since the page was drawn: its
/// row said "Paused" long after the file was there, as nothing on the page had moved until then.
#[tokio::test]
async fn an_episode_of_a_season_that_is_opened_is_followed() {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let world = World::start("browser-series-long-followed").await;
    let id = world.add(4100, "any", "none").await;
    let (row, other) = (world.episode(id, 4, 1), world.episode(id, 3, 1));
    let url = base(&world.stack);
    browser.sign_in(&url, &world.visit.session).await;
    browser.goto(&format!("{url}/series/{id}")).await;
    assert_eq!(browser.eval(POLLERS).await, 0, "nothing moves");
    let says = |row: i64, word: &str| {
        format!("document.querySelector('#episode-{row} .state')?.textContent === '{word}'")
    };
    // By its heading, and by its Monitored, which answers with the rows too.
    for (name, row, open) in [
        ("First", row, "#season-4-head h2"),
        ("Second", other, "#monitor-season-3"),
    ] {
        let job = world.paused_job(name).await;
        world.grab(id, row, &job);
        browser.click(open).await;
        browser.wait_for(&says(row, "Paused"), 15).await;
        world.give_file(row, "1080p WEB-DL");
        world.settle(&job);
        browser.wait_for(&says(row, "Have"), 15).await;
    }
    browser.assert_clean("a season that is followed").await;
}

/// A season that was opened while the server was away has its rows once it is back, and one that was
/// closed again meanwhile is not asked for.
#[tokio::test]
async fn an_opened_season_asks_for_its_rows_again_until_it_has_them() {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let world = World::start("browser-series-long-away").await;
    let id = world.add(4100, "any", "none").await;
    let url = base(&world.stack);
    browser.sign_in(&url, &world.visit.session).await;
    browser.goto(&format!("{url}/series/{id}")).await;
    browser
        .eval("window.failed = 0; document.addEventListener('htmx:sendError', () => { failed += 1; }); true")
        .await;
    let offline = |on: bool| json!({"cmd": "offline", "on": on});
    browser.call(offline(true)).await;
    browser.click("#season-4-head h2").await;
    browser.click("#season-3-head h2").await;
    browser.wait_for("failed > 0", 15).await;
    browser.click("#season-3-head h2").await;
    let failed = browser.eval("failed").await.as_u64().unwrap();
    browser.wait_for(&format!("failed > {failed}"), 30).await;
    browser.call(offline(false)).await;
    let rows = |season: u8| {
        format!("document.querySelectorAll('#season-{season}-rows > .episode').length")
    };
    browser.wait_for(&format!("{} === 25", rows(4)), 30).await;
    assert_eq!(browser.eval(&rows(3)).await, 0, "it was closed again");
}

/// A look of the poller that was on its way when a season was opened knows nothing of the rows that
/// came meanwhile, and has the page follow them from what it saw itself.
#[tokio::test]
async fn a_look_that_was_on_its_way_when_a_season_was_opened_leaves_no_row_behind() {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let world = World::start("browser-series-long-late").await;
    let id = world.add(4100, "any", "none").await;
    let (row, other) = (world.episode(id, 4, 1), world.episode(id, 12, 1));
    let moving = world.paused_job("Moving").await;
    world.grab(id, other, &moving);
    let url = base(&world.stack);
    browser.sign_in(&url, &world.visit.session).await;
    browser
        .call(json!({"cmd": "hold", "pattern": "*/live?*", "first": 1}))
        .await;
    browser.goto(&format!("{url}/series/{id}")).await;
    held(&browser, 1).await;
    let job = world.paused_job("Release").await;
    world.grab(id, row, &job);
    browser.click("#season-4-head h2").await;
    let says = |word: &str| {
        format!("document.querySelector('#episode-{row} .state')?.textContent === '{word}'")
    };
    browser.wait_for(&says("Paused"), 15).await;
    world.give_file(row, "1080p WEB-DL");
    world.settle(&job);
    // A look sends what moved in its own second again, whoever asked before.
    let settled = crate::serve_ui_series::now();
    support::eventually("the next second", || {
        crate::serve_ui_series::now() > settled
    })
    .await;
    browser.call(json!({"cmd": "release"})).await;
    browser.wait_for(&says("Have"), 15).await;
    // htmx writes the look that was given up to the console, which nobody has to act on.
    let mut problems = browser.call(json!({"cmd": "problems"})).await;
    let console = problems["console"].as_array_mut().unwrap();
    console.retain(|line| {
        !["htmx:sendAbort", "htmx:afterRequest"]
            .iter()
            .any(|of| line.as_str().unwrap().contains(of))
    });
    for (kind, found) in problems.as_object().unwrap() {
        assert_eq!(found, &json!([]), "{kind}");
    }
}

/// A page on which nothing moves asks for nothing. One that is looked at again, as on a phone that
/// slept, asks what came meanwhile.
#[tokio::test]
async fn a_show_that_is_looked_at_again_has_the_file_that_came_meanwhile() {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let world = World::start("browser-series-again").await;
    let id = world.add(4100, "any", "none").await;
    let row = world.episode(id, 4, 1);
    let url = base(&world.stack);
    browser.sign_in(&url, &world.visit.session).await;
    browser.goto(&format!("{url}/series/{id}")).await;
    browser.click("#season-4-head h2").await;
    let state = format!("document.querySelector('#episode-{row} .state')?.textContent");
    browser
        .wait_for(&format!("{state} && {state} !== 'Have'"), 15)
        .await;
    let job = world.paused_job("Release").await;
    world.grab(id, row, &job);
    world.give_file(row, "1080p WEB-DL");
    world.settle(&job);
    browser
        .eval("document.dispatchEvent(new Event('visibilitychange'))")
        .await;
    browser.wait_for(&format!("{state} === 'Have'"), 15).await;
    browser.assert_clean("a show that is looked at again").await;
}

/// Wanted is a page of Series too: an episode that waited when the phone slept, and that came
/// meanwhile, is not wanted when the phone wakes.
#[tokio::test]
async fn wanted_that_is_looked_at_again_has_the_file_that_came_meanwhile() {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let world = World::fresh_with_indexer("browser-wanted-again").await;
    let id = world.add(526, "any", "none").await;
    world
        .db()
        .execute("UPDATE episode SET searched = unixepoch()", [])
        .unwrap();
    world
        .htmx(&format!("/series/{id}/season/1/monitor"), &[])
        .await;
    let row = world.episode(id, 1, 1);
    let url = base(&world.stack);
    browser.sign_in(&url, &world.visit.session).await;
    browser.goto(&format!("{url}/series/wanted")).await;
    let wanted = format!("document.getElementById('episode-{row}') !== null");
    assert_eq!(browser.eval(&wanted).await, true);
    let job = world.paused_job("Release").await;
    world.grab(id, row, &job);
    world.give_file(row, "1080p WEB-DL");
    world.settle(&job);
    browser
        .eval("document.dispatchEvent(new Event('visibilitychange'))")
        .await;
    browser.wait_for(&format!("!({wanted})"), 15).await;
}

/// A person presses Search while the list is on its way again. What comes is older than the press,
/// and is asked for once more. A show that was folded stays folded.
#[tokio::test]
async fn a_press_while_wanted_is_loaded_again_is_not_taken_back() {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let world = World::fresh_with_indexer("browser-wanted-press").await;
    let (id, other) = (
        world.add(526, "any", "none").await,
        world.add(4100, "any", "none").await,
    );
    world
        .db()
        .execute(
            "UPDATE episode SET searched = unixepoch(), monitored = (number = 1 AND season = 1)",
            [],
        )
        .unwrap();
    let url = base(&world.stack);
    browser.sign_in(&url, &world.visit.session).await;
    browser.goto(&format!("{url}/series/wanted")).await;
    let open = format!("document.getElementById('wanted-{other}').open");
    assert_eq!(browser.eval(&open).await, true);
    browser
        .click(&format!("#wanted-{other} > summary h2"))
        .await;
    browser.wait_for(&format!("!{open}"), 5).await;
    browser
        .call(json!({"cmd": "hold", "pattern": "*/series/wanted", "first": 1, "answers": true}))
        .await;
    browser
        .eval("document.dispatchEvent(new Event('visibilitychange'))")
        .await;
    held(&browser, 1).await;
    let row = world.episode(id, 1, 1);
    let button = format!("#episode-{row} .col-act button");
    let says = format!("document.querySelector('{button}')?.textContent.trim()");
    browser.click(&button).await;
    browser
        .wait_for(&format!("{says} === 'Searching…'"), 15)
        .await;
    browser
        .eval("window.old = document.getElementById('content'); true")
        .await;
    browser.call(json!({"cmd": "release"})).await;
    browser.wait_for("!old.isConnected", 15).await;
    assert_eq!(browser.eval(&says).await, "Searching…");
    assert_eq!(browser.eval(&open).await, false, "it stays folded");
    browser.assert_clean("a press on Wanted").await;
}

/// A list that takes longer to come than the two seconds between the looks of the page's poller, as a
/// long one does on a phone, is taken in all the same, and not asked for again and again.
#[tokio::test]
async fn wanted_that_takes_longer_than_a_look_of_its_poller_is_taken_in() {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let world = World::fresh_with_indexer("browser-wanted-slow").await;
    let id = world.add(526, "any", "none").await;
    world
        .db()
        .execute(
            "UPDATE episode SET searched = unixepoch(), monitored = (season = 1)",
            [],
        )
        .unwrap();
    let url = base(&world.stack);
    browser.sign_in(&url, &world.visit.session).await;
    browser.goto(&format!("{url}/series/wanted")).await;
    // The indexer holds its answer, so the search goes on and the poller with it.
    browser
        .click(&format!(
            "#episode-{} .col-act button",
            world.episode(id, 1, 1)
        ))
        .await;
    let moves = "document.getElementById('series-tick').getAttribute('hx-trigger')";
    browser
        .wait_for(&format!("{moves} === 'every 2s'"), 15)
        .await;
    browser
        .eval(
            "window.old = document.getElementById('content'); window.asked = 0; \
             const send = XMLHttpRequest.prototype.send, open = XMLHttpRequest.prototype.open; \
             XMLHttpRequest.prototype.open = function (how, where, ...rest) { this.list = String(where).endsWith('/series/wanted'); return open.call(this, how, where, ...rest); }; \
             XMLHttpRequest.prototype.send = function (body) { if (!this.list) return send.call(this, body); asked += 1; setTimeout(() => send.call(this, body), 2600); }; \
             document.dispatchEvent(new Event('visibilitychange')); true",
        )
        .await;
    browser.wait_for("!old.isConnected || asked > 4", 60).await;
    assert_eq!(
        browser.eval("old.isConnected").await,
        false,
        "it is taken in"
    );
}

/// The page as it is and as a new load of it would be, but for its times, which are said as they pass.
const AS_LOADED: &str = "(async () => { \
    const words = (page) => { const main = page.getElementById('content').cloneNode(true); \
      main.querySelectorAll('[hidden], time').forEach((e) => e.remove()); return main.textContent.replace(/\\s+/g, ' '); }; \
    const now = await (await fetch(location.href, { cache: 'no-store' })).text(); \
    return words(document) === words(new DOMParser().parseFromString(now, 'text/html')); })()";

/// What came and what went while nobody looked at a list, and a person who read in the middle of it.
#[tokio::test]
async fn a_list_that_is_looked_at_again_is_as_a_new_load_of_it_and_where_it_was_left() {
    let Some(browser) = Browser::start(1280, 700, "light").await else {
        return;
    };
    let world = World::start("browser-lists-again").await;
    world.add(4100, "any", "none").await;
    world
        .db()
        .execute_batch(
            "UPDATE episode SET searched = unixepoch(), monitored = 1; \
             UPDATE episode SET aired = unixepoch() + 86400 * (1 + id % 10) WHERE id % 2 = 0;",
        )
        .unwrap();
    let rows = |tmdb: u32| {
        format!(
            "WITH RECURSIVE n(i) AS (SELECT {tmdb} UNION ALL SELECT i + 1 FROM n WHERE i < {tmdb} + 49) \
             INSERT INTO movie (tmdb, title, year, status, folder, resolution, monitored, added, refreshed, \
               cinemas, digital) \
             SELECT i, 'Film ' || i, 2020, 'Released', 'Film ' || i, '1080p', 1, unixepoch(), unixepoch(), \
               unixepoch() + 86400, unixepoch() + 86400 * 3 FROM n"
        )
    };
    world.db().execute_batch(&rows(5000)).unwrap();
    let url = base(&world.stack);
    browser.sign_in(&url, &world.visit.session).await;
    let mut tmdb = 6000;
    for (path, change) in [
        ("/series", "UPDATE series SET status = 'Ended'"),
        (
            "/series/wanted",
            "UPDATE episode SET monitored = 0 WHERE id % 3 = 0",
        ),
        (
            "/series/upcoming",
            "UPDATE episode SET title = 'Turned', monitored = 0 WHERE id % 4 = 0",
        ),
        ("/movies", "DELETE FROM movie WHERE id IN (1, 2, 3)"),
        (
            "/movies/upcoming",
            "DELETE FROM movie WHERE id IN (4, 5, 6)",
        ),
    ] {
        browser.goto(&format!("{url}{path}")).await;
        assert_eq!(browser.eval(AS_LOADED).await, true, "{path}");
        world.db().execute_batch(change).unwrap();
        if path.starts_with("/movies") {
            world.db().execute_batch(&rows(tmdb)).unwrap();
            tmdb += 100;
        }
        assert_eq!(browser.eval(AS_LOADED).await, false, "{path}: it changed");
        let place = if path == "/movies" {
            // The page tracks its position on scroll. Let it receive that event before
            // simulating a return to the tab, even when the list request is already cached.
            browser
                .eval(
                    "new Promise(resolve => { \
                window.addEventListener('scroll', () => resolve(true), { once: true }); \
                scrollTo({ top: 900, behavior: 'instant' }); \
            })",
                )
                .await;
            browser.eval("window.read = [...document.querySelectorAll('#movies tr[id]')].find((row) => row.getBoundingClientRect().top >= 0).id; true").await;
            "document.getElementById(window.read).getBoundingClientRect().top"
        } else {
            "0"
        };
        let before = browser.eval(place).await.as_f64().unwrap();
        browser
            .eval("document.dispatchEvent(new Event('visibilitychange'))")
            .await;
        browser.wait_for(AS_LOADED, 15).await;
        let after = browser.eval(place).await.as_f64().unwrap();
        assert!((before - after).abs() < 1.0, "{path}: {before} to {after}");
    }
    browser.assert_clean("lists that are looked at again").await;
}

/// A phone that wakes has no network for a moment. The page asks again when it hears the server.
#[tokio::test]
async fn a_show_that_is_looked_at_again_before_the_network_is_back_has_the_file_that_came_meanwhile()
 {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let world = World::start("browser-series-waking").await;
    let id = world.add(4100, "any", "none").await;
    let row = world.episode(id, 4, 1);
    let url = base(&world.stack);
    browser.sign_in(&url, &world.visit.session).await;
    browser.goto(&format!("{url}/series/{id}")).await;
    browser.click("#season-4-head h2").await;
    let state = format!("document.querySelector('#episode-{row} .state')?.textContent");
    browser
        .wait_for(&format!("{state} && {state} !== 'Have'"), 15)
        .await;
    let job = world.paused_job("Release").await;
    world.grab(id, row, &job);
    world.give_file(row, "1080p WEB-DL");
    world.settle(&job);
    browser.call(json!({"cmd": "offline", "on": true})).await;
    browser
        .eval("document.dispatchEvent(new Event('visibilitychange'))")
        .await;
    browser
        .wait_for("document.getElementById('offline').hidden === false", 15)
        .await;
    browser.call(json!({"cmd": "offline", "on": false})).await;
    browser
        .wait_for("document.getElementById('offline').hidden", 15)
        .await;
    browser.wait_for(&format!("{state} === 'Have'"), 15).await;
}

#[tokio::test]
async fn the_folder_of_settings_series_follows_the_category_that_is_chosen() {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let world = World::fresh("browser-series-folder").await;
    let url = base(&world.stack);
    browser.sign_in(&url, &world.visit.session).await;
    browser.goto(&format!("{url}/settings/series")).await;
    let folder = "document.getElementById('series-dir').value";
    assert_eq!(browser.eval(folder).await, "series");
    browser
        .eval("(() => { const c = document.getElementById('series-category'); c.value = 'movies'; c.dispatchEvent(new Event('change', { bubbles: true })); return true; })()")
        .await;
    browser
        .wait_for(&format!("{folder} === 'movies'"), 15)
        .await;
    assert_eq!(
        browser
            .eval("document.getElementById('series-category').value")
            .await,
        "movies",
        "the choice stays"
    );
    browser.click("#series-form button[type=submit]").await;
    browser
        .wait_for("document.querySelector('[data-done]') !== null", 15)
        .await;
    assert_eq!(browser.eval(folder).await, "movies");
    browser.assert_clean("Settings, Series").await;
}

/// How many elements of the page ask the server on a timer.
const POLLERS: &str = "document.querySelectorAll('[hx-trigger*=\"every\"]').length";

#[tokio::test]
async fn one_poller_follows_every_grabbed_row_of_a_show_in_the_browser() {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let world = World::start("browser-series-poll").await;
    let id = world.add(526, "any", "none").await;
    let (diversity, dundies) = (world.episode(id, 1, 2), world.episode(id, 2, 1));
    let first = world.paused_job("First.Job").await;
    let second = world.paused_job("Second.Job").await;
    world.grab(id, diversity, &first);
    world.grab(id, dundies, &second);
    let url = base(&world.stack);
    browser.sign_in(&url, &world.visit.session).await;
    browser.goto(&format!("{url}/series/{id}")).await;
    let state = |id: i64| format!("document.querySelector('#episode-{id} .state')?.textContent");
    assert_eq!(browser.eval(&state(diversity)).await, "Paused");
    assert_eq!(browser.eval(&state(dundies)).await, "Paused");
    assert_eq!(
        browser.eval(POLLERS).await,
        1,
        "one poller for two grabbed rows"
    );

    world.give_file(diversity, "720p");
    world.settle(&first);
    browser
        .wait_for(&format!("{} === 'Have'", state(diversity)), 20)
        .await;
    assert_eq!(browser.eval(&state(dundies)).await, "Paused");
    assert_eq!(browser.eval(POLLERS).await, 1);
    assert_eq!(
        browser
            .eval("document.querySelector('#season-1-head .season-count').textContent")
            .await,
        "1/2"
    );

    world.give_file(dundies, "1080p WEB-DL");
    world.settle(&second);
    browser
        .wait_for(&format!("{} === 'Have'", state(dundies)), 20)
        .await;
    assert_eq!(
        browser.eval(POLLERS).await,
        0,
        "nothing is grabbed, nothing asks"
    );
    assert_eq!(
        browser
            .eval("document.getElementById('show-count').textContent")
            .await,
        "2/3"
    );
    browser.assert_clean("the poller of a show").await;
}

#[tokio::test]
async fn a_row_says_how_its_last_grab_ended_and_links_to_its_job_in_the_browser() {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let world = World::with_news("browser-series-outcome").await;
    let id = world.add(526, "any", "all").await;
    let diversity = world.episode(id, 1, 2);
    let failed = world.finished_job("Failed.Job").await;
    world.settled_grab(id, diversity, &failed, "no video for S01E02");
    let url = base(&world.stack);
    browser.sign_in(&url, &world.visit.session).await;
    browser.goto(&format!("{url}/series/{id}")).await;
    let cell = |part: &str| {
        format!("document.querySelector('#episode-{diversity} .col-state {part}')?.textContent")
    };
    assert_eq!(browser.eval(&cell(".state")).await, "Wanted");
    assert_eq!(
        browser.eval(&cell(".state-note")).await,
        "no video for S01E02"
    );
    assert_eq!(
        browser
            .eval(&format!(
                "getComputedStyle(document.querySelector('#episode-{diversity} .state-note'), '::before').content"
            ))
            .await,
        "\"·\"",
        "the reason follows the word after a dot"
    );
    browser
        .click(&format!("#episode-{diversity} .state-note"))
        .await;
    browser
        .wait_for(
            &format!(
                "location.pathname === '/history' && document.getElementById('job-{failed}') !== null"
            ),
            15,
        )
        .await;
    browser.assert_clean("the outcome of a grab").await;
}

#[tokio::test]
async fn a_search_button_waits_for_its_search_and_a_notice_says_what_it_found_in_the_browser() {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let world = World::with_indexer("browser-series-search").await;
    let id = world.add(526, "any", "none").await;
    let url = base(&world.stack);
    browser.sign_in(&url, &world.visit.session).await;
    browser.goto(&format!("{url}/series/{id}")).await;
    let button = "document.querySelector('#season-1-head [aria-label=\"Search Season 1\"]')";
    browser
        .click("#season-1-head [aria-label=\"Search Season 1\"]")
        .await;
    browser
        .wait_for(&format!("{button}?.textContent === 'Searching…'"), 15)
        .await;
    // The search grabs one episode of the two. Every row it touched, the state of each and what the
    // page asks next follow it with no reload, and no other row is drawn or moves.
    let (pilot, diversity) = (world.episode(id, 1, 1), world.episode(id, 1, 2));
    let places = "JSON.stringify([...document.querySelectorAll('tr.episode, .season-head button')].map((e) => Math.round(e.getBoundingClientRect().top)))";
    let before = browser.eval(places).await;
    browser
        .eval("window.__other = document.querySelector('#season-2 tr.episode'); true")
        .await;
    let release = world.paused_job("Release").await;
    world.grab(id, pilot, &release);
    world.searched(pilot);
    world.searched(diversity);
    world.finish_search(world.search_id(id, Some(1), None), 1, None);
    browser
        .wait_for(
            "document.getElementById('notice-text')?.textContent === 'Season 1: 1 episode grabbed'",
            15,
        )
        .await;
    let state = |id: i64| {
        format!(
            "document.querySelector('#episode-{id} .col-state').textContent.replace(/\\s+/g, ' ').trim()"
        )
    };
    assert_eq!(browser.eval(&state(pilot)).await, "Paused");
    // A row says what the last search for it came to, in the visitor's own time.
    browser
        .wait_for(
            &format!("{} === 'UnmonitoredNot found just now'", state(diversity)),
            5,
        )
        .await;
    assert_eq!(
        browser.eval(places).await,
        before,
        "nothing moved under a finger"
    );
    assert_eq!(browser.eval("window.__other.isConnected").await, true);
    world.give_file(pilot, "1080p WEB-DL");
    world.settle(&release);
    browser
        .wait_for(&format!("{} === 'Have1080p WEB-DL'", state(pilot)), 15)
        .await;
    assert_eq!(
        browser
            .eval("document.getElementById('season-1-count').textContent + ' ' + document.getElementById('show-count').textContent")
            .await,
        "1/2 1/3"
    );
    assert_eq!(browser.eval(places).await, before, "nor as the file landed");
    assert_eq!(
        browser.eval(&format!("{button}.textContent")).await,
        "Search"
    );
    browser
        .wait_for("document.getElementById('notice').hidden", 15)
        .await;
    browser.assert_clean("a search's button").await;
}

#[tokio::test]
async fn the_shows_sort_by_a_header_and_the_tabs_list_what_is_wanted_and_upcoming_in_the_browser() {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let world = World::with_indexer("browser-series-tabs").await;
    world.add(335, "any", "all").await;
    let office = world.add(526, "any", "all").await;
    world.add(4000, "any", "all").await;
    let url = base(&world.stack);
    browser.sign_in(&url, &world.visit.session).await;
    browser.goto(&format!("{url}/series")).await;
    let titles = "Array.from(document.querySelectorAll('#shows tbody .col-title a')).map((a) => a.textContent).join('|')";
    assert_eq!(
        browser.eval(titles).await,
        "The Office (2005)|Severance (2022)|Sherlock (2010)"
    );
    browser.click("#shows thead .col-aired a").await;
    browser
        .wait_for("location.search === '?sort=next'", 15)
        .await;
    assert_eq!(
        browser.eval(titles).await,
        "Severance (2022)|The Office (2005)|Sherlock (2010)"
    );

    browser.click("nav.tabs a[href='/series/wanted']").await;
    browser
        .wait_for("location.pathname === '/series/wanted'", 15)
        .await;
    assert_eq!(
        browser
            .eval("document.querySelector('[data-f=total]').textContent")
            .await,
        "5 wanted"
    );
    let pilot = world.episode(office, 1, 1);
    let button = format!("#wanted button[hx-post='/series/{office}/episode/{pilot}/search']");
    browser.click(&button).await;
    browser
        .wait_for(
            &format!(
                "document.querySelector('#wanted #search-series-{office}-episode-{pilot}')?.textContent === 'Searching…'"
            ),
            15,
        )
        .await;

    browser.click("nav.tabs a[href='/series/upcoming']").await;
    browser
        .wait_for("location.pathname === '/series/upcoming'", 15)
        .await;
    assert_eq!(
        browser
            .eval("Array.from(document.querySelectorAll('#upcoming tbody .col-title')).map((td) => td.textContent).join('|')")
            .await,
        "Goodbye, Mrs. Selvig|Who Is Alive?"
    );
    browser.assert_clean("the tabs of Series").await;
}

/// What the rows of a list of Series look like on a phone: where the first starts, and for each its
/// height, how many of its buttons and links are smaller than a finger, and its text.
const PHONE_ROWS: &str = r"(() => {
  const rows = [...document.querySelectorAll('.series-table > tbody > tr')].filter((tr) => tr.checkVisibility());
  return {
    first: rows[0].getBoundingClientRect().top + scrollY,
    wide: document.documentElement.scrollWidth - innerWidth,
    rem: parseFloat(getComputedStyle(document.documentElement).fontSize),
    rows: rows.map((tr) => ({
      text: tr.innerText.replace(/\\s+/g, ' '),
      lines: Math.round(tr.querySelector('.col-title').getBoundingClientRect().height / parseFloat(getComputedStyle(tr).lineHeight)),
      height: tr.getBoundingClientRect().height,
      small: [...tr.querySelectorAll('button, summary, a, select')].map((e) => e.getBoundingClientRect())
        .filter((r) => r.height < 43.9 || r.width < 40).length,
    })),
  };
})()";

/// The audit measured rows of 169 px, and lists that began half way down a phone (D59, D60).
#[tokio::test]
async fn on_a_phone_the_list_is_the_page_and_a_row_is_dense_with_targets_a_finger_wide() {
    let Some(browser) = Browser::start(390, 844, "light").await else {
        return;
    };
    let world = World::start("browser-series-phone").await;
    let id = world.add(526, "any", "all").await;
    world.add(4000, "any", "all").await;
    let (pilot, diversity, dundies) = (
        world.episode(id, 1, 1),
        world.episode(id, 1, 2),
        world.episode(id, 2, 1),
    );
    world.give_file(pilot, "1080p WEB-DL");
    let waiting = world.paused_job("Waiting.Job").await;
    world.grab(id, diversity, &waiting);
    world.settled_grab(id, dundies, "SABnzbd_nzo_deadbeef", "no video for S02E01");
    world.searched(dundies);
    let url = base(&world.stack);
    browser.sign_in(&url, &world.visit.session).await;
    browser
        .call(json!({"cmd": "viewport", "width": 390, "height": 844, "scale": 2, "mobile": true}))
        .await;
    for (path, rows) in [
        ("/series".to_owned(), 2),
        ("/series/wanted".to_owned(), 2),
        ("/series/upcoming".to_owned(), 2),
        ("/series/add?q=office".to_owned(), 2),
        (format!("/series/{id}"), 4),
    ] {
        browser.goto(&format!("{url}{path}")).await;
        if path == format!("/series/{id}") {
            for face in ["own", "wide"] {
                browser.face(face).await;
                let controls = browser
                    .eval(
                        r"(() => {
                    const box = id => document.getElementById(id).getBoundingClientRect();
                    const numbering = box('show-numbering'), resolution = box('show-resolution');
                    return [Math.abs(numbering.top - resolution.top) < 1,
                            Math.min(numbering.height, resolution.height) >= 44,
                            numbering.right < resolution.left];
                })()",
                    )
                    .await;
                assert_eq!(controls, json!([true, true, true]), "{face}: show controls");
            }
            browser.face("own").await;
        }
        let seen = browser.eval(PHONE_ROWS).await;
        assert!(seen["first"].as_f64().unwrap() <= 300.0, "{path}: {seen}");
        assert_eq!(seen["wide"], 0, "{path}: nothing is wider than the phone");
        assert_eq!(
            seen["rows"].as_array().unwrap().len(),
            rows,
            "{path}: {seen}"
        );
        for face in FACES {
            browser.face(face).await;
            let seen = browser.eval(PHONE_ROWS).await;
            for row in seen["rows"].as_array().unwrap() {
                let most = if row["lines"] == 1 { 6.0 } else { 7.5 };
                assert!(
                    row["height"].as_f64().unwrap() <= most * seen["rem"].as_f64().unwrap(),
                    "{path}: {face}: {row}"
                );
                assert_eq!(
                    row["small"], 0,
                    "{path}: {face}: smaller than a finger: {row}"
                );
            }
            browser.assert_on_screen(&format!("{path}: {face}")).await;
        }
        browser.face("own").await;
    }
    for face in FACES {
        browser.face(face).await;
        let apart = browser
            .eval(
                r"(() => {
                  const box = (s) => document.querySelector(s).getBoundingClientRect();
                  const rem = parseFloat(getComputedStyle(document.documentElement).fontSize);
                  return (box('.season-actions .btn').top - box('.show-head .btn--danger').bottom) / rem;
                })()",
            )
            .await;
        assert!(
            apart.as_f64().unwrap() >= 0.75,
            "{face}: Remove and the season's Search are {apart}rem apart"
        );
    }
    assert_eq!(
        browser
            .eval("Array.from(document.querySelectorAll('.show-head button, .show-head select, .season-head button')).filter((b) => b.getBoundingClientRect().height < 44).length")
            .await,
        0,
        "the show's and the seasons' controls too"
    );
    browser
        .call(json!({"cmd":"viewport","width":320,"height":690,"mobile":true}))
        .await;
    for face in FACES {
        browser.face(face).await;
        assert_eq!(
            browser.eval("document.querySelector('#show-titles summary').getBoundingClientRect().height >= 2.75 * parseFloat(getComputedStyle(document.documentElement).fontSize)").await,
            true,
            "Other titles needs a touch target at {face}"
        );
        let readable = browser.eval(
            r"(() => {
              const episode = document.querySelector('.episode .state-quality').closest('tr');
              const date = episode.querySelector('.col-aired');
              const quality = episode.querySelector('.state-quality');
              return [date.scrollWidth <= date.clientWidth + 1, quality.scrollWidth <= quality.clientWidth + 1];
            })()",
        ).await;
        assert_eq!(readable, json!([true, true]), "split window, {face}");
    }
    browser.goto(&format!("{url}/series/wanted")).await;
    for face in FACES {
        browser.face(face).await;
        let aligned = browser.eval(
            r"(() => {
              const buttons = [...document.querySelectorAll('#wanted .season-head .btn, #wanted .episode .btn')];
              const widths = buttons.map(e => e.getBoundingClientRect().width);
              return widths.length > 1 && Math.max(...widths) - Math.min(...widths) < 1;
            })()",
        ).await;
        assert_eq!(aligned, true, "Wanted keeps a full Search column, {face}");
    }
    browser.assert_clean("Series on a phone").await;
}

/// How tall the first episode is in each of the faces, and whether its state is said whole.
async fn first_episode(browser: &Browser) -> Vec<Value> {
    let mut seen = Vec::new();
    for face in FACES {
        browser.face(face).await;
        seen.push(
            browser
                .eval(
                    "(() => { const row = document.querySelector('tr.episode'); \
                     const [state, box] = ['.col-state > .state', '.toggle'].map((q) => row.querySelector(q).getBoundingClientRect()); \
                     return [row.getBoundingClientRect().height, state.right <= box.left]; })()",
                )
                .await,
        );
        assert_eq!(seen.last().unwrap()[1], true, "{face}: {seen:?}");
    }
    browser.face("own").await;
    seen
}

/// Rows were of two heights, a box stood in a box (D61), and no toggle stood over another.
#[tokio::test]
async fn the_rows_of_a_season_have_one_height_and_its_controls_stand_in_columns() {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let world = World::start("browser-series-rows").await;
    let id = world.add(526, "any", "all").await;
    world.give_file(world.episode(id, 1, 1), "1080p WEB-DL");
    let url = base(&world.stack);
    browser.sign_in(&url, &world.visit.session).await;
    for (width, mobile) in [(1280, false), (2000, false), (390, true)] {
        browser
            .call(json!({"cmd": "viewport", "width": width, "height": 900, "scale": 1, "mobile": mobile}))
            .await;
        browser.goto(&format!("{url}/series/{id}")).await;
        let seen = browser
            .eval(
                "(() => { const all = (q, f) => [...new Set([...document.querySelectorAll(q)].map((e) => Math.round(f(e))))]; \
                 return { heights: all('tr.episode', (e) => e.getBoundingClientRect().height), \
                   boxes: all('.seasons .toggle', (e) => e.getBoundingClientRect().right), \
                   acts: all('.seasons :is(.season-actions, .col-act) .btn:not(.episode-replace)', (e) => e.getBoundingClientRect().left), \
                   edges: all('.toggle', (e) => parseFloat(getComputedStyle(e).borderTopWidth)) }; })()",
            )
            .await;
        for column in ["heights", "boxes", "acts"] {
            assert_eq!(
                seen[column].as_array().unwrap().len(),
                1,
                "{width}: {column}: {seen}"
            );
        }
        assert_eq!(seen["edges"], json!([0]), "a toggle is its box alone");
    }

    // On a phone an episode with no date has its state where the others have their date.
    let severance = world.add(4000, "any", "all").await;
    browser.goto(&format!("{url}/series/{severance}")).await;
    let lefts = browser
        .eval(
            "[...document.querySelectorAll('tr.episode')].map((row) => { const [title, aired, state] = ['.col-title', '.col-aired time', '.col-state > .state'].map((q) => row.querySelector(q)?.getBoundingClientRect().left); return aired === undefined ? state - title : aired - title; })",
        )
        .await;
    assert_eq!(lefts, json!([0, 0, 0, 0, 0]));

    // On a phone a file that lands beside a long date moves no row.
    let uk = world.add(527, "any", "all").await;
    browser.goto(&format!("{url}/series/{uk}")).await;
    let wanted = first_episode(&browser).await;
    world.searched(world.episode(uk, 1, 1));
    browser.goto(&format!("{url}/series/{uk}")).await;
    browser
        .wait_for(
            "document.querySelector('.state-note')?.textContent === 'Not found just now'",
            5,
        )
        .await;
    assert_eq!(
        first_episode(&browser).await,
        wanted,
        "nor does what a search came to"
    );
    world.give_file(world.episode(uk, 1, 1), "1080p WEB-DL");
    browser.goto(&format!("{url}/series/{uk}")).await;
    browser
        .eval("document.getElementById('season-1').open = true; true")
        .await;
    assert_eq!(first_episode(&browser).await, wanted);
    browser.goto(&format!("{url}/series/{id}")).await;

    // The file is one click away, under its row, and the row is what it was once it is shut.
    let height =
        "document.querySelector('.episode-panel').closest('tr').getBoundingClientRect().height";
    let before = browser.eval(height).await.as_f64().unwrap();
    assert_eq!(
        browser
            .eval("document.querySelector('.episode-detail').checkVisibility()")
            .await,
        false
    );
    browser
        .eval("document.getElementById('season-1').open = true; true")
        .await;
    browser.click(".episode-panel > summary").await;
    assert_eq!(
        browser
            .eval("document.querySelector('.episode-detail dd').innerText")
            .await,
        "Season 01/a.mkv"
    );
    assert!(browser.eval(height).await.as_f64().unwrap() > before);
    browser.assert_clean("the rows of a season").await;
}

/// An air date says its day; its time is in the title, and beside it only today and tomorrow (D38).
#[tokio::test]
async fn an_air_date_says_its_day_and_a_time_only_today_and_tomorrow() {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let world = World::start("browser-series-days").await;
    let id = world.add(526, "any", "all").await;
    let url = base(&world.stack);
    browser.sign_in(&url, &world.visit.session).await;
    // The clock of the page is noon, so that an hour more or less is the same day.
    let noon = "new Date().setHours(12, 0, 0, 0) / 1000";
    browser.goto(&format!("{url}/series/{id}")).await;
    let said = |days: i64| {
        format!(
            "(() => {{ const time = document.querySelector('.col-aired time'); time.dataset.ts = {noon} + {days} * 86400; \
             time.closest('table').dispatchEvent(new CustomEvent('htmx:load', {{ bubbles: true, detail: {{}} }})); return time.textContent + '|' + time.title; }})()"
        )
    };
    for (days, word) in [(0, "Today 12:00"), (1, "Tomorrow 12:00")] {
        let text = browser.eval(&said(days)).await;
        assert!(text.as_str().unwrap().starts_with(word), "{text}");
    }
    for days in [-1, 2, 400] {
        let text = browser.eval(&said(days)).await;
        let (day, title) = text.as_str().unwrap().split_once('|').unwrap();
        assert!(!day.contains(':'), "{day}");
        assert!(title.contains("12:00:00"), "{title}");
    }
    browser.assert_clean("the days").await;
}

/// What the focus is on, as a test names it: the element's id, or its label.
const FOCUS: &str = "document.activeElement.id || document.activeElement.getAttribute('aria-label') || document.activeElement.tagName";

#[tokio::test]
async fn what_the_stream_replaces_in_the_queue_keeps_the_open_menu_what_was_typed_and_the_focus() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let stack = stack("browser-queue-kept", true, "").await;
    let _ = stack.call("mode=pause").await;
    let mut ids = Vec::new();
    for n in 0..3 {
        ids.push(
            stack
                .add_nzb(&format!("Kept.{n}"), &nzb(&format!("k{n}"), None), "")
                .await,
        );
    }
    let visit = Visit::of(&stack).await;
    let url = base(&stack);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/queue")).await;
    browser
        .wait_for("document.querySelectorAll('#queue > li').length === 3", 15)
        .await;

    // Another client raises the last job: the stream sends its row again and moves it to the
    // top, and the keyboard is still on its More.
    let last = &ids[2];
    browser
        .eval(&format!(
            "window.__row = document.getElementById('job-{last}'); window.__row.querySelector('[data-menu]').focus(); true"
        ))
        .await;
    let _ = stack
        .call(&format!("mode=queue&name=priority&value={last}&value2=1"))
        .await;
    browser
        .wait_for(
            &format!(
                "document.querySelector('#queue > li').id === 'job-{last}' && document.querySelector('#job-{last} [data-f=priority]').textContent === 'High' && !window.__row.isConnected"
            ),
            15,
        )
        .await;
    assert_eq!(
        browser.eval(FOCUS).await,
        "More actions for Kept.2",
        "the focus stays on the row's More"
    );

    // A custom speed is being typed when another client resumes the queue: the controls are
    // sent again, and the menu is open with what was typed, and the focus in it.
    browser.click("#queue-controls .speed-menu > summary").await;
    browser
        .eval("const box = document.getElementById('speed-custom'); box.value = '3.5'; box.focus(); window.__controls = document.getElementById('queue-controls'); true")
        .await;
    let _ = stack.call("mode=resume").await;
    browser
        .wait_for(
            "!window.__controls.isConnected && document.querySelector('#queue-controls .state--paused') === null",
            15,
        )
        .await;
    assert_eq!(
        browser
            .eval("JSON.stringify([document.querySelector('#queue-controls .speed-menu').open, document.getElementById('speed-custom').value])")
            .await,
        "[true,\"3.5\"]",
        "the menu is open with what was typed"
    );
    assert_eq!(browser.eval(FOCUS).await, "speed-custom");
    browser.assert_clean("the queue's swaps").await;
}

#[tokio::test]
async fn a_history_that_changes_keeps_the_open_details_the_focus_and_the_place_on_the_page() {
    let Some(browser) = Browser::start(1280, 600, "light").await else {
        return;
    };
    let stack = stack("browser-history-kept", false, "").await;
    let mut ids = Vec::new();
    for n in 0..14 {
        ids.push(failed_from(&stack, &format!("Gone.{n:02}"), &format!("gone{n}")).await);
    }
    let visit = Visit::of(&stack).await;
    let url = base(&stack);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/history")).await;
    browser
        .wait_for(
            "document.querySelectorAll('#history > li').length === 14",
            15,
        )
        .await;

    // The Details of a row in the middle are open, with the focus on them, and the page is
    // scrolled to that row.
    let read = &ids[6];
    browser
        .click(&format!("#job-{read} .entry-panel > summary"))
        .await;
    browser
        .eval(&format!(
            "document.querySelector('#job-{read} .entry-panel > summary').focus(); document.getElementById('job-{read}').scrollIntoView({{block: 'center'}}); window.__results = document.getElementById('history-results'); true"
        ))
        .await;
    let before = browser.eval("scrollY").await.as_f64().unwrap();
    assert!(before > 0.0, "the page scrolled");

    // A job fails: the list is fetched again, with the new row at the top.
    let new = failed_from(&stack, "Gone.New", "gonenew").await;
    browser
        .wait_for(
            &format!(
                "!window.__results.isConnected && document.querySelector('#history > li').id === 'job-{new}'"
            ),
            20,
        )
        .await;
    assert_eq!(
        browser
            .eval(&format!(
                "document.querySelector('#job-{read} .entry-panel').open"
            ))
            .await,
        true,
        "the Details are still open"
    );
    assert_eq!(
        browser
            .eval(&format!(
                "document.activeElement === document.querySelector('#job-{read} .entry-panel > summary')"
            ))
            .await,
        true,
        "the focus is still on them: {}",
        browser.eval(FOCUS).await
    );
    let after = browser.eval("scrollY").await.as_f64().unwrap();
    assert!(
        browser
            .eval(&format!(
                "(() => {{ const r = document.getElementById('job-{read}').getBoundingClientRect(); return r.bottom > 0 && r.top < innerHeight; }})()"
            ))
            .await
            == true,
        "the row read is still on screen: scrolled from {before} to {after}"
    );
    browser.assert_clean("the history's refresh").await;
}

#[tokio::test]
async fn a_search_button_pressed_from_the_keyboard_keeps_the_focus_while_it_waits_and_after() {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let world = World::with_indexer("browser-series-search-focus").await;
    let id = world.add(526, "any", "none").await;
    let url = base(&world.stack);
    browser.sign_in(&url, &world.visit.session).await;
    browser.goto(&format!("{url}/series/{id}")).await;
    let button = "document.querySelector('#season-1-head [aria-label=\"Search Season 1\"]')";
    browser.eval(&format!("{button}.focus(); true")).await;
    browser.press("Enter").await;
    browser
        .wait_for(&format!("{button}?.textContent === 'Searching…'"), 15)
        .await;
    assert_eq!(
        browser
            .eval(&format!("document.activeElement === {button}"))
            .await,
        true,
        "the busy button has the focus: {}",
        browser.eval(FOCUS).await
    );
    world.finish_search(world.search_id(id, Some(1), None), 2, None);
    browser
        .wait_for(&format!("{button}?.textContent === 'Search'"), 15)
        .await;
    assert_eq!(
        browser
            .eval(&format!("document.activeElement === {button}"))
            .await,
        true,
        "the Search button has the focus again: {}",
        browser.eval(FOCUS).await
    );
    browser.assert_clean("a search's button").await;
}
