//! `get_files`, `get_scripts`, `translate` and `warnings` through the running binary, as a client
//! of the SABnzbd API calls them: the files of a queued, a completed and a missing job, the
//! warnings the server wrote down and what `name=clear` leaves of them.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::time::{Duration, Instant};

use support::json::Json;
use support::stack::{Make, Stack};

const FILES: [(&str, usize); 2] = [("alpha.bin", 60_000), ("beta.bin", 20_000)];

async fn start(name: &str) -> Stack {
    Stack::start(
        name,
        Make {
            files: FILES.to_vec(),
            part_size: 20_000,
            ..Make::default()
        },
    )
    .await
}

/// Polls `mode=warnings` until `check` holds of its list, and gives the list.
async fn until_warnings(stack: &Stack, what: &str, check: impl Fn(&[Json]) -> bool) -> Vec<Json> {
    let started = Instant::now();
    loop {
        let answer = stack.call("mode=warnings").await;
        let list = answer.get("warnings").arr().to_vec();
        if check(&list) {
            return list;
        }
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "the warnings never {what}: {list:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// A speed limit in percent with no `bandwidth_max` to take a share of: the server changes
/// nothing and writes a `settings` warning before it answers.
async fn raise_a_warning(stack: &Stack) {
    let answer = stack.call("mode=config&name=speedlimit&value=50").await;
    assert!(answer.get("status").bool(), "{answer:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn warnings_lists_what_the_server_wrote_down_and_a_clear_leaves_none() {
    let stack = start("files-warnings").await;
    let none = stack.call("mode=warnings").await;
    assert!(none.get("warnings").arr().is_empty(), "{none:?}");

    raise_a_warning(&stack).await;
    let listed = stack.call("mode=warnings").await;
    let entries = listed.get("warnings").arr();
    assert_eq!(entries.len(), 1, "{listed:?}");
    let entry = &entries[0];
    assert_eq!(entry.get("type").str(), "WARNING");
    assert_eq!(entry.get("origin").str(), "settings");
    assert!(
        entry.get("text").str().contains("bandwidth_max"),
        "{entry:?}"
    );
    assert!(entry.get("time").num() > 1_780_000_000.0, "{entry:?}");

    let again = stack.call("mode=warnings&name=show").await;
    assert_eq!(
        again.get("warnings").arr().len(),
        1,
        "reading does not clear: {again:?}"
    );
    let status = stack.call("mode=fullstatus").await;
    assert_eq!(status.get("status").get("have_warnings").str(), "1");

    let cleared = stack.call("mode=warnings&name=clear").await;
    assert_eq!(cleared, Json::parse(r#"{"status":true}"#));
    let after = stack.call("mode=warnings").await;
    assert!(after.get("warnings").arr().is_empty(), "{after:?}");
    assert!(
        stack.warnings().is_empty(),
        "the rows are gone from the database"
    );
    let status = stack.call("mode=fullstatus").await;
    assert_eq!(status.get("status").get("have_warnings").str(), "0");
    assert!(status.get("status").get("warnings").arr().is_empty());

    raise_a_warning(&stack).await;
    let later = stack.call("mode=warnings").await;
    assert_eq!(
        later.get("warnings").arr().len(),
        1,
        "a warning after the clear is listed: {later:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_key_is_a_warning_with_the_clients_address_and_a_name_that_is_not_a_name_is_not_implemented()
 {
    let stack = start("files-warnings-refused").await;
    let refused = stack
        .serve
        .get("/api?mode=queue&apikey=not-the-key&output=json")
        .await;
    assert_eq!(refused.status, 403);
    let list = until_warnings(&stack, "listed the refused key", |list| !list.is_empty()).await;
    assert_eq!(list[0].get("origin").str(), "auth");
    assert!(
        list[0].get("text").str().contains("wrong key"),
        "{:?}",
        list[0]
    );

    let bogus = stack.call("mode=warnings&name=delete").await;
    assert!(!bogus.get("status").bool());
    assert_eq!(bogus.get("error").str(), "not implemented");
    let still = stack.call("mode=warnings").await;
    assert_eq!(
        still.get("warnings").arr().len(),
        1,
        "a name that is not clear clears nothing"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn translate_gives_the_text_back_and_with_no_scripts_dir_there_are_no_scripts() {
    let stack = start("files-translate").await;
    let answer = stack.call("mode=translate&value=ping").await;
    assert_eq!(answer, Json::parse(r#"{"value":"ping"}"#));
    let empty = stack.call("mode=translate").await;
    assert_eq!(empty, Json::parse(r#"{"value":""}"#));
    let scripts = stack.call("mode=get_scripts").await;
    assert_eq!(
        scripts,
        Json::parse(r#"{"scripts":[]}"#),
        "4.5.4 lists nothing, not even None, when it has no folder to read"
    );
}

/// The job `id`'s files as `mode=get_files` lists them.
async fn files_of(stack: &Stack, id: &str) -> Vec<Json> {
    let answer = stack.call(&format!("mode=get_files&value={id}")).await;
    answer.get("files").arr().to_vec()
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn names(files: &[Json]) -> Vec<String> {
    files
        .iter()
        .map(|file| file.get("filename").str().to_owned())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_queued_job_lists_the_files_of_its_nzb_with_ids_that_a_restart_keeps() {
    let mut stack = start("files-queued").await;
    let paused = stack.call("mode=pause").await;
    assert!(paused.get("status").bool());
    let id = stack.add("Queued.Job").await;

    let before = unix_now();
    let files = files_of(&stack, &id).await;
    assert_eq!(names(&files), ["alpha.bin", "beta.bin"]);
    let ids: Vec<&str> = files.iter().map(|file| file.get("nzf_id").str()).collect();
    assert_ne!(ids[0], ids[1]);
    for file in &files {
        assert_eq!(file.get("status").str(), "active", "{file:?}");
        let id = file.get("nzf_id").str();
        assert!(id.starts_with("SABnzbd_nzf_") && id.len() == 20, "{id}");
        assert_eq!(file.get("mbleft").str(), file.get("mb").str());
        let bytes = file.get("bytes").str();
        assert!(bytes.ends_with(".00"), "{bytes}");
        assert!(bytes.trim_end_matches(".00").parse::<u64>().unwrap() > 0);
        let days = |now: u64| format!("{}d", (now - 1_700_000_000) / 86_400);
        let (earliest, latest) = (days(before), days(unix_now()));
        let age = file.get("age").str();
        assert!(
            age == earliest || age == latest,
            "the test NZB dates its files 2023-11-14: {age}"
        );
    }
    let queue = stack.call("mode=queue").await;
    let slot = support::sab::slot(&queue, &id);
    let total: u64 = files
        .iter()
        .map(|file| {
            file.get("bytes")
                .str()
                .trim_end_matches(".00")
                .parse::<u64>()
                .unwrap()
        })
        .sum();
    let mebibytes = total as f64 / (1024.0 * 1024.0);
    assert_eq!(
        slot.get("mb").str(),
        format!("{mebibytes:.2}"),
        "the files add up to the job"
    );

    let ids_before: Vec<String> = ids.iter().map(|id| (*id).to_owned()).collect();
    assert!(stack.serve.stop().await.success());
    stack.serve.restart().await;
    let after = files_of(&stack, &id).await;
    let ids_after: Vec<String> = after
        .iter()
        .map(|file| file.get("nzf_id").str().to_owned())
        .collect();
    assert_eq!(ids_before, ids_after, "an id is the same after a restart");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_completed_job_an_unknown_id_and_a_job_whose_nzb_is_gone_have_no_files() {
    let stack = start("files-none").await;
    let done = stack.add("Done.Job").await;
    stack.completed(&done).await;
    assert!(files_of(&stack, &done).await.is_empty());
    assert!(files_of(&stack, "SABnzbd_nzo_nonexistent").await.is_empty());
    assert!(files_of(&stack, "..%2F..%2Fetc%2Fpasswd").await.is_empty());

    let paused = stack.call("mode=pause").await;
    assert!(paused.get("status").bool());
    let waiting = stack.add_nzb("Gone.Nzb", &stack.nzb_of(0), "").await;
    assert_eq!(files_of(&stack, &waiting).await.len(), 1);
    let kept: Vec<_> = std::fs::read_dir(stack.serve.data_dir().join("nzb"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "nzb"))
        .collect();
    for path in kept {
        std::fs::remove_file(path).unwrap();
    }
    assert!(files_of(&stack, &waiting).await.is_empty());
    let queue = stack.call("mode=queue").await;
    assert_eq!(
        support::sab::slot(&queue, &waiting).get("nzo_id").str(),
        waiting,
        "the job itself is untouched"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn get_files_without_a_value_expects_one_parameter() {
    let stack = start("files-no-value").await;
    let answer = stack.call("mode=get_files").await;
    assert!(!answer.get("status").bool());
    assert_eq!(answer.get("error").str(), "expects one parameter");
}
