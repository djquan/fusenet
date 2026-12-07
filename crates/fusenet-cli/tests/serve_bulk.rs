//! The bulk deletes of SABnzbd 4.5.4 through the running binary: `queue` `delete` with `all`,
//! and `history` `delete` with `all`, `failed` and `completed`, which `purge` and the history
//! delete of ids do not read as words. The answers are the shapes recorded from 4.5.4
//! (`queue_delete_all`, `history_delete_all`, `history_delete_failed`); what each does is read
//! back through `mode=queue` and `mode=history`, as an app reads it.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use fusenet_testserver::Faults;
use support::files_source;
use support::job_edit::{add, assert_nzb_key_is_refused, assert_refused, call, queue, start};
use support::json::Json;
use support::stack::{Make, Stack};

fn ids_of(answer: &Json) -> Vec<String> {
    answer
        .get("nzo_ids")
        .arr()
        .iter()
        .map(|id| id.str().to_owned())
        .collect()
}

async fn order(serve: &support::serve::Serve) -> Vec<String> {
    queue(serve)
        .await
        .get("queue")
        .get("slots")
        .arr()
        .iter()
        .map(|slot| slot.get("nzo_id").str().to_owned())
        .collect()
}

#[tokio::test]
async fn delete_all_takes_every_job_of_the_queue_and_says_which_in_the_shape_of_the_recording() {
    let serve = start("bulk-queue-all").await;
    let first = add(&serve, "first", "").await;
    let second = add(&serve, "second", "&priority=1").await;
    let third = add(&serve, "third", "").await;
    let queued = order(&serve).await;
    assert_eq!(queued, [second, first, third]);

    assert_nzb_key_is_refused(&serve, "mode=queue&name=delete&value=all").await;
    assert_eq!(order(&serve).await, queued, "the refused key took nothing");

    let answer = call(&serve, "mode=queue&name=delete&value=all").await;
    assert!(answer.get("status").bool(), "{answer:?}");
    assert_eq!(ids_of(&answer), queued);
    assert!(!answer.has("error"), "{answer:?}");
    assert!(order(&serve).await.is_empty());

    let answer = call(&serve, "mode=queue&name=delete&value=all").await;
    assert!(!answer.get("status").bool(), "{answer:?}");
    assert!(ids_of(&answer).is_empty());
    assert!(!answer.has("error"), "{answer:?}");
}

#[tokio::test]
async fn delete_all_is_read_as_a_whole_value_in_any_case_and_a_list_with_it_names_ids() {
    let serve = start("bulk-queue-case").await;
    let first = add(&serve, "first", "").await;
    let second = add(&serve, "second", "").await;

    for list in ["all,nothing", "nothing,all", "failed", "completed", "allx"] {
        let answer = call(&serve, &format!("mode=queue&name=delete&value={list}")).await;
        assert!(
            !answer.get("status").bool() && ids_of(&answer).is_empty(),
            "{list}: {answer:?}"
        );
        assert_eq!(order(&serve).await.len(), 2, "{list} took a job");
    }
    let by_id = call(&serve, &format!("mode=queue&name=delete&value=all,{first}")).await;
    assert_eq!(
        ids_of(&by_id),
        [first],
        "a list is ids, and `all` in it names nothing"
    );

    let answer = call(&serve, "mode=queue&name=delete&value=ALL").await;
    assert_eq!(ids_of(&answer), [second]);
    assert!(order(&serve).await.is_empty());
}

#[tokio::test]
async fn delete_all_with_a_search_takes_the_jobs_whose_name_has_it_in_any_case() {
    let serve = start("bulk-queue-search").await;
    let upper = add(&serve, "Show.S01E01", "").await;
    let lower = add(&serve, "other.show.s01e02", "").await;
    let kept = add(&serve, "Movie.2020", "").await;

    let answer = call(&serve, "mode=queue&name=delete&value=all&search=SHOW").await;
    assert_eq!(ids_of(&answer), [upper, lower]);
    assert_eq!(order(&serve).await, [kept]);
    let answer = call(
        &serve,
        "mode=queue&name=delete&value=all&search=no.job.is.named.so",
    )
    .await;
    assert!(!answer.get("status").bool(), "{answer:?}");
    assert_eq!(order(&serve).await.len(), 1);
}

#[tokio::test]
async fn delete_all_is_a_purge_that_keeps_the_work_directory_unless_told_to_take_the_files() {
    // The server holds the last article of each file, so neither job can finish before the
    // test pauses it.
    let files = vec![("a.bin", 300_000), ("b.bin", 300_000)];
    let source = files_source(&files, 20_000);
    let stack = Stack::start(
        "bulk-queue-files",
        Make {
            files,
            part_size: 20_000,
            faults: support::holding(
                &Faults {
                    slow_bytes_per_sec: Some(40_000),
                    ..Faults::default()
                },
                [0, 1].map(|file| support::last_article(&source, file)),
            ),
            ..Make::default()
        },
    )
    .await;
    let work_dirs = || std::fs::read_dir(&stack.work).map_or(0, Iterator::count);
    let begun = async |id: &str| {
        stack
            .until(id, "begun", |list, slot| {
                list == "queue"
                    && slot.get("status").str() == "Downloading"
                    && slot.get("mbleft").str().parse::<f64>().unwrap()
                        < 0.9 * slot.get("mb").str().parse::<f64>().unwrap()
            })
            .await;
        stack
            .call(&format!("mode=queue&name=pause&value={id}"))
            .await;
        stack
            .until(id, "paused", |list, slot| {
                list == "queue" && slot.get("status").str() == "Paused"
            })
            .await;
    };

    let kept = stack.add_nzb("Kept.Files", &stack.nzb_of(0), "").await;
    begun(&kept).await;
    assert_eq!(work_dirs(), 1);
    let answer = stack.call("mode=queue&name=delete&value=all").await;
    assert_eq!(ids_of(&answer), [kept]);
    assert_eq!(work_dirs(), 1, "files are kept unless del_files is set");

    let taken = stack.add_nzb("Taken.Files", &stack.nzb_of(1), "").await;
    begun(&taken).await;
    assert_eq!(work_dirs(), 2);
    let answer = stack
        .call("mode=queue&name=delete&value=all&del_files=1")
        .await;
    assert_eq!(ids_of(&answer), [taken]);
    assert_eq!(
        work_dirs(),
        1,
        "the work directory of the deleted job is gone"
    );
}

#[tokio::test]
async fn delete_all_in_xml_is_the_result_of_the_json() {
    let serve = start("bulk-queue-xml").await;
    let id = add(&serve, "xml", "").await;
    let key = serve.key("api_key");
    let response = serve
        .get(&format!(
            "/api?mode=queue&name=delete&value=all&apikey={key}&output=xml"
        ))
        .await;
    assert_eq!(response.status, 200);
    assert_eq!(
        response.text(),
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" ?>\n<result><status>True</status>\n\
             <nzo_ids><item>{id}</item>\n</nzo_ids>\n</result>\n\n"
        )
    );
}

/// A stack whose news server lacks the articles of `b.bin` and `c.bin`, so that their jobs fail
/// incomplete and keep their work directories, and whose `a.bin` completes.
async fn stack_with_failures(name: &str) -> Stack {
    let files = [("a.bin", 40_000), ("b.bin", 40_000), ("c.bin", 40_000)];
    let source = files_source(&files, 20_000);
    Stack::start(
        name,
        Make {
            files: files.to_vec(),
            part_size: 20_000,
            faults: Faults {
                missing: [source.message_id(1, 2), source.message_id(2, 2)].into(),
                ..Faults::default()
            },
            ..Make::default()
        },
    )
    .await
}

/// One job that completed and two that failed, as `(completed, failed one, failed two)`.
async fn finished_jobs(stack: &Stack) -> (String, String, String) {
    let done = stack.add_nzb("Done.Show", &stack.nzb_of(0), "").await;
    stack.completed(&done).await;
    let one = stack.add_nzb("Broken.One", &stack.nzb_of(1), "").await;
    stack.failed(&one).await;
    let two = stack.add_nzb("Broken.Two", &stack.nzb_of(2), "").await;
    stack.failed(&two).await;
    (done, one, two)
}

async fn listed(stack: &Stack, archive: bool) -> Vec<(String, String)> {
    let archived = if archive { "&archive=1" } else { "" };
    stack
        .call(&format!("mode=history&limit=0{archived}"))
        .await
        .get("history")
        .get("slots")
        .arr()
        .iter()
        .map(|slot| {
            (
                slot.get("name").str().to_owned(),
                slot.get("status").str().to_owned(),
            )
        })
        .collect()
}

fn work_dirs(stack: &Stack) -> usize {
    std::fs::read_dir(&stack.work).map_or(0, Iterator::count)
}

fn assert_done(answer: &Json) {
    assert!(answer.get("status").bool(), "{answer:?}");
    assert!(
        !answer.has("error") && !answer.has("nzo_ids"),
        "`{{\"status\":true}}` is the whole answer: {answer:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn history_delete_failed_with_files_archives_the_failed_rows_and_takes_their_folders_alone() {
    let stack = stack_with_failures("bulk-history-failed").await;
    let (done, _, _) = finished_jobs(&stack).await;
    assert_eq!(work_dirs(&stack), 2, "the failed jobs keep their files");

    let key = stack.serve.key("nzb_key");
    let refused = stack
        .serve
        .get(&format!(
            "/api?mode=history&name=delete&value=failed&del_files=1&apikey={key}&output=json"
        ))
        .await;
    assert_eq!(refused.status, 403);
    assert_eq!(
        listed(&stack, false).await.len(),
        3,
        "the refused key took nothing"
    );

    let answer = stack
        .call("mode=history&name=delete&value=failed&del_files=1")
        .await;
    assert_done(&answer);

    assert_eq!(
        listed(&stack, false).await,
        [("Done.Show".to_owned(), "Completed".to_owned())]
    );
    let archived = listed(&stack, true).await;
    assert_eq!(archived.len(), 2, "{archived:?}");
    assert!(archived.iter().all(|(_, status)| status == "Failed"));
    assert_eq!(work_dirs(&stack), 0, "the failed jobs' folders are gone");
    assert!(stack.folder("Done.Show").join("a.bin").is_file());
    assert!(stack.find(&done).await.is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn history_delete_completed_takes_the_completed_rows_and_never_their_folders() {
    let stack = stack_with_failures("bulk-history-completed").await;
    finished_jobs(&stack).await;

    let answer = stack
        .call("mode=history&name=delete&value=COMPLETED&del_files=1")
        .await;
    assert_done(&answer);

    let left = listed(&stack, false).await;
    assert_eq!(left.len(), 2, "{left:?}");
    assert!(left.iter().all(|(_, status)| status == "Failed"));
    assert_eq!(listed(&stack, true).await.len(), 1);
    assert!(
        stack.folder("Done.Show").join("a.bin").is_file(),
        "del_files takes the folders of failed jobs, not of completed ones"
    );
    assert_eq!(work_dirs(&stack), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn history_delete_all_with_archive_zero_deletes_the_rows_for_good_with_search_keeping_the_rest()
 {
    let stack = stack_with_failures("bulk-history-all").await;
    finished_jobs(&stack).await;

    let answer = stack
        .call("mode=history&name=delete&value=all&archive=0&search=broken.one")
        .await;
    assert_done(&answer);
    let names: Vec<String> = listed(&stack, false)
        .await
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    assert_eq!(names.len(), 2, "{names:?}");
    assert!(!names.contains(&"Broken.One".to_owned()));
    assert!(
        listed(&stack, true).await.is_empty(),
        "deleted, not archived"
    );

    let answer = stack
        .call("mode=history&name=delete&value=all&archive=0")
        .await;
    assert_done(&answer);
    assert!(listed(&stack, false).await.is_empty());
    assert!(listed(&stack, true).await.is_empty());
    assert!(
        stack.folder("Done.Show").join("a.bin").is_file(),
        "no del_files, so no folder goes"
    );
    assert_eq!(
        work_dirs(&stack),
        2,
        "and the folders of the deleted rows stay"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_job_the_server_is_still_post_processing_is_not_taken_by_a_bulk_word() {
    // The server holds the last article of b.bin, so the job is still running when the words
    // are sent.
    let files = vec![("a.bin", 200_000), ("b.bin", 200_000)];
    let last = support::last_article(&files_source(&files, 20_000), 1);
    let stack = Stack::start(
        "bulk-history-live",
        Make {
            files,
            part_size: 20_000,
            faults: Faults {
                slow_bytes_per_sec: Some(50_000),
                hold: [last].into(),
                ..Faults::default()
            },
            ..Make::default()
        },
    )
    .await;
    let running = stack.add_nzb("Still.Running", &stack.nzb_of(1), "").await;
    stack
        .until(&running, "downloading", |list, slot| {
            list == "queue" && slot.get("status").str() == "Downloading"
        })
        .await;
    for word in ["all", "failed", "completed"] {
        let answer = stack
            .call(&format!(
                "mode=history&name=delete&value={word}&archive=0&del_files=1"
            ))
            .await;
        assert_done(&answer);
    }
    let (list, slot) = stack.find(&running).await.unwrap();
    assert_eq!(list, "queue", "{slot:?}");
    stack.news.set_faults(Faults::default());
    stack.completed(&running).await;
}

#[tokio::test]
async fn a_history_delete_with_no_value_expects_one_and_a_word_in_a_list_names_an_id() {
    let serve = start("bulk-history-values").await;
    for query in [
        "mode=history&name=delete",
        "mode=history&name=delete&value=",
        "mode=history&name=delete&value=,",
    ] {
        assert_refused(&call(&serve, query).await, "expects one parameter");
    }
    for value in [
        "all,failed",
        "failed,completed",
        "allx",
        "SABnzbd_nzo_nope1234",
    ] {
        let answer = call(&serve, &format!("mode=history&name=delete&value={value}")).await;
        assert_done(&answer);
    }
    assert_nzb_key_is_refused(&serve, "mode=history&name=delete&value=all").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_answer_of_a_bulk_history_delete_in_xml_is_the_result_of_the_json() {
    let stack = stack_with_failures("bulk-history-xml").await;
    finished_jobs(&stack).await;
    let response = stack
        .serve
        .get(&format!(
            "/api?mode=history&name=delete&value=all&apikey={}&output=xml",
            stack.key()
        ))
        .await;
    assert_eq!(response.status, 200);
    assert_eq!(
        response.text(),
        "<?xml version=\"1.0\" encoding=\"UTF-8\" ?>\n<result><status>True</status>\n</result>\n\n"
    );
    assert!(listed(&stack, false).await.is_empty());
}
