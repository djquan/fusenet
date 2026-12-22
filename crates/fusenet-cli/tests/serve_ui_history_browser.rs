//! The History page in headless Chrome against a real `fusenet serve` and news server: what the
//! page does by itself once a button has answered, which a request-level test cannot see. The
//! line a Retry leaves goes when the new job ends, whatever the filter, the Archive tab's count
//! follows the list, a row whose archive needs a password asks for it by name with the one that
//! was tried, a job that finishes moves nothing the reader looks at, a bulk act takes what its
//! question counted, Copy works without the clipboard API, and a phone shows the list at once.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use fusenet_testserver::Faults;
use serde_json::json;
use support::browser::Browser;
use support::stack::{Make, Stack};
use support::ui::{Visit, set_password, stack};

fn base(stack: &Stack) -> String {
    format!("http://{}", stack.serve.addr)
}

fn row_of(id: &str) -> String {
    format!("document.getElementById('job-{id}')")
}

/// The text of the Archive tab.
const ARCHIVE_TAB: &str = "document.querySelector('nav.tabs a:last-child').textContent";

#[tokio::test(flavor = "multi_thread")]
async fn a_retry_with_a_wrong_password_drops_its_line_when_the_failed_row_comes_back() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let stack = Stack::start(
        "history-browser-retry-line",
        Make {
            fixture: Some("dod5-password-data"),
            part_size: 10_000,
            ..Make::default()
        },
    )
    .await;
    set_password(&stack);
    let locked = stack.add_nzb("Vault.Seven", stack.nzb.as_bytes(), "").await;
    stack.failed(&locked).await;
    let visit = Visit::of(&stack).await;
    let url = base(&stack);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/history")).await;
    browser
        .wait_for(&format!("{} !== null", row_of(&locked)), 15)
        .await;

    browser
        .click(&format!("#job-{locked} button[data-retry-password]"))
        .await;
    browser
        .wait_for("document.getElementById('retry-job').open === true", 5)
        .await;
    browser
        .eval("document.getElementById('retry-password').value = 'not-the-password'; true")
        .await;
    browser.click("#retry-job button[type=submit]").await;
    let new = browser
        .wait_for(
            "document.querySelector('#retrying li')?.textContent.startsWith('Retrying Vault.Seven') && document.querySelector('#retrying li').getAttribute('hx-get').split('/')[2]",
            10,
        )
        .await
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        browser.eval(&row_of(&locked)).await.is_null(),
        "the failed row left the list"
    );

    // The new job fails on the wrong password and its row comes back: the line that says it is
    // in the queue is no longer true, and goes with the swap that brings the row.
    browser
        .wait_for(
            &format!("document.getElementById('job-{new}') !== null"),
            60,
        )
        .await;
    // timing: the line goes in the settle of the swap that brought the row, 20 ms after it; the
    // 2 s are far beyond that, and short of anything else that would take the line away.
    browser
        .wait_for("document.querySelector('#retrying li') === null", 2)
        .await;
    assert_eq!(
        browser
            .eval(&format!(
                "document.querySelector('#job-{new} [data-f=headline]').textContent"
            ))
            .await,
        "Wrong password"
    );
    browser.assert_clean("the retry line").await;
}

#[tokio::test]
async fn the_archive_tab_counts_what_the_buttons_move_with_no_reload() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let stack = stack("history-browser-archive", false, "").await;
    let query = "mode=addfile&cat=tv&nzbname=Archive.Me";
    let id = support::sab::added(
        &support::sab::upload(
            &stack.serve,
            query,
            &stack.key(),
            &[("name", "Archive.Me.nzb", stack.nzb.as_bytes())],
        )
        .await,
    );
    stack.completed(&id).await;
    let visit = Visit::of(&stack).await;
    let url = base(&stack);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/history")).await;
    browser
        .wait_for(&format!("{} !== null", row_of(&id)), 15)
        .await;
    assert_eq!(browser.eval(ARCHIVE_TAB).await, "Archive (0)");

    browser.click(&format!("#job-{id} button[data-menu]")).await;
    browser.click("#row-menu button[data-act='archive']").await;
    browser
        .wait_for(&format!("{} === null", row_of(&id)), 10)
        .await;
    browser
        .wait_for(&format!("{ARCHIVE_TAB} === 'Archive (1)'"), 10)
        .await;

    browser.click("nav.tabs a:last-child").await;
    browser
        .wait_for(&format!("{} !== null", row_of(&id)), 15)
        .await;
    browser.click(&format!("#job-{id} button[data-menu]")).await;
    browser
        .click("#row-menu button[data-act='unarchive']")
        .await;
    browser
        .wait_for(&format!("{} === null", row_of(&id)), 10)
        .await;
    browser
        .wait_for(&format!("{ARCHIVE_TAB} === 'Archive (0)'"), 10)
        .await;
    browser.assert_clean("the archive's count").await;
}

/// Where a row's Details is: at the right of its facts, or below them.
const DETAILS_PLACE: &str = "(() => {
  const row = document.querySelector('#history > li');
  const meta = row.querySelector('.row-facts').getBoundingClientRect();
  const summary = row.querySelector('details.entry-panel > summary').getBoundingClientRect();
  if (summary.top >= meta.bottom - 1) return 'below';
  return summary.left >= meta.right ? `after ${Math.round(summary.left)},${Math.round(summary.top)}` : 'over';
})()";

#[tokio::test]
async fn details_ends_the_line_of_a_rows_facts_and_stays_there_when_it_opens_and_a_phone_stacks_it()
{
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let stack = stack("history-browser-details", false, "").await;
    let id = support::sab::added(
        &support::sab::upload(
            &stack.serve,
            "mode=addfile&cat=tv&nzbname=Copper.Valley.S02E06.1080p.WEB-DL.DDP5.1.H.264-GRP",
            &stack.key(),
            &[("name", "Copper.nzb", stack.nzb.as_bytes())],
        )
        .await,
    );
    stack.completed(&id).await;
    let visit = Visit::of(&stack).await;
    let url = base(&stack);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/history")).await;
    browser
        .wait_for(&format!("{} !== null", row_of(&id)), 15)
        .await;
    let closed = browser.eval(DETAILS_PLACE).await;
    assert!(
        closed.as_str().unwrap().starts_with("after "),
        "a row is two lines, with Details after its facts: {closed}"
    );
    browser
        .click(&format!("#job-{id} details.entry-panel > summary"))
        .await;
    browser
        .wait_for(
            &format!("document.querySelector('#job-{id} details.entry-panel .entry-detail').checkVisibility()"),
            5,
        )
        .await;
    assert_eq!(
        browser.eval(DETAILS_PLACE).await,
        closed,
        "the summary stays under the pointer when it opens"
    );
    browser
        .call(serde_json::json!({"cmd": "viewport", "width": 390, "height": 844, "mobile": true}))
        .await;
    browser
        .wait_for(&format!("{DETAILS_PLACE} === 'below'"), 5)
        .await;
    browser.assert_clean("the place of Details").await;
}

const PHONE: (u32, u32) = (390, 844);

/// `count` jobs in history, added as `Show.S01E..` and completed.
async fn finished(stack: &Stack, from: usize, count: usize) -> Vec<String> {
    let mut ids = Vec::new();
    for n in from..from + count {
        ids.push(
            stack
                .add(&format!("Harbour.Patrol.S01E{n:02}.1080p.WEB-DL-GRP"))
                .await,
        );
    }
    for id in &ids {
        stack.completed(id).await;
    }
    ids
}

async fn open_history(browser: &Browser, stack: &Stack, query: &str) -> Visit {
    let visit = Visit::of(stack).await;
    let url = base(stack);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/history{query}")).await;
    visit
}

/// Waits until the page has a row for each of `ids`.
async fn listed(browser: &Browser, ids: &[String]) {
    let all = serde_json::to_string(ids).unwrap();
    browser
        .wait_for(
            &format!("{all}.every((id) => document.getElementById('job-' + id) !== null)"),
            60,
        )
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bulk_question_that_was_open_while_jobs_finished_takes_the_jobs_it_counted() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let stack = stack("history-browser-counted", false, "").await;
    let seen = finished(&stack, 1, 2).await;
    let _visit = open_history(&browser, &stack, "").await;
    listed(&browser, &seen).await;
    browser.click("[data-bulk=completed]").await;
    assert_eq!(
        browser.question().await,
        "Remove all 2 completed jobs from history? Their files stay."
    );
    // A later second than the last job that was counted.
    // timing: a floor: the wait puts the next finish in another second, and a slow machine only
    // makes it later.
    tokio::time::sleep(std::time::Duration::from_millis(1_100)).await;
    let later = finished(&stack, 3, 1).await;
    listed(&browser, &later).await;
    browser.confirm().await;
    browser
        .wait_for(
            "document.getElementById('notice-text').textContent === 'Removed 2 completed jobs from history.'",
            15,
        )
        .await;
    browser
        .wait_for(
            "document.querySelectorAll('#history > li').length === 1",
            15,
        )
        .await;
    listed(&browser, &later).await;
    browser.assert_clean("a bulk act").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_retry_that_completes_says_so_and_drops_its_line_though_the_filter_hides_its_row() {
    let Some(browser) = Browser::start(PHONE.0, PHONE.1, "light").await else {
        return;
    };
    let source = support::files_source(&[("a.bin", 60_000)], 20_000);
    let stack = Stack::start(
        "history-browser-ended",
        Make {
            files: vec![("a.bin", 60_000)],
            part_size: 20_000,
            faults: Faults {
                missing: [source.message_id(0, 2)].into(),
                ..Faults::default()
            },
            ..Make::default()
        },
    )
    .await;
    set_password(&stack);
    let name =
        "The.Clockmakers.Daughter.of.Ostrava.S04E08.Low.Tide.1080p.WEB-DL.DDP5.1.H.264-HARBOUR";
    let failed = stack.add(name).await;
    stack.failed(&failed).await;
    stack.news.set_faults(Faults::default());
    stack.call("mode=pause").await;
    let _visit = open_history(&browser, &stack, "?failed=1").await;
    listed(&browser, std::slice::from_ref(&failed)).await;
    browser
        .click(&format!("#job-{failed} button[data-post$='/retry']"))
        .await;
    browser
        .wait_for("document.querySelector('#retrying li') !== null", 10)
        .await;
    assert_eq!(
        browser
            .eval("document.documentElement.scrollWidth > innerWidth || document.querySelector('#retrying li').scrollWidth > document.querySelector('#retrying li').clientWidth")
            .await,
        false,
        "the long name wraps"
    );
    stack.call("mode=resume").await;
    browser
        .wait_for("document.querySelector('#retrying li') === null", 30)
        .await;
    assert_eq!(
        browser
            .eval("[document.getElementById('notice-text').textContent, document.getElementById('notice').dataset.kind, document.querySelectorAll('#history > li').length]")
            .await,
        json!([format!("{name} completed."), "ok", 0])
    );
    browser.assert_clean("the end of a retry").await;
}

#[tokio::test]
async fn the_password_dialog_names_its_job_and_opens_with_the_password_that_was_tried() {
    let Some(browser) = Browser::start(PHONE.0, PHONE.1, "light").await else {
        return;
    };
    let stack = Stack::start(
        "history-browser-tried",
        Make {
            fixture: Some("dod5-password-data"),
            part_size: 10_000,
            ..Make::default()
        },
    )
    .await;
    set_password(&stack);
    let wrong = stack
        .add_nzb("Vault.One", stack.nzb.as_bytes(), "&password=hunter-1")
        .await;
    let none = stack.add_nzb("Vault.Two", stack.nzb.as_bytes(), "").await;
    for id in [&wrong, &none] {
        stack.failed(id).await;
    }
    let _visit = open_history(&browser, &stack, "").await;
    for (id, title, tried) in [
        (&wrong, "Retry Vault.One with a password", "hunter-1"),
        (&none, "Retry Vault.Two with a password", ""),
    ] {
        browser
            .click(&format!("#job-{id} button[data-retry-password]"))
            .await;
        assert_eq!(
            browser
                .eval("[document.getElementById('retry-title').textContent, document.getElementById('retry-password').value, document.activeElement.id, document.getElementById('retry-job').scrollWidth <= document.getElementById('retry-job').clientWidth]")
                .await,
            json!([title, tried, "retry-password", true])
        );
        browser.click("#retry-job button[value=no]").await;
    }
    browser.assert_clean("the password dialog").await;
}

#[tokio::test]
async fn the_folder_is_copied_where_the_browser_has_no_clipboard_api() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let stack = stack("history-browser-copy", false, "").await;
    let ids = finished(&stack, 1, 1).await;
    let _visit = open_history(&browser, &stack, "").await;
    listed(&browser, &ids).await;
    let name = "Harbour.Patrol.S01E01.1080p.WEB-DL-GRP";
    // A page at http://192.168.x.x has no `navigator.clipboard`, and this one is at 127.0.0.1.
    browser
        .eval(
            "Object.defineProperty(navigator, 'clipboard', { value: undefined });              document.addEventListener('copy', () => { window.copied = getSelection().toString(); }); true",
        )
        .await;
    browser
        .call(json!({"cmd": "permit", "origin": base(&stack), "permissions": ["clipboardReadWrite", "clipboardSanitizedWrite"]}))
        .await;
    browser.click(&format!("#job-{} summary", ids[0])).await;
    browser
        .eval(&format!(
            "document.querySelector('#job-{} button[data-copy]').focus(); true",
            ids[0]
        ))
        .await;
    browser.press("Enter").await;
    browser
        .wait_for(
            &format!(
                "document.querySelector('#job-{} button[data-copy]').textContent === 'Copied'",
                ids[0]
            ),
            5,
        )
        .await;
    assert_eq!(
        browser.eval("window.copied").await,
        stack.folder(name).to_str().unwrap()
    );
    browser.assert_clean("a copied folder").await;
}
