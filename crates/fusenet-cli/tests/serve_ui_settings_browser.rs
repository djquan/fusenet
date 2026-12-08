//! The Settings and System pages in a real browser: headless Chrome, driven over the DevTools
//! protocol, against the real `fusenet serve`. What these prove that a request-level test cannot:
//! that the CSP blocks nothing the forms need, that the hostile text a settings field can hold
//! (a server's name, a category's name) is text in the DOM and not an element, and that the buttons
//! htmx sends, with their confirmations and their redirects, and the forms a browser posts, work.
//!
//! A machine with no Chrome or no Node 22 skips them with a message, and `FUSENET_REQUIRE_BROWSER`
//! turns that into a failure (CI sets it).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::path::PathBuf;
use std::time::Duration;

use fusenet_testserver::{IndexerConfig, IndexerServer, dated_episodes};
use serde_json::{Value, json};
use support::browser::Browser;
use support::fleet::{Fleet, Spec};
use support::indexers::NEWEST;
use support::serve::{Opts, Req, Serve, config_text};
use support::stack::Stack;
use support::ui::{PASSWORD, Visit, set_password, stack};

/// Hostile text with no slash, which no name here may hold.
const NAMES: [&str; 4] = [
    "<img src=x onerror=\"window.__xss=1\">",
    "\"><script>window.__xss=2;<",
    "a<li>b&amp;c&lt;i&gt;<b>x",
    "<svg onload=window.__xss=3>",
];

fn base(stack: &Stack) -> String {
    format!("http://{}", stack.serve.addr)
}

/// What nothing but the page's own markup may leave in a DOM.
const SAFE: &str = "JSON.stringify({
  images: document.querySelectorAll('img').length,
  svgs: document.querySelectorAll('svg').length,
  scripts: Array.from(document.scripts).filter((s) => !s.src).length,
  handlers: Array.from(document.querySelectorAll('*')).filter((e) => e.hasAttribute('onerror') || e.hasAttribute('onload')).length,
  bold: document.querySelectorAll('main b, main li li').length,
  xss: window.__xss ?? null,
})";

async fn assert_text_only(browser: &Browser, what: &str) {
    let seen = browser.eval(SAFE).await;
    let seen: Value = serde_json::from_str(seen.as_str().unwrap()).unwrap();
    assert_eq!(
        seen,
        json!({"images": 0, "svgs": 0, "scripts": 0, "handlers": 0, "bold": 0, "xss": null}),
        "{what}"
    );
}

async fn texts(browser: &Browser, selector: &str) -> Vec<String> {
    let found = browser
        .eval(&format!(
            "JSON.stringify(Array.from(document.querySelectorAll({selector:?})).map((e) => e.textContent.trim()))"
        ))
        .await;
    serde_json::from_str(found.as_str().unwrap()).unwrap()
}

#[tokio::test]
async fn the_settings_and_system_pages_load_with_no_csp_violation_and_no_script_error() {
    for scheme in ["light", "dark"] {
        let Some(browser) = Browser::start(1280, 800, scheme).await else {
            return;
        };
        let stack = stack(&format!("settings-browser-pages-{scheme}"), false, "").await;
        let visit = Visit::of(&stack).await;
        let url = base(&stack);
        browser.sign_in(&url, &visit.session).await;
        for (path, heading) in [
            ("/settings/servers", "Settings"),
            ("/settings/categories", "Settings"),
            ("/settings/downloads", "Settings"),
            ("/settings/security", "Settings"),
            ("/settings/apps", "Settings"),
            ("/system/status", "System"),
        ] {
            browser.goto(&format!("{url}{path}")).await;
            let seen = browser
                .eval(
                    "JSON.stringify({ h1: document.querySelector('h1').textContent, \
                     tabs: document.querySelectorAll('.tabs a').length, \
                     current: document.querySelectorAll('.tabs a[aria-current=page]').length, \
                     panel: getComputedStyle(document.querySelector('.panel, .tabs')).borderTopWidth, \
                     overflow: document.documentElement.scrollWidth <= window.innerWidth })",
                )
                .await;
            let seen: Value = serde_json::from_str(seen.as_str().unwrap()).unwrap();
            assert_eq!(seen["h1"], heading, "{path}: {seen}");
            assert!(seen["tabs"].as_u64().unwrap() >= 3, "{path}: {seen}");
            assert_eq!(seen["current"], 1, "{path}: {seen}");
            assert_eq!(seen["overflow"], true, "{path}: nothing scrolls sideways");
            browser.assert_clean(path).await;
        }
    }
}

#[tokio::test]
async fn on_a_phone_every_settings_page_fits_the_screen() {
    let Some(browser) = Browser::start(390, 844, "dark").await else {
        return;
    };
    let stack = stack("settings-browser-phone", false, "").await;
    let visit = Visit::of(&stack).await;
    let url = base(&stack);
    browser.sign_in(&url, &visit.session).await;
    browser
        .call(json!({"cmd": "viewport", "width": 390, "height": 844, "mobile": true}))
        .await;
    for path in [
        "/settings/servers",
        "/settings/categories",
        "/settings/downloads",
        "/settings/security",
        "/system/status",
    ] {
        browser.goto(&format!("{url}{path}")).await;
        let fits = browser
            .eval("document.documentElement.scrollWidth <= window.innerWidth + 1")
            .await;
        assert_eq!(fits, true, "{path}: nothing scrolls sideways on a phone");
        browser.assert_clean(path).await;
    }
}

#[tokio::test]
async fn hostile_names_are_text_on_every_page_that_prints_them_and_in_the_forms_that_echo_them() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let stack = stack("settings-browser-hostile", true, "").await;
    let mut text = std::fs::read_to_string(&stack.serve.config).unwrap();
    for name in NAMES {
        let escaped = name.replace('\\', "\\\\").replace('"', "\\\"");
        text.push_str(&format!(
            "\n[[server]]\nname = \"{escaped}\"\nhost = \"h.example\"\nenabled = false\n\n[[category]]\nname = \"{escaped}\"\n"
        ));
    }
    std::fs::write(&stack.serve.config, text).unwrap();
    stack.serve.reload().await;
    let visit = Visit::of(&stack).await;
    let url = base(&stack);
    browser.sign_in(&url, &visit.session).await;

    browser.goto(&format!("{url}/settings/servers")).await;
    let titles = texts(&browser, "#servers .item-name").await;
    assert_eq!(titles, NAMES, "a server's name is the heading's text");
    let in_fields = texts(&browser, "#servers input[name=name]").await;
    assert_eq!(in_fields.len(), 4);
    let values = browser
        .eval("JSON.stringify(Array.from(document.querySelectorAll('#servers input[name=name]')).map((e) => e.value))")
        .await;
    let values: Vec<String> = serde_json::from_str(values.as_str().unwrap()).unwrap();
    assert_eq!(values, NAMES, "and the value of its field");
    let confirms = browser
        .eval("JSON.stringify(Array.from(document.querySelectorAll('#servers button[hx-confirm]')).map((e) => e.getAttribute('hx-confirm')))")
        .await;
    let confirms: Vec<String> = serde_json::from_str(confirms.as_str().unwrap()).unwrap();
    for (confirm, name) in confirms.iter().zip(NAMES) {
        assert!(confirm.contains(name), "the question names it: {confirm}");
    }
    assert_text_only(&browser, "servers").await;
    browser.assert_clean("servers").await;

    browser.goto(&format!("{url}/settings/categories")).await;
    let titles = texts(&browser, "#categories .item-name").await;
    assert_eq!(titles[0], "* (the default category)");
    assert_eq!(
        &titles[titles.len() - 4..],
        NAMES,
        "a category's name is the heading's text"
    );
    assert_text_only(&browser, "categories").await;
    browser.assert_clean("categories").await;

    browser.goto(&format!("{url}/system/status")).await;
    let rows = texts(&browser, "#servers tbody th").await;
    for name in NAMES {
        assert!(
            rows.iter().any(|row| row.starts_with(name)),
            "{name}: {rows:?}"
        );
    }
    assert_text_only(&browser, "system").await;
    browser.assert_clean("system").await;

    // A form a browser posts with hostile values comes back with them as text in its fields, and
    // the errors beside them say what is wrong.
    browser.goto(&format!("{url}/settings/servers")).await;
    let fill = format!(
        "document.querySelector('#snew-name').value = {n0:?}; \
         document.querySelector('#snew-host').value = {n1:?}; \
         document.querySelector('#snew-port').value = {n2:?}; \
         document.querySelector('#snew-username').value = {n3:?}; \
         document.querySelector('#server-new form').requestSubmit(); true",
        n0 = NAMES[0],
        n1 = NAMES[1],
        n2 = NAMES[2],
        n3 = NAMES[3]
    );
    browser.eval(&fill).await;
    browser
        .wait_for(
            "document.querySelector('#snew-port-note.field-error') !== null",
            15,
        )
        .await;
    let echoed = browser
        .eval("JSON.stringify([...document.querySelectorAll('#server-new input[type=text]')].map((e) => e.value))")
        .await;
    let echoed: Vec<String> = serde_json::from_str(echoed.as_str().unwrap()).unwrap();
    assert!(
        echoed.iter().any(|v| v == NAMES[0]) && echoed.iter().any(|v| v == NAMES[3]),
        "{echoed:?}"
    );
    assert_text_only(&browser, "the form that echoed them").await;
    browser
        .assert_clean_but("the refused form", &["status of 422"])
        .await;

    // The test button takes its answer in place, as text.
    browser.goto(&format!("{url}/settings/servers")).await;
    browser
        .eval(&format!(
            "document.querySelector('#snew-host').value = {:?}; document.querySelector('#snew-port').value = '1'; true",
            NAMES[0]
        ))
        .await;
    browser.click("#server-new > summary").await;
    browser.click("#server-new button[hx-post$='/test']").await;
    browser
        .wait_for(
            "document.querySelector('#test-snew').textContent.length > 0",
            20,
        )
        .await;
    assert_text_only(&browser, "the answer of the test").await;
    browser.assert_clean("the test button").await;
}

#[tokio::test]
async fn the_buttons_of_the_settings_pages_work_with_htmx_its_confirmations_and_its_redirects() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let stack = stack("settings-browser-buttons", false, "").await;
    let visit = Visit::of(&stack).await;
    let url = base(&stack);
    browser.sign_in(&url, &visit.session).await;

    // The test button logs in with the stored password, which the page never had.
    browser.goto(&format!("{url}/settings/servers")).await;
    browser.click("#server-0 button[hx-post$='/test']").await;
    browser
        .wait_for(
            "document.querySelector('#test-s0').textContent.includes('accepted the connection')",
            20,
        )
        .await;

    // A save is a plain form: the page goes back to itself with the note that it was saved.
    browser
        .eval("document.querySelector('#s0-connections').value = '7'; document.querySelector('#server-0 form[action$=\"/save\"]').requestSubmit(); true")
        .await;
    browser
        .wait_for(
            "location.search === '?saved=1' && document.querySelector('.alert--ok') !== null",
            15,
        )
        .await;
    assert_eq!(
        browser
            .eval("document.querySelector('#s0-connections').value")
            .await,
        "7"
    );
    let text = std::fs::read_to_string(&stack.serve.config).unwrap();
    assert!(text.contains("connections = 7"), "{text}");

    // Turning a server off is a form of its own.
    browser
        .click("#server-0 form[action$='/disable'] button")
        .await;
    browser
        .wait_for(
            "document.querySelector('#server-0 .chip--off') !== null",
            15,
        )
        .await;

    // Delete asks first, in the page's dialog, and htmx is sent on by the answer.
    browser.click("#server-0 button[hx-post$='/delete']").await;
    browser.confirm().await;
    browser
        .wait_for(
            "document.querySelectorAll('#servers .item').length === 0",
            15,
        )
        .await;
    assert_eq!(browser.eval("location.pathname").await, "/settings/servers");

    // A new key: the browser asks, the key changes, and the browser is still signed in.
    browser.goto(&format!("{url}/settings/security")).await;
    let before = browser
        .eval("document.querySelector('#keys .key:nth-child(3) .key-value').textContent")
        .await;
    browser
        .click("#keys form[action$='/rotate/feed'] button")
        .await;
    browser.confirm().await;
    browser
        .wait_for(
            &format!("document.querySelector('#keys .key:nth-child(3) .key-value')?.textContent !== {before}"),
            15,
        )
        .await;
    assert_eq!(
        browser.eval("location.pathname").await,
        "/settings/security"
    );
    assert_eq!(
        browser.eval("location.search").await,
        "?saved=1",
        "the page is made again, with the note that it was saved"
    );

    // A new password through the form, and the browser is still signed in.
    browser
        .eval(&format!(
            "document.querySelector('#pw-current').value = {PASSWORD:?}; \
             document.querySelector('#pw-new').value = 'a brand new password 7'; \
             document.querySelector('#pw-confirm').value = 'a brand new password 7'; \
             document.querySelector('#password form').requestSubmit(); true"
        ))
        .await;
    browser
        .wait_for(
            "location.search === '?saved=1' && document.querySelector('#pw-new') !== null",
            20,
        )
        .await;
    browser.assert_clean("the buttons").await;

    // Log out everywhere, from the page this time.
    browser
        .click("#sessions form[action$='/logout/everywhere'] button")
        .await;
    browser.wait_for("location.pathname === '/login'", 15).await;
}

/// Whether the element is drawn: false for a field inside a disclosure that is shut.
fn shown(selector: &str) -> String {
    format!("document.querySelector({selector:?}).checkVisibility()")
}

#[tokio::test]
async fn the_add_form_of_a_server_and_of_a_category_waits_for_its_button_and_edit_opens_one_item() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let stack = stack("settings-browser-list-first", false, "").await;
    let mut text = std::fs::read_to_string(&stack.serve.config).unwrap();
    text.push_str("\n[[server]]\nname = \"second\"\nhost = \"second.example\"\nenabled = false\n");
    std::fs::write(&stack.serve.config, text).unwrap();
    stack.serve.reload().await;
    let visit = Visit::of(&stack).await;
    let url = base(&stack);
    browser.sign_in(&url, &visit.session).await;

    // The list is what is there. No form is.
    browser.goto(&format!("{url}/settings/servers")).await;
    assert_eq!(
        texts(&browser, "#servers .item-name").await,
        ["news", "second"]
    );
    for field in ["#snew-host", "#s0-host", "#s1-host"] {
        assert_eq!(browser.eval(&shown(field)).await, false, "{field}");
    }
    assert_eq!(
        texts(&browser, "#server-0 .item-facts dt").await,
        ["Connections", "Priority", "Today", "This week", "In total"]
    );

    // A button is a summary: it can be reached with the keyboard and says what it opens.
    let toggle = browser
        .eval(
            "(() => { const s = document.querySelector('#server-new > summary'); s.focus(); \
             return JSON.stringify({ focused: document.activeElement === s, name: s.textContent.trim(), \
             height: Math.round(s.getBoundingClientRect().height), \
             expanded: s.parentElement.open }); })()",
        )
        .await;
    let toggle: Value = serde_json::from_str(toggle.as_str().unwrap()).unwrap();
    assert_eq!(toggle["focused"], true, "{toggle}");
    assert_eq!(toggle["name"], "Add a news server");
    assert_eq!(toggle["expanded"], false);
    assert!(toggle["height"].as_u64().unwrap() >= 30, "{toggle}");

    browser.click("#server-new > summary").await;
    assert_eq!(browser.eval(&shown("#snew-host")).await, true);
    assert_eq!(
        browser.eval(&shown("#s0-host")).await,
        false,
        "adding opens no item's form"
    );
    browser.click("#server-1 .item-edit-box > summary").await;
    assert_eq!(browser.eval(&shown("#s1-host")).await, true);
    assert_eq!(
        browser.eval(&shown("#s0-host")).await,
        false,
        "Edit opens the one item"
    );
    browser.click("#server-new > summary").await;
    assert_eq!(
        browser.eval(&shown("#snew-host")).await,
        false,
        "the button closes the form again"
    );

    // A form that is refused comes back open, with what was typed, and with the field at fault
    // under the cursor.
    browser
        .eval(
            "document.querySelector('#server-new').open = true; \
             document.querySelector('#snew-host').value = 'typed.example'; \
             document.querySelector('#snew-port').value = '99999'; \
             document.querySelector('#server-new form').requestSubmit(); true",
        )
        .await;
    browser
        .wait_for(
            "document.querySelector('#snew-port-note.field-error') !== null",
            15,
        )
        .await;
    assert_eq!(browser.eval(&shown("#snew-host")).await, true);
    assert_eq!(
        browser
            .eval("document.querySelector('#snew-host').value")
            .await,
        "typed.example"
    );
    assert_eq!(browser.eval(&shown("#s0-host")).await, false);
    assert_eq!(
        browser.eval("document.activeElement.id").await,
        "snew-port",
        "focus is on the field that is wrong"
    );
    browser
        .assert_clean_but("a refused form", &["status of 422"])
        .await;

    // A save closes the form and the list shows the change.
    browser.goto(&format!("{url}/settings/servers")).await;
    browser.click("#server-0 .item-edit-box > summary").await;
    browser
        .eval(
            "document.querySelector('#s0-connections').value = '7'; \
             document.querySelector('#server-0 form[action$=\"/save\"]').requestSubmit(); true",
        )
        .await;
    browser
        .wait_for(
            "location.search === '?saved=1' && location.hash === '#server-0'",
            15,
        )
        .await;
    assert_eq!(browser.eval(&shown("#s0-connections")).await, false);
    assert_eq!(
        browser
            .eval("document.querySelector('#server-0 .item-facts dd').textContent")
            .await,
        "7"
    );
    browser.assert_clean("a saved server").await;

    // The same on Categories.
    browser.goto(&format!("{url}/settings/categories")).await;
    assert_eq!(
        texts(&browser, "#categories .item-name").await[0],
        "* (the default category)"
    );
    for field in ["#cnew-name", "#c0-dir", "#c1-dir", "#cdef-dir"] {
        assert_eq!(browser.eval(&shown(field)).await, false, "{field}");
    }
    browser.click("#category-new > summary").await;
    assert_eq!(browser.eval(&shown("#cnew-name")).await, true);
    browser.click("#category-1 .item-edit-box > summary").await;
    assert_eq!(browser.eval(&shown("#c1-dir")).await, true);
    assert_eq!(browser.eval(&shown("#c0-dir")).await, false);
    browser
        .eval(
            "document.querySelector('#cnew-name').value = 'Books'; \
             document.querySelector('#cnew-dir').value = '../../etc'; \
             document.querySelector('#category-new form').requestSubmit(); true",
        )
        .await;
    browser
        .wait_for(
            "document.querySelector('#cnew-dir-note.field-error') !== null",
            15,
        )
        .await;
    assert_eq!(browser.eval(&shown("#cnew-name")).await, true);
    assert_eq!(
        browser
            .eval("document.querySelector('#cnew-name').value")
            .await,
        "Books"
    );
    assert_eq!(browser.eval(&shown("#c1-dir")).await, false);
    assert_eq!(browser.eval("document.activeElement.id").await, "cnew-dir");
    browser
        .assert_clean_but("a refused category", &["status of 422"])
        .await;
}

#[tokio::test]
async fn with_no_server_the_add_form_is_open_the_first_time_the_page_is_seen() {
    let Some(browser) = Browser::start(1280, 800, "dark").await else {
        return;
    };
    let stack = stack("settings-browser-first-run", true, "").await;
    let visit = Visit::of(&stack).await;
    let url = base(&stack);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/settings/servers")).await;
    assert_eq!(browser.eval(&shown("#snew-host")).await, true);
    assert_eq!(
        browser
            .eval("document.querySelectorAll('#servers .item').length")
            .await,
        0
    );
    browser.assert_clean("the first run").await;
}

#[tokio::test]
async fn on_a_phone_the_lists_and_their_open_forms_fit_the_screen() {
    let Some(browser) = Browser::start(390, 844, "dark").await else {
        return;
    };
    let fleet = Fleet::start(
        "settings-browser-phone-lists",
        vec![Spec::new(1, "Alpha", 1001), Spec::new(2, "Beta", 1002)],
    )
    .await;
    set_password(&fleet.stack);
    let visit = Visit::of(&fleet.stack).await;
    let url = base(&fleet.stack);
    browser.sign_in(&url, &visit.session).await;
    browser
        .call(json!({"cmd": "viewport", "width": 390, "height": 844, "mobile": true}))
        .await;
    for path in ["/settings/servers", "/settings/categories", "/indexers"] {
        browser.goto(&format!("{url}{path}")).await;
        let closed = browser
            .eval("document.documentElement.scrollWidth <= window.innerWidth + 1")
            .await;
        assert_eq!(closed, true, "{path}: the list fits");
        let buttons = browser
            .eval(
                "JSON.stringify(Array.from(document.querySelectorAll('main summary')).map((s) => Math.round(s.getBoundingClientRect().height)))",
            )
            .await;
        let buttons: Vec<u64> = serde_json::from_str(buttons.as_str().unwrap()).unwrap();
        assert!(
            !buttons.is_empty() && buttons.iter().all(|height| *height >= 30),
            "{path}: a finger can hit each toggle: {buttons:?}"
        );
        browser
            .eval("document.querySelectorAll('main details').forEach((d) => { d.open = true; }); true")
            .await;
        let open = browser
            .eval("document.documentElement.scrollWidth <= window.innerWidth + 1")
            .await;
        assert_eq!(open, true, "{path}: every form open still fits");
        browser.assert_clean(path).await;
    }
}

#[tokio::test]
async fn the_forms_that_add_an_indexer_wait_for_their_button_and_a_refusal_keeps_them_open() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let fleet = Fleet::start(
        "settings-browser-indexers",
        vec![Spec::new(1, "Alpha", 1001), Spec::new(2, "Beta", 1002)],
    )
    .await;
    set_password(&fleet.stack);
    let extra = IndexerServer::start(IndexerConfig::new("extra-key-0123456789abcdef", Vec::new()))
        .await
        .unwrap();
    extra.set_releases(dated_episodes(
        "Delta",
        1004,
        3,
        NEWEST,
        3600,
        fleet.stack.nzb.as_bytes(),
    ));
    let visit = Visit::of(&fleet.stack).await;
    let url = base(&fleet.stack);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/indexers")).await;
    for field in [
        "#add-url [name=name]",
        "#preset",
        "#indexer-1 [name=priority]",
    ] {
        assert_eq!(browser.eval(&shown(field)).await, false, "{field}");
    }
    assert_eq!(
        browser
            .eval("document.querySelector('#indexer-new > summary').textContent.trim()")
            .await,
        "Add an indexer"
    );

    browser.click("#indexer-new > summary").await;
    assert_eq!(browser.eval(&shown("#add-url [name=name]")).await, true);
    assert_eq!(
        browser.eval(&shown("#indexer-1 [name=priority]")).await,
        false
    );
    browser
        .click("#indexer-1 .indexer-edit-box > summary")
        .await;
    assert_eq!(
        browser.eval(&shown("#indexer-1 [name=priority]")).await,
        true
    );
    assert_eq!(
        browser.eval(&shown("#indexer-2 [name=priority]")).await,
        false
    );

    // A refusal is said in the notice, and the form stays open with what was typed.
    browser
        .eval(
            "(() => { const f = document.querySelector('#add-url'); f.querySelector('[name=name]').value = 'Delta'; \
             f.querySelector('[name=url]').value = 'http://127.0.0.1:1'; f.requestSubmit(); return true; })()",
        )
        .await;
    browser
        .wait_for("document.getElementById('notice').hidden === false", 15)
        .await;
    assert_eq!(browser.eval(&shown("#add-url [name=name]")).await, true);
    assert_eq!(
        browser
            .eval("document.querySelector('#add-url [name=name]').value")
            .await,
        "Delta"
    );

    // An indexer that is added shows in the list, and the forms close again with the focus on
    // the button that opened them.
    browser
        .eval(&format!(
            "(() => {{ const f = document.querySelector('#add-url'); f.querySelector('[name=url]').value = {}; \
             f.querySelector('[name=api_key]').value = 'extra-key-0123456789abcdef'; \
             f.querySelector('[name=allow_private]').checked = true; f.requestSubmit(); return true; }})()",
            serde_json::to_string(&extra.url()).unwrap()
        ))
        .await;
    browser
        .wait_for("document.querySelector('#indexer-3') !== null", 15)
        .await;
    assert_eq!(browser.eval(&shown("#add-url [name=name]")).await, false);
    assert_eq!(
        browser
            .eval("document.querySelector('#indexer-new').open")
            .await,
        false
    );
    browser
        .wait_for(
            "document.activeElement === document.querySelector('#indexer-new > summary')",
            10,
        )
        .await;
    assert!(
        browser
            .eval("document.querySelector('[data-f=notice]').textContent")
            .await
            .as_str()
            .unwrap()
            .starts_with("Added Delta as indexer 3.")
    );
    browser
        .assert_clean_but("the add forms", &["status of 422", "Error Code 422"])
        .await;
}

/// Where the photographs go: `target/verify-evidence/ux-l4a/`, beside the journeys'.
fn evidence() -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/verify-evidence/ux-l4a");
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The page as it is, in the light and the dark scheme at a desktop's size and a phone's, named
/// `{name}-{scheme}-{size}.png`. The window ends as it began.
async fn photograph(browser: &Browser, name: &str) {
    for (scheme, size, w, h, mobile) in [
        ("light", "desktop", 1280, 800, false),
        ("dark", "desktop", 1280, 800, false),
        ("light", "phone", 390, 844, true),
        ("dark", "phone", 390, 844, true),
    ] {
        browser
            .call(json!({"cmd": "scheme", "value": scheme}))
            .await;
        browser
            .call(json!({"cmd": "viewport", "width": w, "height": h, "mobile": mobile}))
            .await;
        tokio::time::sleep(Duration::from_millis(400)).await;
        browser
            .call(json!({"cmd": "screenshot", "path": evidence().join(format!("{name}-{scheme}-{size}.png"))}))
            .await;
    }
    browser
        .call(json!({"cmd": "scheme", "value": "light"}))
        .await;
    browser
        .call(json!({"cmd": "viewport", "width": 1280, "height": 800, "mobile": false}))
        .await;
}

async fn session_of(serve: &Serve) -> String {
    let attempt = Req::post("/login")
        .header("Origin", &format!("http://{}", serve.addr))
        .form(&[("password", PASSWORD)]);
    serve.send(&attempt).await.session_cookie().unwrap()
}

/// The lines of the Log page that are on show, in the order the page has them.
async fn shown_log_lines(browser: &Browser) -> Vec<String> {
    texts(browser, "#log-lines li:not([hidden])").await
}

/// Sets a control of the page the way a person's input does: the value, then the event.
async fn enter(browser: &Browser, selector: &str, value: &str, event: &str) {
    browser
        .eval(&format!(
            "(() => {{ const e = document.querySelector({selector:?}); e.value = {value:?}; e.dispatchEvent(new Event({event:?}, {{ bubbles: true }})); return true; }})()"
        ))
        .await;
}

#[tokio::test]
async fn the_log_page_filters_its_lines_by_level_and_by_text_and_refresh_reads_the_file_again() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let serve = Serve::start(
        "log-browser",
        Opts {
            config: Some(config_text("")),
            password: Some(PASSWORD),
            ..Opts::default()
        },
    )
    .await;
    let log = serve.data_dir().join("logs/fusenet.log");
    let append = |text: &str| {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new().append(true).open(&log).unwrap();
        file.write_all(text.as_bytes()).unwrap();
    };
    append(
        "2026-12-07T10:00:00.000000Z  INFO test: alpha one\n\
         2026-12-07T10:00:01.000000Z  WARN test: beta two\n\
         2026-12-07T10:00:02.000000Z ERROR test: gamma three\n\
         2026-12-07T10:00:03.000000Z  INFO test: delta four <img src=x onerror=\"window.__xss=1\">\n",
    );
    let url = format!("http://{}", serve.addr);
    browser.sign_in(&url, &session_of(&serve).await).await;
    browser.goto(&format!("{url}/system/log")).await;
    browser
        .wait_for("document.getElementById('log-tools')?.hidden === false", 10)
        .await;
    let everything = shown_log_lines(&browser).await;
    assert!(everything.len() >= 4, "{everything:?}");
    let total = everything.len();
    let count = browser
        .eval("document.getElementById('log-count').textContent")
        .await;
    assert!(
        count.as_str().unwrap().starts_with("The newest"),
        "with no filter the page says what it holds: {count}"
    );

    enter(&browser, "#log-level", "warn", "change").await;
    let warned = shown_log_lines(&browser).await;
    assert_eq!(warned.len(), 2, "{warned:?}");
    assert!(warned[0].contains("gamma three") && warned[1].contains("beta two"));
    let count = browser
        .eval("document.getElementById('log-count').textContent")
        .await;
    assert!(
        count
            .as_str()
            .unwrap()
            .starts_with(&format!("2 of {total} lines")),
        "{count}"
    );

    enter(&browser, "#log-level", "error", "change").await;
    let errors = shown_log_lines(&browser).await;
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].contains("gamma three"));

    enter(&browser, "#log-level", "", "change").await;
    enter(&browser, "#log-find", "DELTA FOUR", "input").await;
    let found = shown_log_lines(&browser).await;
    assert_eq!(
        found.len(),
        1,
        "a text finds a line whatever its case: {found:?}"
    );
    assert!(found[0].contains("delta four"));
    assert!(
        found[0].contains("<img src=x"),
        "a hostile line is text: {}",
        found[0]
    );

    // Refresh reads the file again in place, and the filter still holds.
    append("2026-12-07T10:00:04.000000Z ERROR test: epsilon five\n");
    browser.click("#log a[hx-get]").await;
    browser
        .wait_for(
            "Array.from(document.querySelectorAll('#log-lines li')).some((li) => li.textContent.includes('epsilon five'))",
            10,
        )
        .await;
    browser
        .wait_for(
            "document.querySelectorAll('#log-lines li:not([hidden])').length === 1",
            10,
        )
        .await;
    let after = shown_log_lines(&browser).await;
    assert!(
        after[0].contains("delta four"),
        "the new line does not match the text: {after:?}"
    );
    enter(&browser, "#log-find", "", "input").await;
    let all = shown_log_lines(&browser).await;
    assert_eq!(all.len(), total + 1);
    assert!(
        browser
            .eval("document.getElementById('log-count').textContent")
            .await
            .as_str()
            .unwrap()
            .starts_with("The newest"),
        "with the filters off the count is the page's own sentence again"
    );
    assert!(
        all[0].contains("epsilon five"),
        "the newest is first: {all:?}"
    );
    assert_eq!(
        browser
            .eval("document.querySelector('#log a[href$=\"/system/log/download\"]') !== null")
            .await,
        true
    );
    assert_text_only(&browser, "the log").await;
    browser.assert_clean("the log").await;
    photograph(&browser, "system-log").await;
    browser.assert_clean("the log's photographs").await;
}

#[tokio::test]
async fn delete_on_the_orphans_page_asks_in_the_dialog_with_the_folder_named_and_no_keeps_it() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let stack = crate::serve_orphans::stack("orphans-browser", 2).await;
    set_password(&stack);
    let first = crate::serve_orphans::orphan(&stack, "First.Left", 0).await;
    let second = crate::serve_orphans::orphan(&stack, "Second.Left", 1).await;
    let visit = Visit::another(&stack, "/system/orphans").await;
    let url = base(&stack);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/system/orphans")).await;
    browser
        .wait_for(
            "document.querySelectorAll('#orphans .item').length === 2",
            10,
        )
        .await;
    assert_eq!(
        texts(&browser, "#orphans .panel-head h2").await,
        ["2 leftover folders"]
    );
    photograph(&browser, "system-orphans").await;

    // Delete asks first, naming the item and its folder, and No keeps the folder.
    browser
        .click(&format!("#orphan-{first} button[hx-post]"))
        .await;
    let question = browser.question().await;
    assert!(question.starts_with("Delete a.bin?"), "{question}");
    let folder = stack.work.join(&first).display().to_string();
    assert!(question.contains(&folder), "{question}");
    // The dialog's close event is a task of its own, and a second question that is asked before
    // it ran would take it for its own answer.
    browser
        .eval("window.__closed = false; document.getElementById('confirm').addEventListener('close', () => { window.__closed = true; }, { once: true }); true")
        .await;
    browser.decline().await;
    browser.wait_for("window.__closed === true", 10).await;
    assert!(crate::serve_orphans::dirs(&stack).contains(&first));
    assert_eq!(texts(&browser, "#orphans .item").await.len(), 2);

    // Yes deletes it, the list is the answer, and the notice says what went.
    browser
        .click(&format!("#orphan-{first} button[hx-post]"))
        .await;
    browser.confirm().await;
    browser
        .wait_for(
            "document.querySelectorAll('#orphans .item').length === 1",
            10,
        )
        .await;
    browser
        .wait_for(
            "document.getElementById('notice').hidden === false && document.getElementById('notice').dataset.kind === 'ok'",
            10,
        )
        .await;
    assert_eq!(
        browser
            .eval("document.getElementById('notice-text').textContent")
            .await,
        "Deleted a.bin."
    );
    let left = crate::serve_orphans::dirs(&stack);
    assert!(!left.contains(&first) && left.contains(&second), "{left:?}");
    assert_eq!(
        texts(&browser, "#orphans .panel-head h2").await,
        ["1 leftover folder"]
    );
    assert!(
        texts(&browser, "#orphans .panel-head button")
            .await
            .is_empty(),
        "one folder needs no Delete all"
    );
    browser.assert_clean("the orphans page").await;
}

fn fixture_path(relative: &str) -> String {
    std::fs::canonicalize(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(relative))
        .unwrap()
        .display()
        .to_string()
}

async fn choose(browser: &Browser, path: &str) {
    browser
        .call(json!({"cmd": "files", "selector": "#import-file", "paths": [path]}))
        .await;
    browser.click("#import-form button[type=submit]").await;
}

#[tokio::test]
async fn the_import_page_reads_a_file_shows_what_would_come_in_and_imports_it() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let stack = stack("import-browser", false, "").await;
    let visit = Visit::of(&stack).await;
    let url = base(&stack);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/settings/import")).await;
    photograph(&browser, "settings-import-empty").await;

    choose(
        &browser,
        &fixture_path("../../fixtures/import/sabnzbd/sabnzbd.ini"),
    )
    .await;
    browser
        .wait_for("document.querySelector('#import-preview') !== null", 15)
        .await;
    let headings = texts(&browser, "#import-preview h3").await;
    assert!(
        headings.iter().any(|h| h.starts_with("Would import "))
            && headings.iter().any(|h| h.starts_with("Not imported ")),
        "{headings:?}"
    );
    assert!(
        texts(&browser, "#import-preview .step-subject")
            .await
            .iter()
            .any(|name| name == "Primary"),
        "the server of the ini is listed"
    );
    assert_eq!(
        browser
            .eval("document.querySelector('#import-preview button.btn--primary').hasAttribute('hx-confirm')")
            .await,
        false,
        "without Replace what differs, Import does not ask"
    );
    photograph(&browser, "settings-import-preview").await;

    // The box lists what replacing would do, and Import then asks first.
    browser.click("#import-replace").await;
    browser
        .wait_for(
            "document.querySelector('#import-replace')?.checked === true \
             && document.querySelector('#import-preview button.btn--primary')?.hasAttribute('hx-confirm')",
            15,
        )
        .await;
    browser.click("#import-replace").await;
    browser
        .wait_for(
            "document.querySelector('#import-replace')?.checked === false \
             && !document.querySelector('#import-preview button.btn--primary').hasAttribute('hx-confirm')",
            15,
        )
        .await;

    browser.click("#import-preview button.btn--primary").await;
    browser
        .wait_for(
            "document.querySelector('#import-done h3')?.textContent.startsWith('Imported ')",
            30,
        )
        .await;
    assert!(
        texts(&browser, "#import-done .btn")
            .await
            .contains(&"Servers".to_owned()),
        "the page links to what came in"
    );
    photograph(&browser, "settings-import-done").await;
    browser.goto(&format!("{url}/settings/servers")).await;
    assert!(
        texts(&browser, "#servers .item-name")
            .await
            .iter()
            .any(|name| name == "Primary")
    );

    // A Prowlarr backup, and Cancel.
    browser.goto(&format!("{url}/settings/import")).await;
    choose(
        &browser,
        &fixture_path(
            "../../fixtures/import/prowlarr/prowlarr_backup_v3.1.0.5799_2026.12.06_21.25.36.zip",
        ),
    )
    .await;
    browser
        .wait_for("document.querySelector('#import-preview') !== null", 15)
        .await;
    assert!(
        texts(&browser, "#import-preview .step-subject")
            .await
            .iter()
            .any(|name| name == "Fake Geek")
    );
    browser
        .click("#import-preview button[hx-post$='/cancel']")
        .await;
    browser
        .wait_for("document.querySelector('#import-preview') === null", 15)
        .await;
    assert!(
        std::fs::read_dir(stack.serve.data_dir().join("import"))
            .unwrap()
            .next()
            .is_none(),
        "Cancel removes the file"
    );
    browser.assert_clean("the import page").await;

    // A file that is not one is said in a notice, and nothing is staged.
    browser.goto(&format!("{url}/settings/import")).await;
    choose(&browser, &fixture_path("Cargo.toml")).await;
    browser
        .wait_for(
            "document.getElementById('notice').hidden === false && document.getElementById('notice').dataset.kind === 'error'",
            15,
        )
        .await;
    assert!(
        browser
            .eval("document.getElementById('notice-text').textContent")
            .await
            .as_str()
            .unwrap()
            .contains("not a SABnzbd config file")
    );
    browser
        .assert_clean_but(
            "a file that is not an import",
            &["status of 422", "Error Code 422"],
        )
        .await;
}
