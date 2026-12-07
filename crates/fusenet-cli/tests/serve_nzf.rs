//! `queue` `delete_nzf` and `move_nzf_bulk` through the running binary. The files of an NZB are
//! not entries of the queue here: the engine runs one job and pipelines its files, and the files
//! `get_files` lists are derived from the NZB's digest, which is the job's identity. A change to
//! one file would be a change to the NZB, so what 4.5.4 would do to a job that exists is
//! `not implemented`, and a job or a file that is not there is told so in 4.5.4's shape. Nothing of
//! a job changes in either case, which each test reads back through `get_files` and `queue`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use fusenet_testserver::Faults;
use support::json::Json;
use support::stack::{Make, Stack};
use support::tree_hashes;

const FILES: [(&str, usize); 3] = [("a.bin", 40_000), ("b.bin", 40_000), ("c.bin", 40_000)];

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

/// A queue that is paused as a whole, so that its jobs wait, and a job with the three files.
async fn waiting_job(stack: &Stack) -> (String, Vec<String>) {
    assert!(stack.call("mode=pause").await.get("status").bool());
    let id = stack.add("Three.Files").await;
    let ids = file_ids(stack, &id).await;
    assert_eq!(ids.len(), 3);
    (id, ids)
}

async fn file_ids(stack: &Stack, job: &str) -> Vec<String> {
    stack
        .call(&format!("mode=get_files&value={job}"))
        .await
        .get("files")
        .arr()
        .iter()
        .map(|file| file.get("nzf_id").str().to_owned())
        .collect()
}

fn not_implemented(answer: &Json) {
    assert!(!answer.get("status").bool(), "{answer:?}");
    assert_eq!(answer.get("error").str(), "not implemented", "{answer:?}");
}

fn nothing_changed(answer: &Json) {
    assert!(!answer.get("status").bool(), "{answer:?}");
    assert!(!answer.has("error"), "{answer:?}");
    assert!(answer.get("nzf_ids").arr().is_empty(), "{answer:?}");
}

fn refused(answer: &Json, text: &str) {
    assert!(!answer.get("status").bool(), "{answer:?}");
    assert_eq!(answer.get("error").str(), text, "{answer:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_to_a_file_of_a_job_that_waits_is_not_implemented_and_changes_nothing() {
    let stack = start("nzf-waiting", Faults::default()).await;
    let (job, ids) = waiting_job(&stack).await;
    let files_before = stack.call(&format!("mode=get_files&value={job}")).await;
    let queue_before = stack.call("mode=queue").await;
    let list = ids.join(",");
    let fake = "SABnzbd_nzf_nothere1";

    for query in [
        format!("mode=queue&name=delete_nzf&value={job}&value2={}", ids[0]),
        format!("mode=queue&name=delete_nzf&value={job}&value2={list}"),
        format!(
            "mode=queue&name=delete_nzf&value={job}&value2={fake},{}",
            ids[2]
        ),
        format!("mode=move_nzf_bulk&name=top&value={job}&nzf_ids={}", ids[2]),
        format!("mode=move_nzf_bulk&name=bottom&value={job}&nzf_ids={list}"),
        format!(
            "mode=move_nzf_bulk&name=up&value={job}&nzf_ids={}&size=1",
            ids[1]
        ),
        format!(
            "mode=move_nzf_bulk&name=DOWN&value={job}&nzf_ids={}&size=2",
            ids[0]
        ),
        format!(
            "mode=move_nzf_bulk&name=top&value={job}&nzf_ids={fake},{}",
            ids[1]
        ),
    ] {
        not_implemented(&stack.call(&query).await);
    }

    let files_after = stack.call(&format!("mode=get_files&value={job}")).await;
    assert_eq!(
        format!("{files_after:?}"),
        format!("{files_before:?}"),
        "the files and their ids are the NZB's, and the NZB did not change"
    );
    assert_eq!(file_ids(&stack, &job).await, ids);
    let queue_after = stack.call("mode=queue").await;
    assert_eq!(
        format!("{:?}", queue_after.get("queue").get("slots")),
        format!("{:?}", queue_before.get("queue").get("slots")),
        "the job is the same, with its id and its size"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_or_a_job_that_is_not_there_changes_nothing_and_says_so_in_the_shape_of_4_5_4() {
    let stack = start("nzf-missing", Faults::default()).await;
    // A job that is paused, so that it waits, beside a job that completes.
    let job = stack
        .add_nzb("Three.Files", stack.nzb.as_bytes(), "&priority=-2")
        .await;
    let ids = file_ids(&stack, &job).await;
    assert_eq!(ids.len(), 3);
    let done = stack.add_nzb("Done.Job", &stack.nzb_of(0), "").await;
    stack.completed(&done).await;
    let done_files = file_ids(&stack, &done).await;
    assert!(done_files.is_empty(), "a job in history lists no files");
    let somewhere = ["SABnzbd_nzf_nothere1", "SABnzbd_nzf_nothere2"];

    for (stranger, files) in [
        (job.as_str(), somewhere.join(",")),
        (job.as_str(), "not-an-id".to_owned()),
        ("SABnzbd_nzo_nope1234", ids.join(",")),
        (done.as_str(), ids.join(",")),
        ("not-an-id", ids.join(",")),
        ("../etc", ids.join(",")),
    ] {
        let query = format!("mode=queue&name=delete_nzf&value={stranger}&value2={files}");
        nothing_changed(&stack.call(&query).await);
        for way in ["top", "bottom"] {
            let query = format!("mode=move_nzf_bulk&name={way}&value={stranger}&nzf_ids={files}");
            nothing_changed(&stack.call(&query).await);
        }
        let query = format!("mode=move_nzf_bulk&name=up&value={stranger}&nzf_ids={files}&size=3");
        nothing_changed(&stack.call(&query).await);
    }
    assert_eq!(file_ids(&stack, &job).await, ids);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_parameters_are_checked_as_4_5_4_checks_them() {
    let stack = start("nzf-params", Faults::default()).await;
    let (job, ids) = waiting_job(&stack).await;
    for query in [
        "mode=queue&name=delete_nzf".to_owned(),
        format!("mode=queue&name=delete_nzf&value={job}"),
        format!("mode=queue&name=delete_nzf&value={job}&value2=,"),
        format!("mode=queue&name=delete_nzf&value2={}", ids[0]),
    ] {
        refused(&stack.call(&query).await, "expects two parameters");
    }
    let x = &ids[0];
    for query in [
        "mode=move_nzf_bulk".to_owned(),
        format!("mode=move_nzf_bulk&name=top&nzf_ids={x}"),
        format!("mode=move_nzf_bulk&name=top&value={job}"),
        format!("mode=move_nzf_bulk&value={job}&nzf_ids={x}"),
        format!("mode=move_nzf_bulk&name=up&value={job}&nzf_ids={x}"),
        format!("mode=move_nzf_bulk&name=down&value={job}&nzf_ids={x}&size=0"),
        format!("mode=move_nzf_bulk&name=up&value={job}&nzf_ids={x}&size=two"),
        format!("mode=move_nzf_bulk&name=sideways&value={job}&nzf_ids={x}&size=2"),
    ] {
        refused(&stack.call(&query).await, "expects one parameter");
    }
    assert_eq!(file_ids(&stack, &job).await, ids);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_nzb_key_is_refused_and_a_refused_key_changes_nothing() {
    let stack = start("nzf-keys", Faults::default()).await;
    let (job, ids) = waiting_job(&stack).await;
    let key = stack.serve.key("nzb_key");
    for query in [
        format!("mode=queue&name=delete_nzf&value={job}&value2={}", ids[0]),
        format!("mode=move_nzf_bulk&name=top&value={job}&nzf_ids={}", ids[0]),
    ] {
        let response = stack
            .serve
            .get(&format!("/api?{query}&apikey={key}&output=json"))
            .await;
        assert_eq!(response.status, 403, "{query}: {}", response.text());
    }
    assert_eq!(file_ids(&stack, &job).await, ids);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_answers_in_xml_are_the_result_of_the_json() {
    let stack = start("nzf-xml", Faults::default()).await;
    let (job, ids) = waiting_job(&stack).await;
    let key = stack.key();
    for (query, text) in [
        (
            format!("mode=queue&name=delete_nzf&value={job}&value2=SABnzbd_nzf_nothere1"),
            "<result><status>False</status>\n<nzf_ids></nzf_ids>\n</result>\n".to_owned(),
        ),
        (
            format!("mode=move_nzf_bulk&name=top&value={job}&nzf_ids={}", ids[0]),
            "<result><status>False</status>\n<error>not implemented</error>\n</result>\n"
                .to_owned(),
        ),
        (
            "mode=move_nzf_bulk&name=top".to_owned(),
            "<result><status>False</status>\n<error>expects one parameter</error>\n</result>\n"
                .to_owned(),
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

#[tokio::test(flavor = "multi_thread")]
async fn a_job_that_downloads_is_not_changed_either_and_delivers_every_file() {
    // The server holds the last article of c.bin, so the job is still downloading when its
    // files are asked to change.
    let last = support::last_article(&support::files_source(&FILES, 20_000), 2);
    let stack = start(
        "nzf-running",
        Faults {
            slow_bytes_per_sec: Some(30_000),
            hold: [last].into(),
            ..Faults::default()
        },
    )
    .await;
    let id = stack.add("Running.Three").await;
    stack
        .until(&id, "downloading", |list, slot| {
            list == "queue" && slot.get("status").str() == "Downloading"
        })
        .await;
    let ids = file_ids(&stack, &id).await;
    assert_eq!(ids.len(), 3);
    not_implemented(
        &stack
            .call(&format!(
                "mode=queue&name=delete_nzf&value={id}&value2={}",
                ids[1]
            ))
            .await,
    );
    not_implemented(
        &stack
            .call(&format!(
                "mode=move_nzf_bulk&name=bottom&value={id}&nzf_ids={}",
                ids[0]
            ))
            .await,
    );
    stack.news.set_faults(Faults::default());
    stack.completed(&id).await;
    let expected: std::collections::BTreeMap<String, String> = FILES
        .iter()
        .enumerate()
        .map(|(file, (name, _))| {
            (
                (*name).to_owned(),
                support::hex(&stack.source.expected_sha256(file).unwrap()),
            )
        })
        .collect();
    assert_eq!(tree_hashes(&stack.folder("Running.Three")), expected);
}
