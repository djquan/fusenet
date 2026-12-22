//! The Queue page in headless Chrome against a real `fusenet serve` and news server: what stays in
//! its place while the queue changes (a job that is paused, the rows under a selection), Find's
//! words, and what a phone shows first.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use fusenet_testserver::Faults;
use support::browser::Browser;
use support::stack::{Make, Stack};
use support::ui::{Visit, set_password};

async fn open_queue(browser: &Browser, stack: &Stack, query: &str) {
    let visit = Visit::of(stack).await;
    let url = format!("http://{}", stack.serve.addr);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/queue{query}")).await;
}

/// Waits until the rows of the page are `ids`, in that order.
async fn order_is(browser: &Browser, ids: &[&String]) {
    let wanted = serde_json::to_string(ids).unwrap();
    browser
        .wait_for(
            &format!(
                "JSON.stringify(Array.from(document.querySelectorAll('#queue > li'), (row) => row.id.slice(4))) === {wanted:?}"
            ),
            20,
        )
        .await;
}

fn status(id: &str) -> String {
    format!("document.querySelector('#job-{id} [data-f=status]').textContent")
}

/// Four jobs of which the first downloads, from a news server so slow that none ends while the
/// test runs: 6 MB on four connections of 20 KB a second each.
async fn slow_queue(name: &str) -> (Stack, [String; 4]) {
    let stack = Stack::start(
        name,
        Make {
            files: vec![
                ("a.bin", 6_000_000),
                ("b.bin", 6_000_000),
                ("c.bin", 6_000_000),
                ("d.bin", 6_000_000),
            ],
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
    let mut ids = Vec::new();
    for (file, name) in ["Alpha", "Bravo", "Charlie", "Delta"]
        .into_iter()
        .enumerate()
    {
        ids.push(stack.add_nzb(name, &stack.nzb_of(file), "").await);
    }
    (stack, ids.try_into().unwrap())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_job_that_is_paused_stays_where_it_was_until_it_is_resumed_or_moved() {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let (stack, [alpha, bravo, charlie, delta]) = slow_queue("queue-browser-pin").await;
    open_queue(&browser, &stack, "").await;
    browser
        .wait_for(&format!("{} === 'Downloading'", status(&alpha)), 30)
        .await;
    order_is(&browser, &[&alpha, &bravo, &charlie, &delta]).await;
    let button = |id: &str| format!("#job-{id} .row-actions > button:first-child");
    let place = format!(
        "(() => {{ const r = document.querySelector('{}').getBoundingClientRect(); return [r.right, r.top]; }})()",
        button(&alpha)
    );
    let before = browser.eval(&place).await;

    browser.click(&button(&alpha)).await;
    browser
        .wait_for(&format!("{} === 'Paused'", status(&alpha)), 20)
        .await;
    browser
        .wait_for(&format!("{} === 'Downloading'", status(&bravo)), 30)
        .await;
    order_is(&browser, &[&alpha, &bravo, &charlie, &delta]).await;
    assert_eq!(
        browser.eval(&place).await,
        before,
        "Resume is where Pause was, though the job that runs is above it in a page made now"
    );

    // Another job that moves goes to its place around the one that stands still.
    browser
        .click(&format!("#job-{delta} button[data-menu]"))
        .await;
    browser
        .click("#row-menu button[data-act='move/first']")
        .await;
    order_is(&browser, &[&alpha, &bravo, &delta, &charlie]).await;

    // Resumed, it takes the place the queue gives it.
    browser.click(&button(&alpha)).await;
    browser
        .wait_for(&format!("{} === 'Queued'", status(&alpha)), 20)
        .await;
    order_is(&browser, &[&bravo, &delta, &alpha, &charlie]).await;

    // Paused again, and moved: it goes, and a notice says where to.
    browser.click(&button(&alpha)).await;
    browser
        .wait_for(&format!("{} === 'Paused'", status(&alpha)), 20)
        .await;
    browser
        .click(&format!("#job-{alpha} button[data-menu]"))
        .await;
    browser
        .click("#row-menu button[data-act='move/last']")
        .await;
    order_is(&browser, &[&bravo, &delta, &charlie, &alpha]).await;
    assert_eq!(
        browser
            .eval("document.getElementById('notice-text').textContent")
            .await,
        "Alpha is at the bottom."
    );
    browser.assert_clean("a paused job").await;
}
