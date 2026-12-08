//! What a job goes through, end to end, in the running binary: added before any news server
//! exists and finished once one is added with no restart (V1), deleted as a failed job with its
//! files (V5), and named like another that an archived row still holds (HP4).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::path::PathBuf;

use support::sab::nzb as bogus_nzb;
use support::stack::{Make, Stack, server_table};
use support::tree_hashes;

const FILES: [(&str, usize); 2] = [("alpha.bin", 150_000), ("beta.bin", 60_000)];

fn make() -> Make {
    Make {
        files: FILES.to_vec(),
        part_size: 20_000,
        ..Make::default()
    }
}

fn expected(stack: &Stack) -> std::collections::BTreeMap<String, String> {
    (0..FILES.len())
        .map(|file| {
            (
                FILES[file].0.to_owned(),
                support::hex(&stack.source.expected_sha256(file).unwrap()),
            )
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_job_added_before_any_news_server_waits_and_completes_when_one_is_added_with_no_restart()
{
    let stack = Stack::start(
        "jobs-no-server",
        Make {
            no_server: true,
            ..make()
        },
    )
    .await;
    let pid = stack.serve.pid();
    let id = stack.add("Waits.For.A.Server").await;

    let slot = stack
        .until(&id, "queued", |list, slot| {
            list == "queue" && !Stack::labels(slot).is_empty()
        })
        .await;
    assert_eq!(slot.get("status").str(), "Queued");
    assert_eq!(
        Stack::labels(&slot),
        ["HELD: no news server configured"],
        "{slot:?}"
    );
    assert_eq!(stack.news.stats().connections_opened, 0);

    // The server is added to the settings file and the running process is told to read it.
    let mut text = std::fs::read_to_string(&stack.serve.config).unwrap();
    text.push_str(&format!("\n{}", server_table(stack.news.addr().port())));
    std::fs::write(&stack.serve.config, text).unwrap();
    assert_eq!(stack.serve.reload().await.status, 200);

    let slot = stack.completed(&id).await;
    assert_eq!(slot.get("nzo_id").str(), id.as_str());
    assert_eq!(stack.serve.pid(), pid, "the same process, no restart");
    assert_eq!(
        tree_hashes(&stack.folder("Waits.For.A.Server")),
        expected(&stack)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn deleting_a_failed_job_with_its_files_removes_the_work_directory_and_the_row() {
    let stack = Stack::start("jobs-delete-failed", make()).await;
    let id = stack
        .add_nzb("Never.On.The.Server", &bogus_nzb("never", None), "")
        .await;
    let slot = stack.failed(&id).await;
    let work = PathBuf::from(slot.get("storage").str());
    assert!(work.starts_with(&stack.work), "{work:?}");
    assert!(
        work.is_dir(),
        "a failed job keeps its files in the work directory"
    );

    // As Sonarr sends it for a failed download: del_files=1, archive=0.
    let answer = stack
        .call(&format!(
            "mode=history&name=delete&value={id}&del_files=1&archive=0"
        ))
        .await;
    assert!(answer.get("status").bool());
    assert!(!work.exists(), "the work directory is gone");
    assert!(stack.find(&id).await.is_none(), "and so is the row");
    assert_eq!(
        std::fs::read_dir(&stack.work).map_or(0, Iterator::count),
        0,
        "nothing else was in the work directory"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_name_an_archived_row_holds_is_numbered_and_deleting_the_archived_job_leaves_the_new_one()
{
    let stack = Stack::start("jobs-archived-name", make()).await;
    let first = stack.add("Same.Name").await;
    stack.completed(&first).await;
    let folder = stack.folder("Same.Name");
    assert_eq!(tree_hashes(&folder), expected(&stack));

    let answer = stack
        .call(&format!(
            "mode=history&name=delete&value={first}&archive=1&del_files=0"
        ))
        .await;
    assert!(answer.get("status").bool());
    assert!(folder.is_dir(), "archiving keeps the files");

    let second = stack.add("Same.Name").await;
    let slot = stack.completed(&second).await;
    let numbered = stack.folder("Same.Name.1");
    assert_eq!(
        slot.get("name").str(),
        "Same.Name.1",
        "the history name is the folder"
    );
    assert_eq!(slot.get("storage").str(), numbered.to_str().unwrap());
    assert_eq!(tree_hashes(&numbered), expected(&stack));

    let answer = stack
        .call(&format!(
            "mode=history&name=delete&value={first}&archive=0&del_files=1"
        ))
        .await;
    assert!(answer.get("status").bool());
    assert!(!folder.exists(), "the archived job's folder is gone");
    assert_eq!(
        tree_hashes(&numbered),
        expected(&stack),
        "the folder of the job that took the next number is untouched"
    );
}

/// The lines of the log that are about `id`, in the order they were written.
fn log_of_job(stack: &Stack, id: &str) -> Vec<String> {
    stack
        .serve
        .log()
        .lines()
        .filter(|line| line.contains(&format!("job={id}")))
        .map(str::to_owned)
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_jobs_life_is_in_the_log_one_line_for_each_event_and_none_for_an_article() {
    let stack = Stack::start("job-log", make()).await;
    let id = stack.add("Life.Story").await;
    let done = stack.completed(&id).await;
    let folder = done.get("storage").str().to_owned();
    let answer = stack
        .call(&format!("mode=history&name=delete&value={id}&del_files=1"))
        .await;
    assert!(answer.get("status").bool(), "{answer:?}");
    support::eventually("the delete is in the log", || {
        log_of_job(&stack, &id)
            .iter()
            .any(|line| line.contains("job deleted"))
    })
    .await;

    let lines = log_of_job(&stack, &id);
    let said: Vec<&str> = [
        "job added",
        "job started",
        "download: Downloaded",
        "job completed",
        "job deleted",
    ]
    .into_iter()
    .collect();
    let mut after = 0;
    for event in &said {
        let at = lines[after..]
            .iter()
            .position(|line| line.contains(event))
            .unwrap_or_else(|| panic!("no {event:?} after line {after} of {lines:#?}"));
        after += at + 1;
    }
    for line in &lines {
        assert!(line.contains("name=Life.Story"), "{line}");
        assert!(line.contains(" INFO "), "{line}");
    }
    let find = |event: &str| lines.iter().find(|line| line.contains(event)).unwrap();
    assert!(
        find("job added").contains("category=tv"),
        "{}",
        find("job added")
    );
    assert!(
        find("job added").contains("from=upload"),
        "{}",
        find("job added")
    );
    assert!(
        find("download: Downloaded").contains("name=Life.Story"),
        "{}",
        find("download: Downloaded")
    );
    assert!(
        find("job completed").contains(&format!("folder={folder}")),
        "{}",
        find("job completed")
    );
    assert!(
        find("job deleted").contains("from=history")
            && find("job deleted").contains("files=deleted"),
        "{}",
        find("job deleted")
    );
    assert!(
        lines.len() <= 10,
        "a few lines for a job, none for each of its articles: {}",
        lines.len()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_queued_job_that_is_deleted_says_so_with_what_became_of_its_files() {
    let stack = Stack::start("job-log-queue", make()).await;
    assert!(stack.call("mode=pause").await.get("status").bool());
    let id = stack.add("Never.Started").await;
    let answer = stack
        .call(&format!("mode=queue&name=delete&value={id}&del_files=1"))
        .await;
    assert!(answer.get("status").bool(), "{answer:?}");
    support::eventually("the delete is in the log", || {
        log_of_job(&stack, &id)
            .iter()
            .any(|line| line.contains("job deleted"))
    })
    .await;
    let lines = log_of_job(&stack, &id);
    assert!(lines[0].contains("job added"), "{lines:#?}");
    let deleted = lines.last().unwrap();
    assert!(
        deleted.contains("from=the queue") && deleted.contains("files=deleted"),
        "{deleted}"
    );
    assert!(
        !lines.iter().any(|line| line.contains("job started")),
        "a paused job never started: {lines:#?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_key_in_a_jobs_name_is_not_in_the_line_that_names_the_job() {
    let stack = Stack::start("job-log-redact", make()).await;
    assert!(stack.call("mode=pause").await.get("status").bool());
    let key = stack.key();
    let id = stack.add(&format!("Leaky.{key}")).await;
    let lines = log_of_job(&stack, &id);
    assert!(
        lines[0].contains("job added") && lines[0].contains("Leaky."),
        "{lines:#?}"
    );
    assert!(
        !stack.serve.log().contains(&key),
        "the log's redaction sees each line of a job's life"
    );
}
