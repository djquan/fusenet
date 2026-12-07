//! `unblock_server` and `disconnect` through the running binary: the answers 4.5.4 gives, the
//! probe of a queue held because no server logs in, brought forward, and a download that runs
//! left alone by both. `disconnect` has nothing idle to close here, which the last test shows
//! from the news server's side.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::time::{Duration, Instant};

use fusenet_testserver::Faults;
use support::json::Json;
use support::stack::{Make, Stack};

const FILES: [(&str, usize); 2] = [("a.bin", 100_000), ("b.bin", 100_000)];

fn make(faults: Faults) -> Make {
    Make {
        files: FILES.to_vec(),
        part_size: 20_000,
        faults,
        ..Make::default()
    }
}

fn status_true(answer: &Json) {
    assert!(answer.get("status").bool(), "{answer:?}");
    assert!(
        !answer.has("error"),
        "`{{\"status\":true}}` is the whole answer: {answer:?}"
    );
}

async fn assert_nzb_key_is_refused(stack: &Stack, query: &str) {
    let key = stack.serve.key("nzb_key");
    let response = stack
        .serve
        .get(&format!("/api?{query}&apikey={key}&output=json"))
        .await;
    assert_eq!(response.status, 403, "{query}: {}", response.text());
}

#[tokio::test(flavor = "multi_thread")]
async fn unblock_server_answers_true_for_any_value_and_with_nothing_held_does_nothing() {
    let stack = Stack::start("unblock-none", make(Faults::default())).await;
    let before = stack.news.stats().connections_opened;
    for query in [
        "mode=status&name=unblock_server",
        "mode=status&name=unblock_server&value=",
        "mode=status&name=unblock_server&value=news",
        "mode=status&name=unblock_server&value=no.such.server.example",
    ] {
        status_true(&stack.call(query).await);
    }
    assert_nzb_key_is_refused(&stack, "mode=status&name=unblock_server&value=news").await;
    let id = stack.add_nzb("Fine", &stack.nzb_of(0), "").await;
    stack.completed(&id).await;
    status_true(&stack.call("mode=status&name=unblock_server").await);
    let opened = stack.news.stats().connections_opened;
    assert!(opened >= before);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        stack.news.stats().connections_opened,
        opened,
        "with nothing held an ask connects to nothing"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn unblock_server_asks_a_held_queue_of_the_servers_at_once_and_the_jobs_go_on() {
    let stack = Stack::start(
        "unblock-held",
        make(Faults {
            auth_fail: true,
            ..Faults::default()
        }),
    )
    .await;
    let first = stack.add_nzb("Held.One", &stack.nzb_of(0), "").await;
    let second = stack.add_nzb("Held.Two", &stack.nzb_of(1), "").await;
    let held = stack
        .until(&first, "held", |list, slot| {
            list == "queue" && Stack::labels(slot).iter().any(|l| l.starts_with("HELD:"))
        })
        .await;
    assert_eq!(held.get("status").str(), "Queued", "{held:?}");

    // The servers are well again, and the next probe is some 30 s away.
    stack.news.set_faults(Faults::default());
    tokio::time::sleep(Duration::from_secs(2)).await;
    let (list, slot) = stack.find(&first).await.unwrap();
    assert_eq!(list, "queue");
    assert!(
        Stack::labels(&slot).iter().any(|l| l.starts_with("HELD:")),
        "still held, since nothing has asked the servers: {slot:?}"
    );

    let asked = Instant::now();
    status_true(
        &stack
            .call("mode=status&name=unblock_server&value=anything")
            .await,
    );
    stack.completed(&first).await;
    stack.completed(&second).await;
    assert!(
        asked.elapsed() < Duration::from_secs(20),
        "{:?} after the ask, where the probe was 30 s away",
        asked.elapsed()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn disconnect_answers_true_and_a_download_that_runs_is_not_disturbed() {
    // The server holds the last article of a.bin, so the job is still downloading through the
    // disconnects.
    let last = support::last_article(&support::files_source(&FILES, 20_000), 0);
    let stack = Stack::start(
        "disconnect",
        make(Faults {
            slow_bytes_per_sec: Some(30_000),
            hold: [last].into(),
            ..Faults::default()
        }),
    )
    .await;
    let id = stack.add_nzb("Running", &stack.nzb_of(0), "").await;
    stack
        .until(&id, "downloading", |list, slot| {
            list == "queue" && slot.get("status").str() == "Downloading"
        })
        .await;
    let quits = stack.news.stats().quits;
    status_true(&stack.call("mode=disconnect").await);
    status_true(&stack.call("mode=disconnect&name=x&value=y").await);
    assert_nzb_key_is_refused(&stack, "mode=disconnect").await;
    let (list, slot) = stack.find(&id).await.unwrap();
    assert_eq!((list, slot.get("status").str()), ("queue", "Downloading"));
    assert_eq!(
        stack.news.stats().quits,
        quits,
        "no session of the job was ended"
    );
    stack.news.set_faults(Faults::default());
    stack.completed(&id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn both_answer_the_same_in_xml() {
    let stack = Stack::start("unblock-xml", make(Faults::default())).await;
    for query in ["mode=disconnect", "mode=status&name=unblock_server&value=x"] {
        let response = stack
            .serve
            .get(&format!("/api?{query}&apikey={}&output=xml", stack.key()))
            .await;
        assert_eq!(response.status, 200, "{query}");
        assert_eq!(
            response.text(),
            "<?xml version=\"1.0\" encoding=\"UTF-8\" ?>\n<result><status>True</status>\n</result>\n\n",
            "{query}"
        );
    }
}
