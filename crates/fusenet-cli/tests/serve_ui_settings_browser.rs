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

use fusenet_testserver::{ErrorReply, IndexerConfig, IndexerFaults, IndexerServer, dated_episodes};
use serde_json::{Value, json};
use support::browser::{Browser, FACES};
use support::fleet::{Fleet, Spec};
use support::indexers::NEWEST;
use support::serve::{Opts, Req, Serve, config_text};
use support::stack::{Make, Stack};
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
  svgs: document.querySelectorAll('svg:not(#nav > a > svg.nav-icon)').length,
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
    assert_eq!(titles[0], "Default");
    let mut by_name = NAMES.to_vec();
    by_name.sort_by_key(|name| name.to_lowercase());
    assert_eq!(
        titles[1..5],
        by_name,
        "a category's name is the heading's text, and the list is by name"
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
    browser
        .click("#server-0 form button[hx-post$='/test']")
        .await;
    browser
        .wait_for(
            "document.querySelector('#test-s0').textContent.includes('Connected and logged in')",
            20,
        )
        .await;

    // A save is a plain form: the page goes back to itself with the note that it was saved.
    browser
        .eval("document.querySelector('#s0-connections').value = '7'; document.querySelector('#server-0 form[action$=\"/save\"]').requestSubmit(); true")
        .await;
    browser
        .wait_for("document.querySelector('[data-done]') !== null", 15)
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
        browser
            .eval("document.querySelector('[data-done]').textContent")
            .await,
        "Saved.",
        "the page is made again, with the note that it was saved: a new key adds no restart cause, whatever else waits for one"
    );

    // The previous save already shows a notice. The new page also has an empty password field.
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
            "document.querySelector('[data-done]') !== null && document.querySelector('#pw-new')?.value === ''",
            20,
        )
        .await;
    browser.assert_clean("the buttons").await;

    // Log out everywhere, from the page this time, after the dialog.
    browser
        .click("#sessions form[action$='/logout/everywhere'] button")
        .await;
    say_yes_and_leave(&browser).await;
    browser.wait_for("location.pathname === '/login'", 15).await;
}

/// A dialog that was just answered has its `close` event still to come, and a second dialog opened
/// in that instant would take it for its own answer. A person is never that quick.
async fn settled() {
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
}

/// Says yes to a dialog whose answer takes the browser off the page: the page may be gone before
/// the dialog is seen shut, which `confirm` waits for.
async fn say_yes_and_leave(browser: &Browser) {
    browser.question().await;
    browser.click("#confirm button[value=yes]").await;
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
    assert_eq!(toggle["name"], "Add server");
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
            "document.querySelector('[data-done]') !== null && location.hash === '#server-0'",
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
        "Default"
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
    for path in [
        "/settings/servers",
        "/settings/categories",
        "/settings/indexers",
    ] {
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
    browser.goto(&format!("{url}/settings/indexers")).await;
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
        "Add indexer"
    );

    browser.click("#indexer-new > summary").await;
    assert_eq!(browser.eval(&shown("#add-url [name=name]")).await, true);
    assert_eq!(
        browser.eval(&shown("#indexer-1 [name=priority]")).await,
        false
    );
    browser.click("#indexer-1 [data-act=edit]").await;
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
        .wait_for(
            "document.getElementById('add-url-result').textContent.includes('API key')",
            15,
        )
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
            .eval("document.querySelector('#indexer-3 [data-f=result]').textContent")
            .await
            .as_str()
            .unwrap()
            .starts_with("Added.")
    );
    browser
        .assert_clean_but("the add forms", &["status of 422", "Error Code 422"])
        .await;
}

/// The numbers of what is drawn: the left edge and the top of each element that matches.
async fn boxes(browser: &Browser, selector: &str) -> Vec<(f64, f64, f64)> {
    let found = browser
        .eval(&format!(
            "JSON.stringify(Array.from(document.querySelectorAll({selector:?})).map((e) => {{ const r = e.getBoundingClientRect(); return [r.left, r.top, r.width]; }}))"
        ))
        .await;
    serde_json::from_str(found.as_str().unwrap()).unwrap()
}

#[tokio::test]
async fn the_categories_are_a_table_on_a_wide_screen_and_stacked_on_a_phone() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let stack = stack("settings-browser-category-table", true, "").await;
    let visit = Visit::of(&stack).await;
    let url = base(&stack);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/settings/categories")).await;

    // Wide: one header, and each row's cells sit under it on one line.
    assert_eq!(
        texts(&browser, "#categories-head > span").await,
        [
            "Name",
            "Folder",
            "After downloading",
            "Priority",
            "Indexer categories"
        ]
    );
    let head = boxes(&browser, "#categories-head > span").await;
    assert!(head.iter().all(|(_, _, width)| *width > 0.0), "{head:?}");
    for id in ["category-default", "category-0"] {
        let cells = boxes(&browser, &format!("#{id} .item-name, #{id} .item-facts dd")).await;
        assert_eq!(cells.len(), 5, "{id}: {cells:?}");
        assert!(
            cells
                .iter()
                .all(|(_, top, _)| (top - cells[0].1).abs() < 3.0),
            "{id}: the cells are on one line: {cells:?}"
        );
        for (cell, column) in cells.iter().zip(&head) {
            assert!(
                (cell.0 - column.0).abs() < 3.0,
                "{id}: a cell starts under its column: {cell:?} {column:?}"
            );
        }
    }
    assert!(
        boxes(&browser, "#category-0 .item-facts dt").await[0].2 <= 1.0,
        "the header names the columns, so the facts do not name themselves again"
    );
    // What a category takes from the default says so and no more, softer than what it sets.
    let quiet = browser
        .eval("(() => { const [after, , numbers] = Array.from(document.querySelectorAll('#category-0 .item-facts dd')).slice(1); \
               return [after.textContent, after.title, getComputedStyle(after).color !== getComputedStyle(numbers).color]; })()")
        .await;
    assert_eq!(
        quiet,
        json!(["Default", "Repair, unpack, delete archives", true])
    );
    // Edit opens the form below the row, across the table.
    browser.click("#category-0 .item-edit-box > summary").await;
    assert_eq!(
        browser
            .eval("document.querySelector('#category-0 .item-edit-box > summary').innerText.trim().startsWith('Close')")
            .await,
        true,
        "an open Edit reads Close"
    );
    let form = boxes(&browser, "#category-0 .item-edit-box form").await;
    let row = boxes(&browser, "#category-0 .item-name").await;
    assert!(
        form[0].1 > row[0].1,
        "the form is below the row: {form:?} {row:?}"
    );
    assert!(form[0].0 < 400.0 && form[0].2 > 400.0, "{form:?}");
    browser.assert_clean("categories wide").await;

    // A phone: no header, and the facts stack under the name.
    browser
        .call(json!({"cmd": "viewport", "width": 390, "height": 844, "mobile": true}))
        .await;
    browser.goto(&format!("{url}/settings/categories")).await;
    assert_eq!(
        browser
            .eval("getComputedStyle(document.getElementById('categories-head')).display")
            .await,
        "none",
        "the header is for the table"
    );
    assert_eq!(
        browser
            .eval("document.documentElement.scrollWidth <= window.innerWidth + 1")
            .await,
        true
    );
    let shown = browser
        .eval("Array.from(document.querySelectorAll('#category-0 .item-facts > div')).filter((e) => e.checkVisibility()).map((e) => e.innerText.replace(/\\s+/g, ' ').trim())")
        .await;
    let shown = shown.as_array().unwrap();
    assert_eq!(
        shown.len(),
        2,
        "its folder, and what is not the default's: {shown:?}"
    );
    assert!(
        shown[0].as_str().unwrap().ends_with("/tv"),
        "a folder needs no name: {shown:?}"
    );
    assert_eq!(shown[1], "Indexer categories 5000 TV");
    browser.assert_clean("categories phone").await;
}

#[tokio::test]
async fn the_downloads_folders_have_the_pages_width_and_the_history_number_waits_for_its_choice() {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let stack = stack("settings-browser-downloads", true, "").await;
    let visit = Visit::of(&stack).await;
    let url = base(&stack);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/settings/downloads")).await;
    for id in ["d-work_dir", "d-complete_dir", "d-watch_dir"] {
        let width = boxes(&browser, &format!("#{id}")).await[0].2;
        assert!(width > 500.0, "{id}: a path has room: {width}");
    }
    let number = "document.getElementById('d-retention_count')";
    assert_eq!(browser.eval(&format!("{number}.disabled")).await, true);
    browser
        .eval(
            "(() => { const s = document.getElementById('d-retention'); s.value = 'days'; s.dispatchEvent(new Event('change', { bubbles: true })); return true; })()",
        )
        .await;
    assert_eq!(
        browser.eval(&format!("{number}.disabled")).await,
        false,
        "a number of days has a number"
    );
    browser
        .eval(
            "(() => { const s = document.getElementById('d-retention'); s.value = 'all'; s.dispatchEvent(new Event('change', { bubbles: true })); return true; })()",
        )
        .await;
    assert_eq!(browser.eval(&format!("{number}.disabled")).await, true);
    browser.assert_clean("downloads").await;
}

#[tokio::test]
async fn a_key_is_copied_to_the_clipboard() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let stack = stack("settings-browser-copy", false, "").await;
    let visit = Visit::of(&stack).await;
    let url = base(&stack);
    browser.sign_in(&url, &visit.session).await;
    browser
        .call(json!({
            "cmd": "permit",
            "origin": url,
            "permissions": ["clipboardReadWrite", "clipboardSanitizedWrite"],
        }))
        .await;
    browser.goto(&format!("{url}/settings/security")).await;
    for (at, name) in [(1, "api_key"), (2, "nzb_key"), (3, "feed_key")] {
        let key = stack.serve.key(name);
        browser
            .click(&format!("#keys .key:nth-child({at}) [data-copy]"))
            .await;
        browser
            .wait_for(
                &format!(
                    "document.querySelector('#keys .key:nth-child({at}) [data-copy]').textContent === 'Copied'"
                ),
                10,
            )
            .await;
        assert_eq!(
            browser.eval("navigator.clipboard.readText()").await,
            key.as_str(),
            "{name} is on the clipboard"
        );
    }
    browser.assert_clean("copy").await;
}

#[tokio::test]
async fn log_out_everywhere_asks_and_a_new_key_says_what_it_does_to_apps() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let stack = stack("settings-browser-logout", false, "").await;
    let visit = Visit::of(&stack).await;
    let url = base(&stack);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/settings/security")).await;

    let logout = "#sessions form[action$='/logout/everywhere'] button";
    browser.click(logout).await;
    assert_eq!(
        browser.question().await,
        "Log out every browser, this one too?"
    );
    assert_eq!(
        browser
            .eval("document.getElementById('confirm-yes').textContent")
            .await,
        "Log out everywhere"
    );
    browser.decline().await;
    assert_eq!(
        browser.eval("location.pathname").await,
        "/settings/security",
        "No leaves everything as it was"
    );
    settled().await;

    let key = stack.serve.key("api_key");
    browser
        .click("#keys form[action$='/rotate/api'] button")
        .await;
    assert_eq!(
        browser.question().await,
        "Make a new API key? Apps on the Apps page get it by themselves; any other app stops working until you paste the new key. Other browsers are logged out; this one stays in."
    );
    browser.decline().await;
    stack.serve.forget_keys();
    assert_eq!(stack.serve.key("api_key"), key, "the key is the same");
    settled().await;

    browser.click(logout).await;
    say_yes_and_leave(&browser).await;
    browser.wait_for("location.pathname === '/login'", 15).await;
    browser.assert_clean("log out everywhere").await;
}

/// Where the photographs of the Settings and System pages go:
/// `target/verify-evidence/serve-ui-settings/`, beside the journeys'.
fn evidence() -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/verify-evidence/serve-ui-settings");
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

    // The filters live in the address, so a reload keeps them.
    browser
        .eval("const s = document.getElementById('log-level'); s.value = 'warn'; s.dispatchEvent(new Event('change')); true")
        .await;
    assert_eq!(browser.eval("location.search").await, "?level=warn");
    browser
        .goto(&format!("{url}/system/log?level=warn&find=beta"))
        .await;
    browser
        .wait_for("document.getElementById('log-tools')?.hidden === false", 10)
        .await;
    assert_eq!(
        browser
            .eval("document.getElementById('log-level').value")
            .await,
        "warn"
    );
    assert_eq!(
        browser
            .eval("document.getElementById('log-find').value")
            .await,
        "beta"
    );
    let kept = shown_log_lines(&browser).await;
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert!(kept[0].contains("beta two"), "{kept:?}");
    browser.goto(&format!("{url}/system/log")).await;
    browser
        .wait_for("document.getElementById('log-tools')?.hidden === false", 10)
        .await;
    let count = browser
        .eval("document.getElementById('log-count').textContent")
        .await;
    assert!(
        count.as_str().unwrap() == format!("{total} lines"),
        "with no filter the page says what it holds: {count}"
    );

    enter(&browser, "#log-level", "warn", "change").await;
    // Startup can add warnings of its own, e.g. under a low open-file limit.
    let warned = shown_log_lines(&browser).await;
    let is_error = |line: &String| line.contains(" ERROR ");
    let is_warning = |line: &String| line.contains(" WARN ") || is_error(line);
    assert_eq!(
        warned.len(),
        everything.iter().filter(|line| is_warning(line)).count()
    );
    assert!(warned.iter().all(is_warning), "{warned:?}");
    assert!(warned.iter().any(|line| line.contains("gamma three")));
    assert!(warned.iter().any(|line| line.contains("beta two")));
    let count = browser
        .eval("document.getElementById('log-count').textContent")
        .await;
    assert!(
        count
            .as_str()
            .unwrap()
            .starts_with(&format!("{} of {total} lines", warned.len())),
        "{count}"
    );

    enter(&browser, "#log-level", "error", "change").await;
    let errors = shown_log_lines(&browser).await;
    assert!(errors.iter().any(|line| line.contains("gamma three")));
    assert_eq!(
        errors.len(),
        everything.iter().filter(|line| is_error(line)).count()
    );
    assert!(errors.iter().all(is_error), "{errors:?}");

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
            == format!("{} lines", total + 1),
        "with the filters off the count is the page's own again"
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
        texts(&browser, "#orphans .list-head h2").await,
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
        texts(&browser, "#orphans .list-head h2").await,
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

    // A Replace box lists what replacing would do, and Import then asks first.
    browser.click("#import-replace_categories").await;
    browser
        .wait_for(
            "document.querySelector('#import-replace_categories')?.checked === true \
             && document.querySelector('#import-preview button.btn--primary')?.hasAttribute('hx-confirm')",
            15,
        )
        .await;
    let config = std::fs::read(&stack.serve.config).unwrap();
    browser.click("#import-preview button.btn--primary").await;
    let question = browser.question().await;
    assert!(
        question.starts_with("Replace what differs? This changes the category "),
        "{question}"
    );
    browser
        .eval("window.__closed = false; document.getElementById('confirm').addEventListener('close', () => { window.__closed = true; }, { once: true }); true")
        .await;
    browser.decline().await;
    browser.wait_for("window.__closed === true", 10).await;
    assert_eq!(
        std::fs::read(&stack.serve.config).unwrap(),
        config,
        "No imports nothing"
    );
    assert_eq!(
        browser
            .eval("document.querySelector('#import-preview') !== null && document.querySelector('#import-done') === null")
            .await,
        true
    );
    browser.click("#import-replace_categories").await;
    browser
        .wait_for(
            "document.querySelector('#import-replace_categories')?.checked === false \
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
            .contains("This is not a sabnzbd.ini or a Prowlarr backup.")
    );
    browser
        .assert_clean_but(
            "a file that is not an import",
            &["status of 422", "Error Code 422"],
        )
        .await;
}
#[tokio::test]
async fn downloads_categories_and_security_are_photographed_wide_and_on_a_phone_in_both_schemes() {
    for (scheme, width, height, mobile) in [
        ("light", 1280, 1700, false),
        ("dark", 1280, 1700, false),
        ("light", 390, 2600, true),
        ("dark", 390, 2600, true),
    ] {
        let Some(browser) = Browser::start(width, height, scheme).await else {
            return;
        };
        let stack = stack(&format!("settings-photos-{scheme}-{width}"), true, "").await;
        let mut text = std::fs::read_to_string(&stack.serve.config).unwrap();
        text.push_str(
            "\n[[category]]\nname = \"*\"\npp = 2\npriority = \"high\"\n\n[[category]]\nname = \"books\"\ndir = \"/srv/media/library/audiobooks-and-ebooks\"\nnewznab = [7000, 7020]\n\n[[category]]\nname = \"Anime\"\npp = 0\nnewznab = [5070, 100005]\npriority = \"force\"\n",
        );
        std::fs::write(&stack.serve.config, text).unwrap();
        stack.serve.reload().await;
        let visit = Visit::of(&stack).await;
        let url = base(&stack);
        browser.sign_in(&url, &visit.session).await;
        if mobile {
            browser
                .call(json!({"cmd": "viewport", "width": width, "height": height, "mobile": true}))
                .await;
        }
        for page in ["downloads", "categories", "security"] {
            browser.goto(&format!("{url}/settings/{page}")).await;
            if page == "categories" {
                browser
                    .eval("document.querySelector('#category-3 .item-edit-box > summary').click(); true")
                    .await;
            }
            let shot = evidence().join(format!("{page}-{width}-{scheme}.png"));
            browser
                .call(json!({"cmd": "screenshot", "path": shot}))
                .await;
            browser.assert_clean(page).await;
        }
    }
}

#[tokio::test]
async fn restart_now_asks_first_and_then_shows_a_page_that_waits_while_fusenet_exits_for_its_supervisor()
 {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let mut stack = stack("settings-browser-restart", false, "").await;
    let visit = Visit::of(&stack).await;
    let url = base(&stack);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/system/status")).await;

    browser
        .click("#status form[action$='/system/restart'] button")
        .await;
    assert_eq!(
        browser.question().await,
        "Restart fusenet? Docker or systemd starts it again; if you started it by hand, start it again yourself."
    );
    assert_eq!(
        browser
            .eval("document.getElementById('confirm-yes').textContent")
            .await,
        "Restart now"
    );
    browser.decline().await;
    assert_eq!(
        stack.serve.get("/ping").await.status,
        200,
        "No keeps it running"
    );
    assert_eq!(browser.eval("location.pathname").await, "/system/status");

    browser
        .click("#status form[action$='/system/restart'] button")
        .await;
    browser.confirm().await;
    browser
        .wait_for("document.getElementById('restarting') !== null", 15)
        .await;
    assert_eq!(stack.serve.exit_status().await.code(), Some(75));
    browser.assert_clean("after Restart now").await;
}

#[tokio::test]
async fn the_note_of_a_button_goes_from_the_address_and_a_refused_form_goes_back_to_the_pages_own()
{
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let stack = stack("settings-browser-address", false, "").await;
    let visit = Visit::of(&stack).await;
    let url = base(&stack);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/settings/servers")).await;

    browser
        .click("#server-0 form[action$='/disable'] button")
        .await;
    browser
        .wait_for(
            "document.getElementById('notice').hidden === false && document.getElementById('notice-text').textContent === 'Turned off news.'",
            15,
        )
        .await;
    assert_eq!(
        browser.eval("location.search").await,
        "",
        "a reload would not say it again"
    );

    browser.click("#server-0 .item-edit-box > summary").await;
    browser
        .eval("document.querySelector('#s0-connections').value = '0'; true")
        .await;
    browser
        .click("#server-0 form[action$='/save'] button[type=submit]")
        .await;
    browser
        .wait_for("document.querySelector('.field-error') !== null", 15)
        .await;
    assert_eq!(
        browser.eval("location.pathname").await,
        "/settings/servers",
        "a refused form is at the page's own address, not at the one it posted to"
    );
    browser
        .assert_clean_but("the address after a button", &["status of 422"])
        .await;
}

#[tokio::test]
async fn on_a_phone_the_server_table_of_system_is_cards_and_a_path_does_not_break_inside_a_word() {
    let Some(browser) = Browser::start(390, 844, "light").await else {
        return;
    };
    let stack = stack("settings-browser-system-phone", false, "").await;
    let visit = Visit::of(&stack).await;
    let url = base(&stack);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/system/status")).await;
    assert_eq!(
        browser
            .eval("getComputedStyle(document.querySelector('.stats tbody tr')).display")
            .await,
        "block",
        "a server is a card"
    );
    assert_eq!(
        browser
            .eval("getComputedStyle(document.querySelector('.stats thead')).display")
            .await,
        "none"
    );
    assert_eq!(
        browser
            .eval("getComputedStyle(document.querySelector('.stats .col-extra')).display")
            .await,
        "none",
        "week and month are left out on a phone"
    );
    assert_eq!(
        browser
            .eval("document.documentElement.scrollWidth <= window.innerWidth")
            .await,
        true
    );
    browser.assert_clean("System on a phone").await;
}

#[tokio::test]
async fn setup_servers_apps_and_system_are_photographed_wide_and_on_a_phone_in_both_schemes() {
    use support::serve::{Opts, Serve};
    for (scheme, width, height, mobile) in [
        ("light", 1280, 1400, false),
        ("dark", 1280, 1400, false),
        ("light", 390, 2200, true),
        ("dark", 390, 2200, true),
    ] {
        let Some(browser) = Browser::start(width, height, scheme).await else {
            return;
        };
        if mobile {
            browser
                .call(json!({"cmd": "viewport", "width": width, "height": height, "mobile": true}))
                .await;
        }
        let setup = Serve::start(&format!("photos-setup-{scheme}-{width}"), Opts::default()).await;
        let url = format!("http://{}", setup.addr);
        browser.goto(&format!("{url}/setup")).await;
        browser
            .call(json!({"cmd": "screenshot", "path": evidence().join(format!("setup-{width}-{scheme}.png"))}))
            .await;
        browser.assert_clean("setup").await;

        let closed = support::ClosedPort::new();
        let dead = closed.url();
        let extra = format!(
            "[[server]]\nname = \"Primary\"\nhost = \"nothing.invalid\"\nport = 563\ntls = true\nconnections = 2\n\n[[app]]\nname = \"sonarr\"\nkind = \"sonarr\"\nurl = \"{dead}\"\napi_key = \"0123456789abcdef0123456789abcdef\"\nfusenet_url = \"http://fusenet:7272\"\ncategory = \"tv\"\n"
        );
        let stack = stack(&format!("photos-l4b-{scheme}-{width}"), false, &extra).await;
        let visit = Visit::of(&stack).await;
        let url = base(&stack);
        browser.sign_in(&url, &visit.session).await;
        let sync = Visit::another(&stack, "/settings/apps").await;
        let _ = sync;
        browser.goto(&format!("{url}/settings/apps")).await;
        browser
            .eval("document.querySelector('#app-0 button[data-act=sync]').click(); true")
            .await;
        browser
            .wait_for(
                "document.querySelector('#app-0 [data-f=sync]') !== null",
                30,
            )
            .await;
        browser
            .wait_for(
                "(async () => { const r = await fetch('/settings/servers'); return (await r.text()).includes('does not resolve'); })()",
                30,
            )
            .await;
        for (name, path) in [
            ("servers", "/settings/servers"),
            ("apps", "/settings/apps"),
            ("system", "/system/status"),
        ] {
            browser.goto(&format!("{url}{path}")).await;
            browser
                .call(json!({"cmd": "screenshot", "path": evidence().join(format!("{name}-{width}-{scheme}.png"))}))
                .await;
            browser.assert_clean(name).await;
        }
    }
}

/// The left edge, top and bottom of the first element that matches, and its text.
async fn place(browser: &Browser, selector: &str) -> (f64, f64, f64, String) {
    let found = browser
        .eval(&format!(
            "(() => {{ const e = document.querySelector({selector:?}); const r = e.getBoundingClientRect(); \
             return JSON.stringify([r.left, r.top, r.bottom, e.innerText.trim()]); }})()"
        ))
        .await;
    serde_json::from_str(found.as_str().unwrap()).unwrap()
}

#[tokio::test]
async fn every_list_opens_from_above_its_rows_and_edit_stays_where_it_is_with_its_form_under_the_row()
 {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let app = "[[app]]\nname = \"Sonarr\"\nkind = \"sonarr\"\nurl = \"http://127.0.0.1:9\"\napi_key = \"0123456789abcdef0123456789abcdef\"\nfusenet_url = \"http://fusenet:7272\"\ncategory = \"tv\"\nsync = \"off\"\n";
    let mut stack = stack("settings-browser-rows", false, app).await;
    let visit = Visit::of(&stack).await;
    let url = base(&stack);
    browser.sign_in(&url, &visit.session).await;

    for (page, list, opener, said, row, actions) in [
        (
            "servers",
            "#servers",
            "#server-new > summary",
            "Add server",
            "#server-0",
            &["Test", "Edit", "Turn off"][..],
        ),
        (
            "categories",
            "#categories",
            "#category-new > summary",
            "Add category",
            "#category-0",
            &["Edit"][..],
        ),
        (
            "apps",
            "#apps",
            "#app-new > summary",
            "Connect app",
            "#app-0",
            &["Sync now", "Test", "Edit"][..],
        ),
    ] {
        browser.goto(&format!("{url}/settings/{page}")).await;
        let (open_left, open_top, _, open_text) = place(&browser, opener).await;
        let (list_left, list_top, _, _) = place(&browser, list).await;
        assert_eq!(open_text, said, "{page}");
        assert!(open_top < list_top, "{page}: the opener is above the list");
        assert!((open_left - list_left).abs() < 1.0, "{page}: on the left");

        let buttons = browser
            .eval(&format!(
                "JSON.stringify(Array.from(document.querySelectorAll('{row} .item-actions > button, {row} .item-actions > form > button, {row} .item-actions > details > summary')) \
                 .map((e) => [e.getBoundingClientRect().left, e.innerText.replace(/\\s+/g, ' ').trim()]) \
                 .sort((a, b) => a[0] - b[0]).map((b) => b[1]))"
            ))
            .await;
        let buttons: Vec<String> = serde_json::from_str(buttons.as_str().unwrap()).unwrap();
        assert_eq!(
            buttons
                .iter()
                .map(|label| actions
                    .iter()
                    .find(|action| label.starts_with(*action))
                    .copied()
                    .unwrap_or(label.as_str()))
                .collect::<Vec<_>>(),
            actions,
            "{page}: one group, in D14's order: {buttons:?}"
        );

        let summary = format!("{row} .item-edit-box > summary");
        let (left, top, _, text) = place(&browser, &summary).await;
        assert!(text.starts_with("Edit"), "{page}: {text}");
        browser.click(&summary).await;
        let (left_open, top_open, bottom_open, text_open) = place(&browser, &summary).await;
        assert!(text_open.starts_with("Close"), "{page}: {text_open}");
        assert!(
            (left - left_open).abs() < 1.0 && (top - top_open).abs() < 1.0,
            "{page}: Edit stays where it was when it opens: {left},{top} then {left_open},{top_open}"
        );
        let form = format!("{row} .item-edit-box form");
        let (form_left, form_top, _, _) = place(&browser, &form).await;
        let (row_left, _, _, _) = place(&browser, row).await;
        assert!(form_top > bottom_open, "{page}: the form is under the row");
        assert!(
            (form_left - row_left).abs() < 1.0,
            "{page}: the form starts at the row's left edge"
        );
        browser.press("Escape").await;
        assert_eq!(
            browser
                .eval(&format!(
                    "document.querySelector('{row} .item-edit-box').open"
                ))
                .await,
            false,
            "{page}: Escape closes it"
        );
    }
    browser.assert_clean("the list rows").await;

    browser.goto(&format!("{url}/settings/servers")).await;
    browser.click("#server-0 [data-act=test]").await;
    let tested = browser
        .wait_for(
            "document.querySelector('#server-0 .item-result')?.textContent.trim()",
            30,
        )
        .await;
    assert!(
        tested
            .as_str()
            .unwrap()
            .starts_with("Connected and logged in"),
        "the row's Test tests the saved server and says so in the row: {tested}"
    );
    assert_eq!(
        browser
            .eval("document.querySelector('#server-0 .item-edit-box').open")
            .await,
        false,
        "the form stays shut"
    );
    browser.click("#server-0 [data-act=toggle]").await;
    browser
        .wait_for(
            "document.querySelector('#server-0 [data-act=toggle]')?.textContent.trim().startsWith('Turn on')",
            15,
        )
        .await;
    assert_eq!(
        browser.eval("location.search").await,
        "",
        "the row was swapped in place"
    );
    browser.click("#server-0 [data-act=toggle]").await;
    browser
        .wait_for(
            "document.querySelector('#server-0 [data-act=toggle]')?.textContent.trim().startsWith('Turn off')",
            15,
        )
        .await;
    browser.assert_clean("Test and Turn off on a row").await;
    stack.serve.stop().await;
    browser.click("#server-0 [data-act=toggle]").await;
    browser
        .wait_for("document.getElementById('offline').hidden === false", 30)
        .await;
    assert_eq!(
        browser.eval("location.pathname").await,
        "/settings/servers",
        "a Turn off that cannot reach fusenet leaves the page where it is"
    );
}

/// The field `id` as a Test that failed on it leaves it: the sentence under it and what names it,
/// whether it is marked, and whether it has the focus.
pub(crate) fn marked(id: &str) -> String {
    format!(
        "(() => {{ const f = document.getElementById('{id}'); \
           const note = f.parentElement.querySelector('.field-error'); \
           const red = getComputedStyle(f).borderTopColor === getComputedStyle(note ?? f).color; \
           return [note?.textContent ?? '', note?.id === f.getAttribute('aria-describedby'), \
             f.getAttribute('aria-invalid') === 'true' && red, document.activeElement === f]; }})()"
    )
}

/// flows-01: the page said so in the result only, where the page without a script marks the field.
#[tokio::test]
async fn a_test_that_finds_the_login_missing_marks_the_user_name_until_the_next_one() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let stack = stack("settings-browser-test-login", false, "").await;
    let open = fusenet_testserver::TestServer::start(fusenet_testserver::ServerConfig::new(
        support::files_source(&[("a.bin", 1_000)], 1_000),
    ))
    .await
    .unwrap();
    let visit = Visit::of(&stack).await;
    let url = base(&stack);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/settings/servers")).await;
    browser.click("#server-new > summary").await;
    browser
        .eval("window.__answers = 0; document.body.addEventListener('htmx:afterSettle', () => { window.__answers += 1; }); true")
        .await;
    let ask = async |port: u16| {
        browser
            .eval(&format!(
                "document.getElementById('snew-host').value = '127.0.0.1'; \
                 document.getElementById('snew-port').value = '{port}'; \
                 document.getElementById('snew-tls').checked = false; true"
            ))
            .await;
        browser
            .click("#form-server-new [formaction$='/test']")
            .await;
    };
    let marked = marked("snew-username");
    for answers in 1..=2 {
        ask(stack.news.addr().port()).await;
        browser
            .wait_for(&format!("window.__answers === {answers}"), 15)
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
        assert_eq!(
            browser
                .eval("[document.querySelectorAll('#form-server-new .field-error').length, document.getElementById('test-snew').innerText, document.getElementById('snew-host').value]")
                .await,
            json!([1, "", "127.0.0.1"]),
            "it is said once, and nothing that was typed is lost"
        );
    }

    ask(open.addr().port()).await;
    browser
        .wait_for(
            "document.getElementById('test-snew').innerText.startsWith('Connected (')",
            15,
        )
        .await;
    let after = browser.eval(&marked).await;
    assert_eq!((&after[0], &after[2]), (&json!(""), &json!(false)));
    browser.assert_clean("a Test with no login").await;
}

#[tokio::test]
async fn a_rows_test_tests_the_saved_server_and_leaves_what_was_typed_in_its_form() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let stack = stack("settings-browser-row-test-saved", false, "").await;
    let visit = Visit::of(&stack).await;
    let url = base(&stack);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/settings/servers")).await;
    browser.click("#server-0 .item-edit-box > summary").await;
    browser
        .eval("(() => { const form = document.getElementById('form-server-0'); form.querySelector('[name=host]').value = 'typed.invalid'; form.querySelector('[name=port]').value = '9'; return true; })()")
        .await;
    browser.click("#server-0 [data-act=test]").await;
    let tested = browser
        .wait_for(
            "document.querySelector('#server-0 .item-result')?.textContent.trim()",
            30,
        )
        .await;
    assert!(
        tested
            .as_str()
            .unwrap()
            .starts_with("Connected and logged in"),
        "the row's Test tests the saved server, not what the form holds: {tested}"
    );
    assert_eq!(
        browser
            .eval("document.querySelector('#server-0 .item-edit-box').open")
            .await,
        true,
        "the form stays open"
    );
    assert_eq!(
        browser
            .eval("[document.querySelector('#form-server-0 [name=host]').value, document.querySelector('#form-server-0 [name=port]').value].join(' ')")
            .await,
        "typed.invalid 9",
        "what was typed is still there"
    );
    browser
        .assert_clean("a row's Test with its form open")
        .await;
}

#[tokio::test]
async fn a_refused_reload_says_why_in_a_notice_on_the_page_that_asked() {
    const UNSET: &str = "FUSENET_TEST_RELOAD_NEVER_SET";
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let stack = stack("settings-browser-reload-refused", false, "").await;
    let visit = Visit::of(&stack).await;
    let url = base(&stack);
    browser.sign_in(&url, &visit.session).await;

    let text = std::fs::read_to_string(&stack.serve.config).unwrap();
    let moved: Vec<String> = text
        .lines()
        .map(|line| {
            if line.starts_with("password = ") {
                format!("password_env = \"{UNSET}\"")
            } else {
                line.to_owned()
            }
        })
        .collect();
    assert_eq!(
        moved.iter().filter(|line| line.contains(UNSET)).count(),
        1,
        "{text}"
    );
    std::fs::write(&stack.serve.config, moved.join("\n") + "\n").unwrap();
    let said = format!(
        "Not reloaded: the environment variable {UNSET} is not set. Set it and restart fusenet, or put the value back in config.toml."
    );

    for page in ["/settings/servers", "/system/status"] {
        browser.goto(&format!("{url}{page}")).await;
        browser.click("form[action*='/reload'] button").await;
        browser
            .wait_for("!document.getElementById('notice').hidden", 15)
            .await;
        assert_eq!(
            browser
                .eval("document.getElementById('notice-text').textContent")
                .await,
            said.as_str(),
            "{page}"
        );
        assert_eq!(browser.eval("location.pathname").await, page);
        assert!(
            browser
                .eval("document.querySelector(\"form[action*='/reload'] button\") !== null")
                .await
                .as_bool()
                .unwrap(),
            "{page}: the file still differs from what runs, so Reload config stays"
        );
    }
    browser
        .assert_clean_but("a refused reload", &["status of 422", "Error Code 422"])
        .await;
}

/// What has the focus: its id, or its words when it has none.
const FOCUSED: &str = "(document.activeElement.id || document.activeElement.textContent.trim().replace(/\\s+/g, ' '))";

/// The rows whose Edit is open.
const OPENED: &str = "[...document.querySelectorAll('.item-edit-box[open]')].map((e) => e.closest('.item').id).join()";

/// The answer of an indexer that does not take the key.
fn key_refused() -> IndexerFaults {
    IndexerFaults {
        error: Some(ErrorReply {
            status: 200,
            code: 100,
            description: "Incorrect user credentials".to_owned(),
        }),
        ..IndexerFaults::default()
    }
}

#[tokio::test]
async fn a_link_that_names_a_row_opens_its_form_at_the_field_that_fails() {
    let Some(browser) = Browser::start(390, 844, "light").await else {
        return;
    };
    let closed = support::ClosedPort::new();
    let news = support::another_server(
        &support::files_source(&[("a.bin", 1000)], 500),
        fusenet_testserver::Faults::default(),
    )
    .await;
    let fleet = Fleet::start_with(
        "settings-browser-named",
        vec![
            Spec::new(1, "Alpha", 1001).faults(key_refused()),
            Spec::new(2, "Beta", 1002),
        ],
        Make {
            downloads: format!(
                "\n[[server]]\nname = \"gone\"\nhost = \"127.0.0.1\"\nport = {}\ntls = false\n\
                 \n[[server]]\nname = \"locked\"\nhost = \"127.0.0.1\"\nport = {}\ntls = false\nusername = \"nobody\"\npassword = \"wrong\"\n\
                 \n[[app]]\nname = \"Sonarr\"\nkind = \"sonarr\"\nurl = \"{}\"\napi_key = \"0123456789abcdef0123456789abcdef\"\nfusenet_url = \"http://fusenet:7272\"\ncategory = \"tv\"\nsync = \"off\"\n",
                closed.port,
                news.addr().port(),
                closed.url(),
            ),
            ..Make::default()
        },
    )
    .await;
    let stack = &fleet.stack;
    set_password(stack);
    let visit = Visit::of(stack).await;
    let url = base(stack);
    browser.sign_in(&url, &visit.session).await;
    for (row, was) in [("servers/0", "gone"), ("servers/1", "locked")] {
        let tested = stack
            .serve
            .send(
                &visit
                    .htmx(stack, &format!("/settings/{row}/test"))
                    .form(&[("was", was), ("where", "row")]),
            )
            .await;
        assert_eq!(tested.status, 200, "{}", tested.text());
    }
    let go = async |path: &str| {
        browser.goto("about:blank").await;
        browser.goto(&format!("{url}{path}")).await;
    };

    for (path, field) in [
        ("/settings/servers#server-0", "s0-host"),
        ("/settings/servers#server-1", "s1-password"),
        ("/settings/indexers#indexer-1", "key-1"),
    ] {
        go(path).await;
        browser
            .wait_for(&format!("{FOCUSED} === {field:?}"), 15)
            .await;
        let row = path.split('#').nth(1).unwrap();
        assert_eq!(browser.eval(OPENED).await, row, "{path}: that form only");
        assert_eq!(
            browser
                .eval("(() => { const r = document.activeElement.getBoundingClientRect(); const nav = document.querySelector('.nav').getBoundingClientRect(); return r.top >= 0 && r.bottom <= nav.top; })()")
                .await,
            true,
            "{path}: and the field is on the screen"
        );
    }
    assert_eq!(
        browser
            .eval("(() => { const f = document.activeElement; return f.selectionEnd - f.selectionStart === f.value.length && f.value !== ''; })()")
            .await,
        true,
        "the mask is selected, so what is typed or pasted takes its place"
    );

    // A row with nothing wrong opens at its own button.
    for (path, words) in [
        ("/settings/servers#server-2", "Close news"),
        ("/settings/indexers#indexer-2", "Close Fake 2"),
        ("/settings/apps#app-0", "Close Sonarr"),
    ] {
        go(path).await;
        browser
            .wait_for(&format!("{FOCUSED}.endsWith({words:?})"), 15)
            .await;
    }

    // From where a person meets it: the note of a search, and System's list.
    go("/search?q=Alpha").await;
    browser.click("#search-notes li a").await;
    browser
        .wait_for(&format!("{FOCUSED} === 'key-1'"), 15)
        .await;
    go("/system/status").await;
    let link = "[...document.querySelectorAll('.notices a')].find((a) => a.getAttribute('href').includes('/settings/indexers'))";
    browser.eval(&format!("{link}.click(); true")).await;
    browser
        .wait_for(&format!("{FOCUSED} === 'key-1'"), 15)
        .await;

    // What was saved is a row that is named too, and its form stays shut, after a reload as well.
    go("/settings/servers").await;
    browser.click("#server-2 .item-edit-box > summary").await;
    browser
        .eval("document.querySelector('#server-2 form[action$=\"/save\"]').requestSubmit(); true")
        .await;
    browser
        .wait_for("document.querySelector('[data-done]') !== null", 15)
        .await;
    assert_eq!(browser.eval(OPENED).await, "");
    browser
        .eval("window.__before = true; location.reload(); true")
        .await;
    browser
        .wait_for(
            "!window.__before && document.readyState === 'complete' && document.querySelector('#server-2:target') !== null",
            15,
        )
        .await;
    assert_eq!(browser.eval(OPENED).await, "");
    go("/settings/apps").await;
    browser.click("#app-0 [data-act=test]").await;
    browser
        .wait_for(
            "document.querySelector('#app-0 [data-f=test]') !== null",
            15,
        )
        .await;
    assert_eq!(browser.eval(OPENED).await, "", "nor does Test open it");
    browser.assert_clean("the links that name a row").await;
}

/// The page of an indexer nobody has tested, opened by a link that names it. The page tests it and
/// draws its row again with the answer, which waits for `answers`.
struct Late {
    fleet: Fleet,
    browser: Browser,
}

impl Late {
    async fn start(name: &str) -> Option<Self> {
        let browser = Browser::start(1280, 900, "light").await?;
        let fleet = Fleet::start(name, vec![Spec::new(1, "Alpha", 1001)]).await;
        set_password(&fleet.stack);
        let visit = Visit::of(&fleet.stack).await;
        let url = base(&fleet.stack);
        browser.sign_in(&url, &visit.session).await;
        fleet.indexer(1).set_faults(IndexerFaults {
            hold_api: true,
            ..IndexerFaults::default()
        });
        browser
            .goto(&format!("{url}/settings/indexers#indexer-1"))
            .await;
        browser
            .wait_for(&format!("{OPENED} === 'indexer-1'"), 15)
            .await;
        browser
            .eval("document.body.addEventListener('htmx:load', (event) => { if (event.target.id === 'indexer-1') window.__drawn = true; }); true")
            .await;
        Some(Self { fleet, browser })
    }

    /// The indexer answers that it does not take the key, and the row is drawn again.
    async fn answers(&self) {
        assert_eq!(
            self.browser
                .eval("document.querySelector('#indexer-1[hx-trigger]') !== null")
                .await,
            true,
            "its test has not answered"
        );
        self.fleet.indexer(1).set_faults(key_refused());
        self.browser.wait_for("window.__drawn", 15).await;
        assert_eq!(
            self.browser
                .eval("document.querySelector('#indexer-1 [data-f=status]').textContent")
                .await,
            "Key refused"
        );
    }
}

#[tokio::test]
async fn a_named_row_drawn_again_with_what_its_test_found_goes_to_the_field_that_fails() {
    let Some(late) = Late::start("settings-browser-named-late").await else {
        return;
    };
    late.answers().await;
    assert_eq!(late.browser.eval(FOCUSED).await, "key-1");
    assert_eq!(late.browser.eval(OPENED).await, "indexer-1");
    late.browser.assert_clean("a row drawn late").await;
}

#[tokio::test]
async fn a_named_row_drawn_again_keeps_what_a_person_is_typing_in_it_and_the_focus() {
    let Some(late) = Late::start("settings-browser-named-typing").await else {
        return;
    };
    late.browser
        .eval(
            "(() => { const box = document.querySelector('#indexer-1 [name=allow_private]'); box.checked = !box.checked; window.__box = box.checked; \
             document.getElementById('unit-1').value = 'hour'; \
             const f = document.getElementById('name-1'); f.focus(); f.value = 'Half a na'; return true; })()",
        )
        .await;
    late.answers().await;
    assert_eq!(late.browser.eval(FOCUSED).await, "name-1");
    assert_eq!(
        late.browser
            .eval("[document.activeElement.value, document.getElementById('unit-1').value, document.querySelector('#indexer-1 [name=allow_private]').checked === window.__box].join()")
            .await,
        "Half a na,hour,true"
    );
    assert_eq!(late.browser.eval(OPENED).await, "indexer-1");
    late.browser.assert_clean("typing in the row").await;
}

#[tokio::test]
async fn a_named_row_drawn_again_leaves_the_focus_and_the_page_where_a_person_types_in_another_form()
 {
    let Some(late) = Late::start("settings-browser-named-elsewhere").await else {
        return;
    };
    late.browser.click("#indexer-new > summary").await;
    late.browser
        .eval("(() => { const f = document.getElementById('add-key'); f.focus(); f.value = 'half-a-ke'; window.__at = scrollY; return true; })()")
        .await;
    late.answers().await;
    assert_eq!(late.browser.eval(FOCUSED).await, "add-key");
    assert_eq!(
        late.browser.eval("document.activeElement.value").await,
        "half-a-ke"
    );
    assert_eq!(
        late.browser
            .eval("Math.abs(scrollY - window.__at) <= 2")
            .await,
        true,
        "nor does the page scroll away"
    );
    late.browser.assert_clean("typing in another form").await;
}

#[tokio::test]
async fn on_a_phone_a_list_of_settings_starts_near_the_top_and_a_row_with_nothing_wrong_is_short() {
    let Some(browser) = Browser::start(390, 844, "light").await else {
        return;
    };
    let fleet = Fleet::start_with(
        "settings-browser-phone-rows",
        vec![Spec::new(1, "Alpha", 1001), Spec::new(2, "Beta", 1002)],
        Make {
            downloads: "\n[[app]]\nname = \"Sonarr\"\nkind = \"sonarr\"\nurl = \"http://sonarr.local:8989\"\napi_key = \"0123456789abcdef0123456789abcdef\"\nfusenet_url = \"http://fusenet:7272\"\ncategory = \"tv\"\nsync = \"off\"\n".to_owned(),
            ..Make::default()
        },
    )
    .await;
    set_password(&fleet.stack);
    let visit = Visit::of(&fleet.stack).await;
    let url = base(&fleet.stack);
    browser.sign_in(&url, &visit.session).await;
    browser
        .call(json!({"cmd": "viewport", "width": 390, "height": 844, "mobile": true}))
        .await;
    for (page, ready) in [
        ("servers", "true"),
        (
            "indexers",
            "[1, 2].every((id) => document.querySelector(`#indexer-${id} [data-f=status]`).textContent === 'Working')",
        ),
        ("categories", "true"),
        ("apps", "true"),
    ] {
        browser.goto(&format!("{url}/settings/{page}")).await;
        browser.wait_for(ready, 15).await;
        let seen = browser
            .eval(
                "(() => { const rows = Array.from(document.querySelectorAll('.items > .item')); \
                 const small = (e) => e.checkVisibility() && (e.getBoundingClientRect().height < 44 || e.getBoundingClientRect().width < 44); \
                 return { first: rows[0].getBoundingClientRect().top + scrollY, \
                   heights: rows.map((e) => e.getBoundingClientRect().height), \
                   small: rows.flatMap((row) => Array.from(row.querySelectorAll('button, summary'))).filter(small).length, \
                   wide: document.documentElement.scrollWidth > innerWidth }; })()",
            )
            .await;
        assert!(seen["first"].as_f64().unwrap() <= 300.0, "{page}: {seen}");
        assert_eq!(seen["wide"], false, "{page}: {seen}");
        assert_eq!(seen["small"], 0, "{page}: {seen}");
        for face in FACES {
            browser.face(face).await;
            browser.assert_on_screen(&format!("{page}: {face}")).await;
            let tall = browser
                .eval("Array.from(document.querySelectorAll('.items > .item'), (e) => e.getBoundingClientRect().height / parseFloat(getComputedStyle(document.documentElement).fontSize)).filter((rem) => rem > 6)")
                .await;
            // The folder of a category is as long as the test's own path, which takes lines of its own.
            assert!(
                page == "categories" || tall == json!([]),
                "{page}: {face}: {tall}"
            );
        }
        browser.face("own").await;
    }
    browser.assert_clean("a phone's lists").await;
}

#[tokio::test]
async fn navigation_and_common_actions_can_use_spanish_per_url_base_without_changing_user_text() {
    let Some(browser) = Browser::start(390, 844, "dark").await else {
        return;
    };
    let serve = Serve::start(
        "settings-language",
        Opts {
            config: Some(config_text(
                "url_base = \"/desk\"\n[[category]]\nname = 'Pause'\n",
            )),
            password: Some(PASSWORD),
            ..Opts::default()
        },
    )
    .await;
    let origin = format!("http://{}", serve.addr);
    let login = Req::post("/desk/login")
        .header("Origin", &origin)
        .form(&[("password", PASSWORD)]);
    let session = serve.send(&login).await.session_cookie().unwrap();
    let page = serve
        .send(&Req::get("/desk/settings/servers").cookie(&session))
        .await
        .text();
    assert!(
        page.contains("id=\"interface-language\""),
        "the language choice is in Settings"
    );
    assert!(
        page.contains(">Home<") && page.contains("id=\"language-choice\" hidden"),
        "no script keeps English"
    );
    browser.sign_in(&origin, &session).await;
    let settings = format!("{origin}/desk/settings/servers");
    browser.goto(&settings).await;
    assert_eq!(
        browser
            .eval("document.querySelector('#interface-language').value")
            .await,
        "en"
    );
    enter(&browser, "#interface-language", "es", "change").await;
    assert_eq!(texts(&browser, "#nav a").await[0], "Inicio");
    assert_eq!(texts(&browser, ".tabs a").await[0], "Servidores");
    assert_eq!(texts(&browser, ".logout button").await, ["Cerrar sesión"]);
    assert_eq!(
        browser
            .eval("document.querySelector('#nav a').getAttribute('href')")
            .await,
        "/desk/"
    );
    browser
        .goto(&format!("{origin}/desk/settings/downloads"))
        .await;
    for face in FACES {
        browser.face(face).await;
        assert_eq!(texts(&browser, "#nav a").await[1], "Cola");
        assert!(
            texts(&browser, "main button")
                .await
                .iter()
                .any(|word| word == "Guardar")
        );
        for width in [320, 854, 980, 390] {
            browser
                .call(json!({"cmd": "viewport", "width": width, "height": 844, "mobile": true}))
                .await;
            let fits = browser
                .eval(
                    r#"(() => {
                const logout = document.querySelector('.logout button').getBoundingClientRect();
                const rail = document.querySelector('.rail').getBoundingClientRect();
                const schedule = document.querySelector('#automation button');
                return [document.documentElement.scrollWidth <= innerWidth + 1,
                        logout.left >= rail.left && logout.right <= rail.right,
                        schedule.scrollWidth <= schedule.clientWidth + 1];
            })()"#,
                )
                .await;
            assert_eq!(fits, json!([true, true, true]), "{face} at {width}");
        }
    }
    browser.click("#automation button:not([formaction])").await;
    // HTMX inserts the button before its load event translates the controls.
    browser
        .wait_for(
            "document.querySelector('[data-backup-now]')?.lang === 'es'",
            15,
        )
        .await;
    assert_eq!(
        texts(&browser, "[data-backup-now]").await,
        ["Crear copia ahora"]
    );
    assert_eq!(
        texts(&browser, "a[href='/desk/settings/downloads/backups']").await,
        ["Ver copias de seguridad"]
    );
    browser.goto(&format!("{origin}/desk/system/library")).await;
    assert_eq!(
        texts(&browser, ".tabs a[aria-current=page]").await,
        ["Estado de la biblioteca"]
    );
    assert_eq!(
        texts(&browser, ".tabs a[href='/desk/system/storage']").await,
        ["Almacenamiento"]
    );
    browser.eval("htmx.ajax('GET', '/desk/queue', {target:'#nav', select:'#nav', swap:'outerHTML'}); true").await;
    browser
        .wait_for(
            "document.querySelector('#nav a[aria-current=page]')?.textContent.trim() === 'Cola'",
            15,
        )
        .await;
    browser.goto(&format!("{origin}/desk/queue")).await;
    assert_eq!(
        texts(&browser, "button[data-bulk=category][data-value=Pause]").await,
        ["Pause"]
    );
    assert_eq!(texts(&browser, "button[data-bulk=pause]").await, ["Pausar"]);
    assert_eq!(
        texts(&browser, "#row-menu a[data-similar]").await,
        ["Buscar similares"]
    );
    browser.goto(&format!("{origin}/settings/servers")).await;
    assert_eq!(
        texts(&browser, "#nav a").await[0],
        "Home",
        "the unprefixed site has its own preference"
    );
    browser.goto(&settings).await;
    assert_eq!(
        browser
            .eval("document.querySelector('#interface-language').value")
            .await,
        "es"
    );
    enter(&browser, "#interface-language", "en", "change").await;
    assert_eq!(texts(&browser, "#nav a").await[0], "Home");
    browser
        .eval("localStorage.setItem('fusenet.language:/desk', 'obsolete')")
        .await;
    browser.goto(&settings).await;
    assert_eq!(texts(&browser, "#nav a").await[0], "Home");
    browser.assert_clean("language preference").await;
}
