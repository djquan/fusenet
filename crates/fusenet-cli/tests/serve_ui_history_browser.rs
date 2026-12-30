//! The History page in headless Chrome against a real `fusenet serve` and news server: what the
//! page does by itself once a button has answered, which a request-level test cannot see. The
//! line a Retry leaves goes when the new job ends, whatever the filter, the Archive tab's count
//! follows the list, a row whose archive needs a password asks for it by name with the one that
//! was tried, a job that finishes moves nothing the reader looks at, a bulk act takes what its
//! question counted, Copy works without the clipboard API, and a phone shows the list at once.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use fusenet_testserver::Faults;
use serde_json::{Value, json};
use support::browser::{Browser, FACES};
use support::sab::nzb;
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

#[tokio::test]
async fn an_archive_password_stays_with_its_failure_when_home_refreshes() {
    let Some(browser) = Browser::start(344, 800, "dark").await else {
        return;
    };
    let stack = Stack::start(
        "home-password",
        Make {
            fixture: Some("dod5-password-data"),
            part_size: 10_000,
            ..Make::default()
        },
    )
    .await;
    set_password(&stack);
    let first = stack.add_nzb("Vault.One", stack.nzb.as_bytes(), "").await;
    stack.failed(&first).await;
    let visit = Visit::of(&stack).await;
    let url = base(&stack);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/")).await;
    let password = |id: &str| {
        format!("document.querySelector(\"form[action$='/{id}/retry'] input[type=password]\")")
    };
    browser
        .eval(&format!("{}.value = 'only-for-one'", password(&first)))
        .await;
    let second = stack.add_nzb("Vault.Two", stack.nzb.as_bytes(), "").await;
    stack.failed(&second).await;
    browser
        .wait_for(&format!("{} !== null", password(&second)), 45)
        .await;
    assert_eq!(
        browser.eval(&format!("{}.value", password(&second))).await,
        ""
    );
    assert_eq!(
        browser.eval(&format!("{}.value", password(&first))).await,
        "only-for-one"
    );
    for face in FACES {
        browser.face(face).await;
        browser.assert_on_screen(face).await;
    }
    browser.assert_clean("passwords on Home").await;
}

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
    // The new job waits in the queue until its line has been read. It has every article, so that a
    // news server that holds one does not hold it.
    stack.call("mode=pause").await;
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

    stack.call("mode=resume").await;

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
async fn details_stands_at_the_right_of_a_rows_facts_and_stays_there_when_it_opens() {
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
    let phone = browser.eval(DETAILS_PLACE).await;
    assert!(phone.as_str().unwrap().starts_with("after "), "{phone}");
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

fn top_of(id: &str) -> String {
    format!("{}.getBoundingClientRect().top", row_of(id))
}

#[tokio::test(flavor = "multi_thread")]
async fn jobs_that_finish_move_no_row_that_is_being_read_and_come_in_when_the_reader_is_at_the_top()
{
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let stack = stack("history-browser-still", false, "").await;
    let mut all = finished(&stack, 10, 24).await;
    let _visit = open_history(&browser, &stack, "").await;
    listed(&browser, &all).await;
    let mut next = 40;
    for (width, height) in [(1280, 800), PHONE] {
        browser
            .call(json!({"cmd": "viewport", "width": width, "height": height, "mobile": width == PHONE.0}))
            .await;
        // A Details that is open above the screen, one open on it, and the menu of a row on it.
        let (above, read) = (all[all.len() - 2].clone(), all[all.len() - 14].clone());
        for id in [&above, &read] {
            browser
                .eval(&format!(
                    "{}.querySelector('details.entry-panel').open = true",
                    row_of(id)
                ))
                .await;
        }
        browser
            .eval(&format!(
                "scrollBy({{ top: {} - 200, behavior: 'instant' }}); scrollY",
                top_of(&read)
            ))
            .await;
        let menu_row = all[all.len() - 15].clone();
        browser
            .click(&format!("#job-{menu_row} button[data-menu]"))
            .await;
        browser
            .wait_for("document.getElementById('row-menu').hidden === false", 5)
            .await;
        let places = format!("[{}, {}]", top_of(&read), top_of(&menu_row));
        let before: Vec<f64> = serde_json::from_value(browser.eval(&places).await).unwrap();
        assert!((before[0] - 200.0).abs() < 1.0, "{before:?}");

        // One at a time too: each is a swap of its own, and what each is off by must not add up.
        for count in [3, 1, 1, 1, 1, 1] {
            let new = finished(&stack, next, count).await;
            next += count;
            listed(&browser, &new).await;
            all.extend(new);
            // The place after the frames that lay out what came in.
            browser
                .eval("new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(() => done(true))))")
                .await;
            let after: Vec<f64> = serde_json::from_value(browser.eval(&places).await).unwrap();
            for (was, is) in before.iter().zip(&after) {
                assert!(
                    (was - is).abs() <= 1.0,
                    "{width}: rows at {before:?} went to {after:?}"
                );
            }
            assert_eq!(
                browser
                    .eval(&format!(
                        "[document.getElementById('row-menu').hidden, {}.querySelector('details.entry-panel').open, {}.querySelector('details.entry-panel').open]",
                        row_of(&read),
                        row_of(&above)
                    ))
                    .await,
                json!([false, true, true]),
                "what was open is open"
            );
        }
        // The menu still belongs to its row, whose element is another one by now.
        browser.press("Escape").await;
        assert_eq!(
            browser
                .eval("document.activeElement.closest('li')?.id")
                .await,
            format!("job-{menu_row}")
        );

        browser
            .eval("scrollTo({ top: 0, behavior: 'instant' }); scrollY")
            .await;
        let new = finished(&stack, next, 1).await;
        next += 1;
        listed(&browser, &new).await;
        assert_eq!(
            browser
                .eval("[scrollY, document.querySelector('#history > li').id]")
                .await,
            json!([0, format!("job-{}", new[0])]),
            "at the top the new row is seen"
        );
        all.extend(new);
    }
    browser.assert_clean("a list that holds still").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_told_while_the_list_is_being_fetched_is_fetched_after_it() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let stack = stack("history-browser-inflight", false, "").await;
    let first = finished(&stack, 1, 1).await;
    let _visit = open_history(&browser, &stack, "").await;
    listed(&browser, &first).await;
    // The answer of the list's next fetch is kept from the page until the test lets it go.
    browser
        .eval(
            "(() => { const send = XMLHttpRequest.prototype.send; window.asked = 0;              XMLHttpRequest.prototype.send = function (body) {                window.asked += 1;                if (window.asked > 1) return send.call(this, body);                const answer = this.onload;                this.onload = () => { window.letGo = () => answer.call(this); };                return send.call(this, body); }; return true; })()",
        )
        .await;
    let second = finished(&stack, 2, 1).await;
    browser
        .wait_for("typeof window.letGo === 'function'", 20)
        .await;
    browser
        .eval("window.told = 0; document.body.addEventListener('sse:history', () => { window.told += 1; }); true")
        .await;
    let third = finished(&stack, 3, 1).await;
    browser.wait_for("window.told > 0", 20).await;
    browser.eval("window.letGo(); true").await;
    listed(&browser, &[first, second, third].concat()).await;
    browser.assert_clean("a change during a fetch").await;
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
        browser
            .wait_for("document.getElementById('retry-job').open", 10)
            .await;
        assert_eq!(
            browser
                .eval("[document.getElementById('retry-title').textContent, document.getElementById('retry-password').value, document.activeElement.id, document.getElementById('retry-job').scrollWidth <= document.getElementById('retry-job').clientWidth]")
                .await,
            json!([title, tried, "retry-password", true])
        );
        browser.click("#retry-job button[value=no]").await;
        browser
            .wait_for("document.getElementById('retry-password').value === ''", 10)
            .await;
    }
    browser.assert_clean("the password dialog").await;
}

/// Back and Forward restore a position without copying the page or the filter into storage.
#[tokio::test]
async fn no_password_is_left_in_the_browser_and_back_returns_to_the_list_and_its_place() {
    let Some(browser) = Browser::start(PHONE.0, 500, "light").await else {
        return;
    };
    let stack = Stack::start(
        "history-browser-storage",
        Make {
            fixture: Some("dod5-password-data"),
            part_size: 10_000,
            ..Make::default()
        },
    )
    .await;
    set_password(&stack);
    let mut ids = Vec::new();
    for n in 1..=8 {
        let name = format!("Vault.S01E0{n}");
        ids.push(
            stack
                .add_nzb(&name, stack.nzb.as_bytes(), "&password=hunter-1")
                .await,
        );
    }
    for id in &ids {
        stack.failed(id).await;
    }
    let _visit = open_history(&browser, &stack, "").await;
    listed(&browser, &ids).await;
    let stored = "JSON.stringify([{ ...sessionStorage }, { ...localStorage }])";
    let shown = |search: &str, count: usize| {
        format!(
            "document.readyState === 'complete' && location.search === '{search}' \
             && document.querySelectorAll('#history > li').length === {count}"
        )
    };

    // The last row but one is at the top of the screen when the list is narrowed to one job.
    browser
        .eval("scrollTo(0, document.querySelector('#history > li:nth-child(6)').offsetTop); window.__top = scrollY; true")
        .await;
    let top = browser.eval("window.__top").await;
    assert!(top.as_f64().unwrap() > 300.0, "{top}");
    browser
        .eval("(() => { const find = document.getElementById('history-search'); find.value = 'E03'; find.dispatchEvent(new Event('input', { bubbles: true })); return true; })()")
        .await;
    browser.wait_for(&shown("?search=E03", 1), 15).await;
    let kept = browser.eval(stored).await;
    assert!(!kept.as_str().unwrap().contains("hunter-1"), "{kept}");

    browser.eval("history.back(); true").await;
    browser.wait_for(&shown("", 8), 15).await;
    browser.wait_for(&format!("scrollY === {top}"), 5).await;
    assert_eq!(
        browser
            .eval("document.getElementById('history-search').value")
            .await,
        ""
    );
    browser
        .click(&format!("#job-{} button[data-menu]", ids[2]))
        .await;
    assert_eq!(
        browser
            .eval("document.getElementById('row-menu').checkVisibility()")
            .await,
        true,
        "the page works as one that was just opened"
    );
    browser.press("Escape").await;
    browser.eval("history.forward(); true").await;
    browser.wait_for(&shown("?search=E03", 1), 15).await;
    assert_eq!(
        browser
            .eval("document.getElementById('history-search').value")
            .await,
        "E03"
    );

    let after = browser.eval(stored).await;
    assert!(
        !after.as_str().unwrap().contains("search=E03"),
        "tab storage must not keep the search query: {after}"
    );
    browser.assert_clean("Back over the filters").await;
    browser
        .eval("document.querySelector('form[action$=\"/logout\"]').requestSubmit(); true")
        .await;
    browser.wait_for("location.pathname === '/login'", 15).await;
    let kept = browser.eval(stored).await;
    assert!(!kept.as_str().unwrap().contains("hunter-1"), "{kept}");
    // The page that was left may have asked for its stream a moment before, and is refused it.
    browser
        .assert_clean_but("the log out", &["status of 401", "[object Event]"])
        .await;
}

/// The focus was on the body: a keyboard started again at the top of the page.
#[tokio::test(flavor = "multi_thread")]
async fn after_a_bulk_act_the_focus_is_on_what_is_left_of_the_lists_line() {
    let Some(browser) = Browser::start(PHONE.0, PHONE.1, "light").await else {
        return;
    };
    let stack = stack("history-browser-bulk-focus", false, "").await;
    let done = finished(&stack, 1, 1).await;
    let _visit = open_history(&browser, &stack, "").await;
    for (n, width) in [PHONE.0, 1280].into_iter().enumerate() {
        let gone = stack
            .add_nzb(
                &format!("Gone.{n}"),
                &nzb(&format!("bulkfocus{n}"), None),
                "",
            )
            .await;
        stack.failed(&gone).await;
        browser
            .call(json!({"cmd": "viewport", "width": width, "height": 844, "mobile": width == PHONE.0}))
            .await;
        listed(&browser, &[gone, done[0].clone()]).await;
        if width == PHONE.0 {
            browser.click("#history-acts summary").await;
        }
        browser.click("[data-bulk=failed]").await;
        browser.confirm().await;
        browser
            .wait_for(
                "document.querySelectorAll('#history > li').length === 1 && !document.querySelector('[data-bulk=failed]')",
                15,
            )
            .await;
        // The wide page has no More: its acts stand in the line.
        let focused = if width == PHONE.0 {
            "document.activeElement === document.querySelector('#history-acts summary')"
        } else {
            "document.activeElement.id === 'history-count'"
        };
        browser.wait_for(focused, 5).await;
    }
    browser.click("[data-bulk=completed]").await;
    browser.confirm().await;
    browser
        .wait_for(
            "document.querySelectorAll('#history > li').length === 0",
            15,
        )
        .await;
    browser
        .wait_for("document.activeElement.id === 'history-count'", 5)
        .await;
    browser.assert_clean("the focus after a bulk act").await;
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
            "Object.defineProperty(navigator, 'clipboard', { value: undefined });              document.addEventListener('copy', () => { window.copied = getSelection().toString(); }); \
             new MutationObserver((all) => { if (all.some((one) => one.target.textContent === 'Copied')) window.said = true; }) \
               .observe(document.getElementById('history'), { childList: true, subtree: true }); true",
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
    // The button says so for two seconds and a half, which a slow machine may not look at.
    browser.wait_for("window.said === true", 5).await;
    assert_eq!(
        browser.eval("window.copied").await,
        stack.folder(name).to_str().unwrap()
    );
    browser.assert_clean("a copied folder").await;
}

/// The rows of a phone's list that are taller than they may be, by the lines their name takes: 96 px,
/// or 120 px for a name of two, at the text size those were set for, so in rem.
pub const ROW_FITS: &str = "(list) => Array.from(document.querySelectorAll(list + ' > li')).map((row) => {     const name = row.querySelector('.row-name');     const lines = Math.round(name.getBoundingClientRect().height / parseFloat(getComputedStyle(name).lineHeight));     return [name.textContent, lines, row.getBoundingClientRect().height]; })     .filter(([, lines, height]) => lines > 2 || height > (lines === 1 ? 6 : 7.5) * parseFloat(getComputedStyle(document.documentElement).fontSize))";

/// The failed rows of a phone's History that say less than they must, or are not as tall as the rest:
/// why a job failed is whole whatever it takes, and what it takes comes off the line under it, for as
/// long as that is one line. Each headline is tried in the row of the first failed job.
const ENTRY_GIVES: &str = "(() => { \
    const row = document.querySelector('.entry--failed'); \
    const headline = row.querySelector('.entry-headline'); \
    const said = headline.textContent; \
    const plain = row.getBoundingClientRect().height; \
    const line = parseFloat(getComputedStyle(headline).lineHeight); \
    const wrong = []; \
    for (const words of [said, 'Needs a password', 'Not enough repair data', 'Work folder belongs to another job']) { \
      headline.textContent = words; \
      const box = headline.getBoundingClientRect(); \
      const lines = Math.round(box.height / line); \
      const when = row.querySelector('.row-facts time'); \
      const shown = when.checkVisibility() && when.getBoundingClientRect().height > 0; \
      const facts = row.querySelector('.row-facts').getBoundingClientRect(); \
      if (headline.scrollWidth > headline.clientWidth + 1 || box.bottom > facts.bottom + 1) wrong.push([words, 'cut']); \
      if (lines <= 2 && Math.abs(row.getBoundingClientRect().height - plain) > 0.5) wrong.push([words, 'taller']); \
      if (shown !== (lines === 1)) wrong.push([words, 'time', lines, shown]); \
    } \
    headline.textContent = said; \
    return wrong; })()";

#[tokio::test]
async fn on_a_phone_history_starts_with_its_rows_and_each_is_short() {
    let Some(browser) = Browser::start(PHONE.0, PHONE.1, "light").await else {
        return;
    };
    let stack = Stack::start(
        "history-browser-phone",
        Make {
            fixture: Some("dod5-password-data"),
            part_size: 10_000,
            ..Make::default()
        },
    )
    .await;
    set_password(&stack);
    let password = format!(
        "&password={}",
        support::sab::urlencode(&support::fixture_password("dod5-password-data"))
    );
    let long = "Midnight.at.the.Paper.Mill.S03E05.720p.WEB.h264-FERRY";
    let mut ids = Vec::new();
    for name in ["Quarry.S01E01", long] {
        ids.push(stack.add_nzb(name, stack.nzb.as_bytes(), &password).await);
    }
    for name in ["Locked.One", &format!("Locked.{long}")[..50]] {
        ids.push(stack.add_nzb(name, stack.nzb.as_bytes(), "").await);
    }
    ids.push(stack.add_nzb("Gone.One", &nzb("phonegone", None), "").await);
    for id in &ids {
        stack
            .until(id, "ended", |list, slot| {
                list == "history" && matches!(slot.get("status").str(), "Completed" | "Failed")
            })
            .await;
    }
    let _visit = open_history(&browser, &stack, "").await;
    browser
        .call(json!({"cmd": "viewport", "width": PHONE.0, "height": PHONE.1, "mobile": true}))
        .await;
    listed(&browser, &ids).await;
    let first = browser
        .eval("document.querySelector('#history > li').getBoundingClientRect().top")
        .await;
    assert!(first.as_f64().unwrap() <= 360.0, "{first}");
    for words in ["just now", "Sep 28, 2026, 11:32 AM"] {
        browser
            .eval(&format!("for (const time of document.querySelectorAll('time[data-ts]')) time.textContent = '{words}'; true"))
            .await;
        for face in FACES {
            browser.face(face).await;
            assert_eq!(
                browser.eval(&format!("({ROW_FITS})('#history')")).await,
                Value::Array(Vec::new()),
                "{face}: {words}"
            );
            browser.assert_on_screen(face).await;
            assert_eq!(
                browser.eval(ENTRY_GIVES).await,
                json!([]),
                "{face}: {words}"
            );
        }
        browser.face("own").await;
    }
    assert_eq!(
        browser
            .eval("Array.from(document.querySelectorAll('.entry-detail')).filter((panel) => !panel.querySelector('time[data-ts]')).length")
            .await,
        0,
        "when it finished, which a long reason takes the line of, is in the Details"
    );

    // Details is a word there too: a bare mark beside Retry read as Play.
    assert_eq!(
        browser
            .eval("Array.from(document.querySelectorAll('.entry-panel > summary')).filter((s) => !/^Details\\b/.test(s.innerText) || s.textContent !== `Details of ${s.closest('li').querySelector('.row-name').textContent}` || parseFloat(getComputedStyle(s).fontSize) < 12 || s.getBoundingClientRect().height < 44).length")
            .await,
        0
    );

    // What there is to do to all of it, and what it adds up to, is behind one button.
    let more = "(() => { const menu = document.querySelector('#history-acts .menu-items'); const r = menu.getBoundingClientRect(); return [menu.checkVisibility(), r.left >= 0 && r.right <= innerWidth, menu.querySelector('.facts-line')?.checkVisibility() ?? null]; })()";
    assert_eq!(browser.eval(more).await[0], false);
    browser.click("#history-acts summary").await;
    assert_eq!(browser.eval(more).await, json!([true, true, true]));
    assert_eq!(
        browser
            .eval("[document.documentElement.scrollWidth, document.getElementById('history-sizes').checkVisibility()]")
            .await,
        json!([PHONE.0, false])
    );
    browser.assert_clean("History on a phone").await;
}

/// A job ends in the moment that htmx takes to settle the list a filter brought, which is made long
/// here. Neither the list that left nor the one that came hears of it, and the page asks all the same.
#[tokio::test(flavor = "multi_thread")]
async fn a_job_that_ends_while_a_filtered_list_settles_is_on_the_page() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let stack = stack("history-browser-settling", false, "").await;
    let first = finished(&stack, 10, 1).await;
    let _visit = open_history(&browser, &stack, "").await;
    listed(&browser, &first).await;
    browser
        .eval(
            "htmx.config.defaultSettleDelay = 6000; window.swapped = false; \
             document.body.addEventListener('htmx:afterSwap', () => { swapped = true; }); \
             const find = document.getElementById('history-search'); find.value = '.'; \
             find.dispatchEvent(new Event('input', { bubbles: true })); true",
        )
        .await;
    browser.wait_for("swapped", 15).await;
    let second = finished(&stack, 20, 1).await;
    listed(&browser, &second).await;
}

#[tokio::test]
async fn a_phone_can_check_a_failed_download_without_retrying() {
    let Some(browser) = Browser::start(344, 800, "dark").await else {
        return;
    };
    let stack = stack("history-sample", false, "").await;
    let id = stack.add_nzb("Broken.Show", &nzb("broken", None), "").await;
    stack.failed(&id).await;
    let visit = Visit::of(&stack).await;
    let url = base(&stack);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/history")).await;
    let row = row_of(&id);
    browser
        .eval(&format!("{row}.querySelector('details').open = true"))
        .await;
    let button = format!("{row}.querySelector('[data-check-availability]')");
    browser.eval(&format!("{button}.click()")).await;
    browser
        .wait_for(
            &format!("{row}.textContent.includes('2 missing') && !{button}.disabled"),
            20,
        )
        .await;
    for face in FACES {
        browser.face(face).await;
        assert_eq!(
            browser
                .eval("document.documentElement.scrollWidth <= innerWidth")
                .await,
            json!(true)
        );
    }
    let next = stack
        .add_nzb("Another.Show", &nzb("another", None), "")
        .await;
    stack.failed(&next).await;
    browser
        .wait_for(&format!("{} !== null", row_of(&next)), 45)
        .await;
    assert_eq!(
        browser
            .eval(&format!("{row}.querySelector('[data-sample]').textContent"))
            .await,
        json!("Sample · 0 of 2 available · 2 missing")
    );
    assert_eq!(
        browser
            .eval(&format!(
                "{}.querySelector('[data-sample]').textContent",
                row_of(&next)
            ))
            .await,
        json!("")
    );
    browser
        .eval("localStorage.setItem('fusenet.language:', 'es')")
        .await;
    browser.goto(&format!("{url}/history")).await;
    browser
        .eval(&format!("{row}.querySelector('details').open = true"))
        .await;
    for face in FACES {
        browser.face(face).await;
        assert_eq!(
            browser
                .eval(&format!(
                    "Array.from({row}.querySelectorAll('[data-check-availability], .entry-detail > a.btn'), \
                     e => [e.textContent, e.lang, e.scrollWidth <= e.clientWidth + 1, \
                     e.getBoundingClientRect().right <= innerWidth])"
                ))
                .await,
            json!([
                ["Comprobar disponibilidad", "es", true, true],
                ["Misma causa", "es", true, true],
                ["Buscar similares", "es", true, true]
            ]),
            "{face}"
        );
    }
    browser.assert_clean("the availability sample").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn folding_history_keeps_the_selected_download_and_its_neighbors_in_reach() {
    let Some(browser) = Browser::start(344, 830, "dark").await else {
        return;
    };
    let stack = stack("history-inspect", false, "").await;
    let ids = finished(&stack, 21, 15).await;
    let _visit = open_history(&browser, &stack, "").await;
    listed(&browser, &ids).await;
    let panel = "#history .entry-panel[open]";
    for face in FACES {
        browser.face(face).await;
        let selected = browser.eval("(() => { const row = document.querySelector('#history > li:nth-child(9)'); row.scrollIntoView({block:'center', behavior:'instant'}); row.querySelector('.entry-panel > summary').focus(); return row.id; })()").await;
        browser.press("Enter").await;
        browser
            .wait_for(
                "document.querySelectorAll('#history .entry-panel[open]').length === 1",
                5,
            )
            .await;
        for width in [344, 720, 854, 980, 320] {
            browser
                .call(json!({"cmd":"viewport","width":width,"height":820,"mobile":true,"scale":2}))
                .await;
            browser.eval("new Promise(done => requestAnimationFrame(() => requestAnimationFrame(() => done(true))))").await;
            let view = browser.eval(r#"(() => {
              const panel = document.querySelector('#history .entry-panel[open]');
              const row = panel.closest('.entry');
              const box = row.getBoundingClientRect();
              const content = panel.querySelector('.entry-detail');
              const detail = content.getBoundingClientRect();
              const summary = panel.querySelector('summary').getBoundingClientRect();
              const controls = [...panel.querySelectorAll('[data-browse]')];
              const title = row.querySelector('.row-name').getBoundingClientRect();
              const actions = row.querySelector('.row-actions').getBoundingClientRect();
              const fits = el => { const r = el.getBoundingClientRect(); return r.height >= 44 && r.left >= 0 && r.right <= innerWidth && r.bottom <= innerHeight && r.top >= 0 && el.contains(document.elementFromPoint(r.x+r.width/2,r.y+r.height/2)); };
              return [row.id, panel.contains(document.activeElement), summary.top >= 0 && summary.bottom <= innerHeight,
                      detail.left >= box.right, detail.width > 0 && detail.right <= innerWidth && detail.top < innerHeight && detail.bottom > 0,
                      content.scrollWidth <= content.clientWidth + 1 && document.documentElement.scrollWidth <= innerWidth,
                      controls.length === 3 && controls.every(fits),
                      title.bottom <= Math.min(summary.top, actions.top) + 1];
            })()"#).await;
            assert_eq!(
                view,
                json!([selected, true, true, width >= 720, true, true, true, true]),
                "{face} at {width}"
            );
        }
        browser.click(&format!("{panel} [data-browse=older]")).await;
        assert_eq!(browser.eval("document.querySelector('#history > li:nth-child(10) .entry-panel').open && document.querySelectorAll('#history .entry-panel[open]').length === 1").await,json!(true));
        browser.click(&format!("{panel} [data-browse=newer]")).await;
        browser.click(&format!("{panel} [data-browse=close]")).await;
        assert_eq!(
            browser
                .eval("document.activeElement.closest('.entry')?.id")
                .await,
            selected
        );
        assert_eq!(
            browser
                .eval("document.querySelectorAll('#history .entry-panel[open]').length")
                .await,
            json!(0)
        );
    }
    browser.assert_clean("folding through history").await;
}

#[tokio::test]
async fn the_failure_menu_fits_the_cover_and_clears_with_its_checkbox() {
    let Some(browser) = Browser::start(344, 740, "dark").await else {
        return;
    };
    let stack = stack("history-cause-menu", false, "").await;
    let a = stack
        .add_nzb("Morning", &nzb("missing-morning", None), "")
        .await;
    stack.failed(&a).await;
    let b = stack
        .add_nzb("Evening", &nzb("missing-evening", None), "")
        .await;
    stack.failed(&b).await;
    let db = rusqlite::Connection::open(stack.serve.data_dir().join("fusenet.db")).unwrap();
    db.execute(
        "UPDATE job SET fail_kind='server_failure' WHERE nzo_id=?1",
        [&a],
    )
    .unwrap();
    open_history(&browser, &stack, "").await;
    browser.click("#history-failed").await;
    browser.wait_for("location.search.includes('failed=1') && document.querySelector('#history-cause')?.offsetWidth > 0", 15).await;
    browser.eval("(() => { const input = document.querySelector('#history-cause'); input.value='server_failure'; input.dispatchEvent(new Event('change',{bubbles:true})); return true; })()").await;
    browser
        .wait_for(
            &format!(
                "location.search.includes('cause=server_failure') && !!{} && !{}",
                row_of(&a),
                row_of(&b)
            ),
            15,
        )
        .await;
    for face in FACES {
        browser.face(face).await;
        for width in [320, 344, 390, 768, 854] {
            browser
                .call(json!({"cmd":"viewport","width":width,"height":740,"mobile":true}))
                .await;
            browser.assert_on_screen(face).await;
            assert_eq!(browser.eval("(() => { const r = document.getElementById('history-cause').getBoundingClientRect(); return r.width >= 100 && r.left >= 0 && r.right <= innerWidth; })()").await,true,"{face} at {width}");
            if width == 390 {
                let rows = browser
                    .eval(
                        "new Set(['#history-cause', '#history-acts summary'].map(selector => {
                            const r = document.querySelector(selector).getBoundingClientRect();
                            return Math.round(r.top + r.height / 2);
                        })).size",
                    )
                    .await;
                assert_eq!(rows, 1, "Failure and More should share a row for {face}");
            }
        }
    }
    browser.click("#history-failed").await;
    listed(&browser, &[a, b]).await;
    assert_eq!(
        browser
            .eval("[location.search, document.getElementById('history-cause').offsetWidth]")
            .await,
        json!(["", 0])
    );
    browser.assert_clean("filtering history by cause").await;
}
