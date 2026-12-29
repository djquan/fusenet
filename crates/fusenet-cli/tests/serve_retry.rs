//! `retry` through the running binary, with a news server behind it: the three kinds of failure a
//! client sees (a download that failed, a link that could not be fetched, a duplicate that
//! `no_dupes` failed), the new id that replaces the old one, and what is not a failure.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::collections::BTreeMap;

use fusenet_testserver::Faults;
use support::json::Json;
use support::origin::{Origin, Page};
use support::sab::{multipart, slot};
use support::stack::{Make, Stack};
use support::{files_source, hex, tree_hashes};

const FILES: [(&str, usize); 1] = [("alpha.bin", 100_000)];
const PART: usize = 20_000;

/// A stack whose news server lacks the second article of the file, so that a job fails
/// incomplete. The link server is on loopback, which the NZB key may reach.
async fn start(name: &str, downloads: &str) -> Stack {
    let lost = files_source(&FILES, PART).message_id(0, 2);
    Stack::start(
        name,
        Make {
            files: FILES.to_vec(),
            part_size: PART,
            faults: Faults {
                missing: [lost].into(),
                ..Faults::default()
            },
            downloads: format!("addurl_allowed_hosts = [\"127.0.0.1\"]\n{downloads}"),
            ..Make::default()
        },
    )
    .await
}

fn expected(stack: &Stack) -> BTreeMap<String, String> {
    FILES
        .iter()
        .enumerate()
        .map(|(file, (name, _))| {
            (
                (*name).to_owned(),
                hex(&stack.source.expected_sha256(file).unwrap()),
            )
        })
        .collect()
}

fn mend(stack: &Stack) {
    stack.news.set_faults(Faults::default());
}

fn new_id(answer: &Json) -> String {
    assert!(answer.get("status").bool(), "{answer:?}");
    let id = answer.get("nzo_id").str().to_owned();
    assert!(id.starts_with("SABnzbd_nzo_") && id.len() == 20, "{id}");
    id
}

fn item_does_not_exist(answer: &Json) {
    assert!(!answer.get("status").bool(), "{answer:?}");
    assert_eq!(answer.get("error").str(), "item does not exist");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_download_is_retried_under_a_new_id_and_completes_in_the_folder_it_had() {
    let stack = start("retry-download", "").await;
    let old = stack.add("Retry.Me").await;
    let failed = stack.failed(&old).await;
    assert!(failed.get("retry").bool());
    let sent = stack.news.stats().body_bytes;
    assert!(sent > 0);
    assert_eq!(failed.get("downloaded").uint(), sent);
    let download = &failed.get("stage_log").arr()[1];
    assert_eq!(download.get("name").str(), "Download");
    let lines = download.get("actions").arr();
    assert_eq!(lines.len(), 1, "the failure already explains the loss");
    assert!(lines[0].str().starts_with("1 of 5 segment"), "{download:?}");
    mend(&stack);

    let answer = stack.call(&format!("mode=retry&value={old}")).await;
    let new = new_id(&answer);
    assert_ne!(new, old);
    assert_eq!(
        answer.get("nzo_id").str(),
        new,
        "{{\"status\":true,\"nzo_id\":...}} is the whole answer"
    );

    let done = stack.completed(&new).await;
    assert_eq!(
        done.get("downloaded").uint(),
        stack.news.stats().body_bytes - sent,
        "the retry counts new traffic only"
    );
    assert_eq!(done.get("name").str(), "Retry.Me");
    assert_eq!(done.get("category").str(), "tv");
    assert_eq!(
        done.get("storage").str(),
        stack.folder("Retry.Me").to_str().unwrap(),
        "the target the job was added with"
    );
    assert_eq!(tree_hashes(&stack.folder("Retry.Me")), expected(&stack));
    assert!(
        stack.find(&old).await.is_none(),
        "the old id is in neither list any more"
    );
    let history = stack.call("mode=history&limit=0").await;
    assert_eq!(
        history.get("history").get("noofslots").uint(),
        1,
        "the failed row was replaced, not kept beside the new one"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_retry_with_a_password_puts_it_first_in_the_queue_slots_password() {
    let stack = start("retry-password", "").await;
    let old = stack
        .add_nzb("Has.A.Password", stack.nzb.as_bytes(), "&password=first")
        .await;
    stack.failed(&old).await;
    mend(&stack);
    assert!(stack.call("mode=pause").await.get("status").bool());

    let answer = stack
        .call(&format!("mode=retry&value={old}&password=second"))
        .await;
    let new = new_id(&answer);
    let queue = stack.call("mode=queue").await;
    let queued = slot(&queue, &new);
    assert_eq!(queued.get("password").str(), "second");
    assert_eq!(queued.get("status").str(), "Queued");
    assert_eq!(queued.get("cat").str(), "tv");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_fetch_goes_back_to_its_link_and_completes_when_the_link_answers() {
    let stack = start("retry-fetch", "").await;
    let origin = Origin::start().await;
    let link =
        origin.url("/post.nzb?apikey=s3cret&access_token=access-secret#token=fragment-secret");
    let query = format!(
        "mode=addurl&name={}&nzbname=Linked.Job&cat=tv",
        support::sab::urlencode(&link)
    );
    let added = stack.call(&query).await;
    let old = support::sab::added(&added);
    let failed = stack.failed(&old).await;
    assert!(failed.get("retry").bool());
    assert_eq!(origin.requests().len(), 1);
    for secret in ["s3cret", "access-secret", "fragment-secret"] {
        assert!(
            !format!("{failed:?}").contains(secret),
            "a failed link in History must be safe to show"
        );
    }
    mend(&stack);
    origin.set("/post.nzb", Page::ok(stack.nzb.clone().into_bytes()));

    let new = new_id(&stack.call(&format!("mode=retry&value={old}")).await);
    let done = stack.completed(&new).await;
    assert_eq!(done.get("name").str(), "Linked.Job");
    assert_eq!(tree_hashes(&stack.folder("Linked.Job")), expected(&stack));
    let requests = origin.requests();
    assert_eq!(
        requests.len(),
        2,
        "the link was asked for again: {requests:?}"
    );
    assert_eq!(requests[0], requests[1], "with the same link, key and all");
    assert!(requests[1].contains("apikey=s3cret"), "{requests:?}");
    assert!(requests[1].contains("access_token=access-secret"));
    assert!(!requests[1].contains("fragment-secret"));
    assert!(!format!("{done:?}").contains("access-secret"));
    assert!(stack.find(&old).await.is_none());

    for what in ["mode=queue", "mode=history&limit=0"] {
        let response = stack
            .serve
            .get(&format!("/api?{what}&apikey={}&output=json", stack.key()))
            .await;
        assert!(
            !response.text().contains("s3cret"),
            "{what} shows a key of the link"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_duplicate_that_no_dupes_failed_is_retried_and_runs() {
    let stack = start("retry-duplicate", "no_dupes = \"fail\"\n").await;
    mend(&stack);
    let first = stack.add("First.Copy").await;
    stack.completed(&first).await;
    let second = stack.add("Second.Copy").await;
    let failed = stack.failed(&second).await;
    assert_eq!(failed.get("fail_message").str(), "Duplicate NZB");

    let new = new_id(&stack.call(&format!("mode=retry&value={second}")).await);
    let done = stack.completed(&new).await;
    assert_eq!(done.get("name").str(), "Second.Copy");
    assert_eq!(tree_hashes(&stack.folder("Second.Copy")), expected(&stack));
    assert_eq!(
        tree_hashes(&stack.folder("First.Copy")),
        expected(&stack),
        "the first job's folder is as it was"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_job_that_is_not_a_failure_a_stranger_and_an_empty_value_say_item_does_not_exist() {
    let stack = start("retry-not-failed", "").await;
    mend(&stack);
    let done = stack.add("Finished.Job").await;
    stack.completed(&done).await;
    assert!(stack.call("mode=pause").await.get("status").bool());
    let waiting = stack.add("Still.Queued").await;

    for value in [
        done.as_str(),
        waiting.as_str(),
        "SABnzbd_nzo_nonexistent",
        "SABnzbd_nzo_nope",
        "nope",
        "..%2F..%2Fetc%2Fpasswd",
        "a,b",
    ] {
        let answer = stack.call(&format!("mode=retry&value={value}")).await;
        item_does_not_exist(&answer);
    }
    item_does_not_exist(&stack.call("mode=retry").await);
    item_does_not_exist(&stack.call("mode=retry&value=").await);

    let queue = stack.call("mode=queue").await;
    assert_eq!(queue.get("queue").get("noofslots").uint(), 1);
    assert_eq!(slot(&queue, &waiting).get("status").str(), "Queued");
    let history = stack.call("mode=history&limit=0").await;
    assert_eq!(history.get("history").get("noofslots").uint(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_job_whose_nzb_file_is_gone_says_item_does_not_exist_and_stays_in_history() {
    let stack = start("retry-nzb-gone", "").await;
    let id = stack.add("Lost.Nzb").await;
    stack.failed(&id).await;
    mend(&stack);
    let nzb_dir = stack.serve.data_dir().join("nzb");
    for entry in std::fs::read_dir(&nzb_dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|ext| ext == "nzb") {
            std::fs::remove_file(path).unwrap();
        }
    }

    item_does_not_exist(&stack.call(&format!("mode=retry&value={id}")).await);
    let slot = stack.failed(&id).await;
    assert_eq!(slot.get("nzo_id").str(), id.as_str());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_nzb_uploaded_with_a_retry_is_not_implemented_and_nothing_is_retried() {
    let stack = start("retry-upload", "").await;
    let id = stack.add("Replace.Me").await;
    stack.failed(&id).await;
    mend(&stack);
    let path = format!(
        "/api?mode=retry&value={id}&apikey={}&output=json",
        stack.key()
    );
    let response = stack
        .serve
        .send(&multipart(
            &path,
            &[("nzbfile", "other.nzb", &support::sab::nzb("other", None))],
            &[],
        ))
        .await;
    assert_eq!(response.status, 200);
    let answer = response.json();
    assert!(!answer.get("status").bool());
    assert_eq!(answer.get("error").str(), "not implemented");
    stack.failed(&id).await;
}

/// What `mode=retry_all` answers, the new ids.
fn listed(answer: &Json) -> Vec<String> {
    answer
        .get("status")
        .arr()
        .iter()
        .map(|id| id.str().to_owned())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn retry_all_retries_every_failed_job_and_lists_the_new_ids_under_status() {
    let files = [("alpha.bin", 100_000), ("beta.bin", 60_000)];
    let source = files_source(&files, PART);
    let stack = Stack::start(
        "retry-all",
        Make {
            files: files.to_vec(),
            part_size: PART,
            faults: Faults {
                missing: [source.message_id(0, 2), source.message_id(1, 2)].into(),
                ..Faults::default()
            },
            ..Make::default()
        },
    )
    .await;
    let alpha = stack.add_nzb("Alpha", &stack.nzb_of(0), "").await;
    stack.failed(&alpha).await;
    let beta = stack.add_nzb("Beta", &stack.nzb_of(1), "").await;
    stack.failed(&beta).await;
    mend(&stack);

    let answer = stack.call("mode=retry_all").await;
    let new = listed(&answer);
    assert_eq!(new.len(), 2, "{answer:?}");
    assert!(new.iter().all(|id| id.starts_with("SABnzbd_nzo_")));
    assert!(!new.contains(&alpha) && !new.contains(&beta));
    for id in &new {
        stack.completed(id).await;
    }
    let history = stack.call("mode=history&limit=0").await;
    let statuses: Vec<&str> = history
        .get("history")
        .get("slots")
        .arr()
        .iter()
        .map(|slot| slot.get("status").str())
        .collect();
    assert_eq!(statuses, ["Completed", "Completed"], "{history:?}");
    assert!(stack.find(&alpha).await.is_none() && stack.find(&beta).await.is_none());
    assert!(stack.folder("Alpha").is_dir() && stack.folder("Beta").is_dir());
}

#[tokio::test(flavor = "multi_thread")]
async fn retry_all_with_nothing_failed_answers_an_empty_list_and_leaves_history_alone() {
    let stack = start("retry-all-none", "").await;
    mend(&stack);
    let done = stack.add("Finished.Job").await;
    stack.completed(&done).await;

    let answer = stack.call("mode=retry_all").await;
    assert_eq!(answer, Json::parse(r#"{"status":[]}"#));
    assert!(stack.find(&done).await.is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn retry_all_takes_a_failed_fetch_back_to_its_link_and_skips_a_job_whose_nzb_is_gone() {
    let files = [("alpha.bin", 100_000), ("beta.bin", 60_000)];
    let source = files_source(&files, PART);
    let stack = Stack::start(
        "retry-all-mixed",
        Make {
            files: files.to_vec(),
            part_size: PART,
            faults: Faults {
                missing: [source.message_id(0, 2), source.message_id(1, 2)].into(),
                ..Faults::default()
            },
            downloads: "addurl_allowed_hosts = [\"127.0.0.1\"]\n".into(),
            ..Make::default()
        },
    )
    .await;
    let lost = stack.add_nzb("Lost.Nzb", &stack.nzb_of(0), "").await;
    stack.failed(&lost).await;
    for entry in std::fs::read_dir(stack.serve.data_dir().join("nzb")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|ext| ext == "nzb") {
            std::fs::remove_file(path).unwrap();
        }
    }
    let origin = Origin::start().await;
    let query = format!(
        "mode=addurl&name={}&nzbname=Linked.Job&cat=tv",
        support::sab::urlencode(&origin.url("/post.nzb"))
    );
    let link = support::sab::added(&stack.call(&query).await);
    stack.failed(&link).await;
    mend(&stack);
    origin.set("/post.nzb", Page::ok(stack.nzb_of(1)));

    let new = listed(&stack.call("mode=retry_all").await);
    assert_eq!(new.len(), 1, "only the failed fetch could be retried");
    stack.completed(&new[0]).await;
    assert_eq!(origin.requests().len(), 2);
    let kept = stack.failed(&lost).await;
    assert_eq!(
        kept.get("nzo_id").str(),
        lost.as_str(),
        "the other stays a failure"
    );
}

mod mark_as_completed {
    use std::path::PathBuf;

    use support::sab::nzb as bogus_nzb;

    use super::*;

    fn marked(answer: &Json) {
        assert_eq!(answer, &Json::parse(r#"{"status":true}"#));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn takes_a_failed_job_out_of_history_and_removes_what_it_kept() {
        let stack = start("mark-failed", "").await;
        let id = stack
            .add_nzb("Never.On.The.Server", &bogus_nzb("never", None), "")
            .await;
        let slot = stack.failed(&id).await;
        let work = PathBuf::from(slot.get("storage").str());
        assert!(work.is_dir(), "a failed job keeps its files until then");

        let answer = stack
            .call(&format!("mode=history&name=mark_as_completed&value={id}"))
            .await;
        marked(&answer);
        assert!(
            !work.exists(),
            "the incomplete folder is removed, as 4.5.4 does"
        );
        assert!(
            stack.find(&id).await.is_none(),
            "the default history no longer lists it"
        );
        let archive = stack.call("mode=history&archive=1&limit=0").await;
        let slots = archive.get("history").get("slots").arr();
        assert_eq!(slots.len(), 1, "{archive:?}");
        assert_eq!(slots[0].get("nzo_id").str(), id.as_str());
        assert_eq!(
            slots[0].get("status").str(),
            "Failed",
            "it is still the record of a failure, in the archive"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn leaves_a_completed_job_its_folder_and_an_unknown_id_alone_and_says_true() {
        let stack = start("mark-completed", "").await;
        mend(&stack);
        let done = stack.add("Finished.Job").await;
        stack.completed(&done).await;

        for value in [done.as_str(), "SABnzbd_nzo_nonexistent", "nope", "a,b"] {
            let answer = stack
                .call(&format!(
                    "mode=history&name=mark_as_completed&value={value}"
                ))
                .await;
            marked(&answer);
        }
        let kept = stack.completed(&done).await;
        assert_eq!(kept.get("nzo_id").str(), done.as_str());
        assert_eq!(tree_hashes(&stack.folder("Finished.Job")), expected(&stack));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn without_an_id_expects_one_parameter() {
        let stack = start("mark-no-id", "").await;
        for query in [
            "mode=history&name=mark_as_completed",
            "mode=history&name=mark_as_completed&value=",
        ] {
            let answer = stack.call(query).await;
            assert!(!answer.get("status").bool(), "{answer:?}");
            assert_eq!(answer.get("error").str(), "expects one parameter");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failure_says_why_in_the_log_and_a_retry_names_the_job_it_replaces() {
    let stack = start("retry-log", "").await;
    let old = stack.add("Retry.Log").await;
    stack.failed(&old).await;
    mend(&stack);
    let new = new_id(&stack.call(&format!("mode=retry&value={old}")).await);
    stack.completed(&new).await;

    let log = stack.serve.log();
    let about = |id: &str| -> Vec<&str> {
        log.lines()
            .filter(|line| line.contains(&format!("job={id}")))
            .collect()
    };
    let first = about(&old);
    let failed = first
        .iter()
        .find(|line| line.contains("job failed"))
        .unwrap_or_else(|| panic!("no failure in {first:#?}"));
    assert!(failed.contains("name=Retry.Log"), "{failed}");
    assert!(failed.contains("reason="), "{failed}");
    assert!(
        !failed.contains("os error") && !failed.contains("Error {"),
        "the reason is plain: {failed}"
    );
    let second = about(&new);
    let retried = second
        .iter()
        .find(|line| line.contains("job retried"))
        .unwrap_or_else(|| panic!("no retry in {second:#?}"));
    assert!(
        retried.contains(&format!("earlier={old}")) && retried.contains("name=Retry.Log"),
        "{retried}"
    );
    assert!(
        second.iter().any(|line| line.contains("job completed")),
        "{second:#?}"
    );
}
