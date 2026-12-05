//! The edits of the queue and of one job that SABnzbd's Tier 2 adds, through the running binary:
//! `queue` `rename`, `sort`, `purge` and `change_complete_action`, and `switch`, `change_cat`,
//! `change_opts` and `change_script`. The answers are the shapes recorded from 4.5.4
//! (`fixtures/sabnzbd-api/`); what each does is read back through `mode=queue` and
//! `mode=history`, the way an app that made the change reads it.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use fusenet_testserver::Faults;
use support::json::Json;
use support::sab::{added, api, nzb, slot, upload};
use support::serve::{Opts, Serve};
use support::stack::{Make, Stack};

const STRANGER: &str = "SABnzbd_nzo_nope1234";

/// A server with no news server, so that its jobs wait, which is the state every edit acts on.
async fn start(name: &str) -> Serve {
    let config = "work_dir = \"~/incomplete\"\n\n[web]\nlisten = \"{listen}\"\n\n\
         [downloads]\ncomplete_dir = \"~/complete\"\n\n\
         [[category]]\nname = \"tv\"\ndir = \"tv\"\npp = 2\npriority = \"high\"\n\n\
         [[category]]\nname = \"movies\"\ndir = \"films\"\npp = 1\n";
    Serve::start(
        name,
        Opts {
            config: Some(config.to_owned()),
            ..Opts::default()
        },
    )
    .await
}

/// Adds a waiting job and gives its id.
async fn add(serve: &Serve, tag: &str, query: &str) -> String {
    added(
        &upload(
            serve,
            &format!("mode=addfile&nzbname={tag}{query}"),
            &serve.key("nzb_key"),
            &[("name", &format!("{tag}.nzb"), &nzb(tag, None))],
        )
        .await,
    )
}

async fn call(serve: &Serve, query: &str) -> Json {
    api(serve, query, &serve.key("api_key")).await
}

async fn queue(serve: &Serve) -> Json {
    call(serve, "mode=queue").await
}

fn raw(answer: &Json) -> String {
    format!("{answer:?}")
}

/// What `answer` says: `{"status":<done>}` and nothing else, as 4.5.4 answers an edit.
fn assert_status(answer: &Json, done: bool) {
    assert_eq!(answer.get("status").bool(), done, "{}", raw(answer));
    assert!(!answer.has("error"), "{}", raw(answer));
}

/// What `answer` says of an edit it refused: `{"status":false,"error":<text>}`.
fn assert_refused(answer: &Json, text: &str) {
    assert!(!answer.get("status").bool(), "{}", raw(answer));
    assert_eq!(answer.get("error").str(), text, "{}", raw(answer));
}

/// The 403 an edit gets for the NZB key, which opens only `addfile`, `addurl` and
/// `addlocalfile`, and the proof that it changed nothing.
async fn assert_nzb_key_is_refused(serve: &Serve, query: &str) {
    let key = serve.key("nzb_key");
    let response = serve
        .get(&format!("/api?{query}&apikey={key}&output=json"))
        .await;
    assert_eq!(response.status, 403, "{query}: {}", response.text());
    assert!(!response.text().contains(&key));
}

#[tokio::test]
async fn change_opts_sets_the_pp_the_queue_shows_for_each_job_it_finds() {
    let serve = start("edit-opts").await;
    let first = add(&serve, "first", "&pp=3").await;
    let second = add(&serve, "second", "&pp=3").await;
    assert_eq!(
        slot(&queue(&serve).await, &first).get("unpackopts").str(),
        "3"
    );

    let answer = call(&serve, &format!("mode=change_opts&value={first}&value2=1")).await;
    assert_status(&answer, true);
    let listed = queue(&serve).await;
    assert_eq!(slot(&listed, &first).get("unpackopts").str(), "1");
    assert_eq!(slot(&listed, &second).get("unpackopts").str(), "3");

    let answer = call(
        &serve,
        &format!("mode=change_opts&value={first},{STRANGER},{second}&value2=0"),
    )
    .await;
    assert_status(&answer, true);
    let listed = queue(&serve).await;
    for id in [&first, &second] {
        assert_eq!(slot(&listed, id).get("unpackopts").str(), "0");
    }

    let answer = call(&serve, &format!("mode=change_opts&value={first}&value2=9")).await;
    assert_status(&answer, true);
    assert_eq!(
        slot(&queue(&serve).await, &first).get("unpackopts").str(),
        "3",
        "a level past 3 is all of post-processing, as in SABnzbd"
    );
}

#[tokio::test]
async fn change_opts_for_no_job_is_false_and_for_no_pp_is_item_does_not_exist() {
    let serve = start("edit-opts-refused").await;
    let id = add(&serve, "only", "&pp=3").await;
    assert_status(
        &call(
            &serve,
            &format!("mode=change_opts&value={STRANGER}&value2=1"),
        )
        .await,
        false,
    );
    assert_status(
        &call(&serve, "mode=change_opts&value=not-an-id&value2=1").await,
        false,
    );
    for query in [
        format!("mode=change_opts&value={id}"),
        format!("mode=change_opts&value={id}&value2=two"),
        format!("mode=change_opts&value={id}&value2=-1"),
        "mode=change_opts&value2=1".to_owned(),
    ] {
        assert_refused(&call(&serve, &query).await, "item does not exist");
    }
    assert_eq!(slot(&queue(&serve).await, &id).get("unpackopts").str(), "3");
    assert_nzb_key_is_refused(&serve, &format!("mode=change_opts&value={id}&value2=0")).await;
    assert_eq!(slot(&queue(&serve).await, &id).get("unpackopts").str(), "3");
}

#[tokio::test]
async fn change_opts_on_a_job_the_engine_is_downloading_answers_true_and_the_job_finishes() {
    let stack = Stack::start(
        "edit-opts-running",
        Make {
            files: vec![("big.bin", 300_000)],
            part_size: 20_000,
            faults: Faults {
                slow_bytes_per_sec: Some(40_000),
                ..Faults::default()
            },
            ..Make::default()
        },
    )
    .await;
    let id = stack.add("Running.Job").await;
    stack
        .until(&id, "downloading", |list, slot| {
            list == "queue" && slot.get("status").str() == "Downloading"
        })
        .await;
    let answer = stack
        .call(&format!("mode=change_opts&value={id}&value2=0"))
        .await;
    assert_status(&answer, true);
    let (list, found) = stack.find(&id).await.unwrap();
    if list == "queue" {
        assert_eq!(found.get("unpackopts").str(), "0");
    }
    stack.completed(&id).await;
}

#[tokio::test]
async fn change_script_takes_none_and_default_and_says_false_for_a_script_it_does_not_have() {
    let serve = start("edit-script").await;
    let id = add(&serve, "scripted", "").await;
    for script in ["None", "none", "Default", "default"] {
        let answer = call(
            &serve,
            &format!("mode=change_script&value={id}&value2={script}"),
        )
        .await;
        assert_status(&answer, true);
    }
    let answer = call(
        &serve,
        &format!("mode=change_script&value={id}&value2=notify.sh"),
    )
    .await;
    assert_status(&answer, false);
    assert_status(
        &call(
            &serve,
            &format!("mode=change_script&value={STRANGER}&value2=None"),
        )
        .await,
        false,
    );
    assert_eq!(
        slot(&queue(&serve).await, &id).get("script").str(),
        "None",
        "no script is set, because none can be run before M11"
    );
    for query in [
        format!("mode=change_script&value={id}"),
        "mode=change_script&value2=None".to_owned(),
    ] {
        assert_refused(&call(&serve, &query).await, "expects one parameter");
    }
    assert_nzb_key_is_refused(
        &serve,
        &format!("mode=change_script&value={id}&value2=None"),
    )
    .await;
}

#[tokio::test]
async fn a_complete_action_that_sets_nothing_is_true_and_one_that_shuts_down_is_not_implemented() {
    let serve = start("edit-complete-action").await;
    for value in ["none", "", "whatever"] {
        let answer = call(
            &serve,
            &format!("mode=queue&name=change_complete_action&value={value}"),
        )
        .await;
        assert_status(&answer, true);
    }
    for action in [
        "shutdown_pc",
        "hibernate_pc",
        "standby_pc",
        "shutdown_program",
    ] {
        let answer = call(
            &serve,
            &format!("mode=queue&name=change_complete_action&value={action}"),
        )
        .await;
        assert_refused(&answer, "not implemented");
    }
    assert_eq!(
        queue(&serve).await.get("queue").get("finishaction"),
        &Json::Null,
        "no client is told an action is set"
    );
    assert_nzb_key_is_refused(&serve, "mode=queue&name=change_complete_action&value=none").await;
}
