//! The Queue page in headless Chrome against a real `fusenet serve` and news server: what stays in
//! its place while the queue changes (a job that is paused, the rows under a selection), Find's
//! words, and what a phone shows first.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::serve_ui_browser::held;
use crate::serve_ui_history_browser::ROW_FITS;
use crate::support;

use fusenet_testserver::Faults;
use serde_json::{Value, json};
use support::browser::{Browser, FACES};
use support::sab::nzb;
use support::stack::{Make, Stack};
use support::ui::{Visit, set_password, stack};

const PHONE: (u32, u32) = (390, 844);

async fn open_queue(browser: &Browser, stack: &Stack, query: &str) {
    let visit = Visit::of(stack).await;
    let url = format!("http://{}", stack.serve.addr);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/queue{query}")).await;
}

async fn phone(browser: &Browser) {
    browser
        .call(json!({"cmd": "viewport", "width": PHONE.0, "height": PHONE.1, "mobile": true}))
        .await;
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

#[tokio::test(flavor = "multi_thread")]
async fn missing_articles_are_visible_on_home_and_queue_while_the_job_is_running() {
    let Some(browser) = Browser::start(344, 844, "dark").await else {
        return;
    };
    let stack = Stack::start(
        "queue-browser-missing",
        Make {
            files: vec![("a.bin", 1_000_000)],
            part_size: 20_000,
            ..Make::default()
        },
    )
    .await;
    set_password(&stack);
    stack.news.set_faults(Faults {
        missing: [stack.source.message_id(0, 2), stack.source.message_id(0, 3)].into(),
        hold: [support::last_article(&stack.source, 0)].into(),
        ..Faults::default()
    });
    let url = format!("http://{}", stack.serve.addr);
    browser
        .sign_in(&url, &Visit::of(&stack).await.session)
        .await;
    browser.goto(&format!("{url}/")).await;
    let id = stack.add("Harbor.Lights.S02E05").await;
    let count = format!("document.querySelector('#job-{id} [data-f=missing]')");
    for path in ["/", "/queue"] {
        if path != "/" {
            browser.goto(&format!("{url}{path}")).await;
        }
        browser
            .wait_for(&format!("{count}?.textContent === '2 missing'"), 30)
            .await;
        for face in FACES {
            browser.face(face).await;
            let fits = browser.eval(&format!(
                "(() => {{ const r = {count}.getBoundingClientRect(); return r.width > 0 && r.right <= innerWidth && document.documentElement.scrollWidth <= innerWidth; }})()"
            )).await;
            assert_eq!(fits, true, "{path} {face}");
        }
    }
    browser.click(&format!("#job-{id} button[data-menu]")).await;
    let link = browser
        .eval("document.querySelector('#row-menu a[data-similar]')?.getAttribute('href') ?? ''")
        .await;
    let href = link.as_str().unwrap();
    assert!(
        href.starts_with("/search?q=Harbor+Lights")
            && href.contains("season=2")
            && href.contains("ep=5"),
        "{href}"
    );
    browser.click("#row-menu a[data-similar]").await;
    browser.wait_for("location.pathname.endsWith('/search') && new URLSearchParams(location.search).get('ep') === '5'", 15).await;
    assert_eq!(
        stack.find(&id).await.unwrap().1.get("status").str(),
        "Downloading"
    );
    stack.news.set_faults(Faults::default());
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

    // Another job is moved: the page has the queue's own order again, so that the move is seen.
    browser
        .click(&format!("#job-{delta} button[data-menu]"))
        .await;
    browser
        .click("#row-menu button[data-act='move/first']")
        .await;
    order_is(&browser, &[&bravo, &delta, &alpha, &charlie]).await;

    // Paused in its place, Bravo stays there too, and a Move up of the row under it is seen.
    browser.click(&button(&bravo)).await;
    browser
        .wait_for(&format!("{} === 'Downloading'", status(&delta)), 30)
        .await;
    order_is(&browser, &[&bravo, &delta, &alpha, &charlie]).await;
    let order = async || -> Vec<String> {
        let queue = stack.call("mode=queue").await;
        let slots = queue.get("queue").get("slots").arr().iter();
        slots
            .map(|slot| slot.get("nzo_id").str().to_owned())
            .collect()
    };
    let before = order().await;
    browser
        .click(&format!("#job-{charlie} button[data-menu]"))
        .await;
    browser.click("#row-menu button[data-act='move/up']").await;
    let mut server = order().await;
    while server == before {
        tokio::task::yield_now().await;
        server = order().await;
    }
    let running_first: Vec<&String> = std::iter::once(&delta)
        .chain(server.iter().filter(|id| **id != delta))
        .collect();
    order_is(&browser, &running_first).await;
    browser.click(&button(&alpha)).await;
    browser
        .wait_for(&format!("{} === 'Queued'", status(&alpha)), 20)
        .await;
    browser.click(&button(&bravo)).await;
    browser
        .wait_for(&format!("{} === 'Queued'", status(&bravo)), 20)
        .await;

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
    order_is(&browser, &[&delta, &charlie, &bravo, &alpha]).await;
    assert_eq!(
        browser
            .eval("document.getElementById('notice-text').textContent")
            .await,
        "Alpha is at the bottom."
    );
    browser.assert_clean("a paused job").await;
}

const STREAM: &str = "*/native/v1/events*";

/// Keeps the page's requests for its stream in the browser until `release`.
async fn hold_the_stream(browser: &Browser) {
    browser
        .call(json!({"cmd": "hold", "pattern": STREAM}))
        .await;
}

/// Has the page count the answers to its requests in `answers`, each once htmx is done with it. A
/// button that is no longer in the page tells nobody of its answer.
async fn count_answers(browser: &Browser) {
    browser
        .eval(
            "window.answers = 0; const send = XMLHttpRequest.prototype.send; \
             XMLHttpRequest.prototype.send = function (body) { this.addEventListener('loadend', () => { answers += 1; }); send.call(this, body); }; true",
        )
        .await;
}

/// The page's stream begins after the page is there, and a person acts before it does.
#[tokio::test(flavor = "multi_thread")]
async fn a_job_that_is_paused_before_the_stream_begins_stays_where_it_was() {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let (stack, [alpha, bravo, charlie, delta]) = slow_queue("queue-browser-early").await;
    stack
        .until(&alpha, "downloading", |list, slot| {
            list == "queue" && slot.get("status").str() == "Downloading"
        })
        .await;
    hold_the_stream(&browser).await;
    open_queue(&browser, &stack, "").await;
    held(&browser, 1).await;
    order_is(&browser, &[&alpha, &bravo, &charlie, &delta]).await;
    browser
        .click(&format!("#job-{alpha} .row-actions > button:first-child"))
        .await;
    browser
        .wait_for(&format!("{} === 'Paused'", status(&alpha)), 20)
        .await;
    stack
        .until(&bravo, "downloading", |list, slot| {
            list == "queue" && slot.get("status").str() == "Downloading"
        })
        .await;
    browser.call(json!({"cmd": "release"})).await;
    browser
        .wait_for(&format!("{} === 'Downloading'", status(&bravo)), 20)
        .await;
    order_is(&browser, &[&alpha, &bravo, &charlie, &delta]).await;
    browser.assert_clean("a job paused early").await;
}

/// The answer to a button changes the page before its stream has said anything, and the queue may be
/// what the page was made from again by the time it does.
#[tokio::test]
async fn a_job_that_was_paused_and_resumed_before_the_stream_begins_is_not_shown_paused() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let stack = stack("queue-browser-turned", true, "").await;
    let id = stack.add_nzb("Turned", &nzb("turned", None), "").await;
    hold_the_stream(&browser).await;
    open_queue(&browser, &stack, "").await;
    held(&browser, 1).await;
    browser
        .click(&format!("#job-{id} .row-actions > button:first-child"))
        .await;
    browser
        .wait_for(&format!("{} === 'Paused'", status(&id)), 20)
        .await;
    stack
        .call(&format!("mode=queue&name=resume&value={id}"))
        .await;
    browser.call(json!({"cmd": "release"})).await;
    browser
        .wait_for(&format!("{} === 'Queued'", status(&id)), 20)
        .await;
    browser
        .assert_clean("a job that was paused and resumed")
        .await;
}

/// Has the page note the name of each event its stream brings.
async fn note_events(browser: &Browser) {
    browser
        .eval("window.told = []; document.body.addEventListener('htmx:sseBeforeMessage', (event) => told.push(event.detail.type)); true")
        .await;
}

/// The server hears of the press after the stream began, so what it did follows by the stream.
#[tokio::test(flavor = "multi_thread")]
async fn a_pause_that_is_on_its_way_as_the_stream_begins_keeps_the_job_where_it_was() {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let (stack, [alpha, bravo, charlie, delta]) = slow_queue("queue-browser-press").await;
    stack
        .until(&alpha, "downloading", |list, slot| {
            list == "queue" && slot.get("status").str() == "Downloading"
        })
        .await;
    let pause = format!("*/{alpha}/pause");
    hold_the_stream(&browser).await;
    browser.call(json!({"cmd": "hold", "pattern": pause})).await;
    open_queue(&browser, &stack, "").await;
    note_events(&browser).await;
    browser
        .click(&format!("#job-{alpha} .row-actions > button:first-child"))
        .await;
    held(&browser, 2).await;
    browser
        .call(json!({"cmd": "release", "pattern": STREAM}))
        .await;
    browser.wait_for("told.includes('numbers')", 20).await;
    browser
        .call(json!({"cmd": "release", "pattern": pause}))
        .await;
    browser
        .wait_for(&format!("{} === 'Paused'", status(&alpha)), 20)
        .await;
    browser
        .wait_for(&format!("{} === 'Downloading'", status(&bravo)), 20)
        .await;
    order_is(&browser, &[&alpha, &bravo, &charlie, &delta]).await;
    browser.assert_clean("a pause on its way").await;
}

/// The server did what the press asked and another client took it back, all before the stream began,
/// and the answer to the press comes last.
#[tokio::test]
async fn an_answer_that_is_older_than_the_first_word_of_the_stream_changes_nothing() {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let stack = stack("queue-browser-answer", true, "").await;
    let id = stack.add_nzb("Turned", &nzb("answer", None), "").await;
    for (button, path, resume, is_paused) in [
        (
            format!("#job-{id} .row-actions > button:first-child"),
            format!("*/{id}/pause"),
            format!("mode=queue&name=resume&value={id}"),
            format!("{} === 'Paused'", status(&id)),
        ),
        (
            ".pause > .btn".to_owned(),
            "*/queue/pause".to_owned(),
            "mode=resume".to_owned(),
            "document.querySelector('.state--paused') !== null".to_owned(),
        ),
    ] {
        hold_the_stream(&browser).await;
        browser
            .call(json!({"cmd": "hold", "pattern": path, "answers": true}))
            .await;
        open_queue(&browser, &stack, "").await;
        note_events(&browser).await;
        count_answers(&browser).await;
        browser.click(&button).await;
        held(&browser, 2).await;
        stack.call(&resume).await;
        browser
            .call(json!({"cmd": "release", "pattern": STREAM}))
            .await;
        browser.wait_for("told.includes('numbers')", 20).await;
        browser.call(json!({"cmd": "release"})).await;
        browser.wait_for("answers === 1", 20).await;
        assert_eq!(browser.eval(&is_paused).await, false, "{button}");
    }
    browser.assert_clean("an answer on its way").await;
}

/// An answer that is older than what the stream told changes no row, and says to the person all it
/// has to say: that the press was refused, that the job had left, and where the keyboard is.
#[tokio::test]
async fn an_answer_that_comes_late_is_still_told_to_the_person() {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let stack = stack("queue-browser-told", true, "").await;
    let mut ids = Vec::new();
    for n in 0..4 {
        let name = format!("Told.{n}");
        let nzb = nzb(&format!("told{n}"), None);
        ids.push(stack.add_nzb(&name, &nzb, "").await);
    }
    let says = |words: &str| {
        format!(
            "!document.getElementById('notice').hidden && document.getElementById('notice-text').textContent.includes('{words}')"
        )
    };
    // The page as a press left it, with the request on its way and the stream not begun.
    let press = async |id: &str, with: &str| {
        let pause = format!("*/{id}/pause");
        hold_the_stream(&browser).await;
        browser.call(json!({"cmd": "hold", "pattern": pause})).await;
        open_queue(&browser, &stack, "").await;
        note_events(&browser).await;
        browser.eval(&format!("{with}; true")).await;
        browser
            .click(&format!("#job-{id} .row-actions > button:first-child"))
            .await;
        held(&browser, 2).await;
    };
    let begin = async || {
        browser
            .call(json!({"cmd": "release", "pattern": STREAM}))
            .await;
        browser.wait_for("told.includes('numbers')", 20).await;
        browser.call(json!({"cmd": "release"})).await;
    };

    // Refused, with the row as it was, and with one the stream has made again.
    for changed in [false, true] {
        press(&ids[0], "document.body.setAttribute('hx-headers', '{}')").await;
        if changed {
            let raise = format!("mode=queue&name=priority&value={}&value2=1", ids[0]);
            stack.call(&raise).await;
        }
        begin().await;
        browser
            .wait_for("!document.getElementById('notice').hidden && document.getElementById('notice').dataset.kind === 'error'", 10)
            .await;
        assert_eq!(browser.eval(&status(&ids[0])).await, "Queued", "{changed}");
        browser.problems().await;
    }

    // Another client deleted the job before the press reached the server.
    press(&ids[1], "0").await;
    stack
        .call(&format!("mode=queue&name=delete&value={}", ids[1]))
        .await;
    begin().await;
    browser.wait_for(&says("already left the queue"), 10).await;
    order_is(&browser, &[&ids[0], &ids[2], &ids[3]]).await;

    // Deleted here, by the keyboard, which goes on at the row that took its place, whether the
    // stream began before the server heard of it or after.
    for (gone, answers, left) in [
        (&ids[2], true, vec![&ids[0], &ids[3]]),
        (&ids[0], false, vec![&ids[3]]),
    ] {
        let delete = format!("*/{gone}/delete");
        hold_the_stream(&browser).await;
        browser
            .call(json!({"cmd": "hold", "pattern": delete, "answers": answers}))
            .await;
        open_queue(&browser, &stack, "").await;
        note_events(&browser).await;
        browser
            .click(&format!("#job-{gone} button[data-menu]"))
            .await;
        browser.click("#row-menu button[data-act='delete']").await;
        browser.confirm().await;
        held(&browser, 2).await;
        begin().await;
        order_is(&browser, &left).await;
        browser
            .wait_for(
                "document.activeElement.getAttribute('aria-label') === 'More actions for Told.3'",
                10,
            )
            .await;
    }
    browser.assert_clean("answers that come late").await;
}

/// The first request for the stream is lost before it is answered, and the browser asks again with
/// the same address. The page is still what it was made as, which the address says.
#[tokio::test]
async fn a_page_whose_first_stream_is_lost_before_it_began_shows_the_queue_as_it_is() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let stack = stack("queue-browser-lost", true, "").await;
    let id = stack.add_nzb("Lost", &nzb("lost", None), "").await;
    let offline = |on: bool| json!({"cmd": "offline", "on": on});
    for changed in [false, true] {
        hold_the_stream(&browser).await;
        open_queue(&browser, &stack, "").await;
        note_events(&browser).await;
        held(&browser, 1).await;
        browser.call(offline(true)).await;
        browser.call(json!({"cmd": "release"})).await;
        browser
            .wait_for("document.getElementById('offline').hidden === false", 20)
            .await;
        if changed {
            stack
                .call(&format!("mode=queue&name=pause&value={id}"))
                .await;
        }
        browser.call(offline(false)).await;
        browser.wait_for("told.includes('numbers')", 30).await;
        let word = if changed { "Paused" } else { "Queued" };
        browser
            .wait_for(&format!("{} === '{word}'", status(&id)), 20)
            .await;
        assert_eq!(
            browser.eval("told.includes('queue')").await,
            changed,
            "the list is sent when the page is not what the queue is"
        );
    }
}

/// The same from the bar over a selection, whose answer has no row in it.
#[tokio::test(flavor = "multi_thread")]
async fn a_selection_that_is_paused_before_the_stream_begins_stays_where_it_was() {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let (stack, [alpha, bravo, charlie, delta]) = slow_queue("queue-browser-early-bulk").await;
    let downloads = async |id: &str| {
        stack
            .until(id, "downloading", |list, slot| {
                list == "queue" && slot.get("status").str() == "Downloading"
            })
            .await;
    };
    downloads(&alpha).await;
    hold_the_stream(&browser).await;
    open_queue(&browser, &stack, "").await;
    held(&browser, 1).await;
    count_answers(&browser).await;
    browser.click(&format!("#job-{alpha} .pick")).await;
    browser.click("#bulk [data-bulk=pause]").await;
    browser.wait_for("answers === 1", 20).await;
    downloads(&bravo).await;
    browser.call(json!({"cmd": "release"})).await;
    browser
        .wait_for(&format!("{} === 'Downloading'", status(&bravo)), 20)
        .await;
    order_is(&browser, &[&alpha, &bravo, &charlie, &delta]).await;
    browser.assert_clean("a selection paused early").await;
}

/// A server that was started again counts its frames from the start. A press is seen at once while
/// the page has no stream, and a job that was paused before and that somebody resumed is not held.
#[tokio::test]
async fn a_page_whose_server_started_again_goes_by_the_frames_of_the_new_one() {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let mut stack = stack("queue-browser-new-count", true, "").await;
    let mut ids = Vec::new();
    for n in 0..4 {
        let nzb = nzb(&format!("count{n}"), None);
        ids.push(stack.add_nzb(&format!("Count.{n}"), &nzb, "").await);
    }
    open_queue(&browser, &stack, "").await;
    note_events(&browser).await;
    // Frames enough that the new server is far behind the number the page has heard.
    for n in 0..12 {
        let name = format!("Named.{n}");
        stack
            .call(&format!(
                "mode=queue&name=rename&value={}&value2={name}",
                ids[3]
            ))
            .await;
        browser
            .wait_for(
                &format!(
                    "document.querySelector('#job-{} [data-f=name]').textContent === '{name}'",
                    ids[3]
                ),
                20,
            )
            .await;
    }
    browser.click(&format!("#job-{} .pick", ids[0])).await;
    browser.click("#bulk [data-bulk=pause]").await;
    browser
        .wait_for(&format!("{} === 'Paused'", status(&ids[0])), 20)
        .await;

    hold_the_stream(&browser).await;
    stack.serve.stop().await;
    stack.serve.restart().await;
    held(&browser, 1).await;
    browser
        .click(&format!(
            "#job-{} .row-actions > button:first-child",
            ids[1]
        ))
        .await;
    browser
        .wait_for(&format!("{} === 'Paused'", status(&ids[1])), 10)
        .await;
    for change in [
        format!("mode=queue&name=resume&value={}", ids[0]),
        format!("mode=switch&value={}&value2=3", ids[0]),
    ] {
        stack.call(&change).await;
    }
    browser.call(json!({"cmd": "release"})).await;
    order_is(&browser, &[&ids[2], &ids[1], &ids[3], &ids[0]]).await;
}

/// A page that is behind is given the whole queue, and takes from it what differs.
#[tokio::test]
async fn a_page_that_is_behind_keeps_its_rows_its_place_and_its_open_menu() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let stack = stack("queue-browser-behind", true, "").await;
    let mut ids = Vec::new();
    for n in 0..40 {
        ids.push(
            stack
                .add_nzb(
                    &format!("Job.{n:02}"),
                    &nzb(&format!("behind{n}"), None),
                    "",
                )
                .await,
        );
    }
    hold_the_stream(&browser).await;
    open_queue(&browser, &stack, "").await;
    held(&browser, 1).await;
    let row = format!("document.getElementById('job-{}')", ids[20]);
    browser
        .eval(&format!(
            "document.querySelectorAll('#queue > li').forEach((row) => {{ row.dataset.kept = row.id; }}); \
             document.getElementById('queue-controls').dataset.kept = 'yes'; \
             {row}.scrollIntoView({{ block: 'center', behavior: 'instant' }}); true"
        ))
        .await;
    browser
        .click(&format!("#job-{} button[data-menu]", ids[20]))
        .await;
    let view = format!(
        "[Math.round({row}.getBoundingClientRect().top), document.getElementById('row-menu').hidden, document.activeElement.closest('#row-menu') !== null]"
    );
    let before = browser.eval(&view).await;
    assert_eq!(before[1], false, "the menu is open");

    for (act, at) in [("delete", 1), ("pause", 2), ("delete", 3), ("delete", 4)] {
        stack
            .call(&format!("mode=queue&name={act}&value={}", ids[at]))
            .await;
    }
    stack
        .call(&format!(
            "mode=queue&name=priority&value={}&value2=1",
            ids[39]
        ))
        .await;
    let joined = stack.add_nzb("Job.New", &nzb("behind-new", None), "").await;
    browser.call(json!({"cmd": "release"})).await;
    browser
        .wait_for(&format!("{} === 'Paused'", status(&ids[2])), 20)
        .await;
    let mut wanted: Vec<&String> = vec![&ids[39], &ids[0]];
    wanted.push(&ids[2]);
    wanted.extend(&ids[5..39]);
    wanted.push(&joined);
    order_is(&browser, &wanted).await;
    assert_eq!(browser.eval(&view).await, before, "nothing moved on screen");
    let again = "Array.from(document.querySelectorAll('#queue > li')).filter((row) => !row.dataset.kept).map((row) => row.id.slice(4))";
    assert_eq!(
        browser.eval(again).await,
        json!([ids[39], ids[2], joined]),
        "only the rows that changed or joined are new"
    );
    assert_eq!(
        browser
            .eval("document.getElementById('queue-controls').dataset.kept")
            .await,
        "yes",
        "the controls are the same, and a press on them is not lost"
    );
    browser.assert_clean("a page that was behind").await;
}

/// The answer to a button may be on its way for longer than the stream takes to tell of it, and of
/// what came after.
#[tokio::test]
async fn an_answer_that_comes_late_puts_back_nothing_the_stream_has_changed_since() {
    let Some(browser) = Browser::start(1280, 800, "light").await else {
        return;
    };
    let stack = stack("queue-browser-late", true, "").await;
    let id = stack.add_nzb("Late", &nzb("late", None), "").await;
    open_queue(&browser, &stack, "").await;
    count_answers(&browser).await;
    let paused = "document.querySelector('.state--paused') !== null";
    for (round, (button, path, there, resume)) in [
        (
            format!("#job-{id} .row-actions > button:first-child"),
            format!("*/{id}/pause"),
            format!("{} === 'Paused'", status(&id)),
            format!("mode=queue&name=resume&value={id}"),
        ),
        (
            ".pause > .btn".to_owned(),
            "*/queue/pause".to_owned(),
            paused.to_owned(),
            "mode=resume".to_owned(),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        browser
            .call(json!({"cmd": "hold", "pattern": path, "answers": true}))
            .await;
        browser.click(&button).await;
        held(&browser, 1).await;
        browser.wait_for(&there, 20).await;
        stack.call(&resume).await;
        browser.wait_for(&format!("!({there})"), 20).await;
        browser.call(json!({"cmd": "release"})).await;
        browser
            .wait_for(&format!("answers === {}", round + 1), 20)
            .await;
        assert_eq!(browser.eval(&there).await, false, "{button}");
    }
    browser.assert_clean("answers that come late").await;
}

/// The first job goes last and another gets a name while the page has no stream. The rows between
/// them are not touched, as a press on a button is lost when its row moves, and the keyboard is still
/// on the row that was made again.
#[tokio::test]
async fn a_page_that_is_behind_moves_the_row_that_moved_and_leaves_the_keyboard_where_it_was() {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let stack = stack("queue-browser-untouched", true, "").await;
    let mut ids = Vec::new();
    for n in 0..8 {
        let nzb = nzb(&format!("still{n}"), None);
        ids.push(stack.add_nzb(&format!("Still.{n}"), &nzb, "").await);
    }
    hold_the_stream(&browser).await;
    open_queue(&browser, &stack, "").await;
    held(&browser, 1).await;
    browser
        .eval(&format!(
            "window.put = []; new MutationObserver((all) => all.forEach((one) => one.addedNodes.forEach((row) => put.push(row.id.slice(4))))) \
               .observe(document.getElementById('queue'), {{ childList: true }}); \
             document.querySelector('#job-{} [data-menu]').focus(); true",
            ids[4]
        ))
        .await;
    for change in [
        format!("mode=switch&value={}&value2=7", ids[0]),
        format!("mode=queue&name=rename&value={}&value2=Turned", ids[4]),
    ] {
        stack.call(&change).await;
    }
    browser.call(json!({"cmd": "release"})).await;
    let mut wanted: Vec<&String> = ids[1..].iter().collect();
    wanted.push(&ids[0]);
    order_is(&browser, &wanted).await;
    assert_eq!(browser.eval("put").await, json!([ids[4], ids[0]]));
    browser
        .wait_for(
            "document.activeElement.getAttribute('aria-label') === 'More actions for Turned'",
            10,
        )
        .await;
    browser.assert_clean("rows that stayed").await;
}

/// What a move costs is the row that moved, whether a paused job is held in its place or not: no
/// other row is moved or made again, the list does not come whole, and of the others only those on
/// the screen are measured, and the few that it takes to find them in the middle of the list.
#[tokio::test]
async fn a_move_of_one_job_of_300_touches_its_row_and_measures_those_on_the_screen() {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let stack = stack("queue-browser-300", true, "").await;
    let mut ids = Vec::new();
    for n in 0..300 {
        let nzb = nzb(&format!("many{n}"), None);
        ids.push(stack.add_nzb(&format!("Many.{n:03}"), &nzb, "").await);
    }
    hold_the_stream(&browser).await;
    open_queue(&browser, &stack, "").await;
    note_events(&browser).await;
    browser.call(json!({"cmd": "release"})).await;
    browser.wait_for("told.includes('numbers')", 20).await;
    browser
        .eval(
            "window.put = []; window.found = 0; window.measured = new Set(); window.whole = 0; \
             new MutationObserver((all) => all.forEach((one) => one.addedNodes.forEach((row) => put.push(row.id.slice(4))))) \
               .observe(document.getElementById('queue'), { childList: true }); \
             const find = Document.prototype.querySelectorAll, measure = Element.prototype.getBoundingClientRect; \
             Document.prototype.querySelectorAll = function (what) { const all = find.call(this, what); \
               found += [...all].filter((e) => e.matches('#queue > li')).length; return all; }; \
             Element.prototype.getBoundingClientRect = function () { if (this.matches('#queue > li')) measured.add(this.id); return measure.call(this); }; \
             document.body.addEventListener('htmx:sseBeforeMessage', ({ detail }) => { if (detail.data.startsWith('<ol')) whole += 1; }); true",
        )
        .await;
    let mut server = ids.clone();
    for held in [false, true] {
        if held {
            browser
                .click(&format!("#job-{} .row-actions > button", ids[150]))
                .await;
            browser
                .wait_for(&format!("{} === 'Paused'", status(&ids[150])), 20)
                .await;
        }
        for (from, to) in [(298, 1), (0, 299)] {
            let id = server.remove(from);
            server.insert(to, id.clone());
            browser
                .eval("put = []; found = 0; measured.clear(); true")
                .await;
            stack
                .call(&format!("mode=switch&value={id}&value2={to}"))
                .await;
            browser
                .wait_for(
                    &format!("document.querySelectorAll('#queue > li')[{to}].id === 'job-{id}'"),
                    20,
                )
                .await;
            let seen = browser
                .eval("[[...new Set(put)], measured.size, whole]")
                .await;
            let put = seen[0].as_array().unwrap();
            // With one held, the neighbour of the held row steps over it.
            assert!(
                put.contains(&json!(id)) && put.len() <= if held { 2 } else { 1 },
                "held: {held}, {from} to {to}: {seen}"
            );
            // Rows of 50 px on a screen of 900, once the page is scrolled to the held one.
            let most = if held { 40 } else { 0 };
            assert!(
                seen[1].as_u64().unwrap() <= most && seen[2] == 0,
                "held: {held}, {from} to {to}: {seen}"
            );
        }
    }
    // The page asks for its rows here itself, so what it looks for is read after a change that no
    // wait of this test looks for.
    browser.eval("found = 0; put = []; true").await;
    stack
        .call(&format!("mode=switch&value={}&value2=2", server[290]))
        .await;
    browser.wait_for("put.length > 0", 20).await;
    assert_eq!(browser.eval("found").await, 0, "rows looked for");
    browser.assert_clean("moves in a long queue").await;
}

/// Answers every request `502`, as a proxy in front of fusenet does while fusenet is away, until
/// the page has asked for its stream.
async fn a_proxy_says_502(at: std::net::SocketAddr) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.set_reuseaddr(true).unwrap();
    socket.bind(at).unwrap();
    let listener = socket.listen(16).unwrap();
    let asked = async {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut head = vec![0; 8192];
            let n = stream.read(&mut head).await.unwrap_or(0);
            let _ = stream
                .write_all(
                    b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await;
            if String::from_utf8_lossy(&head[..n]).contains("/native/v1/events") {
                return;
            }
        }
    };
    tokio::time::timeout(support::PATIENCE, asked)
        .await
        .expect("the page asks for its stream again");
}

/// The queue is again what the page was made from, and is not what the page shows: a job came and
/// went while a phone slept, or while the server was away.
#[tokio::test]
async fn a_page_that_comes_back_shows_the_queue_as_it_is_and_no_job_that_left_meanwhile() {
    for proxied in [false, true] {
        let Some(browser) = Browser::start(1280, 800, "light").await else {
            return;
        };
        let mut stack = stack("queue-browser-back", true, "").await;
        let stays = stack.add_nzb("Stays", &nzb("stays", None), "").await;
        open_queue(&browser, &stack, "").await;
        order_is(&browser, &[&stays]).await;
        let leaves = stack.add_nzb("Leaves", &nzb("leaves", None), "").await;
        order_is(&browser, &[&stays, &leaves]).await;
        browser
            .click(&format!("#job-{stays} button[data-menu]"))
            .await;
        browser.click("#row-menu button[data-open]").await;
        browser
            .eval("const name = document.querySelector('#edit-form [name=name]'); name.focus(); name.value = 'Half ty'; true")
            .await;
        let typing = "[document.getElementById('edit-job').open, document.activeElement.name, document.activeElement.value]";
        let before = browser.eval(typing).await;
        assert_eq!(before, json!([true, "name", "Half ty"]));

        stack.serve.stop().await;
        if proxied {
            a_proxy_says_502(stack.serve.addr).await;
        }
        hold_the_stream(&browser).await;
        stack.serve.restart().await;
        held(&browser, 1).await;
        stack
            .call(&format!("mode=queue&name=delete&value={leaves}"))
            .await;
        browser.call(json!({"cmd": "release"})).await;
        order_is(&browser, &[&stays]).await;
        assert_eq!(browser.eval(typing).await, before);
    }
}

#[tokio::test]
async fn a_selection_moves_no_row_and_the_bar_over_it_stays_on_the_screen() {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let stack = stack("queue-browser-select", true, "").await;
    for n in 0..12 {
        stack
            .add_nzb(&format!("Job.{n:02}"), &nzb(&format!("pick{n}"), None), "")
            .await;
    }
    open_queue(&browser, &stack, "").await;
    browser
        .wait_for("document.querySelectorAll('#queue > li').length === 12", 15)
        .await;
    for (narrow, face) in [
        (false, "own"),
        (true, "own"),
        (true, "wide"),
        (true, "large"),
    ] {
        if narrow {
            phone(&browser).await;
            browser.face(face).await;
        }
        let tops = "Array.from(document.querySelectorAll('#queue > li'), (row) => row.getBoundingClientRect().top)";
        let before = browser.eval(tops).await;
        browser.click("#queue > li:first-child .pick").await;
        browser
            .wait_for("document.getElementById('bulk').hidden === false", 5)
            .await;
        assert_eq!(browser.eval(tops).await, before, "narrow: {narrow}, {face}");
        let bar = browser
            .eval(
                "(() => { const r = document.getElementById('bulk').getBoundingClientRect(); \
                 const nav = document.querySelector('.nav').getBoundingClientRect(); \
                 const floor = innerWidth < 760 ? nav.top : innerHeight; \
                 return [r.left >= 0 && r.right <= innerWidth && r.bottom <= floor && r.top > 0, document.documentElement.scrollWidth <= innerWidth]; })()",
            )
            .await;
        assert_eq!(bar, json!([true, true]), "narrow: {narrow}, {face}");
        // The last row can be scrolled clear of the bar.
        let clear = browser
            .eval(
                "(() => { scrollTo({ top: document.body.scrollHeight, behavior: 'instant' }); \
                 const last = document.querySelector('#queue > li:last-child').getBoundingClientRect(); \
                 const clear = last.bottom <= document.getElementById('bulk').getBoundingClientRect().top; \
                 scrollTo({ top: 0, behavior: 'instant' }); return clear; })()",
            )
            .await;
        assert_eq!(clear, true, "narrow: {narrow}, {face}");
        browser.click("#bulk [data-bulk=clear]").await;
        browser
            .wait_for("document.getElementById('bulk').hidden === true", 5)
            .await;
    }
    browser.assert_clean("a selection").await;
}

/// The controls over a phone's jobs that stand on one another.
const ABOVE_THE_LIST: &str = "(() => { \
    const all = Array.from(document.querySelectorAll('#queue-controls :is(.btn, .state), #queue-bar :is(input, select, .count)')) \
      .filter((e) => e.checkVisibility()).map((e) => [e.textContent.trim().slice(0, 20), e.getBoundingClientRect()]); \
    return all.flatMap(([a, r], n) => all.slice(n + 1).filter(([, s]) => r.left < s.right - 1.5 && s.left < r.right - 1.5 && r.top < s.bottom - 1 && s.top < r.bottom - 1) \
      .map(([b]) => `${a} / ${b}`)); })()";

#[tokio::test]
async fn find_takes_words_in_any_order_and_a_phone_starts_with_its_jobs() {
    let Some(browser) = Browser::start(PHONE.0, PHONE.1, "light").await else {
        return;
    };
    let stack = stack(
        "queue-browser-phone",
        true,
        "[[category]]\nname = \"tv\"\ndir = \"tv\"\n",
    )
    .await;
    let long = "Northern.Archive.A.Long.Journey.Across.The.Coast.S02E17.Extended.Edition.2160p.WEB-DL.HDR.DDP5.1.x265-COAST";
    for (n, name) in [
        long,
        "Quiet.Quay.S01E01",
        "Midnight.at.the.Paper.Mill.S03E05.720p.WEB.h264-FERRY",
        "Quay.Lights.2021",
    ]
    .into_iter()
    .enumerate()
    {
        stack
            .add_nzb(name, &nzb(&format!("words{n}"), None), "&priority=1")
            .await;
    }
    open_queue(&browser, &stack, "").await;
    phone(&browser).await;
    browser
        .wait_for("document.querySelectorAll('#queue > li').length === 4", 15)
        .await;

    // Without a news server the page says so over the list; that line is no part of the layout.
    let first = "(() => { document.querySelector('#queue-controls .alert')?.remove(); return document.querySelector('#queue > li').getBoundingClientRect().top; })()";
    for state in ["running", "paused"] {
        let top = browser.eval(first).await;
        assert!(top.as_f64().unwrap() <= 360.0, "{state}: {top}");
        let width = browser.eval("document.documentElement.scrollWidth").await;
        assert_eq!(width, PHONE.0, "{state}");
        if state == "running" {
            browser.click(".pause details > summary").await;
            browser
                .click("#queue-controls button[hx-post$='/pause/60']")
                .await;
            browser
                .wait_for("document.querySelector('.state--paused') !== null", 10)
                .await;
        }
    }
    // The longest state, a long category, a priority and the numbers of a job that downloads.
    let busy = "(() => { const row = document.querySelector('#queue > li'); const set = (f, words) => { const e = row.querySelector(`[data-f=${f}]`); e.textContent = words; e.classList.remove('wide'); }; \
        set('note', ''); set('status', 'Downloading'); set('category', 'documentaries'); set('priority', 'High'); set('pct', '31.2%'); set('size', '43.4 GB'); set('eta', '12:40:10'); return true; })()";
    // What is not said whole, where it is cut: a state word, or a size, which cut is another size.
    let cut = "(() => { const row = document.querySelector('#queue > li'); const box = (q) => row.querySelector(q).getBoundingClientRect(); \
        const facts = box('.row-facts'), chip = box('.chip'), room = box('.job-num--size'), size = box('.job-num--size [data-f=size]'); \
        const tops = ['.job-wire b', '.job-num--rate [data-f=eta]'].map((q) => Math.round(box(q).top)); \
        return [chip.right > facts.right + 0.5, size.top < room.bottom - 1 && size.right > room.right + 0.5, tops[0] !== tops[1]]; })()";
    for state in ["as it is", "busy"] {
        if state == "busy" {
            browser.eval(busy).await;
        }
        for face in FACES {
            browser.face(face).await;
            assert_eq!(
                browser.eval(&format!("({ROW_FITS})('#queue')")).await,
                Value::Array(Vec::new()),
                "{state}: {face}"
            );
            browser.assert_on_screen(face).await;
            assert_eq!(
                browser.eval(ABOVE_THE_LIST).await,
                json!([]),
                "{state}: {face}"
            );
            if state == "busy" {
                assert_eq!(
                    browser.eval(cut).await,
                    json!([false, false, false]),
                    "{face}"
                );
            }
        }
        browser.face("own").await;
    }
    browser
        .call(json!({"cmd":"viewport","width":320,"height":690,"mobile":true}))
        .await;
    for face in FACES {
        browser.face(face).await;
        let fits = browser
            .eval(
                r"(() => {
                  const row = document.querySelector('#queue > li');
                  const rem = parseFloat(getComputedStyle(document.documentElement).fontSize);
                  return [document.getElementById('queue-cat').offsetWidth >= 7 * rem,
                    row.scrollWidth <= row.clientWidth + 1];
                })()",
            )
            .await;
        assert_eq!(fits, json!([true, true]), "split window, {face}");
        assert_eq!(
            browser.eval(cut).await,
            json!([false, false, false]),
            "{face}"
        );
    }
    browser.face("own").await;
    phone(&browser).await;
    for menu in [".add-link", ".pause details", ".speed-menu"] {
        browser.click(&format!("{menu} > summary")).await;
        let fits = browser
            .eval(&format!(
                "(() => {{ const r = document.querySelector('{menu} .menu-items').getBoundingClientRect(); return [r.width > 0 && r.left >= 0 && r.right <= innerWidth, document.documentElement.scrollWidth]; }})()"
            ))
            .await;
        assert_eq!(fits, json!([true, PHONE.0]), "{menu}");
        browser.press("Escape").await;
    }

    let shown = "Array.from(document.querySelectorAll('#queue > li:not([hidden]) [data-f=name]'), (name) => name.textContent)";
    for (typed, names) in [
        ("quiet quay", json!(["Quiet.Quay.S01E01"])),
        ("QUAY  quiet ", json!(["Quiet.Quay.S01E01"])),
        ("quiet.quay", json!(["Quiet.Quay.S01E01"])),
        ("quay", json!(["Quiet.Quay.S01E01", "Quay.Lights.2021"])),
        ("quay mill", json!([])),
        ("coast x265", json!([long])),
    ] {
        browser
            .eval(&format!(
                "(() => {{ const box = document.getElementById('queue-search'); box.value = {typed:?}; box.dispatchEvent(new Event('input', {{ bubbles: true }})); return true; }})()"
            ))
            .await;
        browser
            .wait_for(
                &format!("JSON.stringify({shown}) === {:?}", names.to_string()),
                5,
            )
            .await;
    }
    browser.click("#queue > li:not([hidden]) [data-peek]").await;
    assert_eq!(
        browser
            .eval("document.getElementById('reader-title').textContent")
            .await,
        long
    );
    browser.assert_clean("the Queue on a phone").await;
}

/// The answer to a choice may come after the stream has drawn the controls again, which keeps what
/// is open, so the menu cannot wait for it to close.
#[tokio::test]
async fn a_menu_over_the_jobs_closes_as_its_choice_is_made() {
    let Some(browser) = Browser::start(PHONE.0, PHONE.1, "light").await else {
        return;
    };
    let stack = stack("queue-browser-menus", true, "").await;
    open_queue(&browser, &stack, "").await;
    phone(&browser).await;
    let pick = |menu: &str, choice: &str| {
        format!(
            "(() => {{ const menu = document.querySelector('{menu}'); menu.open = true; \
             menu.querySelector(`{choice}`).click(); \
             return [menu.open, document.activeElement === menu.querySelector('summary')]; }})()"
        )
    };
    for (menu, choice) in [
        (".pause details", "button[hx-post$='/pause/60']"),
        (".speed-menu", "button[value='5M']"),
    ] {
        let seen = browser.eval(&pick(menu, choice)).await;
        assert_eq!(seen, json!([false, true]), "{menu}");
        browser
            // The answer has drawn the controls again, and htmx has taken up their buttons.
            .wait_for(
                "!document.querySelector('.htmx-request, .htmx-added, .htmx-settling')",
                5,
            )
            .await;
    }
    browser.assert_clean("the menus over the jobs").await;
}

/// Another client resumed the job while its page had no stream, so the page never heard it was paused:
/// the row is held for no pause, and goes where the server has it.
#[tokio::test]
async fn a_pause_that_was_over_before_the_page_heard_of_it_holds_no_row() {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let stack = stack("queue-browser-held-for-nothing", true, "").await;
    let mut ids = Vec::new();
    for n in 0..3 {
        let nzb = nzb(&format!("held{n}"), None);
        ids.push(stack.add_nzb(&format!("Held.{n}"), &nzb, "").await);
    }
    hold_the_stream(&browser).await;
    let pause = json!({"cmd": "hold", "pattern": format!("*/{}/pause", ids[0]), "answers": true});
    browser.call(pause).await;
    open_queue(&browser, &stack, "").await;
    note_events(&browser).await;
    count_answers(&browser).await;
    browser
        .click(&format!(
            "#job-{} .row-actions > button:first-child",
            ids[0]
        ))
        .await;
    held(&browser, 2).await;
    stack
        .call(&format!("mode=queue&name=resume&value={}", ids[0]))
        .await;
    browser
        .call(json!({"cmd": "release", "pattern": STREAM}))
        .await;
    browser.wait_for("told.includes('numbers')", 20).await;
    browser.call(json!({"cmd": "release"})).await;
    browser.wait_for("answers === 1", 20).await;
    assert_eq!(browser.eval(&status(&ids[0])).await, "Queued");
    stack
        .call(&format!("mode=switch&value={}&value2=2", ids[0]))
        .await;
    order_is(&browser, &[&ids[1], &ids[2], &ids[0]]).await;
}

/// As the pause of one job, for those that are paused from the bar over a selection.
#[tokio::test]
async fn a_pause_of_a_selection_that_was_over_before_the_page_heard_of_it_holds_no_row() {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let stack = stack("queue-browser-held-together", true, "").await;
    let mut ids = Vec::new();
    for n in 0..4 {
        let nzb = nzb(&format!("bulk{n}"), None);
        ids.push(stack.add_nzb(&format!("Bulk.{n}"), &nzb, "").await);
    }
    hold_the_stream(&browser).await;
    let pause = json!({"cmd": "hold", "pattern": "*/queue/bulk/pause", "answers": true});
    browser.call(pause).await;
    open_queue(&browser, &stack, "").await;
    note_events(&browser).await;
    count_answers(&browser).await;
    for id in &ids[..2] {
        browser.click(&format!("#job-{id} .pick")).await;
    }
    browser
        .wait_for("document.getElementById('bulk').hidden === false", 10)
        .await;
    browser.click("#bulk [data-bulk=pause]").await;
    held(&browser, 2).await;
    stack
        .call(&format!("mode=queue&name=resume&value={}", ids[0]))
        .await;
    browser
        .call(json!({"cmd": "release", "pattern": STREAM}))
        .await;
    browser.wait_for("told.includes('numbers')", 20).await;
    browser.call(json!({"cmd": "release"})).await;
    browser.wait_for("answers === 1", 20).await;
    for (id, to) in [(&ids[0], 3), (&ids[1], 2)] {
        stack
            .call(&format!("mode=switch&value={id}&value2={to}"))
            .await;
    }
    // The one that is still paused is held where it was, and the other goes where the server has it.
    order_is(&browser, &[&ids[2], &ids[1], &ids[3], &ids[0]]).await;
}

/// The first request for the stream is refused, and a button is answered before the page asks again:
/// the page has one stream then, and each job once.
#[tokio::test]
async fn a_page_whose_first_stream_is_refused_has_one_stream_after_a_press() {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let stack = stack("queue-browser-one-stream", true, "").await;
    let id = stack.add_nzb("One", &nzb("one", None), "").await;
    hold_the_stream(&browser).await;
    open_queue(&browser, &stack, "").await;
    held(&browser, 1).await;
    // As after an answer of 502: the source is closed, and htmx opens another in half a second.
    browser
        .eval(
            "window.opened = []; const open = htmx.createEventSource; \
             htmx.createEventSource = (address) => { const stream = open(address); opened.push(stream); return stream; }; true",
        )
        .await;
    browser
        .call(json!({"cmd": "refuse", "pattern": STREAM}))
        .await;
    browser
        .click(&format!("#job-{id} .row-actions > button:first-child"))
        .await;
    browser
        .wait_for(
            "opened.some((stream) => stream.readyState === EventSource.OPEN)",
            20,
        )
        .await;
    // timing: htmx opens the other half a second after the refusal, and a slow machine that opens it
    // later still shows one.
    browser
        .eval("new Promise((done) => setTimeout(done, 1500))")
        .await;
    let joined = stack.add_nzb("Two", &nzb("two", None), "").await;
    browser
        .wait_for(
            &format!("document.getElementById('job-{joined}') !== null"),
            20,
        )
        .await;
    let open = "opened.filter((stream) => stream.readyState === EventSource.OPEN).length";
    assert_eq!(browser.eval(open).await, 1);
    order_is(&browser, &[&id, &joined]).await;
}

/// The list the page asked for is older than what the stream told since: a job that left is not back,
/// and one that is paused says so.
#[tokio::test]
async fn a_list_that_comes_late_takes_nothing_back_that_the_stream_told() {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let stack = stack("queue-browser-old-list", true, "").await;
    let mut ids = Vec::new();
    for n in 0..4 {
        let nzb = nzb(&format!("old{n}"), None);
        ids.push(stack.add_nzb(&format!("Old.{n}"), &nzb, "").await);
    }
    open_queue(&browser, &stack, "").await;
    browser
        .click(&format!("#job-{} button[data-menu]", ids[2]))
        .await;
    browser.click("#row-menu button[data-act='delete']").await;
    browser.confirm().await;
    order_is(&browser, &[&ids[0], &ids[1], &ids[3]]).await;
    // A stream that is behind the page's own Delete names a row after the one that went, and the
    // page asks for its list, by whichever way.
    browser
        .call(json!({"cmd": "hold", "pattern": "*/queue", "answers": true}))
        .await;
    let steps = json!([[ids[0], ids[2]]]).to_string();
    browser
        .eval(&format!(
            "window.asked = false; const get = window.fetch, open = htmx.createEventSource; \
             window.fetch = (...all) => {{ asked = true; return get(...all); }}; \
             htmx.createEventSource = (address) => {{ asked = true; return open(address); }}; \
             document.querySelector('[sse-swap=place]').dispatchEvent(new CustomEvent('htmx:sseBeforeMessage', {{ bubbles: true, cancelable: true, detail: {{ type: 'place', data: {steps:?} }} }})); true"
        ))
        .await;
    browser.wait_for("asked", 10).await;
    stack
        .call(&format!("mode=queue&name=pause&value={}", ids[1]))
        .await;
    stack
        .call(&format!("mode=queue&name=delete&value={}", ids[3]))
        .await;
    browser
        .wait_for(
            &format!("document.getElementById('job-{}') === null", ids[3]),
            20,
        )
        .await;
    browser
        .wait_for(&format!("{} === 'Paused'", status(&ids[1])), 20)
        .await;
    browser.call(json!({"cmd": "release"})).await;
    // The page is asked once it has had the time to take the list in, which it does as it comes.
    browser
        .eval(
            "new Promise((done) => { new MutationObserver(() => done(true)).observe(document.getElementById('queue'), { childList: true }); setTimeout(done, 3000); })",
        )
        .await;
    assert_eq!(browser.eval(&status(&ids[1])).await, "Paused");
    order_is(&browser, &[&ids[0], &ids[1]]).await;
}

#[tokio::test]
async fn the_first_and_last_choice_stay_reachable_when_the_keyboard_takes_half_the_screen() {
    let Some(browser) = Browser::start(416, 657, "light").await else {
        return;
    };
    let stack = stack("queue-small-height", true, "").await;
    stack
        .add_nzb("Quiet.Quay.S01E01", &nzb("small", None), "")
        .await;
    open_queue(&browser, &stack, "").await;
    for face in FACES {
        browser.face(face).await;
        for selector in [".add-link", ".speed-menu", ".pause .menu", "#bulk .menu"] {
            phone(&browser).await;
            if selector.starts_with("#bulk") {
                browser.click("#pick-all").await;
            }
            browser.click(&format!("{selector} > summary")).await;
            for (width, height) in [(416, 344), (720, 396), (924, 430), (416, 657)] {
                browser.call(json!({"cmd": "viewport", "width": width, "height": height, "mobile": true})).await;
                let fits = browser.eval(
                    "(() => { const box = document.querySelector('details.menu[open] > .menu-items'); \
                     const r = box.getBoundingClientRect(), nav = document.querySelector('.nav'); \
                     const floor = getComputedStyle(nav).position === 'fixed' ? nav.getBoundingClientRect().top : innerHeight; \
                     const picks = box.querySelectorAll('button, input:not([type=hidden])'); \
                     return r.top >= 0 && r.bottom <= floor && r.left >= 0 && r.right <= innerWidth && \
                       [picks[0], picks[picks.length - 1]].every(e => { \
                         box.scrollTop = e === picks[0] ? 0 : box.scrollHeight; \
                         const b = e.getBoundingClientRect(); \
                         return e.contains(document.elementFromPoint(b.x + b.width / 2, b.y + b.height / 2)); }); })()",
                ).await;
                assert_eq!(fits, true, "{selector} at {width}×{height}, {face}");
            }
            browser.press("Escape").await;
            if selector.starts_with("#bulk") {
                browser.click("#bulk [data-bulk=clear]").await;
            }
        }
    }
    browser.assert_clean("menus on a short screen").await;
}

#[tokio::test]
async fn the_queue_names_its_own_pause_and_groups_it_with_the_list_tools() {
    let Some(browser) = Browser::start(1280, 800, "dark").await else {
        return;
    };
    let stack = stack("queue-toolbar", false, "").await;
    open_queue(&browser, &stack, "").await;
    let pause = ".pause > button";
    for (verb, paused) in [("Pause queue", false), ("Resume queue", true)] {
        browser
            .wait_for(
                &format!("!!document.querySelector('#queue-controls .state--paused') === {paused}"),
                15,
            )
            .await;
        assert_eq!(
            browser
                .eval("document.querySelector('.pause > button').textContent.trim()")
                .await,
            verb
        );
        for (w, h) in [(1280, 800), (924, 698), (416, 657)] {
            browser
                .call(json!({"cmd":"viewport","width":w,"height":h,"mobile":true}))
                .await;
            for face in FACES {
                browser.face(face).await;
                let where_at = browser.eval(
                    "(() => { const r = q => document.querySelector(q).getBoundingClientRect(); \
                     const pause = r('.pause > button'), find = r('#queue-search'); \
                     return [Math.abs(find.top - pause.top) < 1 && Math.abs(find.bottom - pause.bottom) < 1, \
                       pause.bottom <= find.top]; })()",
                ).await;
                if w == 416 {
                    assert_eq!(where_at[1], true, "{verb}, {face} {w}");
                } else if w == 1280 || face == "own" {
                    assert_eq!(where_at[0], true, "{verb}, {face} {w}");
                }
                assert_eq!(
                    browser.eval(ABOVE_THE_LIST).await,
                    json!([]),
                    "{verb}, {face} {w}"
                );
            }
        }
        browser.click(pause).await;
    }
    browser
        .wait_for(
            "!document.querySelector('#queue-controls .state--paused')",
            15,
        )
        .await;
    browser.assert_clean("queue controls across screens").await;
}

#[tokio::test]
async fn fold_queue_targets_and_focused_moves_survive_a_live_reorder() {
    let Some(browser) = Browser::start(344, 780, "dark").await else {
        return;
    };
    let stack = stack("fold-queue-move", true, "").await;
    let mut ids = Vec::new();
    for n in 0..12 {
        ids.push(
            stack
                .add_nzb(
                    &format!("Job.{n:02}"),
                    &nzb(&format!("select{n}"), None),
                    "",
                )
                .await,
        );
    }
    let visit = Visit::of(&stack).await;
    let url = format!("http://{}", stack.serve.addr);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/queue")).await;
    order_is(&browser, &ids.iter().collect::<Vec<_>>()).await;
    browser
        .eval(
            r"(() => {
        const row = document.querySelector('#queue > li:nth-child(4)');
        row.querySelector('[data-pick]').click();
        const button = row.querySelector('[data-peek]');
        window.lostFocus = 0;
        button.focus();
        button.addEventListener('blur', () => window.lostFocus++);
        return true;
    })()",
        )
        .await;
    let moved = stack
        .serve
        .send(&visit.htmx(&stack, &format!("/queue/{}/move/last", ids[3])))
        .await;
    assert_eq!(moved.status, 200);
    let id = ids.remove(3);
    ids.push(id);
    order_is(&browser, &ids.iter().collect::<Vec<_>>()).await;
    assert_eq!(browser.eval(r"document.activeElement === document.querySelector('#queue > li:last-child [data-peek]') &&
        (!Element.prototype.moveBefore || !window.lostFocus)").await, true);
    for face in FACES {
        browser.face(face).await;
        for width in [344, 720, 854, 320] {
            browser
                .call(json!({"cmd":"viewport", "width":width, "height":780, "mobile":true}))
                .await;
            assert_eq!(browser.eval(r"(() => {
                const row = document.querySelector('#queue > li:last-child');
                const box = row.querySelector('[data-pick]');
                const target = control => (control.closest('label') || control).getBoundingClientRect();
                const bounds = target(box);
                const all = target(document.querySelector('#pick-all'));
                return box.checked && Math.min(bounds.width, bounds.height, all.width, all.height) >= 44 &&
                    bounds.right <= row.querySelector('[data-peek]').getBoundingClientRect().left &&
                    document.documentElement.scrollWidth <= innerWidth;
            })()").await, true, "{face} at {width}");
        }
    }
    browser.assert_clean("folded queue").await;
}

#[tokio::test]
async fn a_filtered_queue_rechecks_only_the_job_that_changed_and_forgets_hidden_picks() {
    let Some(browser) = Browser::start(344, 740, "dark").await else {
        return;
    };
    let stack = stack("queue-filter-changes", true, "").await;
    let mut ids = Vec::new();
    for n in 0..60 {
        ids.push(
            stack
                .add_nzb(
                    &format!("Winter.{n:02}"),
                    &nzb(&format!("winter{n}"), None),
                    "",
                )
                .await,
        );
    }
    open_queue(&browser, &stack, "?search=winter").await;
    browser
        .wait_for(
            "document.querySelectorAll('#queue > li:not([hidden])').length===60",
            20,
        )
        .await;
    browser.eval(r#"(() => {
        window.touched = new Set();
        const read = Element.prototype.querySelector;
        Element.prototype.querySelector = function (selector) {
            if (this.parentNode?.id === 'queue' && (selector === '.pick' || selector === '[data-f="name"]')) {
                touched.add(this.id);
            }
            return read.call(this, selector);
        };
        return true;
    })()"#).await;
    let id = &ids[6];
    let pick = format!("#job-{id} .pick");
    browser.click(&pick).await;
    browser
        .wait_for(
            "document.getElementById('bulk-count').textContent === '1 selected'",
            10,
        )
        .await;
    assert_eq!(
        browser.eval("touched.size <= 1").await,
        true,
        "selecting a single job scanned its neighbours"
    );
    browser.eval("touched.clear(); true").await;
    for (name, count, checked) in [
        ("Winter.Revised", "60 jobs", true),
        ("Summer", "59 of 60 jobs", false),
        ("Winter.Again", "60 jobs", false),
    ] {
        stack
            .call(&format!("mode=queue&name=rename&value={id}&value2={name}"))
            .await;
        browser
            .wait_for(
                &format!(
                    "document.querySelector('#job-{id} [data-f=name]').textContent === '{name}'"
                ),
                20,
            )
            .await;
        assert_eq!(browser.eval(&format!("[document.querySelector('#queue-count').textContent,document.querySelector('{pick}').checked,document.querySelector('#bulk').hidden]")).await, json!([count, checked, !checked]));
        assert_eq!(
            browser.eval("[...touched]").await,
            json!([format!("job-{id}")]),
            "a single rename should update only that row"
        );
        browser.eval("touched.clear(); true").await;
    }
    browser.click(&pick).await;
    stack
        .call(&format!("mode=queue&name=delete&value={id}"))
        .await;
    browser
        .wait_for(
            "document.getElementById('queue-count').textContent==='59 jobs'",
            20,
        )
        .await;
    assert_eq!(browser.eval("document.getElementById('bulk').hidden && !document.getElementById('pick-all').indeterminate").await,true);
    let other = stack.add_nzb("Summer.Other", &nzb("other", None), "").await;
    browser
        .wait_for(
            &format!("document.getElementById('job-{other}')?.hidden"),
            20,
        )
        .await;
    assert_eq!(
        browser
            .eval("document.getElementById('queue-count').textContent")
            .await,
        "59 of 60 jobs"
    );
    browser.click("#pick-all").await;
    browser
        .wait_for(
            "document.getElementById('bulk-count').textContent==='59 selected'",
            10,
        )
        .await;
    assert_eq!(
        browser
            .eval(&format!(
                "document.querySelector('#job-{other} .pick').checked"
            ))
            .await,
        false
    );
    browser.assert_clean("filtered queue changes").await;
}

#[tokio::test]
async fn a_live_edit_holds_the_visible_job_when_a_row_above_stops_matching() {
    let Some(browser) = Browser::start(768, 776, "dark").await else {
        return;
    };
    let stack = stack("queue-filter-anchor", true, "").await;
    let mut ids = Vec::new();
    for n in 0..48 {
        ids.push(
            stack
                .add_nzb(
                    &format!("Winter.{n:02}"),
                    &nzb(&format!("winter{n}"), None),
                    "",
                )
                .await,
        );
    }
    open_queue(&browser, &stack, "?search=winter").await;
    // Exercise the page's own anchor even in a browser with automatic anchoring.
    browser
        .eval(
            r"(() => {
        document.documentElement.style.overflowAnchor = 'none';
        window.middle = document.querySelector('#queue').children[24];
        window.topOfJob = () => middle.getBoundingClientRect().top;
        window.scrolled = false;
        addEventListener('scroll', () => { window.scrolled = true; }, {once:true});
        middle.scrollIntoView({ block:'center', behavior:'instant' });
        return true;
    })()",
        )
        .await;
    browser
        .wait_for("scrolled && topOfJob() > 0 && topOfJob() < innerHeight", 10)
        .await;
    // Chrome rounds the scroll offset to a CSS pixel. A fractional row
    // height can put its top either side of that rounding boundary.
    // The first scroll can position the list using intrinsic sizes. Start
    // measuring once Chrome has rendered the job and the rows above it.
    let position = r"new Promise(done => requestAnimationFrame(() =>
        requestAnimationFrame(() => done(topOfJob()))))";
    browser
        .wait_for(
            "middle.querySelector('[data-peek]').checkVisibility({contentVisibilityAuto:true})",
            10,
        )
        .await;
    let before = browser.eval(position).await.as_f64().unwrap();
    let held = |now: Value| {
        let top = now.as_f64().unwrap();
        assert!(
            (top - before).abs() < 1.0,
            "job moved from {before} to {top}"
        );
    };
    let id = &ids[18];
    stack
        .call(&format!("mode=queue&name=rename&value={id}&value2=Summer"))
        .await;
    browser
        .wait_for(&format!("document.getElementById('job-{id}').hidden"), 15)
        .await;
    held(browser.eval(position).await);
    stack
        .call(&format!("mode=queue&name=rename&value={id}&value2=Winter"))
        .await;
    browser
        .wait_for(&format!("!document.getElementById('job-{id}').hidden"), 15)
        .await;
    held(browser.eval(position).await);

    browser
        .eval(
            r"(() => {
        const box = document.querySelector('#queue-search');
        box.value = '';
        box.dispatchEvent(new Event('input', {bubbles:true}));
        window.checkedRows = new Set();
        const hidden = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'hidden');
        for (const row of document.querySelector('#queue').children) {
            Object.defineProperty(row, 'hidden', {
                get() { checkedRows.add(this.id); return hidden.get.call(this); },
                set(value) { hidden.set.call(this, value); },
            });
        }
        return true;
    })()",
        )
        .await;
    stack
        .call(&format!("mode=queue&name=rename&value={id}&value2=Again"))
        .await;
    browser
        .wait_for(
            &format!("document.querySelector('#job-{id} [data-f=name]').textContent === 'Again'"),
            15,
        )
        .await;
    held(browser.eval(position).await);
    assert_eq!(
        browser.eval("checkedRows.size < 24").await,
        true,
        "anchoring read the whole unfiltered list"
    );
    browser.assert_clean("queue filter anchor").await;
}

#[tokio::test]
async fn queue_status_follows_live_changes_and_filters_picks_on_the_cover_screen() {
    let Some(browser) = Browser::start(344, 740, "dark").await else {
        return;
    };
    let stack = stack(
        "queue-state",
        true,
        "[[category]]\nname = \"tv\"\ndir = \"tv\"\n",
    )
    .await;
    let first = stack.add_nzb("Quay.01", &nzb("state1", None), "").await;
    let second = stack
        .add_nzb("Quay.02", &nzb("state2", None), "&priority=-2")
        .await;
    stack
        .add_nzb("Other", &nzb("state3", None), "&priority=-2")
        .await;
    open_queue(&browser, &stack, "?search=quay&status=paused").await;
    assert_eq!(
        browser
            .eval("document.querySelector('#queue-count').textContent")
            .await,
        "1 paused"
    );
    assert_eq!(
        browser
            .eval("document.querySelector('#queue > :not([hidden])').id")
            .await,
        format!("job-{second}")
    );
    browser.click("#pick-all").await;
    stack
        .call(&format!("mode=queue&name=resume&value={second}"))
        .await;
    browser.wait_for("document.querySelector('#queue-count').textContent==='0 paused' && document.getElementById('bulk').hidden",20).await;
    stack
        .call(&format!("mode=queue&name=pause&value={first}"))
        .await;
    browser
        .wait_for(
            &format!("!document.getElementById('job-{first}').hidden"),
            20,
        )
        .await;
    for face in FACES {
        browser.face(face).await;
        for (w, h) in [(320, 540), (344, 780), (768, 720), (855, 710)] {
            browser
                .call(json!({"cmd":"viewport","width":w,"height":h,"mobile":true}))
                .await;
            browser.click("#queue-status > summary").await;
            assert_eq!(browser.eval(r"(() => {
                const box = document.querySelector('#queue-status .menu-items').getBoundingClientRect();
                const foot = document.querySelector('.places')?.getBoundingClientRect();
                return box.x >= 0 && box.right <= innerWidth && box.top >= 0 && box.bottom <= innerHeight &&
                    (!foot?.width || foot.height > innerHeight / 2 || box.bottom <= foot.top);
            })()").await,true,"{w} {face}");
            browser.click("#queue-status [data-state=paused]").await;
        }
    }
    browser.click("#queue-status > summary").await;
    browser.click("#queue-status [data-state='']").await;
    assert_eq!(browser.eval("location.search").await, "?search=quay");
    assert_eq!(
        browser
            .eval("document.querySelector('#queue-count').textContent")
            .await,
        "2 of 3 jobs"
    );
    open_queue(&browser, &stack, "?category=tv&search=quay&status=paused").await;
    assert_eq!(browser.eval("[document.querySelector('#queue-cat').value, document.querySelector('#queue-count').textContent]").await, json!(["tv", "1 paused"]));
    browser.click("#pick-all").await;
    browser.click("#queue-status > summary").await;
    assert_eq!(
        browser
            .eval("!!document.querySelector('#queue-status [data-clear-filters]:not([hidden])')")
            .await,
        true
    );
    browser.click("#queue-status [data-clear-filters]").await;
    assert_eq!(
        browser.eval(r"(() => {
            const menu = document.querySelector('#queue-status');
            return [location.search, document.querySelector('#queue-search').value,
                    document.querySelector('#queue-cat').value, document.querySelector('#queue-count').textContent,
                    menu.open, document.activeElement === menu.querySelector('summary'),
                    menu.querySelector('[data-clear-filters]').hidden,
                    document.querySelectorAll('#queue > li:not([hidden])').length,
                    [...document.querySelectorAll('#queue .pick:checked')].map(box => box.closest('li').id)];
        })()").await,
        json!(["", "", "", "3 jobs", false, true, true, 3, [format!("job-{first}")]])
    );
    browser.assert_clean("queue state").await;
}

#[tokio::test]
async fn a_queue_link_opens_the_right_details_and_keeps_the_current_job_in_the_address() {
    let Some(browser) = Browser::start(344, 740, "dark").await else {
        return;
    };
    let stack = stack("queue-fragment", true, "").await;
    let first = stack.add_nzb("Quay.01", &nzb("fragment1", None), "").await;
    let second = stack.add_nzb("Quay.02", &nzb("fragment2", None), "").await;
    open_queue(&browser, &stack, &format!("?search=quay#job-{second}")).await;
    assert_eq!(
        browser
            .eval("document.querySelector('#reader-title')?.textContent ?? ''")
            .await,
        "Quay.02"
    );
    browser.click("#reader [data-step=previous]").await;
    assert_eq!(browser.eval("location.hash").await, format!("#job-{first}"));
    browser
        .call(json!({"cmd":"viewport","width":854,"height":760,"mobile":true}))
        .await;
    browser
        .wait_for(
            "document.querySelector('[data-reader=side] #reader-title')?.textContent==='Quay.01'",
            10,
        )
        .await;
    browser.click("#reader [data-step=close]").await;
    assert_eq!(
        browser.eval("[location.search,location.hash]").await,
        json!(["?search=quay", ""])
    );
    browser
        .eval(&format!("location.hash='job-{second}'; true"))
        .await;
    browser
        .wait_for(
            "document.querySelector('#reader-title')?.textContent==='Quay.02'",
            10,
        )
        .await;
    stack
        .call(&format!("mode=queue&name=delete&value={second}"))
        .await;
    browser
        .wait_for("!document.getElementById('reader') && !location.hash", 20)
        .await;
    browser.assert_clean("queue fragment").await;
}

#[tokio::test]
async fn pause_until_previews_the_device_day_and_sets_the_matching_deadline() {
    let Some(browser) = Browser::start(344, 740, "dark").await else {
        return;
    };
    let stack = stack("pause-device", true, "").await;
    open_queue(&browser, &stack, "").await;
    browser.click(".pause details > summary").await;
    assert_eq!(
        browser
            .eval("document.querySelector('#pause-at')?.type || ''")
            .await,
        "time"
    );
    let expected = browser.eval(r"(() => {
        const next = new Date();
        next.setHours(next.getHours() + 4, 15, 0, 0);
        const box = document.querySelector('#pause-at');
        box.value = [next.getHours(),next.getMinutes()].map(n => String(n).padStart(2,'0')).join(':');
        box.dispatchEvent(new Event('input', {bubbles:true}));
        return Math.floor(next.getTime()/1000);
    })()").await;
    assert_eq!(
        browser
            .eval("!!document.querySelector('#pause-when')?.textContent.trim()")
            .await,
        true
    );
    browser
        .eval(
            "window.originalTime = document.getElementById('pause-at'); originalTime.focus(); true",
        )
        .await;
    assert!(stack.call("mode=pause").await.get("status").bool());
    browser.wait_for("!originalTime.isConnected", 15).await;
    assert_eq!(
        browser
            .eval(
                r"(() => {
        const box = document.getElementById('pause-at');
        return [box.closest('details').open, box === document.activeElement,
                box.value === originalTime.value, Number(box.form.elements.until.value)];
    })()"
            )
            .await,
        json!([true, true, true, expected])
    );
    for face in FACES {
        browser.face(face).await;
        for w in [320, 344, 768, 854] {
            browser
                .call(json!({"cmd":"viewport","width":w,"height":740,"mobile":true}))
                .await;
            let fits = browser.eval("(() => { const box = document.querySelector('.pause .menu-items').getBoundingClientRect(); return box.left >= 0 && box.right <= innerWidth && box.bottom <= innerHeight; })()").await;
            assert_eq!(fits, true, "{face} at {w}");
        }
    }
    browser.click(".pause-custom button").await;
    browser
        .wait_for(
            "document.querySelector('.state--paused')?.textContent.includes('left')",
            15,
        )
        .await;
    let db = rusqlite::Connection::open(stack.serve.data_dir().join("fusenet.db")).unwrap();
    let deadline: i64 = db
        .query_row(
            "SELECT CAST(value AS INTEGER) FROM meta WHERE key='pause_until'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(expected, deadline);
    browser.assert_clean("pause until").await;
}
