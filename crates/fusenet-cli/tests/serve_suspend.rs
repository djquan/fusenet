//! The queue of `fusenet serve` from M4, through the running binary and the SABnzbd API: the
//! user's pause of the active job suspends it and the next job runs, a higher priority takes the
//! slot, a `Force` job runs under the queue's pause, and a job past its first download pass is
//! never suspended (HP1's "From M4" column). The pure rule is
//! `fusenet-server/tests/dispatch_rule.rs` and the same rows against the library are
//! `fusenet-server/tests/dispatch_suspend.rs`.
//!
//! The preemption test needs the binary built with `--features crash-points`, whose
//! `FUSENET_TEST_TUNING=quick` lets a higher priority take the slot at once, where the plan's rule
//! waits for the job to have run 30 s. Without the feature that test is left out.
//!
//! Run with `cargo test -p fusenet-cli --features crash-points --test cli serve_suspend::`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::collections::HashSet;
use std::time::Duration;

use fusenet_testserver::{ArticleSource, Faults};
use support::json::Json;
use support::stack::{Make, Stack};
use support::{fixture_source, hex};

/// The articles that can be in flight: the server's four connections, one request each.
const IN_FLIGHT: u64 = 4;

/// 20 kB/s on each of four connections, so a 600 kB file of thirty articles takes about 7 s.
fn slow_faults() -> Faults {
    Faults {
        slow_bytes_per_sec: Some(20_000),
        ..Faults::default()
    }
}

/// A news server slow enough to act on a job in the middle of its download.
fn slow(files: &[(&'static str, usize)], env: Vec<(String, String)>) -> Make {
    Make {
        files: files.to_vec(),
        part_size: 20_000,
        faults: slow_faults(),
        env,
        ..Make::default()
    }
}

/// [`slow`], with the server holding the last article of the first file, so the job of that file
/// cannot finish before the test calls [`release`].
fn slow_held(files: &[(&'static str, usize)]) -> Make {
    let make = slow(files, Vec::new());
    let first = support::files_source(&make.files, make.part_size);
    Make {
        faults: support::holding(&make.faults, [support::last_article(&first, 0)]),
        ..make
    }
}

fn release(stack: &Stack) {
    stack.news.set_faults(slow_faults());
}

/// Waits until the server has answered every request it has read: the requests of a job that
/// stopped asking have all landed.
async fn settled(stack: &Stack) {
    support::eventually("the requests in flight to land", || {
        let stats = stack.news.stats();
        stats.bodies_read == stats.bodies_finished
    })
    .await;
}

/// The articles of file `file` that the server was asked for, counting each request.
fn asked(stack: &Stack, file: usize) -> u64 {
    let prefix = format!("{file}.");
    stack
        .news
        .stats()
        .bodies
        .iter()
        .filter(|(id, _)| id.starts_with(&prefix))
        .map(|(_, count)| count)
        .sum()
}

/// The order the server was asked for the files in, each file once for each run of its articles.
fn file_order(stack: &Stack) -> Vec<usize> {
    let mut order: Vec<usize> = stack
        .news
        .stats()
        .body_order
        .iter()
        .map(|id| id.split('.').next().unwrap().parse().unwrap())
        .collect();
    order.dedup();
    order
}

/// Whether a queue slot has fetched part of its job.
fn fetched_some(list: &str, slot: &Json) -> bool {
    list == "queue"
        && slot.get("status").str() == "Downloading"
        && slot.get("mbleft").str().parse::<f64>().unwrap()
            < 0.9 * slot.get("mb").str().parse::<f64>().unwrap()
}

fn delivered(stack: &Stack, name: &str, file: usize) {
    let path = stack
        .folder(name)
        .join(stack.source.file_name(file).unwrap());
    assert_eq!(
        support::sha256_file(&path),
        stack.source.expected_sha256(file).unwrap(),
        "{name}"
    );
}

async fn act(stack: &Stack, query: &str) -> Json {
    let answer = stack.call(query).await;
    assert!(answer.get("status").bool(), "{query}: {answer:?}");
    answer
}

async fn queue_paused(stack: &Stack) -> bool {
    stack
        .call("mode=queue")
        .await
        .get("queue")
        .get("paused")
        .bool()
}

#[tokio::test(flavor = "multi_thread")]
async fn pausing_the_active_job_frees_the_slot_for_the_next_job_and_resuming_it_goes_on_with_what_it_had()
 {
    let stack = Stack::start(
        "suspend-pause",
        slow_held(&[("big.bin", 600_000), ("small.bin", 40_000)]),
    )
    .await;
    let big = stack.add_nzb("Big", &stack.nzb_of(0), "").await;
    let small = stack.add_nzb("Small", &stack.nzb_of(1), "").await;
    stack.until(&big, "downloading", fetched_some).await;

    let answer = act(&stack, &format!("mode=queue&name=pause&value={big}")).await;
    assert_eq!(answer.get("nzo_ids").arr()[0].str(), big);
    stack
        .until(&big, "paused", |list, slot| {
            list == "queue" && slot.get("status").str() == "Paused"
        })
        .await;
    release(&stack);
    stack.completed(&small).await;
    delivered(&stack, "Small", 1);
    let (list, slot) = stack.find(&big).await.unwrap();
    assert_eq!((list, slot.get("status").str()), ("queue", "Paused"));
    assert!(
        !queue_paused(&stack).await,
        "a job's own pause is not the queue's"
    );
    let before = asked(&stack, 0);
    tokio::time::sleep(Duration::from_millis(1_200)).await;
    assert_eq!(asked(&stack, 0), before, "a paused job fetches nothing");

    act(&stack, &format!("mode=queue&name=resume&value={big}")).await;
    stack.completed(&big).await;
    delivered(&stack, "Big", 0);
    let articles = 30;
    assert!(
        asked(&stack, 0) <= articles + IN_FLIGHT,
        "{} requests for {articles} articles: at most those in flight were fetched again",
        asked(&stack, 0)
    );
    assert_eq!(
        file_order(&stack),
        [0, 1, 0],
        "the big job, the small one in its place, then the rest of the big one"
    );
    assert!(
        stack.warnings().is_empty(),
        "a suspend is no warning: {:?}",
        stack.warnings()
    );
    let history = stack.call("mode=history&limit=0").await;
    assert_eq!(
        history.get("history").get("slots").arr().len(),
        2,
        "and no failed row"
    );
}

#[cfg(feature = "crash-points")]
#[tokio::test(flavor = "multi_thread")]
async fn a_higher_priority_takes_the_slot_from_the_job_that_downloads_and_the_first_goes_on_after_it()
 {
    let stack = Stack::start(
        "suspend-preempt",
        // The quick tuning gives up on a held article after 400 ms, so nothing holds the big job
        // here: it is big enough to take 15 s, where the small one takes one.
        slow(
            &[("big.bin", 1_200_000), ("small.bin", 40_000)],
            vec![("FUSENET_TEST_TUNING".into(), "quick".into())],
        ),
    )
    .await;
    let big = stack.add_nzb("Big", &stack.nzb_of(0), "").await;
    stack.until(&big, "downloading", fetched_some).await;
    let small = stack
        .add_nzb("Small", &stack.nzb_of(1), "&priority=1")
        .await;

    stack.completed(&small).await;
    let (list, slot) = stack.find(&big).await.unwrap();
    assert_eq!(
        list, "queue",
        "the big job had not finished when the small one did: {slot:?}"
    );
    assert_ne!(
        slot.get("status").str(),
        "Paused",
        "it was queued, not paused"
    );
    stack.completed(&big).await;
    delivered(&stack, "Small", 1);
    delivered(&stack, "Big", 0);
    assert_eq!(file_order(&stack), [0, 1, 0]);
    assert!(
        asked(&stack, 0) <= 60 + IN_FLIGHT,
        "{} requests for 60 articles",
        asked(&stack, 0)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_force_job_runs_under_the_queues_pause_while_the_job_it_took_the_slot_from_waits_for_the_resume()
 {
    let stack = Stack::start(
        "suspend-force",
        slow_held(&[("big.bin", 600_000), ("small.bin", 40_000)]),
    )
    .await;
    let big = stack.add_nzb("Big", &stack.nzb_of(0), "").await;
    stack.until(&big, "downloading", fetched_some).await;
    act(&stack, "mode=pause").await;
    stack
        .until(&big, "paused in place", |list, slot| {
            list == "queue" && slot.get("status").str() == "Paused"
        })
        .await;
    release(&stack);
    settled(&stack).await;
    let before = asked(&stack, 0);
    tokio::time::sleep(Duration::from_millis(1_000)).await;
    assert_eq!(asked(&stack, 0), before, "the queue's pause stops the job");

    let small = stack
        .add_nzb("Small", &stack.nzb_of(1), "&priority=2")
        .await;
    stack.completed(&small).await;
    delivered(&stack, "Small", 1);
    assert!(
        queue_paused(&stack).await,
        "it ran with the queue paused, and the pause is still there"
    );
    let (list, slot) = stack.find(&big).await.unwrap();
    assert_eq!(
        (list, slot.get("status").str()),
        ("queue", "Queued"),
        "the Force job took its slot, and the pause holds it"
    );
    let frozen = asked(&stack, 0);
    tokio::time::sleep(Duration::from_millis(1_200)).await;
    assert_eq!(asked(&stack, 0), frozen);

    act(&stack, "mode=resume").await;
    stack.completed(&big).await;
    delivered(&stack, "Big", 0);
    assert_eq!(file_order(&stack), [0, 1, 0]);
    assert!(asked(&stack, 0) <= 30 + IN_FLIGHT);
}

/// `dod2-repair` with six of the 15 articles of `alpha.bin` missing, so the repair fetches
/// recovery volumes after its first pass, from a server that holds every article of those volumes,
/// so the job stays in its recovery fetch until the test calls [`end_recovery_fetch`].
async fn repair_stack(name: &str) -> Stack {
    let source = fixture_source("dod2-repair", 10_000);
    Stack::start(
        name,
        Make {
            fixture: Some("dod2-repair"),
            part_size: 10_000,
            faults: Faults {
                hold: recovery_articles(&source),
                ..repair_faults(&source)
            },
            ..Make::default()
        },
    )
    .await
}

/// Six of the 15 articles of `alpha.bin` are missing.
fn repair_faults(source: &ArticleSource) -> Faults {
    Faults {
        missing: [2, 4, 6, 8, 10, 12]
            .map(|part| source.message_id(0, part))
            .into(),
        ..Faults::default()
    }
}

/// Every article of the post's recovery volumes.
fn recovery_articles(source: &ArticleSource) -> HashSet<String> {
    (0..source.file_count())
        .filter(|&file| source.file_name(file).unwrap().contains(".vol"))
        .flat_map(|file| {
            (1..=source.part_count(file).unwrap()).map(move |part| source.message_id(file, part))
        })
        .collect()
}

/// Lifts the server's hold on the recovery volumes, so the job's recovery fetch can end.
fn end_recovery_fetch(stack: &Stack) {
    stack.news.set_faults(repair_faults(&stack.source));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pause_of_a_job_past_its_first_pass_is_only_a_flag_and_the_job_finishes_by_itself() {
    let stack = repair_stack("suspend-past-first-pass").await;
    let id = stack.add("Repair.Me").await;
    stack
        .until(&id, "fetching recovery volumes", |list, slot| {
            list == "queue" && slot.get("status").str() == "Fetching"
        })
        .await;

    act(&stack, &format!("mode=queue&name=pause&value={id}")).await;
    end_recovery_fetch(&stack);
    let slot = stack.completed(&id).await;
    assert_eq!(
        slot.get("nzo_id").str(),
        id,
        "it went on to history with no resume: a suspended job would wait for one"
    );
    for (file, name) in ["alpha.bin", "beta.bin", "gamma.txt"]
        .into_iter()
        .enumerate()
    {
        let path = stack.folder("Repair.Me").join(name);
        assert_eq!(
            hex(&support::sha256_file(&path)),
            hex(&stack.source.expected_sha256(file).unwrap()),
            "{name}"
        );
    }
    let twice = stack
        .news
        .stats()
        .bodies
        .iter()
        .filter(|(_, count)| **count > 1)
        .count();
    assert_eq!(
        twice, 0,
        "no article was asked for twice: the job never stopped"
    );
}
