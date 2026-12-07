//! The edits of the queue as a whole that SABnzbd's Tier 2 adds, through the running binary: `queue`
//! `sort` and `purge`, and `switch`. The answers are the shapes recorded from 4.5.4
//! (`fixtures/sabnzbd-api/`); what each does is read back through `mode=queue` and
//! `mode=history`, the way an app that made the change reads it. The edits of one job are in
//! `serve_job_edit.rs`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use fusenet_testserver::Faults;
use support::job_edit::{
    STRANGER, add, assert_nzb_key_is_refused, assert_refused, assert_status, call, downloading,
    news, queue, raw, start,
};
use support::json::Json;
use support::sab::{added, slot, upload};
use support::serve::Serve;
use support::stack::{Make, Stack};

/// An NZB of one file with one article of `bytes` bytes, so that the jobs of a queue differ in size.
fn sized_nzb(tag: &str, bytes: u32) -> Vec<u8> {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <nzb xmlns=\"http://www.newzbin.com/DTD/2003/nzb\">\
         <file poster=\"a@b.test\" date=\"1\" subject=\"{tag} - &quot;{tag}.bin&quot; yEnc (1/1)\">\
         <groups><group>alt.binaries.test</group></groups>\
         <segments><segment bytes=\"{bytes}\" number=\"1\">{tag}.1@x.test</segment></segments>\
         </file></nzb>\n"
    )
    .into_bytes()
}

/// Adds a waiting job of `bytes` bytes named `name`, and says its id.
async fn add_sized(serve: &Serve, name: &str, bytes: u32, query: &str) -> String {
    added(
        &upload(
            serve,
            &format!("mode=addfile&nzbname={name}{query}"),
            &serve.key("nzb_key"),
            &[("name", &format!("{name}.nzb"), &sized_nzb(name, bytes))],
        )
        .await,
    )
}

/// The ids of the queue, in its order.
async fn order(serve: &Serve) -> Vec<String> {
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
async fn sort_orders_the_queue_by_name_and_size_and_a_job_of_a_higher_priority_stays_ahead() {
    let serve = start("edit-sort").await;
    let banana = add_sized(&serve, "banana", 3_000, "&priority=0").await;
    let apple = add_sized(&serve, "Apple", 1_000, "&priority=0").await;
    let cherry = add_sized(&serve, "cherry", 2_000, "&priority=0").await;
    let zulu = add_sized(&serve, "zulu", 500, "&priority=1").await;
    let sorted = |ids: [&String; 4]| ids.map(String::clone).to_vec();
    assert_eq!(
        order(&serve).await,
        sorted([&zulu, &banana, &apple, &cherry])
    );

    let answer = call(&serve, "mode=queue&name=sort&sort=name&dir=asc").await;
    assert_status(&answer, true);
    assert_eq!(
        order(&serve).await,
        sorted([&zulu, &apple, &banana, &cherry])
    );
    let answer = call(&serve, "mode=queue&name=sort&sort=name&dir=desc").await;
    assert_status(&answer, true);
    assert_eq!(
        order(&serve).await,
        sorted([&zulu, &cherry, &banana, &apple])
    );

    assert_status(&call(&serve, "mode=queue&name=sort&sort=size").await, true);
    assert_eq!(
        order(&serve).await,
        sorted([&zulu, &apple, &cherry, &banana])
    );
    assert_status(
        &call(&serve, "mode=queue&name=sort&sort=size&dir=DESC").await,
        true,
    );
    assert_eq!(
        order(&serve).await,
        sorted([&zulu, &banana, &cherry, &apple])
    );

    for query in [
        "mode=queue&name=sort&sort=avg_age&dir=desc",
        "mode=queue&name=sort&sort=remaining",
        "mode=queue&name=sort&sort=no-such-key",
    ] {
        let before = order(&serve).await;
        assert_status(&call(&serve, query).await, true);
        assert_eq!(
            order(&serve).await,
            before,
            "{query}: the age of the posts is not kept, and a key SABnzbd does not know sorts nothing"
        );
    }
}

#[tokio::test]
async fn sort_with_no_key_expects_two_parameters_and_the_nzb_key_is_refused() {
    let serve = start("edit-sort-refused").await;
    let first = add_sized(&serve, "b", 100, "").await;
    let second = add_sized(&serve, "a", 100, "").await;
    for query in [
        "mode=queue&name=sort",
        "mode=queue&name=sort&sort=&dir=desc",
    ] {
        assert_refused(&call(&serve, query).await, "expects two parameters");
    }
    assert_nzb_key_is_refused(&serve, "mode=queue&name=sort&sort=name").await;
    assert_eq!(order(&serve).await, [first, second]);
}

#[tokio::test]
async fn sort_does_not_stop_the_job_the_engine_is_downloading() {
    let stack = Stack::start("edit-sort-running", news(&["a.bin", "b.bin"])).await;
    stack.call("mode=pause").await;
    let first = stack.add_nzb("Zeta", &stack.nzb_of(0), "").await;
    let second = stack.add_nzb("Alpha", &stack.nzb_of(1), "").await;
    let answer = stack.call("mode=queue&name=sort&sort=name&dir=asc").await;
    assert_status(&answer, true);
    let listed = stack.call("mode=queue").await;
    let ids: Vec<&str> = listed
        .get("queue")
        .get("slots")
        .arr()
        .iter()
        .map(|slot| slot.get("nzo_id").str())
        .collect();
    assert_eq!(ids, [second.as_str(), first.as_str()]);
    stack.call("mode=resume").await;
    stack.completed(&first).await;
    stack.completed(&second).await;
}

#[tokio::test]
async fn switch_puts_a_job_in_the_place_of_another_and_says_where_and_with_what_priority() {
    let serve = start("edit-switch").await;
    let force = add_sized(&serve, "force", 100, "&priority=2").await;
    let first = add_sized(&serve, "first", 100, "&priority=0").await;
    let second = add_sized(&serve, "second", 100, "&priority=0").await;
    let third = add_sized(&serve, "third", 100, "&priority=0").await;
    let low = add_sized(&serve, "low", 100, "&priority=-1").await;
    let ids = |names: [&String; 5]| names.map(String::clone).to_vec();
    assert_eq!(
        order(&serve).await,
        ids([&force, &first, &second, &third, &low])
    );

    let answer = call(&serve, &format!("mode=switch&value={third}&value2={first}")).await;
    assert_eq!(
        answer.get("result").get("position").uint(),
        1,
        "{}",
        raw(&answer)
    );
    assert_eq!(answer.get("result").get("priority").num(), 0.0);
    assert!(
        !answer.has("status") && !answer.has("error"),
        "{}",
        raw(&answer)
    );
    assert_eq!(
        order(&serve).await,
        ids([&force, &third, &first, &second, &low])
    );

    let answer = call(&serve, &format!("mode=switch&value={second}&value2=0")).await;
    assert_eq!(
        answer.get("result").get("position").uint(),
        0,
        "{}",
        raw(&answer)
    );
    assert_eq!(
        answer.get("result").get("priority").num(),
        2.0,
        "it takes the priority of the place, Force, as the recording does"
    );
    assert_eq!(
        order(&serve).await,
        ids([&second, &force, &third, &first, &low])
    );
    assert_eq!(
        slot(&queue(&serve).await, &second).get("priority").str(),
        "Force"
    );

    let answer = call(&serve, &format!("mode=switch&value={second}&value2={low}")).await;
    assert_eq!(
        answer.get("result").get("position").uint(),
        4,
        "{}",
        raw(&answer)
    );
    assert_eq!(answer.get("result").get("priority").num(), -1.0);
    assert_eq!(
        order(&serve).await,
        ids([&force, &third, &first, &low, &second])
    );
    assert_eq!(
        slot(&queue(&serve).await, &second).get("priority").str(),
        "Low"
    );
}

#[tokio::test]
async fn a_switch_in_front_of_the_job_the_engine_downloads_does_not_stop_it() {
    let stack = Stack::start(
        "edit-switch-running",
        held_last(&[("a.bin", 300_000), ("b.bin", 40_000)], &[0]),
    )
    .await;
    let running = stack.add_nzb("Running.Job", &stack.nzb_of(0), "").await;
    downloading(&stack, &running).await;
    let waiting = stack.add_nzb("Waiting.Job", &stack.nzb_of(1), "").await;
    let answer = stack
        .call(&format!("mode=switch&value={waiting}&value2={running}"))
        .await;
    assert_eq!(
        answer.get("result").get("position").uint(),
        0,
        "{}",
        raw(&answer)
    );
    let (list, slot) = stack.find(&running).await.unwrap();
    assert_eq!((list, slot.get("status").str()), ("queue", "Downloading"));
    stack.news.set_faults(Faults::default());
    stack.completed(&running).await;
    stack.completed(&waiting).await;
}

#[tokio::test]
async fn a_switch_that_names_no_job_or_no_place_answers_minus_one_and_zero_and_changes_nothing() {
    let serve = start("edit-switch-none").await;
    let first = add_sized(&serve, "first", 100, "").await;
    let second = add_sized(&serve, "second", 100, "").await;
    let before = order(&serve).await;
    for (value, value2) in [
        (STRANGER, first.as_str()),
        (first.as_str(), STRANGER),
        (first.as_str(), first.as_str()),
        (first.as_str(), "0"),
        (first.as_str(), "2"),
        (first.as_str(), "-1"),
        (first.as_str(), "99999999999999999999"),
        ("not-an-id", second.as_str()),
    ] {
        let answer = call(
            &serve,
            &format!("mode=switch&value={value}&value2={value2}"),
        )
        .await;
        assert_eq!(
            (
                answer.get("result").get("position").num(),
                answer.get("result").get("priority").num()
            ),
            (-1.0, 0.0),
            "{value} {value2}: {}",
            raw(&answer)
        );
        assert_eq!(order(&serve).await, before, "{value} {value2}");
    }
    for query in ["mode=switch", "mode=switch&value=a", "mode=switch&value2=b"] {
        assert_refused(&call(&serve, query).await, "expects two parameters");
    }
    assert_nzb_key_is_refused(&serve, &format!("mode=switch&value={second}&value2=0")).await;
    assert_eq!(order(&serve).await, before);
}

fn ids_of(answer: &Json) -> Vec<String> {
    answer
        .get("nzo_ids")
        .arr()
        .iter()
        .map(|id| id.str().to_owned())
        .collect()
}

#[tokio::test]
async fn purge_removes_every_job_of_the_queue_and_says_which_and_an_empty_queue_says_false() {
    let serve = start("edit-purge").await;
    let first = add(&serve, "first", "").await;
    let second = add(&serve, "second", "&priority=1").await;
    let third = add(&serve, "third", "").await;
    let queued = order(&serve).await;
    assert_eq!(queued, [second.clone(), first.clone(), third.clone()]);

    assert_nzb_key_is_refused(&serve, "mode=queue&name=purge").await;
    assert_eq!(
        order(&serve).await,
        queued,
        "the refused key purged nothing"
    );

    let answer = call(&serve, "mode=queue&name=purge").await;
    assert!(answer.get("status").bool(), "{}", raw(&answer));
    assert_eq!(ids_of(&answer), queued);
    assert!(!answer.has("error"), "{}", raw(&answer));
    assert!(order(&serve).await.is_empty());

    let answer = call(&serve, "mode=queue&name=purge").await;
    assert!(!answer.get("status").bool(), "{}", raw(&answer));
    assert!(
        ids_of(&answer).is_empty(),
        "the recorded answer of an empty queue"
    );
    assert!(!answer.has("error"), "{}", raw(&answer));
}

#[tokio::test]
async fn purge_with_a_search_removes_the_jobs_whose_name_has_it_in_any_case() {
    let serve = start("edit-purge-search").await;
    let upper = add(&serve, "Show.S01E01", "").await;
    let lower = add(&serve, "other.show.s01e02", "").await;
    let kept = add(&serve, "Movie.2020", "").await;
    let answer = call(&serve, "mode=queue&name=purge&search=SHOW").await;
    assert_eq!(ids_of(&answer), [upper, lower]);
    assert_eq!(order(&serve).await, [kept]);
    let answer = call(&serve, "mode=queue&name=purge&search=nothing.is.named.so").await;
    assert!(!answer.get("status").bool(), "{}", raw(&answer));
    assert!(ids_of(&answer).is_empty());
    assert_eq!(order(&serve).await.len(), 1);
}

#[tokio::test]
async fn purge_takes_a_job_the_engine_downloads_and_leaves_what_is_in_history() {
    let stack = Stack::start(
        "edit-purge-running",
        Make {
            files: vec![
                ("small.bin", 40_000),
                ("big.bin", 600_000),
                ("other.bin", 40_000),
            ],
            part_size: 20_000,
            ..Make::default()
        },
    )
    .await;
    let done = stack.add_nzb("Done.Job", &stack.nzb_of(0), "").await;
    stack.completed(&done).await;
    // The server holds the last article of big.bin, so the job is still downloading at the purge.
    stack.news.set_faults(Faults {
        hold: [support::last_article(&stack.source, 1)].into(),
        ..Faults::default()
    });
    let running = stack.add_nzb("Running.Job", &stack.nzb_of(1), "").await;
    let waiting = stack
        .add_nzb("Waiting.Job", &stack.nzb_of(2), "&priority=-1")
        .await;
    downloading(&stack, &running).await;

    let answer = stack.call("mode=queue&name=purge").await;
    assert!(answer.get("status").bool(), "{}", raw(&answer));
    assert_eq!(ids_of(&answer), [running.clone(), waiting.clone()]);
    for id in [&running, &waiting] {
        assert!(stack.find(id).await.is_none(), "{id} is gone");
    }
    let (list, kept) = stack.find(&done).await.unwrap();
    assert_eq!((list, kept.get("status").str()), ("history", "Completed"));
    assert!(stack.folder("Done.Job").join("small.bin").exists());
}

/// A news server with `files` that holds the last article of each of `files[held]`, so a job of
/// one of them is still downloading when the test acts on it.
fn held_last(files: &[(&'static str, usize)], held: &[usize]) -> Make {
    let source = support::files_source(files, 20_000);
    Make {
        files: files.to_vec(),
        part_size: 20_000,
        faults: Faults {
            hold: held
                .iter()
                .map(|&file| support::last_article(&source, file))
                .collect(),
            ..Faults::default()
        },
        ..Make::default()
    }
}

/// Waits until the job has fetched part of its download, which is when the engine has a work
/// directory for it, and pauses it, which suspends it with its work kept.
async fn begun_and_paused(stack: &Stack, id: &str) {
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
}

#[tokio::test]
async fn purge_keeps_the_work_directory_of_a_job_unless_it_is_told_to_take_the_files() {
    let stack = Stack::start(
        "edit-purge-files",
        held_last(&[("a.bin", 300_000), ("b.bin", 300_000)], &[0, 1]),
    )
    .await;
    let work_dirs = || std::fs::read_dir(&stack.work).map_or(0, Iterator::count);

    let kept = stack.add_nzb("Kept.Files", &stack.nzb_of(0), "").await;
    begun_and_paused(&stack, &kept).await;
    assert_eq!(
        work_dirs(),
        1,
        "the job has begun, so it has a work directory"
    );
    let answer = stack.call("mode=queue&name=purge").await;
    assert_eq!(ids_of(&answer), [kept]);
    assert_eq!(work_dirs(), 1, "files are kept unless del_files is set");

    let taken = stack.add_nzb("Taken.Files", &stack.nzb_of(1), "").await;
    begun_and_paused(&stack, &taken).await;
    assert_eq!(work_dirs(), 2);
    let answer = stack.call("mode=queue&name=purge&del_files=1").await;
    assert_eq!(ids_of(&answer), [taken]);
    assert_eq!(
        work_dirs(),
        1,
        "the work directory of the purged job is gone"
    );
}
