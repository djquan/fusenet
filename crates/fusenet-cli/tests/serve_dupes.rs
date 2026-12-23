//! `[downloads] no_dupes` through the running binary, with a news server behind it (plan HP14):
//! what each policy does with an NZB that has the content or the name, in any case, of a job in
//! the queue or of a completed job in history, as SABnzbd 4.5.4 does it.
//!
//! The queue is paused as a whole where a test needs jobs to stay where they are, so that what
//! the queue says of a job is its label and its own pause, and nothing else.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::sync::Arc;

use support::json::Json;
use support::origin::{Origin, Page};
use support::sab::{added, nzb as bogus_nzb, slot, upload, urlencode};
use support::serve::Req;
use support::stack::{Make, Stack};

const FILES: [(&str, usize); 2] = [("alpha.bin", 60_000), ("beta.bin", 20_000)];

const POLICIES: [&str; 4] = ["discard", "pause", "fail", "tag"];

async fn start(name: &str, policy: &str) -> Stack {
    Stack::start(
        name,
        Make {
            files: FILES.to_vec(),
            part_size: 20_000,
            downloads: format!("no_dupes = \"{policy}\"\naddurl_allowed_hosts = [\"127.0.0.1\"]\n"),
            ..Make::default()
        },
    )
    .await
}

/// The post the news server has, as an NZB: what a job can complete from.
fn post(stack: &Stack) -> Vec<u8> {
    stack.nzb.clone().into_bytes()
}

/// An NZB no news server has: another content, and a job that cannot finish.
fn other(tag: &str) -> Vec<u8> {
    bogus_nzb(tag, None)
}

/// The answer to adding `bytes` as `name`.
async fn add(stack: &Stack, name: &str, bytes: &[u8], extra: &str) -> Json {
    upload(
        &stack.serve,
        &format!("mode=addfile&cat=tv&nzbname={}{extra}", urlencode(name)),
        &stack.key(),
        &[("name", &format!("{name}.nzb"), bytes)],
    )
    .await
}

async fn queue(stack: &Stack) -> Json {
    stack.call("mode=queue").await
}

async fn history(stack: &Stack) -> Json {
    stack.call("mode=history&limit=0").await
}

/// What the queue says of the job `id`: `(status, labels)`.
async fn queued(stack: &Stack, id: &str) -> (String, Vec<String>) {
    let queue = queue(stack).await;
    let slot = slot(&queue, id);
    (slot.get("status").str().to_owned(), Stack::labels(slot))
}

fn is_queued(found: &(String, Vec<String>), status: &str, labels: &[&str]) {
    assert_eq!(found.0, status);
    assert_eq!(found.1, labels);
}

async fn queue_len(stack: &Stack) -> u64 {
    queue(stack).await.get("queue").get("noofslots").uint()
}

async fn history_len(stack: &Stack) -> u64 {
    history(stack).await.get("history").get("noofslots").uint()
}

async fn pause_queue(stack: &Stack) {
    assert!(stack.call("mode=pause").await.get("status").bool());
}

/// A completed job `name`, made from the post, and the queue paused after it.
async fn completed_then_paused(stack: &Stack, name: &str) -> String {
    let id = stack.add(name).await;
    stack.completed(&id).await;
    pause_queue(stack).await;
    id
}

#[tokio::test(flavor = "multi_thread")]
async fn a_duplicate_of_a_queued_job_is_added_paused_and_labelled_alternative_under_discard_pause_and_fail()
 {
    for policy in ["discard", "pause", "fail"] {
        let stack = start(&format!("dupes-queued-{policy}"), policy).await;
        pause_queue(&stack).await;
        let post = post(&stack);

        let first = added(&add(&stack, "Dup.Test", &post, "").await);
        is_queued(&queued(&stack, &first).await, "Queued", &[]);

        // The same content under the same name, the same content under another name, and the
        // same name in another case with other content: each is a duplicate of the first.
        let same = added(&add(&stack, "Dup.Test", &post, "").await);
        let renamed = added(&add(&stack, "Another.Name", &post, "").await);
        let cased = added(&add(&stack, "DUP.test", &other("cased"), "").await);
        for (what, id) in [("same", &same), ("renamed", &renamed), ("cased", &cased)] {
            let found = queued(&stack, id).await;
            assert_eq!(
                (found.0.as_str(), found.1.as_slice()),
                ("Paused", ["ALTERNATIVE".to_owned()].as_slice()),
                "{policy}: {what}"
            );
        }
        // Another name and other content is no duplicate.
        let unrelated = added(&add(&stack, "Unrelated", &other("unrelated"), "").await);
        is_queued(&queued(&stack, &unrelated).await, "Queued", &[]);

        // A job that is itself an alternative is not what the next add is compared with, so
        // with the first gone nothing in the queue has these bytes and this name any more.
        assert!(
            stack
                .call(&format!("mode=queue&name=delete&value={first}"))
                .await
                .get("status")
                .bool()
        );
        let again = added(&add(&stack, "Dup.Test", &post, "").await);
        is_queued(&queued(&stack, &again).await, "Queued", &[]);
        let after = added(&add(&stack, "Dup.Test", &post, "").await);
        is_queued(&queued(&stack, &after).await, "Paused", &["ALTERNATIVE"]);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn tag_labels_a_duplicate_of_a_queued_job_an_alternative_and_pauses_nothing() {
    let stack = start("dupes-queued-tag", "tag").await;
    pause_queue(&stack).await;
    let post = post(&stack);
    let first = added(&add(&stack, "Dup.Test", &post, "").await);
    let second = added(&add(&stack, "Dup.Test", &post, "").await);
    is_queued(&queued(&stack, &first).await, "Queued", &[]);
    is_queued(&queued(&stack, &second).await, "Queued", &["ALTERNATIVE"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn with_no_dupes_off_or_not_set_a_duplicate_is_added_as_any_job_is() {
    for (name, downloads) in [("off", "no_dupes = \"off\"\n"), ("unset", "")] {
        let stack = Stack::start(
            &format!("dupes-{name}"),
            Make {
                files: FILES.to_vec(),
                part_size: 20_000,
                downloads: downloads.to_owned(),
                ..Make::default()
            },
        )
        .await;
        let first = completed_then_paused(&stack, "Dup.Test").await;
        let post = post(&stack);
        let queued_again = added(&add(&stack, "Dup.Test", &post, "").await);
        let and_again = added(&add(&stack, "Dup.Test", &post, "").await);
        for id in [&queued_again, &and_again] {
            is_queued(&queued(&stack, id).await, "Queued", &[]);
        }
        assert_ne!(first, queued_again);
    }
}

/// Adds `bytes` as `name` under `policy` and checks what the policy does with a duplicate of a
/// completed job.
async fn check_history_duplicate(
    stack: &Stack,
    policy: &str,
    what: &str,
    name: &str,
    bytes: &[u8],
) {
    let queue_before = queue_len(stack).await;
    let history_before = history_len(stack).await;
    let answer = add(stack, name, bytes, "").await;
    match policy {
        "discard" => {
            assert!(!answer.get("status").bool(), "{what}: {answer:?}");
            assert!(answer.get("nzo_ids").arr().is_empty(), "{what}");
            assert_eq!(queue_len(stack).await, queue_before, "{what}");
            assert_eq!(history_len(stack).await, history_before, "{what}");
        }
        "pause" => {
            let id = added(&answer);
            is_queued(&queued(stack, &id).await, "Paused", &["DUPLICATE"]);
        }
        "tag" => {
            let id = added(&answer);
            is_queued(&queued(stack, &id).await, "Queued", &["DUPLICATE"]);
        }
        "fail" => {
            let id = added(&answer);
            assert_eq!(queue_len(stack).await, queue_before, "{what}: not queued");
            let (list, slot) = stack.find(&id).await.unwrap();
            assert_eq!(list, "history", "{what}");
            assert_eq!(slot.get("status").str(), "Failed", "{what}");
            assert_eq!(slot.get("fail_message").str(), "Duplicate NZB", "{what}");
            assert!(slot.get("retry").bool(), "{what}: the NZB is kept");
            assert_eq!(history_len(stack).await, history_before + 1, "{what}");
        }
        other => panic!("{other}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_duplicate_of_a_completed_job_is_discarded_paused_failed_or_tagged_by_the_policy() {
    for policy in POLICIES {
        let stack = start(&format!("dupes-history-{policy}"), policy).await;
        completed_then_paused(&stack, "Dup.Test").await;
        let post = post(&stack);
        // By content and name, by content alone, and by name alone in another case.
        check_history_duplicate(&stack, policy, "same", "Dup.Test", &post).await;
        check_history_duplicate(&stack, policy, "renamed", "Renamed", &post).await;
        check_history_duplicate(&stack, policy, "cased", "dUP.tEST", &other("cased")).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_job_is_no_duplicate_and_neither_is_one_that_was_deleted_from_history() {
    let stack = start("dupes-failed", "discard").await;
    let missing = other("missing");
    let failed = added(&add(&stack, "Never.There", &missing, "").await);
    stack.failed(&failed).await;
    pause_queue(&stack).await;
    let again = add(&stack, "Never.There", &missing, "").await;
    let again = added(&again);
    is_queued(&queued(&stack, &again).await, "Queued", &[]);
    assert!(stack.call("mode=resume").await.get("status").bool());

    let done = stack.add("Done.Once").await;
    stack.completed(&done).await;
    let gone = stack
        .call(&format!("mode=history&name=delete&value={done}&archive=0"))
        .await;
    assert!(gone.get("status").bool());
    pause_queue(&stack).await;
    let post = post(&stack);
    let after = added(&add(&stack, "Done.Once", &post, "").await);
    is_queued(&queued(&stack, &after).await, "Queued", &[]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_completed_job_in_the_archive_is_still_a_duplicate() {
    let stack = start("dupes-archived", "discard").await;
    let done = stack.add("Done.Once").await;
    stack.completed(&done).await;
    let archived = stack
        .call(&format!("mode=history&name=delete&value={done}&archive=1"))
        .await;
    assert!(archived.get("status").bool());
    let post = post(&stack);
    let answer = add(&stack, "Done.Once", &post, "").await;
    assert!(!answer.get("status").bool(), "{answer:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_job_of_force_priority_is_never_a_duplicate() {
    // SABnzbd clears the duplicate status of a Force job before it acts on it: against a
    // completed job it is not discarded, and against a queued one it is not held back.
    let stack = start("dupes-force", "discard").await;
    completed_then_paused(&stack, "Dup.Test").await;
    let post = post(&stack);
    let plain = add(&stack, "Dup.Test", &post, "").await;
    assert!(!plain.get("status").bool(), "{plain:?}");
    let forced = added(&add(&stack, "Dup.Test", &post, "&priority=2").await);
    let slot = stack.completed(&forced).await;
    assert_eq!(slot.get("status").str(), "Completed");

    let stack = start("dupes-force-queued", "pause").await;
    pause_queue(&stack).await;
    let first = added(&add(&stack, "Dup.Test", &post, "&priority=-2").await);
    let held = added(&add(&stack, "Dup.Test", &post, "").await);
    is_queued(&queued(&stack, &held).await, "Paused", &["ALTERNATIVE"]);
    let forced = added(&add(&stack, "Dup.Test", &post, "&priority=2").await);
    stack.completed(&forced).await;
    is_queued(&queued(&stack, &first).await, "Paused", &[]);
}

#[tokio::test(flavor = "multi_thread")]
async fn sixteen_identical_adds_at_once_leave_one_job_and_fifteen_alternatives() {
    let stack = Arc::new(start("dupes-race", "discard").await);
    pause_queue(&stack).await;
    let post = post(&stack);
    let mut tasks = Vec::new();
    for _ in 0..16 {
        let stack = Arc::clone(&stack);
        let post = post.clone();
        tasks.push(tokio::spawn(async move {
            added(&add(&stack, "Race.Test", &post, "").await)
        }));
    }
    let mut ids = Vec::new();
    for task in tasks {
        ids.push(task.await.unwrap());
    }
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 16);
    let queue = queue(&stack).await;
    let mut plain = 0;
    let mut alternatives = 0;
    for id in &ids {
        let slot = slot(&queue, id);
        match (slot.get("status").str(), Stack::labels(slot).as_slice()) {
            ("Queued", []) => plain += 1,
            ("Paused", [label]) if label == "ALTERNATIVE" => alternatives += 1,
            other => panic!("{other:?}"),
        }
    }
    assert_eq!((plain, alternatives), (1, 15));
}

#[tokio::test(flavor = "multi_thread")]
async fn sixteen_identical_adds_at_once_of_a_completed_job_are_all_discarded() {
    let stack = Arc::new(start("dupes-race-history", "discard").await);
    completed_then_paused(&stack, "Race.Test").await;
    let post = post(&stack);
    let mut tasks = Vec::new();
    for _ in 0..16 {
        let stack = Arc::clone(&stack);
        let post = post.clone();
        tasks.push(tokio::spawn(async move {
            add(&stack, "Race.Test", &post, "")
                .await
                .get("status")
                .bool()
        }));
    }
    for task in tasks {
        assert!(!task.await.unwrap());
    }
    assert_eq!(queue_len(&stack).await, 0);
    assert_eq!(history_len(&stack).await, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_link_whose_nzb_duplicates_a_job_is_judged_when_the_nzb_arrives() {
    let origin = Origin::start().await;
    let stack = start("dupes-link-queued", "pause").await;
    origin.set("/dup.nzb", Page::ok(post(&stack)));
    pause_queue(&stack).await;
    let first = added(&add(&stack, "Dup.Test", &post(&stack), "").await);
    let id = add_link(&stack, &origin, "Dup.Test").await;
    let slot = stack
        .until(&id, "queued", |list, slot| {
            list == "queue" && slot.get("status").str() != "Grabbing"
        })
        .await;
    assert_eq!(slot.get("status").str(), "Paused");
    assert_eq!(Stack::labels(&slot), ["ALTERNATIVE"]);
    is_queued(&queued(&stack, &first).await, "Queued", &[]);
}

async fn add_link(stack: &Stack, origin: &Origin, name: &str) -> String {
    let query = format!(
        "mode=addurl&name={}&nzbname={}&cat=tv&apikey={}&output=json",
        urlencode(&origin.url("/dup.nzb")),
        urlencode(name),
        stack.serve.key("nzb_key")
    );
    let response = stack.serve.send(&Req::post(&format!("/api?{query}"))).await;
    added(&response.json())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_link_whose_nzb_duplicates_a_completed_job_is_failed_or_paused_or_tagged_but_never_lost()
{
    for policy in POLICIES {
        let origin = Origin::start().await;
        let stack = start(&format!("dupes-link-history-{policy}"), policy).await;
        origin.set("/dup.nzb", Page::ok(post(&stack)));
        completed_then_paused(&stack, "Dup.Test").await;
        let id = add_link(&stack, &origin, "Dup.Test").await;
        let slot = stack
            .until(&id, "judged", |_, slot| {
                slot.get("status").str() != "Grabbing"
            })
            .await;
        match policy {
            // The id was answered before the NZB was fetched, so a refusal is a failed job.
            "discard" | "fail" => {
                assert_eq!(slot.get("status").str(), "Failed", "{policy}");
                assert_eq!(slot.get("fail_message").str(), "Duplicate NZB", "{policy}");
            }
            "pause" => {
                assert_eq!(slot.get("status").str(), "Paused");
                assert_eq!(Stack::labels(&slot), ["DUPLICATE"]);
            }
            _ => {
                assert_eq!(slot.get("status").str(), "Queued");
                assert_eq!(Stack::labels(&slot), ["DUPLICATE"]);
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn history_shows_the_series_key_of_a_name_that_names_an_episode() {
    let stack = start("dupes-series-key", "off").await;
    for (name, key) in [
        ("Show.S01E01.720p", Some("show/1/1")),
        (
            "The.Show.2019.S02E10.1080p.WEB-DL-GRP",
            Some("the show/2/10"),
        ),
        ("Dup.Test", None),
    ] {
        let id = stack.add(name).await;
        let slot = stack.completed(&id).await;
        let found = match slot.get("duplicate_key") {
            Json::Null => None,
            other => Some(other.str().to_owned()),
        };
        assert_eq!(found.as_deref(), key, "{name}");
    }
}
