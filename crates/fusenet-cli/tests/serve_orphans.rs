//! The orphan actions of `mode=status` and the `folders` of `fullstatus`, through the running
//! binary with a real news server: a work directory the engine has and no job does is listed, can
//! be discarded or made a job again that resumes what the directory holds, and nothing else is
//! ever touched, whatever the request says. Each orphan here is made by a real run: a job that
//! downloaded part of its post, was paused, and was deleted with its files kept.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::collections::BTreeSet;
use std::path::PathBuf;

use fusenet_testserver::Faults;
use support::json::Json;
use support::stack::{Make, Stack};
use support::{hex, tree_hashes};

const PART: usize = 20_000;
const FILE: usize = 300_000;
const ARTICLES: u64 = (FILE / PART) as u64;

/// A server whose news server sends 20 kB/s on each of four connections and holds the last
/// article of every file, so no job finishes until the test lets the articles go
/// ([`release`]).
pub(crate) async fn stack(name: &str, files: usize) -> Stack {
    let names = ["a.bin", "b.bin", "c.bin", "d.bin"];
    let files: Vec<(&str, usize)> = names[..files].iter().map(|name| (*name, FILE)).collect();
    let source = support::files_source(&files, PART);
    let last = (0..files.len()).map(|file| support::last_article(&source, file));
    Stack::start(
        name,
        Make {
            files,
            part_size: PART,
            faults: support::holding(
                &Faults {
                    slow_bytes_per_sec: Some(20_000),
                    ..Faults::default()
                },
                last,
            ),
            ..Make::default()
        },
    )
    .await
}

/// Lets the held articles go, so the jobs that run can finish.
pub(crate) fn release(stack: &Stack) {
    stack.news.set_faults(Faults::default());
}

pub(crate) fn dirs(stack: &Stack) -> BTreeSet<String> {
    std::fs::read_dir(&stack.work)
        .map(|entries| {
            entries
                .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default()
}

/// Adds file `file` as `name`, waits until it has fetched some, pauses it so that the engine
/// stops it with its work kept, and deletes it keeping the files. What is left is the orphan, and
/// its name is said.
pub(crate) async fn orphan(stack: &Stack, name: &str, file: usize) -> String {
    orphan_of(stack, name, &stack.nzb_of(file)).await
}

/// [`orphan`] for an NZB the caller made.
pub(crate) async fn orphan_of(stack: &Stack, name: &str, nzb: &[u8]) -> String {
    let before = dirs(stack);
    let id = stack.add_nzb(name, nzb, "").await;
    stack
        .until(&id, "half fetched", |list, slot| {
            list == "queue"
                && slot.get("status").str() == "Downloading"
                && slot.get("mbleft").str().parse::<f64>().unwrap()
                    < 0.6 * slot.get("mb").str().parse::<f64>().unwrap()
        })
        .await;
    stack
        .call(&format!("mode=queue&name=pause&value={id}"))
        .await;
    stack
        .until(&id, "paused", |list, slot| {
            list == "queue" && slot.get("status").str() == "Paused"
        })
        .await;
    let answer = stack
        .call(&format!("mode=queue&name=delete&value={id}"))
        .await;
    assert!(answer.get("status").bool(), "{answer:?}");
    let new: Vec<String> = dirs(stack).difference(&before).cloned().collect();
    assert_eq!(new.len(), 1, "the job's directory is what is left: {new:?}");
    new[0].clone()
}

async fn folders(stack: &Stack) -> Vec<String> {
    let status = stack.call("mode=fullstatus&skip_dashboard=1").await;
    status
        .get("status")
        .get("folders")
        .arr()
        .iter()
        .map(|name| name.str().to_owned())
        .collect()
}

fn status_true(answer: &Json) {
    assert!(answer.get("status").bool(), "{answer:?}");
    assert!(
        !answer.has("error"),
        "`{{\"status\":true}}` is the whole answer: {answer:?}"
    );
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
async fn fullstatus_lists_the_orphans_and_not_the_directory_of_a_job_that_runs() {
    let stack = stack("orphans-list", 2).await;
    let first = orphan(&stack, "Left.Behind", 0).await;
    let running = stack.add_nzb("Still.Here", &stack.nzb_of(1), "").await;
    stack
        .until(&running, "downloading", |list, slot| {
            list == "queue" && slot.get("status").str() == "Downloading"
        })
        .await;
    assert_eq!(dirs(&stack).len(), 2);

    assert_eq!(folders(&stack).await, std::slice::from_ref(&first));
    let named = stack.call("mode=status&skip_dashboard=1").await;
    assert_eq!(
        named.get("status").get("folders").arr()[0].str(),
        first,
        "`status` with no action is `fullstatus`"
    );
    let response = stack
        .serve
        .get(&format!(
            "/api?mode=fullstatus&skip_dashboard=1&apikey={}&output=xml",
            stack.key()
        ))
        .await;
    assert!(
        response
            .text()
            .contains(&format!("<folders><item>{first}</item>\n</folders>\n")),
        "{}",
        response.text()
    );
    release(&stack);
    stack.completed(&running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn delete_orphan_discards_the_orphan_named_and_nothing_a_request_can_name_besides() {
    let stack = stack("orphans-delete", 2).await;
    let left = orphan(&stack, "Left.Behind", 0).await;
    let running = stack.add_nzb("Still.Here", &stack.nzb_of(1), "").await;
    stack
        .until(&running, "downloading", |list, slot| {
            list == "queue" && slot.get("status").str() == "Downloading"
        })
        .await;
    let own: Vec<String> = dirs(&stack)
        .into_iter()
        .filter(|name| *name != left)
        .collect();
    assert_eq!(own.len(), 1, "{own:?}");
    let canary: PathBuf = stack.work.parent().unwrap().join("precious");
    std::fs::create_dir_all(&canary).unwrap();
    std::fs::write(canary.join("keep.txt"), b"keep").unwrap();
    let before = dirs(&stack);

    for value in [
        "../precious",
        "..%2Fprecious",
        "%2e%2e%2fprecious",
        "..",
        ".",
        "/",
        "/etc",
        "a/b",
        "%00",
        "not-a-job",
        &"0".repeat(64),
        &"0".repeat(63),
        &left.to_uppercase(),
        &format!("{left}/"),
        &format!("{left}/.."),
        &format!("../{left}"),
        &own[0],
    ] {
        let answer = stack
            .call(&format!("mode=status&name=delete_orphan&value={value}"))
            .await;
        status_true(&answer);
        assert_eq!(dirs(&stack), before, "{value:?} took something");
        assert!(canary.join("keep.txt").is_file(), "{value:?}");
    }
    assert_eq!(folders(&stack).await, std::slice::from_ref(&left));

    let answer = stack
        .call(&format!("mode=status&name=delete_orphan&value={left}"))
        .await;
    status_true(&answer);
    assert!(!dirs(&stack).contains(&left), "the orphan is gone");
    assert!(dirs(&stack).contains(&own[0]));
    assert!(folders(&stack).await.is_empty());
    status_true(
        &stack
            .call(&format!("mode=status&name=delete_orphan&value={left}"))
            .await,
    );

    for query in [
        "mode=status&name=delete_orphan",
        "mode=status&name=delete_orphan&value=",
    ] {
        no_item(&stack.call(query).await);
    }
    release(&stack);
    stack.completed(&running).await;
    assert_eq!(
        tree_hashes(&stack.folder("Still.Here")),
        [(
            "b.bin".to_owned(),
            hex(&stack.source.expected_sha256(1).unwrap())
        )]
        .into(),
        "the job that ran beside the discards was not harmed"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn delete_all_orphan_discards_every_orphan_in_chunks_and_the_job_that_runs_is_left() {
    let stack = stack("orphans-delete-all", 2).await;
    let real = orphan(&stack, "Left.Behind", 0).await;
    let running = stack.add_nzb("Still.Here", &stack.nzb_of(1), "").await;
    stack
        .until(&running, "downloading", |list, slot| {
            list == "queue" && slot.get("status").str() == "Downloading"
        })
        .await;
    let own: Vec<String> = dirs(&stack)
        .into_iter()
        .filter(|name| *name != real)
        .collect();
    let mut strays = Vec::new();
    for n in 0..60 {
        let name = hex(&sha(&format!("stray {n}")));
        let dir = stack.work.join(&name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("partial.bin"), b"half").unwrap();
        strays.push(name);
    }
    let odd = stack.work.join("not-a-job");
    std::fs::create_dir_all(&odd).unwrap();
    assert_eq!(folders(&stack).await.len(), 61);

    assert_nzb_key_is_refused(&stack, "mode=status&name=delete_all_orphan").await;
    assert_eq!(folders(&stack).await.len(), 61, "the refused key took none");

    status_true(
        &stack
            .call("mode=status&name=delete_all_orphan&value=ignored")
            .await,
    );

    assert!(folders(&stack).await.is_empty());
    let left = dirs(&stack);
    assert!(!left.contains(&real) && strays.iter().all(|name| !left.contains(name)));
    assert!(
        left.contains("not-a-job"),
        "what is no job's directory is not the engine's"
    );
    assert!(own.iter().all(|name| left.contains(name)));
    status_true(&stack.call("mode=status&name=delete_all_orphan").await);
    release(&stack);
    stack.completed(&running).await;
}

fn sha(text: &str) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    Sha256::digest(text.as_bytes()).into()
}

async fn assert_nzb_key_is_refused(stack: &Stack, query: &str) {
    let key = stack.serve.key("nzb_key");
    let response = stack
        .serve
        .get(&format!("/api?{query}&apikey={key}&output=json"))
        .await;
    assert_eq!(response.status, 403, "{query}: {}", response.text());
}

/// The bodies the news server has answered, in all.
fn bodies(stack: &Stack) -> u64 {
    stack.news.stats().bodies.values().sum()
}

#[tokio::test(flavor = "multi_thread")]
async fn add_orphan_makes_the_job_again_and_it_resumes_what_the_directory_holds() {
    let stack = stack("orphans-add", 1).await;
    let left = orphan(&stack, "Left.Behind", 0).await;
    let first_run = bodies(&stack);
    assert!(
        (3..ARTICLES).contains(&first_run),
        "it fetched part of the post: {first_run} of {ARTICLES}"
    );
    release(&stack);
    // Until the queue was looked at, the job may not run.
    status_true(&stack.call("mode=pause").await);

    assert_nzb_key_is_refused(&stack, &format!("mode=status&name=add_orphan&value={left}")).await;
    assert!(
        stack
            .call("mode=queue")
            .await
            .get("queue")
            .get("slots")
            .arr()
            .is_empty()
    );

    let answer = stack
        .call(&format!("mode=status&name=add_orphan&value={left}"))
        .await;
    status_true(&answer);
    let queue = stack.call("mode=queue").await;
    let slots = queue.get("queue").get("slots").arr();
    assert_eq!(slots.len(), 1, "one job");
    let id = slots[0].get("nzo_id").str().to_owned();
    assert_eq!(
        slots[0].get("filename").str(),
        format!("job-{}", &left[..12]),
        "named from the NZB, which has no title"
    );
    assert_eq!(slots[0].get("cat").str(), "*", "in the default category");

    status_true(&stack.call("mode=resume").await);
    let done = stack.completed(&id).await;
    assert_eq!(done.get("name").str(), format!("job-{}", &left[..12]));
    let total = bodies(&stack);
    assert!(
        total <= ARTICLES + 4,
        "{total} articles for a post of {ARTICLES}, of which {first_run} had been fetched: \
         the job began again from nothing"
    );
    assert_eq!(
        tree_hashes(std::path::Path::new(done.get("storage").str())),
        [(
            "a.bin".to_owned(),
            hex(&stack.source.expected_sha256(0).unwrap())
        )]
        .into()
    );
    assert!(folders(&stack).await.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn add_orphan_of_what_is_no_orphan_is_an_item_that_does_not_exist_and_adds_nothing() {
    let stack = stack("orphans-add-none", 2).await;
    let left = orphan(&stack, "Left.Behind", 0).await;
    let running = stack.add_nzb("Still.Here", &stack.nzb_of(1), "").await;
    stack
        .until(&running, "downloading", |list, slot| {
            list == "queue" && slot.get("status").str() == "Downloading"
        })
        .await;
    let own: Vec<String> = dirs(&stack)
        .into_iter()
        .filter(|name| *name != left)
        .collect();
    let (stray, dir) = {
        let name = hex(&sha("a directory with no NZB"));
        let dir = stack.work.join(&name);
        std::fs::create_dir_all(&dir).unwrap();
        (name, dir)
    };

    for value in [
        "../precious",
        "/etc/passwd",
        "a/b",
        "not-a-job",
        &"0".repeat(64),
        &own[0],
        &stray,
    ] {
        no_item(
            &stack
                .call(&format!("mode=status&name=add_orphan&value={value}"))
                .await,
        );
    }
    for query in [
        "mode=status&name=add_orphan",
        "mode=status&name=add_orphan&value=",
    ] {
        no_item(&stack.call(query).await);
    }
    let queue = stack.call("mode=queue").await;
    assert_eq!(
        queue.get("queue").get("slots").arr().len(),
        1,
        "only the job that was running"
    );
    assert!(dir.is_dir(), "a directory with no NZB is left as it is");

    status_true(
        &stack
            .call(&format!("mode=status&name=add_orphan&value={left}"))
            .await,
    );
    no_item(
        &stack
            .call(&format!("mode=status&name=add_orphan&value={left}"))
            .await,
    );
    let queue = stack.call("mode=queue").await;
    assert_eq!(
        queue.get("queue").get("slots").arr().len(),
        2,
        "the second ask found a job with it already"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn add_all_orphan_makes_a_job_of_each_orphan_it_can_and_answers_true_with_none() {
    let stack = stack("orphans-add-all", 2).await;
    status_true(&stack.call("mode=status&name=add_all_orphan").await);
    let one = orphan(&stack, "First.Left", 0).await;
    let two = orphan(&stack, "Second.Left", 1).await;
    let stray = hex(&sha("a directory with no NZB"));
    std::fs::create_dir_all(stack.work.join(&stray)).unwrap();
    assert_eq!(folders(&stack).await.len(), 3);
    assert_nzb_key_is_refused(&stack, "mode=status&name=add_all_orphan").await;

    status_true(&stack.call("mode=status&name=add_all_orphan&value=x").await);

    let queue = stack.call("mode=queue").await;
    let names: BTreeSet<String> = queue
        .get("queue")
        .get("slots")
        .arr()
        .iter()
        .map(|slot| slot.get("filename").str().to_owned())
        .collect();
    assert_eq!(
        names,
        BTreeSet::from([format!("job-{}", &one[..12]), format!("job-{}", &two[..12])])
    );
    assert_eq!(
        folders(&stack).await.len(),
        1,
        "the directory with no NZB is the one left: {:?}",
        folders(&stack).await
    );
    status_true(&stack.call("mode=status&name=add_all_orphan").await);
    let queued = stack.call("mode=queue").await;
    let history = stack.call("mode=history&limit=0").await;
    assert_eq!(
        queued.get("queue").get("slots").arr().len()
            + history.get("history").get("slots").arr().len(),
        2,
        "the directory with no NZB made no job"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_orphan_actions_in_xml_are_the_result_of_the_json() {
    let stack = stack("orphans-xml", 1).await;
    let key = stack.key();
    for (query, text) in [
        (
            "mode=status&name=delete_all_orphan",
            "<result><status>True</status>\n</result>\n",
        ),
        (
            "mode=status&name=add_all_orphan",
            "<result><status>True</status>\n</result>\n",
        ),
        (
            "mode=status&name=delete_orphan&value=x",
            "<result><status>True</status>\n</result>\n",
        ),
        (
            "mode=status&name=add_orphan&value=x",
            "<result><status>False</status>\n<error>item does not exist</error>\n</result>\n",
        ),
    ] {
        let response = stack
            .serve
            .get(&format!("/api?{query}&apikey={key}&output=xml"))
            .await;
        assert_eq!(response.status, 200, "{query}");
        assert_eq!(
            response.text(),
            format!("<?xml version=\"1.0\" encoding=\"UTF-8\" ?>\n{text}\n"),
            "{query}"
        );
    }
}
