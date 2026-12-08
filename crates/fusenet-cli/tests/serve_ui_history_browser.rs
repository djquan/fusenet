//! The History page in headless Chrome against a real `fusenet serve` and news server: what the
//! page does by itself once a button has answered, which a request-level test cannot see. The
//! line a Retry leaves goes when the new job's row arrives, the Archive tab's count follows the
//! list, and a row whose archive needs a password asks for it from its own button.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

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
const ARCHIVE_TAB: &str = "document.querySelector('nav.tabs-lite a:last-child').textContent";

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
            "document.querySelector('#retrying li')?.textContent.startsWith('Retrying Vault.Seven') && document.querySelector('#retrying li').dataset.job",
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
        .wait_for(&format!("document.getElementById('{new}') !== null"), 60)
        .await;
    // timing: the line goes in the settle of the swap that brought the row, 20 ms after it; the
    // 2 s are far beyond that, and short of anything else that would take the line away.
    browser
        .wait_for("document.querySelector('#retrying li') === null", 2)
        .await;
    assert_eq!(
        browser
            .eval(&format!(
                "document.querySelector('#{new} [data-f=headline]').textContent"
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

    browser.click("nav.tabs-lite a:last-child").await;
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

/// Where a row's Details is: on the line of its facts, or below them.
const DETAILS_PLACE: &str = "(() => {
  const row = document.querySelector('#history > li');
  const meta = row.querySelector('.entry-meta').getBoundingClientRect();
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
