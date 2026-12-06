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
