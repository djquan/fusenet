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

use serde_json::{Value, json};
use support::browser::Browser;
use support::stack::Stack;
use support::ui::{PASSWORD, Visit, stack};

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
    let titles = texts(&browser, "#servers .panel-head h3").await;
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
    let titles = texts(&browser, "#categories .panel-head h3").await;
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

    // Delete asks first (the driver says yes), and htmx is sent on by the answer.
    browser.click("#server-0 button[hx-post$='/delete']").await;
    browser
        .wait_for(
            "document.querySelectorAll('#servers .panel').length === 0",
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
