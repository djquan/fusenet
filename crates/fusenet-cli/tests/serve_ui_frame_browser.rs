//! The frame every page shares, in a real browser: the confirmation dialog, the notices, the busy
//! buttons, the banner for a server that does not answer, the width of a page, the colours that
//! have to be readable, and a time in the visitor's words. Headless Chrome against the real
//! `fusenet serve`.
//!
//! Each test photographs what it proved into `target/verify-evidence/ux-l1/`, in the light and
//! the dark scheme on a desktop and on a phone, for a person to look at.
//!
//! A machine with no Chrome or no Node 22 skips them with a message, and `FUSENET_REQUIRE_BROWSER`
//! turns that into a failure (CI sets it).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::path::PathBuf;
use std::time::Duration;

use fusenet_testserver::IndexerFaults;
use serde_json::{Value, json};
use support::browser::Browser;
use support::fleet::{Fleet, Spec};
use support::sab::nzb;
use support::serve::Req;
use support::stack::{Make, Stack};
use support::ui::{Visit, set_password};

/// Where the photographs go: `target/verify-evidence/ux-l1/`, beside the journeys'.
fn evidence() -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/verify-evidence/ux-l1");
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The page as it is, in the light and the dark scheme at a desktop's size and a phone's, named
/// `{name}-{scheme}-{size}.png`. The window ends as it began.
async fn photograph(browser: &Browser, name: &str, width: u32, height: u32) {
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
        // The buttons fade their colours over a tenth of a second when the scheme changes.
        tokio::time::sleep(Duration::from_millis(400)).await;
        browser
            .call(json!({"cmd": "screenshot", "path": evidence().join(format!("{name}-{scheme}-{size}.png"))}))
            .await;
    }
    browser
        .call(json!({"cmd": "scheme", "value": "light"}))
        .await;
    browser
        .call(json!({"cmd": "viewport", "width": width, "height": height, "mobile": false}))
        .await;
}

/// A fleet of two indexers on a stack with no news server, so that a job waits, and a visit.
async fn fleet(name: &str) -> (Fleet, Visit, String) {
    let fleet = Fleet::start_with(
        name,
        vec![Spec::new(1, "Alpha", 1001), Spec::new(2, "Beta", 1002)],
        Make {
            no_server: true,
            ..Make::default()
        },
    )
    .await;
    set_password(&fleet.stack);
    let visit = Visit::of(&fleet.stack).await;
    let url = format!("http://{}", fleet.stack.serve.addr);
    (fleet, visit, url)
}

fn element(selector: &str) -> String {
    format!(
        "document.querySelector({})",
        serde_json::to_string(selector).unwrap()
    )
}

#[tokio::test]
async fn a_question_that_another_replaces_is_answered_no_and_the_yes_to_the_second_acts_for_it_alone()
 {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let (fleet, visit, url) = fleet("frame-confirm-replaced").await;
    let stack = &fleet.stack;
    let first = stack
        .add_nzb("First.Asked.S01E01", &nzb("first", None), "")
        .await;
    let second = stack
        .add_nzb("Second.Asked.S01E02", &nzb("second", None), "")
        .await;
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/queue")).await;
    browser
        .wait_for(
            &format!("document.getElementById('job-{second}') !== null"),
            15,
        )
        .await;
    browser
        .click(&format!("#job-{first} button[data-menu]"))
        .await;
    browser.click("#row-menu button[data-act='delete']").await;
    assert!(browser.question().await.contains("First.Asked"));
    // A second question while the first is open (a script's click, as the page behind the dialog
    // takes none): it replaces the first, whose answer is no.
    browser
        .eval(&format!(
            "document.querySelector('#job-{second} button[data-menu]').click(); document.querySelector('#row-menu button[data-act=\"delete\"]').click(); true"
        ))
        .await;
    assert!(browser.question().await.contains("Second.Asked"));
    browser.confirm().await;
    browser
        .wait_for(
            &format!("document.getElementById('job-{second}') === null"),
            15,
        )
        .await;
    assert!(
        stack.find(&second).await.is_none(),
        "Yes deletes the second"
    );
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(
        stack.find(&first).await.is_some(),
        "the first was never answered yes: it stays"
    );
    assert_eq!(
        browser
            .eval(&format!("document.getElementById('job-{first}') !== null"))
            .await,
        true,
        "and so does its row"
    );
    browser.assert_clean("a replaced question").await;
}

#[tokio::test]
async fn a_button_that_deletes_asks_in_the_pages_own_dialog_and_no_keeps_what_it_would_delete() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let (fleet, visit, url) = fleet("frame-confirm").await;
    let stack = &fleet.stack;
    let job = stack
        .add_nzb("Keep.Me.S01E01", &nzb("keep", None), "")
        .await;
    browser.sign_in(&url, &visit.session).await;

    // A button of a row menu with a question of its own (data-confirm).
    browser.goto(&format!("{url}/queue")).await;
    browser
        .wait_for(
            &format!("document.getElementById('job-{job}') !== null"),
            15,
        )
        .await;
    browser
        .click(&format!("#job-{job} button[data-menu]"))
        .await;
    let label = browser
        .eval("document.querySelector('#row-menu button[data-act=\"delete\"]').textContent.trim()")
        .await;
    browser.click("#row-menu button[data-act='delete']").await;
    let question = browser.question().await;
    assert!(!question.trim().is_empty(), "the dialog asks something");
    assert_eq!(
        question,
        browser
            .eval("document.querySelector('#row-menu button[data-act=\"delete\"]').dataset.confirm")
            .await
            .as_str()
            .unwrap()
            .replace("{name}", "Keep.Me.S01E01"),
        "it asks what the button says, with the job's name in it"
    );
    let yes = browser
        .eval("JSON.stringify({ text: document.getElementById('confirm-yes').textContent, bg: getComputedStyle(document.getElementById('confirm-yes')).backgroundColor, modal: document.getElementById('confirm').matches(':modal') })")
        .await;
    let yes: Value = serde_json::from_str(yes.as_str().unwrap()).unwrap();
    assert_eq!(
        yes["text"].as_str().unwrap(),
        label.as_str().unwrap().trim_end_matches('…'),
        "the yes button says the verb of the button that asked: {yes}"
    );
    assert_eq!(yes["bg"], "rgb(180, 35, 24)", "and it is red: {yes}");
    assert_eq!(yes["modal"], true, "the page behind it waits: {yes}");
    assert_eq!(
        browser.eval("document.activeElement.value").await,
        "no",
        "the focus starts on the safe answer"
    );
    photograph(&browser, "confirm", 1280, 800).await;

    browser.decline().await;
    assert!(
        stack.find(&job).await.is_some(),
        "No keeps the job in the queue"
    );
    assert_eq!(
        browser
            .eval(&format!("document.getElementById('job-{job}') !== null"))
            .await,
        true,
        "and its row on the page"
    );
    assert_eq!(
        browser
            .eval("document.getElementById('row-menu').hidden")
            .await,
        true,
        "the menu closed when it was used"
    );

    browser
        .click(&format!("#job-{job} button[data-menu]"))
        .await;
    browser.click("#row-menu button[data-act='delete']").await;
    browser.confirm().await;
    browser
        .wait_for(
            &format!("document.getElementById('job-{job}') === null"),
            15,
        )
        .await;
    assert!(stack.find(&job).await.is_none(), "Yes deletes it");

    // A button that htmx sends with a question of its own (hx-confirm).
    browser.goto(&format!("{url}/settings/indexers")).await;
    // The page tests each indexer as it opens and swaps the row with the answer: a click waits
    // for that, or it would land on a row that is about to be replaced.
    browser
        .wait_for(
            "document.querySelector('#indexer-1 [data-f=status]')?.textContent === 'Working'",
            20,
        )
        .await;
    browser.click("#indexer-1 [data-act=edit]").await;
    browser.click("#indexer-1 button[data-act=delete]").await;
    let question = browser.question().await;
    assert!(question.starts_with("Delete Fake 1?"), "{question}");
    browser.decline().await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        browser
            .eval("document.querySelector('#indexer-1') !== null")
            .await,
        true,
        "No sends nothing: the indexer is still listed"
    );
    assert!(
        std::fs::read_to_string(&stack.serve.config)
            .unwrap()
            .contains("Fake 1"),
        "and still in the file"
    );
    browser.click("#indexer-1 button[data-act=delete]").await;
    browser.confirm().await;
    browser
        .wait_for("document.querySelector('#indexer-1') === null", 15)
        .await;
    assert!(
        !std::fs::read_to_string(&stack.serve.config)
            .unwrap()
            .contains("Fake 1")
    );

    // A plain form that carries its question (data-confirm) posts only after Yes.
    browser
        .eval(
            "(() => { const token = JSON.parse(document.body.getAttribute('hx-headers'))['X-CSRF-Token']; \
             document.querySelector('main').insertAdjacentHTML('beforeend', \
             '<form id=\"ask\" method=\"post\" action=\"' + document.body.dataset.base + '/logout/everywhere\" data-confirm=\"Log out every browser, this one too?\">' + \
             '<input type=\"hidden\" name=\"csrf\" value=\"' + token + '\"><button type=\"submit\">Log out everywhere</button></form>'); return true; })()",
        )
        .await;
    browser.click("#ask button").await;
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
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        browser.eval("location.pathname").await,
        "/settings/indexers",
        "No leaves the form unsent"
    );
    assert!(
        fleet.stack.serve.send(&visit.get("/queue")).await.status == 200,
        "and the session stands"
    );
    browser.click("#ask button").await;
    browser.question().await;
    browser.click("#confirm button[value=yes]").await;
    browser.wait_for("location.pathname === '/login'", 15).await;
    assert_eq!(
        fleet.stack.serve.send(&visit.get("/queue")).await.status,
        303,
        "Yes posted it: every session ended"
    );
    browser
        .assert_clean_but("the dialog", &["status of 4"])
        .await;
}

#[tokio::test]
async fn an_error_notice_stays_until_it_is_closed_and_an_ok_notice_goes_by_itself() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let (fleet, visit, url) = fleet("frame-notice").await;
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/queue")).await;
    let state = "JSON.stringify({ hidden: document.getElementById('notice').hidden, kind: document.getElementById('notice').dataset.kind, text: document.getElementById('notice').textContent.trim() })";

    // A refused request says why, in red, and the notice stays.
    browser
        .eval("htmx.ajax('POST', document.body.dataset.base + '/queue/nothing-here/pause', { source: 'body', target: 'body', swap: 'none' }); true")
        .await;
    browser
        .wait_for("document.getElementById('notice').hidden === false", 15)
        .await;
    let error: Value = serde_json::from_str(browser.eval(state).await.as_str().unwrap()).unwrap();
    assert_eq!(error["kind"], "error", "{error}");
    assert!(!error["text"].as_str().unwrap().is_empty(), "{error}");
    let border = browser
        .eval("getComputedStyle(document.getElementById('notice')).borderTopColor")
        .await;
    assert_eq!(border, "rgb(180, 35, 24)", "red");
    photograph(&browser, "notice-error", 1280, 800).await;
    tokio::time::sleep(Duration::from_secs(7)).await;
    assert_eq!(
        browser
            .eval("document.getElementById('notice').hidden")
            .await,
        false,
        "an error is still there after the time an ok notice has gone"
    );
    assert_eq!(
        browser
            .eval("document.getElementById('notice-close').getAttribute('aria-label')")
            .await,
        "Close"
    );
    browser.click("#notice-close").await;
    assert_eq!(
        browser
            .eval("document.getElementById('notice').hidden")
            .await,
        true,
        "its close button closes it"
    );

    // What a handler sends in HX-Trigger arrives as a `notice` event, and an ok notice is teal
    // and hides itself.
    browser
        .eval("document.body.dispatchEvent(new CustomEvent('notice', { detail: { kind: 'ok', text: 'Saved.' }, bubbles: true })); true")
        .await;
    let ok: Value = serde_json::from_str(browser.eval(state).await.as_str().unwrap()).unwrap();
    assert_eq!(
        (ok["hidden"].clone(), ok["kind"].clone(), ok["text"].clone()),
        (json!(false), json!("ok"), json!("Saved.")),
        "{ok}"
    );
    let border = browser
        .eval("getComputedStyle(document.getElementById('notice')).borderTopColor")
        .await;
    assert_eq!(border, "rgb(8, 112, 124)", "teal");
    photograph(&browser, "notice-ok", 1280, 800).await;
    browser
        .wait_for("document.getElementById('notice').hidden === true", 30)
        .await;

    // A later notice replaces an earlier one, and an ok notice does not hide the error that came
    // after it.
    browser
        .eval("document.body.dispatchEvent(new CustomEvent('notice', { detail: { kind: 'ok', text: 'First.' }, bubbles: true })); document.body.dispatchEvent(new CustomEvent('notice', { detail: { kind: 'error', text: 'Second.' }, bubbles: true })); true")
        .await;
    tokio::time::sleep(Duration::from_secs(7)).await;
    let last: Value = serde_json::from_str(browser.eval(state).await.as_str().unwrap()).unwrap();
    assert_eq!(
        (last["hidden"].clone(), last["text"].clone()),
        (json!(false), json!("Second.")),
        "{last}"
    );
    browser
        .assert_clean_but("the notices", &["status of 404", "Error Code 404"])
        .await;
    drop(fleet);
}

#[tokio::test]
async fn a_busy_button_is_disabled_with_its_busy_label_while_a_slow_request_runs() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let (fleet, visit, url) = fleet("frame-busy").await;
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/settings/indexers")).await;
    for id in [1, 2] {
        browser
            .wait_for(
                &format!("document.querySelector('#indexer-{id} [data-f=status]')?.textContent === 'Working'"),
                20,
            )
            .await;
    }

    // Slow from now on: the indexer answers a test in four seconds.
    fleet.indexer(1).set_faults(IndexerFaults {
        api_delay: Some(Duration::from_secs(4)),
        ..IndexerFaults::default()
    });
    let test = "#indexer-1 button[data-act=test]";
    browser.click(test).await;
    browser
        .wait_for(&format!("{}.disabled === true", element(test)), 5)
        .await;
    assert_eq!(
        browser
            .eval(&format!("{}.textContent", element(test)))
            .await,
        "Testing…",
        "the button says what it does"
    );
    assert_eq!(
        browser
            .eval("document.querySelector('#indexer-1 button[data-act=test]').getAttribute('aria-busy') ?? document.querySelector('#indexer-1 button[data-act=test]').closest('[aria-busy]')?.getAttribute('aria-busy')")
            .await,
        "true",
        "and a screen reader is told"
    );
    let photo = browser
        .eval(&format!("getComputedStyle({}).opacity", element(test)))
        .await;
    assert!(
        photo.as_str().unwrap().parse::<f64>().unwrap() < 1.0,
        "a busy button is dimmed: {photo}"
    );
    photograph(&browser, "busy", 1280, 800).await;
    // The answer replaces the row, whose button is idle again with its own label.
    browser
        .wait_for(
            &format!(
                "{0}?.disabled === false && {0}.textContent === 'Test'",
                element(test)
            ),
            30,
        )
        .await;

    // A plain form posts and the page waits for the answer: its button is busy the same way.
    // Posted to an iframe, so that the page stays for the test to look at.
    fleet.indexer(2).set_faults(IndexerFaults {
        api_delay: Some(Duration::from_secs(4)),
        ..IndexerFaults::default()
    });
    browser
        .eval(
            "(() => { const token = JSON.parse(document.body.getAttribute('hx-headers'))['X-CSRF-Token']; \
             document.querySelector('main').insertAdjacentHTML('beforeend', \
             '<iframe name=\"sink\" hidden></iframe><form id=\"slow\" method=\"post\" target=\"sink\" action=\"' + document.body.dataset.base + '/settings/indexers/2/test\">' + \
             '<input type=\"hidden\" name=\"csrf\" value=\"' + token + '\"><button id=\"slow-go\" type=\"submit\" data-busy=\"Testing…\">Test it</button></form>'); return true; })()",
        )
        .await;
    browser.click("#slow-go").await;
    browser
        .wait_for(
            "document.getElementById('slow-go').disabled === true && document.getElementById('slow-go').textContent === 'Testing…' && document.getElementById('slow').getAttribute('aria-busy') === 'true'",
            10,
        )
        .await;
    browser.assert_clean("the busy buttons").await;
}

#[tokio::test]
async fn the_page_says_when_the_server_does_not_answer_and_when_it_is_back() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let (mut fleet, visit, url) = fleet("frame-offline").await;
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/queue")).await;
    assert_eq!(
        browser
            .eval("document.getElementById('offline').hidden")
            .await,
        true,
        "no banner while the server answers"
    );
    let speed = browser
        .eval("document.querySelector('#queue-readouts [data-f=speed]').textContent")
        .await;
    assert_eq!(browser.eval("document.title").await, "Queue - fusenet");

    fleet.stack.serve.stop().await;
    browser
        .wait_for("document.getElementById('offline').hidden === false", 30)
        .await;
    assert_eq!(
        browser.eval("document.title").await,
        "Offline - fusenet",
        "a tab in the background says so too, not the last speed"
    );
    let banner = browser
        .eval("document.getElementById('offline').textContent.trim()")
        .await;
    assert_eq!(banner, "Lost contact with fusenet. Retrying…");
    assert_eq!(
        browser
            .eval("document.getElementById('offline').getAttribute('role')")
            .await,
        "status"
    );
    let readouts = browser
        .eval("JSON.stringify(Array.from(document.querySelectorAll('#queue-readouts [data-f]')).map((e) => [e.textContent, e.classList.contains('stale')]))")
        .await;
    let readouts: Vec<(String, bool)> = serde_json::from_str(readouts.as_str().unwrap()).unwrap();
    assert_eq!(readouts.len(), 5);
    assert!(
        readouts.iter().all(|(text, stale)| text == "–" && *stale),
        "the numbers are dashes and dimmed, not the last ones as if they were live: {readouts:?}"
    );
    photograph(&browser, "offline", 1280, 800).await;

    fleet.stack.serve.restart().await;
    browser
        .wait_for("document.getElementById('offline').hidden === true", 90)
        .await;
    browser
        .wait_for(
            "document.getElementById('notice').hidden === false && document.getElementById('notice').dataset.kind === 'ok' && document.getElementById('notice').textContent.includes('Back online.')",
            30,
        )
        .await;
    browser
        .wait_for("document.title === 'Queue - fusenet'", 30)
        .await;
    browser
        .wait_for(
            &format!(
                "document.querySelector('#queue-readouts [data-f=speed]').textContent === {} && document.querySelectorAll('.stale').length === 0",
                serde_json::to_string(speed.as_str().unwrap()).unwrap()
            ),
            30,
        )
        .await;
    browser
        .assert_clean_but(
            "the offline banner",
            &["ERR_CONNECTION", "[object Event]", "status of"],
        )
        .await;
}

#[tokio::test]
async fn a_page_uses_the_width_of_a_wide_screen_and_the_light_tokens_are_readable() {
    let Some(browser) = Browser::start(2000, 1000, "light").await else {
        return;
    };
    let (fleet, visit, url) = fleet("frame-width").await;
    fleet
        .stack
        .add_nzb(
            "A.Release.Name.With.Sixty.Characters.In.It.S01E01.2160p.WEB-DL-GROUP",
            &nzb("wide", None),
            "",
        )
        .await;
    browser.sign_in(&url, &visit.session).await;
    for path in [
        "/queue",
        "/history",
        "/search",
        "/settings/indexers",
        "/settings/servers",
        "/system/status",
    ] {
        browser.goto(&format!("{url}{path}")).await;
        let width = browser
            .eval("Math.round(document.querySelector('main.page').getBoundingClientRect().width)")
            .await;
        assert_eq!(
            width, 1600,
            "{path}: one rule gives every page 100rem, not 74rem (1184 px)"
        );
    }
    browser.goto(&format!("{url}/queue")).await;
    for scheme in ["light", "dark"] {
        browser
            .call(json!({"cmd": "scheme", "value": scheme}))
            .await;
        tokio::time::sleep(Duration::from_millis(400)).await;
        browser
            .call(json!({"cmd": "screenshot", "path": evidence().join(format!("wide-2000-{scheme}.png"))}))
            .await;
    }
    browser
        .call(json!({"cmd": "scheme", "value": "light"}))
        .await;

    // Prose keeps a readable line. The page's own hints come and go with its state, so the test
    // brings one long enough to fill the page.
    browser.goto(&format!("{url}/system/status")).await;
    let lede = browser
        .eval(
            "(() => { document.querySelector('main').insertAdjacentHTML('beforeend',              '<p class=\"hint\" id=\"lede\">' + 'A hint long enough to fill the page. '.repeat(20) + '</p>');              return Math.round(document.getElementById('lede').getBoundingClientRect().width); })()",
        )
        .await;
    assert!(
        lede.as_f64().unwrap() < 1000.0,
        "a lede stays a line a person can read: {lede}"
    );

    // The colours.
    for (scheme, edge, red, signal) in [
        (
            "light",
            "rgb(122, 138, 148)",
            "rgb(180, 35, 24)",
            "rgb(8, 112, 124)",
        ),
        (
            "dark",
            "rgb(97, 116, 128)",
            "rgb(240, 120, 110)",
            "rgb(71, 194, 209)",
        ),
    ] {
        browser
            .call(json!({"cmd": "scheme", "value": scheme}))
            .await;
        browser.goto(&format!("{url}/queue")).await;
        let seen = browser
            .eval(
                "(() => { document.querySelector('main').insertAdjacentHTML('beforeend', \
                 '<a id=\"t-a\" href=\"#\">x</a><button id=\"t-b\" class=\"btn\">x</button><input id=\"t-i\" type=\"text\">\
                  <select id=\"t-s\"></select><textarea id=\"t-t\"></textarea><button id=\"t-d\" class=\"btn btn--quiet btn--danger\">x</button>'); \
                 const css = (id, prop) => getComputedStyle(document.getElementById(id))[prop]; \
                 return JSON.stringify({ link: css('t-a', 'color'), btn: css('t-b', 'borderTopColor'), input: css('t-i', 'borderTopColor'), \
                 select: css('t-s', 'borderTopColor'), textarea: css('t-t', 'borderTopColor'), danger: css('t-d', 'color') }); })()",
            )
            .await;
        let seen: Value = serde_json::from_str(seen.as_str().unwrap()).unwrap();
        assert_eq!(seen["link"], signal, "{scheme}: {seen}");
        for control in ["btn", "input", "select", "textarea"] {
            assert_eq!(
                seen[control], edge,
                "{scheme}: the edge of a {control}: {seen}"
            );
        }
        assert_eq!(
            seen["danger"], red,
            "{scheme}: a destructive button is red before the pointer is on it: {seen}"
        );
    }
    browser.assert_clean("the wide page").await;
}

#[tokio::test]
async fn a_time_under_a_day_old_reads_as_minutes_ago_with_the_full_time_in_its_title() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let (_fleet, visit, url) = fleet("frame-time").await;
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/queue")).await;
    let times = browser
        .eval(
            "(() => { const now = Math.floor(Date.now() / 1000); \
             document.querySelector('main').insertAdjacentHTML('beforeend', '<div id=\"swapped\">' + \
             [20, 90, 12 * 60, 3 * 3600, 30 * 3600, -600].map((age, at) => `<time id=\"t${at}\" data-ts=\"${now - age}\"></time>`).join('') + '</div>'); \
             document.getElementById('swapped').dispatchEvent(new CustomEvent('htmx:load', { bubbles: true })); \
             return JSON.stringify(Array.from(document.querySelectorAll('#swapped > time')).map((t) => [t.textContent, t.title])); })()",
        )
        .await;
    let times: Vec<(String, String)> = serde_json::from_str(times.as_str().unwrap()).unwrap();
    let words: Vec<&str> = times.iter().map(|(text, _)| text.as_str()).collect();
    assert_eq!(
        &words[..4],
        ["just now", "1 min ago", "12 min ago", "3 h ago"]
    );
    for (text, title) in &times[..4] {
        assert!(
            title.contains("2026") || title.contains("20"),
            "{text}: the title holds the full time: {title}"
        );
        assert!(title.contains(':'), "{text}: with the time of day: {title}");
    }
    for (text, _) in &times[4..] {
        assert!(
            !text.contains("ago") && text.contains(','),
            "a time a day old or more, or in the future, is written out: {text}"
        );
    }
    browser.assert_clean("the times").await;
}

/// A formatter of dates costs a browser as much as writing hundreds of dates with it, and a page of
/// Series, History or the log has a time or two in each of its rows, all written again every half
/// minute. The text is what the browser itself writes of each date.
#[tokio::test]
async fn a_page_of_many_times_makes_a_few_formatters_of_dates_and_not_one_for_each_time() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let (_fleet, visit, url) = fleet("frame-many-times").await;
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/search")).await;
    let seen = browser
        .eval(
            r#"(() => {
              const write = Date.prototype.toLocaleString;
              const long = { dateStyle: 'medium', timeStyle: 'medium' };
              const short = { dateStyle: 'medium', timeStyle: 'short' };
              const now = Math.floor(Date.now() / 1000);
              const box = document.createElement('div');
              for (let n = 0; n < 400; n++) {
                const time = document.createElement('time');
                time.dataset.ts = now + (n - 200) * 90000;
                if (n % 4 === 1) time.dataset.day = '';
                if (n % 4 === 2) time.dataset.week = '';
                if (n % 4 === 3) {
                  time.dataset.week = '';
                  time.setAttribute('datetime', new Date(time.dataset.ts * 1000).toISOString().slice(0, 10));
                  delete time.dataset.ts;
                }
                box.append(time);
              }
              const never = document.createElement('time');
              never.dataset.ts = '9223372036854775807';
              never.textContent = 'as the server wrote it';
              box.append(never);
              document.querySelector('main').append(box);
              let made = 0;
              const counted = (target, name) => {
                const own = target[name];
                target[name] = new Proxy(own, {
                  apply: (f, self, args) => { made += 1; return Reflect.apply(f, self, args); },
                  construct: (f, args) => { made += 1; return Reflect.construct(f, args); },
                });
              };
              counted(Intl, 'DateTimeFormat');
              for (const name of ['toLocaleString', 'toLocaleDateString', 'toLocaleTimeString']) counted(Date.prototype, name);
              box.dispatchEvent(new CustomEvent('htmx:load', { bubbles: true }));
              const plain = [...box.querySelectorAll('time[data-ts]:not([data-day], [data-week])')].slice(0, -1);
              const at = (time) => new Date(Number(time.dataset.ts) * 1000);
              return {
                made,
                times: box.children.length,
                empty: [...box.children].filter((time) => !time.textContent).length,
                titles: plain.filter((time) => time.title !== write.call(at(time), undefined, long)).length,
                texts: plain.filter((time) => Math.abs(at(time) - Date.now()) > 864e5 && time.textContent !== write.call(at(time), undefined, short)).length,
                never: never.textContent,
              };
            })()"#,
        )
        .await;
    assert_eq!(seen["times"], 401, "{seen}");
    assert_eq!(seen["empty"], 0, "each time is written: {seen}");
    assert_eq!(seen["titles"], 0, "as the browser writes it: {seen}");
    assert_eq!(seen["texts"], 0, "as the browser writes it: {seen}");
    assert_eq!(
        seen["never"], "as the server wrote it",
        "a moment that is no date: {seen}"
    );
    assert!(seen["made"].as_u64().unwrap() <= 8, "{seen}");
    browser.assert_clean("many times").await;
}

/// What has the focus: its tag, its `data-act` or `data-menu`, and whether the menu holds it.
const FOCUS: &str = "(() => { const e = document.activeElement; return JSON.stringify([e.tagName, e.dataset.act ?? (e.hasAttribute('data-menu') ? 'more' : e.tagName === 'SUMMARY' ? 'summary:' + e.textContent.trim() : ''), e.closest('#row-menu') !== null, e.closest('li')?.id ?? '']); })()";

async fn focus(browser: &Browser) -> (String, String, bool, String) {
    serde_json::from_str(browser.eval(FOCUS).await.as_str().unwrap()).unwrap()
}

#[tokio::test]
async fn the_row_menu_is_used_from_the_keyboard_and_gives_the_focus_back() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let (fleet, visit, url) = fleet("frame-menu").await;
    let stack = &fleet.stack;
    let first = stack.add_nzb("First.Job", &nzb("first", None), "").await;
    let second = stack.add_nzb("Second.Job", &nzb("second", None), "").await;
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/queue")).await;
    browser
        .wait_for("document.querySelectorAll('#queue > li').length === 2", 15)
        .await;
    let more = format!("#job-{first} button[data-menu]");

    // Enter on More opens the menu on its first item.
    browser
        .eval(&format!("{}.focus(); true", element(&more)))
        .await;
    browser.press("Enter").await;
    browser
        .wait_for("document.getElementById('row-menu').hidden === false", 5)
        .await;
    assert_eq!(
        focus(&browser).await.1,
        "priority/2",
        "the first item has the focus"
    );
    assert!(focus(&browser).await.2);

    // The arrows walk it and wrap, Home and End jump.
    let mut seen = Vec::new();
    for _ in 0..3 {
        browser.press("ArrowDown").await;
        seen.push(focus(&browser).await.1);
    }
    assert_eq!(seen, ["priority/1", "priority/0", "priority/-1"]);
    browser.press("End").await;
    assert_eq!(focus(&browser).await.1, "delete");
    browser.press("ArrowDown").await;
    assert_eq!(
        focus(&browser).await.1,
        "priority/2",
        "past the last is the first"
    );
    browser.press("ArrowUp").await;
    assert_eq!(
        focus(&browser).await.1,
        "delete",
        "before the first is the last"
    );
    browser.press("Home").await;
    assert_eq!(focus(&browser).await.1, "priority/2");

    // Escape closes it and puts the focus back on More of the same row.
    browser.press("Escape").await;
    assert_eq!(
        browser
            .eval("document.getElementById('row-menu').hidden")
            .await,
        true
    );
    let back = focus(&browser).await;
    assert_eq!(
        (back.1.as_str(), back.3.as_str()),
        ("more", format!("job-{first}").as_str())
    );
    assert_eq!(
        browser
            .eval(&format!("{}.getAttribute('aria-expanded')", element(&more)))
            .await,
        "false"
    );

    // Tab closes it too, and the focus goes on from More, not to the end of the page.
    browser.press("Enter").await;
    browser
        .wait_for("document.getElementById('row-menu').hidden === false", 5)
        .await;
    browser.press("Tab").await;
    assert_eq!(
        browser
            .eval("document.getElementById('row-menu').hidden")
            .await,
        true
    );
    let after = focus(&browser).await;
    assert!(!after.2, "the focus is not in the menu: {after:?}");
    assert_eq!(
        after.3,
        format!("job-{second}"),
        "it went to the next row: {after:?}"
    );

    // An item picked with Enter acts on the row the menu was opened for.
    browser
        .eval(&format!(
            "{}.focus(); true",
            element(&format!("#job-{second} button[data-menu]"))
        ))
        .await;
    browser.press("Enter").await;
    browser
        .wait_for("document.getElementById('row-menu').hidden === false", 5)
        .await;
    browser.press("ArrowDown").await;
    browser.press("Enter").await;
    browser
        .wait_for(
            &format!(
                "document.querySelector('#job-{second} [data-f=priority]').textContent === 'High'"
            ),
            15,
        )
        .await;
    browser.assert_clean("the row menu").await;
}

/// Whether the focus is on `selector`'s element.
fn focused(selector: &str) -> String {
    format!("document.activeElement === {}", element(selector))
}

/// Opens the row menu of the More button `more` from the keyboard, picks its last item (Delete…)
/// and gives the question it asks. `window.__closed` turns true once the dialog's `close` event
/// has run the page's own listener, which gives the focus back: the event comes a task after
/// the dialog shuts.
async fn ask_to_delete(browser: &Browser, more: &str) -> String {
    browser
        .eval(&format!("{}.focus(); true", element(more)))
        .await;
    browser.press("Enter").await;
    browser
        .wait_for("document.getElementById('row-menu').hidden === false", 5)
        .await;
    browser.press("End").await;
    browser.press("Enter").await;
    let question = browser.question().await;
    browser
        .eval("window.__closed = false; document.getElementById('confirm').addEventListener('close', () => { window.__closed = true; }, { once: true }); true")
        .await;
    question
}

#[tokio::test]
async fn closing_the_dialog_gives_the_focus_back_to_what_asked_and_a_row_that_left_to_the_next_row()
{
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let (fleet, visit, url) = fleet("frame-confirm-focus").await;
    let stack = &fleet.stack;
    let first = stack.add_nzb("First.Job", &nzb("first", None), "").await;
    let second = stack.add_nzb("Second.Job", &nzb("second", None), "").await;
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/queue")).await;
    browser
        .wait_for("document.querySelectorAll('#queue > li').length === 2", 15)
        .await;
    let more = |id: &str| format!("#job-{id} button[data-menu]");
    // The menu is gone by the time the dialog asks: the focus goes back to the row's More.
    for how in ["Escape", "Cancel"] {
        assert!(
            ask_to_delete(&browser, &more(&first))
                .await
                .contains("First.Job")
        );
        if how == "Escape" {
            browser.press("Escape").await;
        } else {
            browser.decline().await;
        }
        browser.wait_for("window.__closed === true", 5).await;
        let back = focus(&browser).await;
        assert_eq!(
            (back.1.as_str(), back.3.as_str()),
            ("more", format!("job-{first}").as_str()),
            "{how}: the focus is where the reader was: {back:?}"
        );
    }

    // Yes takes the row away: the focus goes to the More of the row that took its place.
    ask_to_delete(&browser, &more(&first)).await;
    browser.confirm().await;
    browser
        .wait_for(
            &format!("document.getElementById('job-{first}') === null"),
            15,
        )
        .await;
    browser.wait_for(&focused(&more(&second)), 10).await;

    // A button of a plain form that asks (data-confirm) has the focus again after No.
    browser.goto(&format!("{url}/settings/security")).await;
    let everywhere = "form[action$='/logout/everywhere'] button";
    for how in ["Escape", "Cancel"] {
        browser
            .eval(&format!("{}.focus(); true", element(everywhere)))
            .await;
        browser.press("Enter").await;
        browser.question().await;
        if how == "Escape" {
            browser.press("Escape").await;
            browser
                .wait_for("document.getElementById('confirm').open === false", 5)
                .await;
        } else {
            browser.decline().await;
        }
        assert_eq!(
            browser.eval(&focused(everywhere)).await,
            true,
            "{how}: Log out everywhere has the focus again"
        );
    }
    assert_eq!(
        browser.eval("location.pathname").await,
        "/settings/security"
    );
    browser.assert_clean("the focus after the dialog").await;
}

#[tokio::test]
async fn escape_closes_an_open_edit_form_of_a_list_and_not_while_the_dialog_asks() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let stack = Stack::start("frame-edit-escape", Make::default()).await;
    set_password(&stack);
    let visit = Visit::of(&stack).await;
    let url = format!("http://{}", stack.serve.addr);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/settings/servers")).await;
    let edit = "#servers details.item-edit-box";
    browser.click(&format!("{edit} > summary")).await;
    browser
        .wait_for(&format!("{}.open === true", element(edit)), 5)
        .await;

    // Escape in the dialog that Delete opens answers the dialog, and leaves the form open.
    browser.click(&format!("{edit} button[hx-confirm]")).await;
    browser.question().await;
    browser.press("Escape").await;
    browser
        .wait_for("document.getElementById('confirm').open === false", 5)
        .await;
    assert_eq!(
        browser.eval(&format!("{}.open", element(edit))).await,
        true,
        "the dialog took the Escape"
    );

    // Escape from a field of the form closes it, and the focus goes to its summary.
    browser
        .eval(&format!(
            "{}.focus(); true",
            element(&format!("{edit} input:not([type=hidden])"))
        ))
        .await;
    browser.press("Escape").await;
    assert_eq!(
        browser.eval(&format!("{}.open", element(edit))).await,
        false,
        "Escape closes the form"
    );
    assert_eq!(
        browser.eval(&focused(&format!("{edit} > summary"))).await,
        true,
        "and the focus is on what opened it"
    );
    browser.assert_clean("Escape on an edit form").await;
}

#[tokio::test]
async fn a_page_whose_session_ended_goes_to_the_login_which_says_so_and_comes_back_to_it() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let (fleet, visit, url) = fleet("frame-ended").await;
    let stack = &fleet.stack;
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/history")).await;

    // Every session ends, from another browser: this one still holds its cookie.
    let other = Visit::another(stack, "/settings/security").await;
    let out = stack
        .serve
        .send(
            &Req::post("/logout/everywhere")
                .cookie(&other.session)
                .header("Origin", &url)
                .form(&[("csrf", &other.token)]),
        )
        .await;
    assert_eq!(out.status, 303);

    browser.wait_for("location.pathname === '/login'", 60).await;
    assert_eq!(
        browser.eval("location.search").await,
        "?next=%2Fhistory",
        "the login knows the page"
    );
    assert_eq!(
        browser
            .eval("document.querySelector('.alert--info')?.textContent")
            .await,
        "Your login ended. Log in again to continue."
    );
    browser
        .eval(&format!(
            "document.querySelector('#password').value = {:?}; document.querySelector('form').requestSubmit(); true",
            support::ui::PASSWORD
        ))
        .await;
    browser
        .wait_for("location.pathname === '/history'", 15)
        .await;
    // htmx logs the stream's error event as it is: "[object Event]".
    browser
        .assert_clean_but("an ended session", &["status of 401", "[object Event]"])
        .await;
}

#[tokio::test]
async fn escape_closes_every_menu_that_opens_with_a_click_and_the_first_tab_reaches_the_skip_link()
{
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let (_fleet, visit, url) = fleet("frame-escape").await;
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/queue")).await;

    // Tab from the top of the page lands on the skip link, and following it puts the focus in
    // the page, not on the navigation again.
    browser.press("Tab").await;
    let skip = browser
        .eval("JSON.stringify([document.activeElement.className, document.activeElement.textContent, document.activeElement.getAttribute('href')])")
        .await;
    assert_eq!(skip, r##"["skip","Skip to content","#content"]"##);
    let shown = browser
        .eval("document.activeElement.getBoundingClientRect().top >= 0")
        .await;
    assert_eq!(shown, true, "a focused skip link is on the screen");
    browser.press("Enter").await;
    browser
        .wait_for("document.activeElement.id === 'content'", 5)
        .await;
    assert_eq!(
        browser.eval("document.querySelector('main').id").await,
        "content"
    );

    for (what, summary) in [
        ("Link or options", ".add-link > summary"),
        (
            "Pause for",
            "#queue-live details.menu:not(.add-link) > summary",
        ),
    ] {
        browser.click(summary).await;
        browser
            .wait_for(
                &format!("{}.parentElement.open === true", element(summary)),
                5,
            )
            .await;
        browser.press("Escape").await;
        assert_eq!(
            browser
                .eval(&format!("{}.parentElement.open", element(summary)))
                .await,
            false,
            "{what}: Escape closes it"
        );
        assert_eq!(
            browser
                .eval(&format!("document.activeElement === {}", element(summary)))
                .await,
            true,
            "{what}: and the focus is back on what opened it"
        );
    }

    // Pressing anywhere else closes a menu too.
    let pause_for = "#queue-live details.menu:not(.add-link)";
    browser.click(&format!("{pause_for} > summary")).await;
    browser
        .wait_for(&format!("{}.open === true", element(pause_for)), 5)
        .await;
    browser.click("h1").await;
    assert_eq!(
        browser.eval(&format!("{}.open", element(pause_for))).await,
        false
    );
    browser.assert_clean("the menus").await;
}

#[tokio::test]
async fn on_a_phone_the_tabs_are_one_line_that_starts_at_the_current_one() {
    let Some(browser) = Browser::start(390, 844, "light").await else {
        return;
    };
    browser
        .call(json!({"cmd": "viewport", "width": 390, "height": 844, "mobile": true}))
        .await;
    let (_fleet, visit, url) = fleet("frame-tabs").await;
    browser.sign_in(&url, &visit.session).await;
    for face in support::browser::FACES {
        for path in [
            "/settings/servers",
            "/settings/import",
            "/system/orphans",
            "/system/status",
        ] {
            browser.goto(&format!("{url}{path}")).await;
            browser.face(face).await;
            // Allow the strip's resize observer to update its scroll position.
            browser.eval("new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve(true))))").await;
            // The same five labels can fit in one font and scroll in another.
            // Check both ends of the strip without moving the document.
            let tabs = browser
                .eval(
                    r#"(() => {
                const line = document.querySelector('.tabs');
                const links = [...line.querySelectorAll('a')];
                const current = line.querySelector('a[aria-current]').getBoundingClientRect();
                const start = line.scrollLeft;
                line.scrollLeft = 0;
                const first = links[0].getBoundingClientRect();
                line.scrollLeft = line.scrollWidth;
                const last = links.at(-1).getBoundingClientRect();
                line.scrollLeft = start;
                return {
                    count: links.length,
                    rows: new Set(links.map(a => a.offsetTop)).size,
                    reachable: first.left >= 0 && last.right <= innerWidth,
                    scrollable: line.scrollWidth <= line.clientWidth ||
                        ['auto', 'scroll'].includes(getComputedStyle(line).overflowX),
                    selected: current.left >= 0 && current.right <= innerWidth,
                    page: document.documentElement.scrollWidth > innerWidth
                };
            })()"#,
                )
                .await;
            assert!(
                tabs["count"].as_u64().unwrap() >= 2,
                "{path} {face}: {tabs}"
            );
            assert_eq!(tabs["rows"], 1, "{path} {face}: {tabs}");
            for check in ["selected", "reachable", "scrollable"] {
                assert_eq!(tabs[check], true, "{path} {face} {check}: {tabs}");
            }
            assert_eq!(tabs["page"], false, "{path} {face}: {tabs}");
        }
    }
    photograph(&browser, "tabs", 390, 844).await;
    browser.assert_clean("the tabs on a phone").await;
}

/// Every tab of Settings and System, read from the page so that a new tab is measured too, and
/// the first run: a form's fieldset must not make a page wider than a phone.
#[tokio::test]
async fn on_a_phone_no_settings_or_system_page_and_not_the_first_run_is_wider_than_the_screen() {
    use support::serve::{Opts, Serve};

    let Some(browser) = Browser::start(390, 844, "light").await else {
        return;
    };
    browser
        .call(json!({"cmd": "viewport", "width": 390, "height": 844, "mobile": true}))
        .await;
    let width = "document.documentElement.scrollWidth";
    let mut wide = Vec::new();

    let setup = Serve::start("frame-width-setup", Opts::default()).await;
    browser.goto(&format!("http://{}/setup", setup.addr)).await;
    let got = browser.eval(width).await.as_u64().unwrap();
    if got > 390 {
        wide.push(("/setup".to_owned(), got));
    }
    browser.assert_clean("the first run on a phone").await;

    let (_fleet, visit, url) = fleet("frame-width").await;
    browser.sign_in(&url, &visit.session).await;
    let mut pages = Vec::new();
    for first in ["/settings/servers", "/system/status"] {
        browser.goto(&format!("{url}{first}")).await;
        let tabs = browser
            .eval("JSON.stringify(Array.from(document.querySelectorAll('.tabs a')).map((a) => a.pathname))")
            .await;
        let tabs: Vec<String> = serde_json::from_str(tabs.as_str().unwrap()).unwrap();
        assert!(tabs.len() >= 2, "{first}: {tabs:?}");
        pages.extend(tabs);
    }
    assert!(
        pages.iter().any(|page| page == "/settings/downloads"),
        "{pages:?}"
    );
    for page in &pages {
        browser.goto(&format!("{url}{page}")).await;
        assert_eq!(browser.eval("location.pathname").await, page.as_str());
        let got = browser.eval(width).await.as_u64().unwrap();
        if got > 390 {
            wide.push((page.clone(), got));
        }
    }
    assert!(
        wide.is_empty(),
        "pages wider than the 390 px screen: {wide:?}"
    );
    browser.assert_clean("Settings and System on a phone").await;
    browser.goto(&format!("{url}/settings/downloads")).await;
    photograph(&browser, "downloads", 390, 844).await;
}

/// An element whose style a script set through the CSSOM, as the row menu is placed, carries a
/// `style` attribute, empty once the property is cleared. htmx's settle used to copy it onto the
/// element that replaces it with `setAttribute`, which the page's CSP refuses as an inline style.
/// Chrome refused it from the second swap of a page on, so there are three.
#[tokio::test]
async fn a_swap_of_elements_that_carry_a_style_writes_no_inline_style() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let (_fleet, visit, url) = fleet("frame-settle").await;
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/settings/indexers")).await;
    browser.assert_clean("the Indexers page").await;
    // An enabled row tests itself once the page loads. Its answer swaps the row too, and could
    // land after a button's, so the buttons wait until those tests are done, and each then waits
    // for the state its own swap shows.
    browser
        .wait_for(
            "!document.querySelector('[hx-trigger=load], .htmx-request')",
            15,
        )
        .await;
    for (row, act, then) in [
        ("indexer-1", "disable", "button[data-act=enable]"),
        ("indexer-1", "enable", "button[data-act=disable]"),
        ("indexer-2", "test", "button[data-act=test]:not([disabled])"),
    ] {
        let styled = browser
            .eval(&format!(
                "(() => {{ const row = document.getElementById('{row}'); window.__before = row; \
                 const all = [row, ...row.querySelectorAll('[id]')]; \
                 for (const e of all) {{ e.style.left = '1px'; e.style.left = ''; }} \
                 return all.filter((e) => e.hasAttribute('style')).length; }})()"
            ))
            .await;
        assert!(styled.as_u64().unwrap() >= 2, "{row}: {styled}");
        browser
            .click(&format!("#{row} button[data-act={act}]"))
            .await;
        browser
            .wait_for(
                &format!(
                    "document.getElementById('{row}') !== window.__before \
                     && document.querySelector('#{row} {then}') \
                     && !document.querySelector('.htmx-swapping, .htmx-settling, .htmx-request')"
                ),
                10,
            )
            .await;
        browser.assert_clean(&format!("{act} on {row}")).await;
    }
}

#[tokio::test]
async fn a_word_in_code_breaks_only_when_it_does_not_fit_and_not_between_any_two_letters() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let (_fleet, visit, url) = fleet("frame-wrap").await;
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/queue")).await;
    let wrap = browser
        .eval(
            "(() => { document.querySelector('main').insertAdjacentHTML('beforeend', \
             '<code id=\"c\">/data/complete/tv/Paper.Comets.S01E02.The.Long.Way.Round</code>'); \
             return getComputedStyle(document.getElementById('c')).overflowWrap; })()",
        )
        .await;
    assert_eq!(
        wrap, "break-word",
        "`anywhere` lets a column shrink to one letter, `break-word` only breaks what cannot fit"
    );
}

#[tokio::test]
async fn on_a_phone_a_target_is_big_enough_for_a_thumb() {
    let Some(browser) = Browser::start(390, 844, "light").await else {
        return;
    };
    browser
        .call(json!({"cmd": "viewport", "width": 390, "height": 844, "mobile": true}))
        .await;
    let (_fleet, visit, url) = fleet("frame-targets").await;
    browser.sign_in(&url, &visit.session).await;
    let size = |selector: &str| {
        format!(
            "(() => {{ const r = document.querySelector({}).getBoundingClientRect(); return [Math.round(r.width), Math.round(r.height)]; }})()",
            serde_json::to_string(selector).unwrap()
        )
    };

    browser.goto(&format!("{url}/history")).await;
    let got = browser.eval(&size("#history-failed")).await;
    let [w, h]: [f64; 2] = serde_json::from_value(got).unwrap();
    assert!(w >= 20.0 && h >= 20.0, "Failed only is {w} by {h}");
    let tabs = browser
        .eval("Math.min(...Array.from(document.querySelectorAll('.tabs a')).map((a) => a.getBoundingClientRect().height))")
        .await;
    assert!(
        tabs.as_f64().unwrap() >= 44.0,
        "History and Archive are tabs {tabs} px tall"
    );
    browser.goto(&format!("{url}/queue")).await;
    for (what, selector) in [
        ("Add NZB", "#add-pick"),
        ("Link or options", ".add-link > summary"),
        (
            "Pause for",
            "#queue-live details.menu:not(.add-link) > summary",
        ),
        ("Log out", ".rail form[action$='/logout'] button"),
    ] {
        let got = browser.eval(&size(selector)).await;
        let [_, h]: [f64; 2] = serde_json::from_value(got).unwrap();
        assert!(h >= 44.0, "{what} is {h} px tall");
    }
    browser.goto(&format!("{url}/settings/servers")).await;
    let tabs = browser
        .eval("Math.min(...Array.from(document.querySelectorAll('.tabs a')).map((a) => a.getBoundingClientRect().height))")
        .await;
    assert!(tabs.as_f64().unwrap() >= 44.0, "a tab is {tabs} px tall");
    assert_eq!(
        browser
            .eval("document.documentElement.scrollWidth > innerWidth")
            .await,
        false,
        "and nothing got wider than the screen"
    );
    browser.assert_clean("the targets").await;
}

#[tokio::test]
async fn a_settings_form_that_was_typed_in_asks_before_the_page_is_left_and_not_when_it_is_sent() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let (_fleet, visit, url) = fleet("frame-leave").await;
    browser.sign_in(&url, &visit.session).await;
    // What the browser does when the page is about to be left: ask, if the page says to.
    let asks = "(() => { const e = new Event('beforeunload', { cancelable: true }); window.dispatchEvent(e); return e.defaultPrevented; })()";
    browser.goto(&format!("{url}/settings/import")).await;
    assert_eq!(
        browser.eval(asks).await,
        false,
        "the browser chose the first option"
    );
    let root_kind =
        "document.querySelector(\"form[action$='/library/roots'] select[name='source']\")";
    browser
        .eval(&format!("{root_kind}.selectedIndex = 1"))
        .await;
    assert_eq!(
        browser.eval(asks).await,
        true,
        "choosing a different root kind is an edit"
    );
    browser
        .eval(&format!("{root_kind}.selectedIndex = 0"))
        .await;
    assert_eq!(
        browser.eval(asks).await,
        false,
        "the original option is restored"
    );

    let field = "main form[action$='/settings/downloads/save'] input[type=text]";

    browser.goto(&format!("{url}/settings/downloads")).await;
    assert_eq!(browser.eval(asks).await, false, "nothing was typed");
    browser
        .eval(&format!(
            "(() => {{ const f = {}; f.value = f.value + 'x'; f.dispatchEvent(new Event('input', {{ bubbles: true }})); return true; }})()",
            element(field)
        ))
        .await;
    assert_eq!(browser.eval(asks).await, true, "a field was changed");
    browser
        .eval(&format!(
            "(() => {{ const f = {0}; f.value = f.defaultValue; return true; }})()",
            element(field)
        ))
        .await;
    assert_eq!(
        browser.eval(asks).await,
        false,
        "put back as it was, it has nothing to lose"
    );

    // Sent: the page is on its way, whatever it holds.
    browser
        .eval(&format!(
            "(() => {{ const f = {}; f.value = f.value + 'x'; return true; }})()",
            element(field)
        ))
        .await;
    assert_eq!(browser.eval(asks).await, true);
    browser
        .eval(&format!(
            "{}.closest('form').dispatchEvent(new Event('submit', {{ bubbles: true, cancelable: true }}))",
            element(field)
        ))
        .await;
    assert_eq!(
        browser.eval(asks).await,
        false,
        "a form that is being sent is not left behind"
    );

    // A page that is not Settings never asks.
    browser.goto(&format!("{url}/search")).await;
    browser
        .eval("(() => { const f = document.querySelector('main input[type=search], main input[type=text]'); f.value = 'typed'; return true; })()")
        .await;
    assert_eq!(browser.eval(asks).await, false);
    browser.assert_clean("leaving a form").await;
}

/// Exercise a change of screen on the same document, without navigating or reloading.
async fn fold(browser: &Browser, width: u32, height: u32) {
    browser
        .call(json!({"cmd": "viewport", "width": width, "height": height, "mobile": true, "scale": 2}))
        .await;
    browser
        .eval("new Promise(done => requestAnimationFrame(() => requestAnimationFrame(() => done(true))))")
        .await;
}

#[tokio::test]
async fn folding_keeps_the_selected_settings_tab_in_view() {
    let Some(browser) = Browser::start(980, 740, "light").await else {
        return;
    };
    let (_fleet, visit, url) = fleet("frame-fold-tabs").await;
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/settings/import")).await;
    for face in support::browser::FACES {
        browser.face(face).await;
        for (width, height) in [(980, 740), (416, 657), (704, 932), (924, 698), (360, 740)] {
            fold(&browser, width, height).await;
            let visible = browser.eval(
                "(() => { const tab = document.querySelector('.tabs a[aria-current]'); \
                 const row = tab.parentElement.getBoundingClientRect(), r = tab.getBoundingClientRect(); \
                 return r.left >= row.left - 1 && r.right <= row.right + 1 && r.right <= innerWidth; })()",
            ).await;
            assert_eq!(visible, true, "Import on {width}×{height}, {face}");
        }
    }
    browser.assert_clean("folding Settings").await;
}

#[tokio::test]
async fn folding_keeps_the_queue_actions_and_an_open_menu_on_screen() {
    let Some(browser) = Browser::start(416, 657, "dark").await else {
        return;
    };
    let (fleet, visit, url) = fleet("frame-fold-queue").await;
    fleet
        .stack
        .add_nzb(
            "A.Release.With.A.Long.Name.S01E01.2160p.WEB-DL.DDP5.1.H.264-GROUP",
            &nzb("fold", None),
            "",
        )
        .await;
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/queue")).await;
    for face in support::browser::FACES {
        browser.face(face).await;
        for (width, height) in [(416, 657), (704, 932), (768, 1018), (924, 698), (1040, 780)] {
            fold(&browser, width, height).await;
            let inside = browser.eval(
                "(() => { const row = document.querySelector('.job'), r = row.getBoundingClientRect(); \
                 const more = row.querySelector('[data-menu]').getBoundingClientRect(); \
                 return more.width > 0 && more.right <= r.right + 1 && more.right <= innerWidth; })()",
            ).await;
            assert_eq!(inside, true, "More on {width}×{height}, {face}");
        }
        browser.click(".job [data-menu]").await;
        for (width, height) in [(416, 657), (720, 396), (924, 698)] {
            fold(&browser, width, height).await;
            let fits = browser.eval(
                "(() => { const menu = document.querySelector('#row-menu'); \
                 const r = menu.getBoundingClientRect(); \
                 return menu.contains(document.activeElement) && r.left >= 0 && r.right <= innerWidth \
                    && r.top >= 0 && r.bottom <= innerHeight; })()",
            ).await;
            assert_eq!(fits, true, "Open menu on {width}×{height}, {face}");
        }
        browser.press("Escape").await;
    }
    browser.assert_clean("folding Queue").await;
}

#[tokio::test]
async fn the_first_server_and_phone_forms_fit_before_anything_is_configured() {
    let Some(browser) = Browser::start(320, 740, "dark").await else {
        return;
    };
    let (_fleet, visit, url) = fleet("empty-services").await;
    browser.sign_in(&url, &visit.session).await;
    for path in ["/settings/servers", "/settings/notifications"] {
        for face in support::browser::FACES {
            for width in [320, 390, 720, 854] {
                browser
                    .call(json!({"cmd":"viewport","width":width,"height":740,"mobile":true}))
                    .await;
                browser.goto(&format!("{url}{path}")).await;
                browser.face(face).await;
                assert_eq!(
                    browser
                        .eval("!!document.querySelector('.add-box[open] > form')")
                        .await,
                    true,
                    "{path}"
                );
                browser.assert_on_screen(path).await;
                assert_eq!(
                    browser.eval("document.documentElement.scrollWidth").await,
                    json!(width),
                    "{path}, {face}, {width}px"
                );
            }
        }
    }
    browser.assert_clean("first server and phone").await;
}
