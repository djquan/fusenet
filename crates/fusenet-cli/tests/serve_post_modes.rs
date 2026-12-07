//! `cancel_pp`, `pause_pp` and `resume_pp` through the running binary. A job is in
//! post-processing while the engine verifies, repairs or unpacks it and while the server does its
//! step with the files. `cancel_pp` stops the first (`dispatch/tests.rs` does that to a real job,
//! because no stage of a job lasts long enough here to be caught from outside), says the second
//! cannot be stopped, and says that any other job is not in post-processing. `pause_pp` and
//! `resume_pp` would hold finished downloads before post-processing while downloads go on, which
//! one job in the engine's one slot cannot do, so both are `not implemented`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use fusenet_testserver::Faults;
use support::json::Json;
use support::stack::{Make, Stack};
use support::tree_hashes;

const FILES: [(&str, usize); 2] = [("a.bin", 200_000), ("b.bin", 60_000)];

async fn start(name: &str, faults: Faults) -> Stack {
    Stack::start(
        name,
        Make {
            files: FILES.to_vec(),
            part_size: 20_000,
            faults,
            ..Make::default()
        },
    )
    .await
}

fn not_implemented(answer: &Json) {
    assert!(!answer.get("status").bool(), "{answer:?}");
    assert_eq!(answer.get("error").str(), "not implemented", "{answer:?}");
}

fn no_item(answer: &Json) {
    assert!(!answer.get("status").bool(), "{answer:?}");
    assert_eq!(
        answer.get("error").str(),
        "item does not exist",
        "{answer:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn pause_pp_and_resume_pp_are_not_implemented_and_change_nothing() {
    let stack = start("pp-pause", Faults::default()).await;
    for query in [
        "mode=pause_pp",
        "mode=resume_pp",
        "mode=pause_pp&value=1",
        "mode=resume_pp&name=x",
    ] {
        not_implemented(&stack.call(query).await);
    }
    let queue = stack.call("mode=queue").await;
    assert!(
        !queue.get("queue").get("paused").bool(),
        "the queue is not paused by it"
    );
    let id = stack.add_nzb("Still.Downloads", &stack.nzb_of(1), "").await;
    stack.completed(&id).await;
    assert_eq!(
        tree_hashes(&stack.folder("Still.Downloads")),
        [(
            "b.bin".to_owned(),
            support::hex(&stack.source.expected_sha256(1).unwrap())
        )]
        .into()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn cancel_pp_of_a_job_that_is_not_in_post_processing_is_an_item_that_does_not_exist() {
    // The server holds the last article of a.bin, so the running job is still downloading
    // through every cancel.
    let last = support::last_article(&support::files_source(&FILES, 20_000), 0);
    let stack = start(
        "pp-cancel-none",
        Faults {
            slow_bytes_per_sec: Some(30_000),
            hold: [last].into(),
            ..Faults::default()
        },
    )
    .await;
    assert!(stack.call("mode=pause").await.get("status").bool());
    let waiting = stack.add_nzb("Waiting", &stack.nzb_of(1), "").await;
    assert!(stack.call("mode=resume").await.get("status").bool());
    let running = stack.add_nzb("Running", &stack.nzb_of(0), "").await;
    stack
        .until(&running, "downloading", |list, slot| {
            list == "queue" && slot.get("status").str() == "Downloading"
        })
        .await;

    for value in [
        waiting.as_str(),
        running.as_str(),
        "SABnzbd_nzo_nope1234",
        "not-an-id",
        "../etc",
        "",
        ",",
    ] {
        no_item(&stack.call(&format!("mode=cancel_pp&value={value}")).await);
    }
    no_item(&stack.call("mode=cancel_pp").await);
    no_item(
        &stack
            .call(&format!("mode=cancel_pp&value={waiting},{running}"))
            .await,
    );

    let (list, slot) = stack.find(&running).await.unwrap();
    assert_eq!(
        (list, slot.get("status").str()),
        ("queue", "Downloading"),
        "a cancel of post-processing does not touch a job that downloads"
    );
    stack.news.set_faults(Faults::default());
    stack.completed(&running).await;
    let done = stack.find(&running).await.unwrap().1;
    assert_eq!(done.get("status").str(), "Completed");
    no_item(&stack.call(&format!("mode=cancel_pp&value={running}")).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_nzb_key_is_refused_and_the_answers_in_xml_are_the_result_of_the_json() {
    let stack = start("pp-keys", Faults::default()).await;
    let nzb_key = stack.serve.key("nzb_key");
    for query in [
        "mode=cancel_pp&value=SABnzbd_nzo_nope1234",
        "mode=pause_pp",
        "mode=resume_pp",
    ] {
        let response = stack
            .serve
            .get(&format!("/api?{query}&apikey={nzb_key}&output=json"))
            .await;
        assert_eq!(response.status, 403, "{query}: {}", response.text());
    }
    for (query, text) in [
        (
            "mode=cancel_pp&value=SABnzbd_nzo_nope1234",
            "<result><status>False</status>\n<error>item does not exist</error>\n</result>\n",
        ),
        (
            "mode=pause_pp",
            "<result><status>False</status>\n<error>not implemented</error>\n</result>\n",
        ),
        (
            "mode=resume_pp",
            "<result><status>False</status>\n<error>not implemented</error>\n</result>\n",
        ),
    ] {
        let response = stack
            .serve
            .get(&format!("/api?{query}&apikey={}&output=xml", stack.key()))
            .await;
        assert_eq!(response.status, 200, "{query}");
        assert_eq!(
            response.text(),
            format!("<?xml version=\"1.0\" encoding=\"UTF-8\" ?>\n{text}\n"),
            "{query}"
        );
    }
}
