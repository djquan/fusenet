//! Settings, Notifications in headless Chrome, on a phone and a desktop: a destination added,
//! tested, edited, turned off and deleted with the page's own buttons. It photographs the page
//! into `target/verify-evidence/notifications/`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::path::PathBuf;

use serde_json::json;
use support::browser::Browser;

use crate::serve_ui_notifications::{TOKEN, USER, World, destination};

async fn shot(browser: &Browser, name: &str) {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/verify-evidence/notifications");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{name}.png"));
    browser
        .call(json!({"cmd": "screenshot", "path": path}))
        .await;
}

async fn fits(browser: &Browser, what: &str) {
    let fits = browser
        .eval("document.documentElement.scrollWidth <= window.innerWidth")
        .await;
    assert_eq!(fits, true, "{what}: nothing scrolls sideways");
}

async fn fill(browser: &Browser, field: &str, value: &str) {
    browser
        .eval(&format!(
            "document.getElementById({field:?}).value = {value:?}"
        ))
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_destination_is_added_tested_edited_turned_off_and_deleted() {
    for (size, width, height, scheme) in
        [("phone", 360, 780, "dark"), ("desktop", 1280, 900, "light")]
    {
        let Some(browser) = Browser::start(width, height, scheme).await else {
            return;
        };
        browser
            .call(json!({"cmd": "viewport", "width": width, "height": height, "mobile": size == "phone"}))
            .await;
        let world = World::start(&format!("notify-browser-{size}"), "").await;
        let url = format!("http://{}/settings/notifications", world.stack.serve.addr);
        browser.sign_in(&url, &world.visit.session).await;
        browser.goto(&url).await;
        shot(&browser, &format!("empty-{size}")).await;
        fits(&browser, "the empty page").await;

        // A wrong key is said in place, with what was typed kept.
        fill(&browser, "nnew-name", "Phone").await;
        fill(&browser, "nnew-user_key", TOKEN).await;
        fill(&browser, "nnew-app_token", TOKEN).await;
        let test = "#form-destination-new button[formaction$='/test']";
        browser.click(test).await;
        browser
            .wait_for("document.querySelector('#test-destination-new .alert')?.textContent === 'The user key is not valid.'", 10)
            .await;
        fill(&browser, "nnew-user_key", USER).await;
        browser.click(test).await;
        browser
            .wait_for("document.querySelector('#test-destination-new .alert--ok')?.textContent === 'Sent.'", 10)
            .await;
        browser
            .click("#form-destination-new button.btn--primary")
            .await;
        browser
            .wait_for(
                "document.querySelector('#destination-0 .item-name')?.textContent === 'Phone'",
                10,
            )
            .await;

        // The row: Test, Edit, Turn off.
        browser.click("#destination-0 [data-act=test]").await;
        browser
            .wait_for("document.querySelector('#destination-0 .item-result')?.textContent.trim() === 'Sent.'", 10)
            .await;
        assert_eq!(world.pushover.messages().len(), 2);
        shot(&browser, &format!("row-{size}")).await;
        fits(&browser, "the row").await;
        if size == "desktop" {
            assert_eq!(
                browser
                    .eval("new Set([...document.querySelectorAll('.add-box > summary')].map(s => s.offsetTop)).size")
                    .await,
                1,
                "the service choices fit on one line"
            );
        }
        browser.click("#edit-destination-0 > summary").await;
        browser
            .wait_for(
                "document.getElementById('n0-finished').checkVisibility()",
                5,
            )
            .await;
        browser.click("#n0-finished").await;
        shot(&browser, &format!("form-{size}")).await;
        fits(&browser, "the form").await;
        browser
            .click("#form-destination-0 button.btn--primary")
            .await;
        browser
            .wait_for("document.querySelector('#destination-0 .item-facts dd')?.textContent.endsWith('Other downloads')", 10)
            .await;
        browser.click("#destination-0 [data-act=toggle]").await;
        browser
            .wait_for(
                "document.querySelector('#destination-0').matches('.item--off')",
                10,
            )
            .await;

        browser.click("#edit-destination-0 > summary").await;
        browser.click("#form-destination-0 .btn--danger").await;
        assert_eq!(browser.question().await, "Delete Phone?");
        browser.confirm().await;
        browser
            .wait_for("!document.getElementById('destination-0')", 10)
            .await;
        browser.assert_clean(size).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_link_to_a_destination_in_trouble_opens_its_form() {
    let Some(browser) = Browser::start(1280, 900, "dark").await else {
        return;
    };
    let both = [
        destination("Phone", "enabled = false"),
        destination(
            "Tablet",
            "device = \"tablet\"\nevents = [\"failed\", \"attention\"]",
        ),
    ];
    let world = World::start("notify-browser-trouble", &both.concat()).await;
    world.gave_up("Tablet", "The user key is not valid.");
    let base = format!("http://{}", world.stack.serve.addr);
    browser.sign_in(&base, &world.visit.session).await;
    browser.goto(&format!("{base}/system/status")).await;
    browser
        .click("a[href$='/settings/notifications#destination-1']")
        .await;
    browser
        .wait_for(
            "document.querySelector('#edit-destination-1')?.open === true",
            10,
        )
        .await;
    shot(&browser, "trouble-desktop").await;
    browser
        .call(json!({"cmd": "viewport", "width": 390, "height": 844, "mobile": true}))
        .await;
    browser
        .goto(&format!("{base}/settings/notifications"))
        .await;
    shot(&browser, "trouble-phone").await;
    fits(&browser, "two destinations").await;
    browser.assert_clean("trouble").await;
}

#[tokio::test]
async fn a_phone_can_schedule_snooze_and_resume_one_destination() {
    let Some(browser) = Browser::start(344, 780, "dark").await else {
        return;
    };
    let world = World::start("notify-night-browser", &destination("Night phone", "")).await;
    let url = format!("http://{}/settings/notifications", world.stack.serve.addr);
    browser.sign_in(&url, &world.visit.session).await;
    browser.goto(&url).await;
    browser.click("#edit-destination-0 > summary").await;
    browser
        .click("#form-destination-0 .delivery > summary")
        .await;
    for face in support::browser::FACES {
        browser.face(face).await;
        browser.assert_on_screen(face).await;
    }
    fill(&browser, "n0-quiet_start", "22:00").await;
    fill(&browser, "n0-quiet_end", "07:00").await;
    fill(&browser, "n0-digest_at", "08:00").await;
    browser
        .click("#form-destination-0 button.btn--primary")
        .await;
    browser
        .wait_for(
            "document.querySelector('#destination-0 .item-facts')?.innerText.includes('08:00')",
            10,
        )
        .await;
    for face in support::browser::FACES {
        browser.face(face).await;
        assert_eq!(
            browser
                .eval("document.querySelector('#destination-0 [name=hours]').getBoundingClientRect().bottom > document.querySelector('#destination-0 [data-act=snooze]').getBoundingClientRect().top")
                .await,
            true,
            "{face}: the duration stays beside Snooze"
        );
    }
    browser.click("#destination-0 [data-act=snooze]").await;
    browser
        .wait_for(
            "document.querySelector('#destination-0')?.innerText.includes('Snoozed until')",
            10,
        )
        .await;
    for face in support::browser::FACES {
        browser.face(face).await;
        browser.assert_on_screen(face).await;
    }
    browser.click("#destination-0 [data-act=resume]").await;
    browser
        .wait_for(
            "document.querySelector('#destination-0 [data-act=snooze]')",
            10,
        )
        .await;
    browser.assert_clean("notification timing").await;
}
