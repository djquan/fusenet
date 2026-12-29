//! The queue and history actions of SABnzbd's Tier 1 through the running binary: pause and
//! resume of the whole queue and of one job, delete, priority, and the history delete with
//! `del_files` and `archive`. The server has no news server, so the jobs wait, which is the state
//! that all of these act on. The answers are the shapes recorded from 4.5.4
//! (`fixtures/sabnzbd-api/queue_*`, `pause_*`, `resume_*`, `history_delete_*`).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::time::{Duration, Instant};

use support::json::Json;
use support::origin::{Origin, Page};
use support::sab::{added, api, nzb, slot, upload, urlencode};
use support::serve::{Opts, Req, Serve};

async fn start(name: &str) -> Serve {
    let config = "work_dir = \"~/incomplete\"\n\n[web]\nlisten = \"{listen}\"\n\n\
         [downloads]\ncomplete_dir = \"~/complete\"\naddurl_allowed_hosts = [\"127.0.0.1\"]\n\n\
         [[category]]\nname = \"tv\"\ndir = \"tv\"\n";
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
            &format!("mode=addfile&cat=tv{query}"),
            &serve.key("nzb_key"),
            &[("name", &format!("{tag}.nzb"), &nzb(tag, None))],
        )
        .await,
    )
}

async fn queue(serve: &Serve) -> Json {
    api(serve, "mode=queue", &serve.key("api_key")).await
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

async fn act(serve: &Serve, query: &str) -> Json {
    api(serve, query, &serve.key("api_key")).await
}

fn raw(answer: &Json) -> String {
    format!("{answer:?}")
}

fn ids(answer: &Json) -> Vec<String> {
    answer
        .get("nzo_ids")
        .arr()
        .iter()
        .map(|id| id.str().to_owned())
        .collect()
}

#[tokio::test]
async fn pausing_the_whole_queue_is_status_true_and_the_header_and_a_restart_follow_it() {
    let mut serve = start("control-pause-all").await;
    let id = add(&serve, "alpha", "").await;
    for mode in ["pause", "pause"] {
        let answer = act(&serve, &format!("mode={mode}")).await;
        assert!(answer.get("status").bool(), "{}", raw(&answer));
        assert!(!answer.has("error"), "{}", raw(&answer));
    }
    let paused = queue(&serve).await;
    assert!(paused.get("queue").get("paused").bool());
    assert!(
        !paused.get("queue").get("paused_all").bool(),
        "4.5.4 says false after mode=pause (fixtures/sabnzbd-api/queue_empty.body)"
    );
    assert_eq!(paused.get("queue").get("status").str(), "Paused");
    assert_eq!(
        slot(&paused, &id).get("status").str(),
        "Queued",
        "a pause of the queue leaves the job as it was"
    );
    serve.kill().await;
    serve.restart().await;
    assert!(
        queue(&serve).await.get("queue").get("paused").bool(),
        "the pause is the user's and survives a restart"
    );
    let answer = act(&serve, "mode=resume").await;
    assert!(answer.get("status").bool(), "{}", raw(&answer));
    let running = queue(&serve).await;
    assert!(!running.get("queue").get("paused").bool());
    assert_eq!(running.get("queue").get("status").str(), "Idle");
}

#[tokio::test]
async fn one_job_is_paused_and_resumed_by_id_and_a_stranger_is_echoed() {
    let serve = start("control-pause-one").await;
    let first = add(&serve, "first", "").await;
    let second = add(&serve, "second", "").await;
    let stranger = "SABnzbd_nzo_nope";

    let answer = act(
        &serve,
        &format!("mode=queue&name=pause&value={first},{stranger}"),
    )
    .await;
    assert!(answer.get("status").bool(), "{}", raw(&answer));
    assert_eq!(ids(&answer), [first.as_str(), stranger]);
    let listed = queue(&serve).await;
    assert_eq!(slot(&listed, &first).get("status").str(), "Paused");
    assert_eq!(slot(&listed, &second).get("status").str(), "Queued");
    assert!(
        !listed.get("queue").get("paused").bool(),
        "a job's own pause is not the queue's"
    );

    let answer = act(&serve, &format!("mode=queue&name=resume&value={first}")).await;
    assert_eq!(ids(&answer), [first.as_str()]);
    assert_eq!(
        slot(&queue(&serve).await, &first).get("status").str(),
        "Queued"
    );

    let answer = act(&serve, &format!("mode=queue&name=resume&value={stranger}")).await;
    assert!(answer.get("status").bool(), "{}", raw(&answer));
    assert_eq!(ids(&answer), [stranger]);
}

#[tokio::test]
async fn a_selection_given_high_priority_rolls_back_and_reports_the_last_position() {
    priority_selection("control-selection-high", 1).await;
}

#[tokio::test]
async fn a_selection_paused_by_priority_rolls_back_and_reports_the_last_position() {
    priority_selection("control-selection-pause", -2).await;
}

async fn priority_selection(name: &str, number: i64) {
    let serve = start(name).await;
    let a = add(&serve, "a", "").await;
    let b = add(&serve, "b", "").await;
    let c = add(&serve, "c", "").await;
    let db = rusqlite::Connection::open(serve.data_dir().join("fusenet.db")).unwrap();
    db.execute_batch(&format!(
        "CREATE TRIGGER reject_second BEFORE UPDATE ON job
        WHEN OLD.nzo_id = '{b}' AND (OLD.paused <> NEW.paused OR OLD.priority <> NEW.priority)
        BEGIN SELECT RAISE(ABORT, 'cannot save job'); END;"
    ))
    .unwrap();
    let missing = "SABnzbd_nzo_00000000";
    let query = format!("mode=queue&name=priority&value={c},{missing},{b},{c}&value2={number}");
    let request = format!("/api?{query}&output=json&apikey={}", serve.key("api_key"));
    assert_eq!(serve.get(&request).await.status, 500);
    let current = queue(&serve).await;
    for id in [&b, &c] {
        assert_eq!(slot(&current, id).get("priority").str(), "Normal");
        assert_eq!(slot(&current, id).get("status").str(), "Queued");
    }
    db.execute_batch("DROP TRIGGER reject_second").unwrap();
    let result = act(&serve, &query).await;
    if number == -2 {
        assert_eq!(result.get("position").num(), 2.0);
        let changed = queue(&serve).await;
        for id in [&b, &c] {
            assert_eq!(slot(&changed, id).get("status").str(), "Paused");
        }
    } else {
        assert_eq!(result.get("position").num(), 0.0);
        assert_eq!(order(&serve).await, [c, b, a.clone()]);
    }
    let unknown = format!("mode=queue&name=priority&value={a},{missing}&value2={number}");
    assert_eq!(act(&serve, &unknown).await.get("position").num(), -1.0);
}

#[tokio::test]
async fn a_priority_puts_the_job_first_or_last_among_its_own_and_says_the_place_it_took() {
    let serve = start("control-priority").await;
    let a = add(&serve, "a", "").await;
    let b = add(&serve, "b", "").await;
    let c = add(&serve, "c", "").await;
    assert_eq!(order(&serve).await, [a.clone(), b.clone(), c.clone()]);

    let answer = act(
        &serve,
        &format!("mode=queue&name=priority&value={c}&value2=2"),
    )
    .await;
    assert_eq!(answer.get("position").num(), 0.0, "{}", raw(&answer));
    assert_eq!(order(&serve).await, [c.clone(), a.clone(), b.clone()]);
    let listed = queue(&serve).await;
    assert_eq!(slot(&listed, &c).get("priority").str(), "Force");

    let answer = act(
        &serve,
        &format!("mode=queue&name=priority&value={a}&value2=1"),
    )
    .await;
    assert_eq!(answer.get("position").num(), 1.0, "{}", raw(&answer));
    assert_eq!(order(&serve).await, [c.clone(), a.clone(), b.clone()]);
    assert_eq!(slot(&queue(&serve).await, &a).get("priority").str(), "High");

    let answer = act(
        &serve,
        &format!("mode=queue&name=priority&value={b}&value2=-1"),
    )
    .await;
    assert_eq!(answer.get("position").num(), 2.0, "{}", raw(&answer));
    assert_eq!(slot(&queue(&serve).await, &b).get("priority").str(), "Low");

    let answer = act(
        &serve,
        "mode=queue&name=priority&value=SABnzbd_nzo_nope&value2=1",
    )
    .await;
    assert_eq!(answer.get("position").num(), -1.0, "{}", raw(&answer));

    let answer = act(
        &serve,
        &format!("mode=queue&name=priority&value={a}&value2=high"),
    )
    .await;
    assert_eq!(
        raw(&answer),
        raw(&Json::parse(
            r#"{"status":false,"error":"expects integer value"}"#
        ))
    );
    let answer = act(&serve, &format!("mode=queue&name=priority&value={a}")).await;
    assert_eq!(
        raw(&answer),
        raw(&Json::parse(
            r#"{"status":false,"error":"expects two parameters"}"#
        ))
    );
}

#[tokio::test]
async fn a_queue_delete_removes_what_it_names_and_says_which_and_a_stranger_removes_nothing() {
    let serve = start("control-delete").await;
    let a = add(&serve, "a", "").await;
    let b = add(&serve, "b", "").await;
    let c = add(&serve, "c", "").await;
    let d = add(&serve, "d", "").await;

    let answer = act(&serve, &format!("mode=queue&name=delete&value={a}")).await;
    assert!(answer.get("status").bool(), "{}", raw(&answer));
    assert_eq!(ids(&answer), [a.as_str()]);
    assert_eq!(order(&serve).await, [b.clone(), c.clone(), d.clone()]);

    let answer = act(
        &serve,
        &format!("mode=queue&name=delete&value={b},SABnzbd_nzo_nope,{c}&del_files=1"),
    )
    .await;
    assert!(answer.get("status").bool(), "{}", raw(&answer));
    assert_eq!(ids(&answer), [b.as_str(), c.as_str()]);
    assert_eq!(order(&serve).await, std::slice::from_ref(&d));

    let answer = act(
        &serve,
        "mode=queue&name=delete&value=SABnzbd_nzo_nope&del_files=1",
    )
    .await;
    assert_eq!(
        raw(&answer),
        raw(&Json::parse(r#"{"status":false,"nzo_ids":[]}"#))
    );
    let answer = act(&serve, "mode=queue&name=delete").await;
    assert_eq!(
        raw(&answer),
        raw(&Json::parse(
            r#"{"status":false,"error":"expects one parameter"}"#
        ))
    );
    assert_eq!(order(&serve).await, std::slice::from_ref(&d));
}

/// A job that is Failed in history with no news server: its link was refused at once.
async fn failed_job(serve: &Serve, origin: &Origin, tag: &str) -> String {
    origin.set(&format!("/{tag}.nzb"), Page::status(404));
    let query = format!(
        "mode=addurl&name={}&apikey={}&output=json",
        urlencode(&origin.url(&format!("/{tag}.nzb"))),
        serve.key("nzb_key")
    );
    let response = serve.send(&Req::post(&format!("/api?{query}"))).await;
    let id = added(&response.json());
    let started = Instant::now();
    loop {
        let history = act(serve, "mode=history&archive=0").await;
        let listed = history
            .get("history")
            .get("slots")
            .arr()
            .iter()
            .any(|slot| slot.get("nzo_id").str() == id);
        if listed {
            return id;
        }
        assert!(started.elapsed() < Duration::from_secs(20), "{tag}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn history_ids(serve: &Serve, query: &str) -> Vec<String> {
    act(serve, &format!("mode=history&{query}"))
        .await
        .get("history")
        .get("slots")
        .arr()
        .iter()
        .map(|slot| slot.get("nzo_id").str().to_owned())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_history_delete_archives_by_default_and_deletes_for_good_with_archive_zero() {
    let origin = Origin::start().await;
    let serve = start("control-history").await;
    let kept = failed_job(&serve, &origin, "kept").await;
    let hidden = failed_job(&serve, &origin, "hidden").await;
    let gone = failed_job(&serve, &origin, "gone").await;
    let also = failed_job(&serve, &origin, "also").await;
    assert_eq!(history_ids(&serve, "").await.len(), 4);

    let answer = act(&serve, &format!("mode=history&name=delete&value={hidden}")).await;
    assert_eq!(raw(&answer), raw(&Json::parse(r#"{"status":true}"#)));
    assert!(!history_ids(&serve, "").await.contains(&hidden));
    assert_eq!(
        history_ids(&serve, "archive=1").await,
        std::slice::from_ref(&hidden),
        "no archive parameter archives"
    );

    let answer = act(
        &serve,
        &format!("mode=history&name=delete&value={gone}&archive=0"),
    )
    .await;
    assert_eq!(raw(&answer), raw(&Json::parse(r#"{"status":true}"#)));
    assert!(!history_ids(&serve, "").await.contains(&gone));
    assert_eq!(
        history_ids(&serve, "archive=1").await,
        std::slice::from_ref(&hidden)
    );

    let answer = act(
        &serve,
        &format!("mode=history&name=delete&value=SABnzbd_nzo_nope,{also}&archive=1&del_files=1"),
    )
    .await;
    assert_eq!(
        raw(&answer),
        raw(&Json::parse(r#"{"status":true}"#)),
        "a stranger in the list is not an error"
    );
    let mut archived = history_ids(&serve, "archive=1").await;
    archived.sort();
    let mut wanted = [hidden.clone(), also];
    wanted.sort();
    assert_eq!(archived, wanted);
    assert_eq!(history_ids(&serve, "").await, [kept]);

    let answer = act(&serve, "mode=history&name=delete").await;
    assert_eq!(
        raw(&answer),
        raw(&Json::parse(
            r#"{"status":false,"error":"expects one parameter"}"#
        ))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_full_key_may_change_the_queue() {
    let serve = start("control-keys").await;
    let id = add(&serve, "keyed", "").await;
    for query in [
        "mode=pause".to_owned(),
        "mode=resume".to_owned(),
        format!("mode=queue&name=pause&value={id}"),
        format!("mode=queue&name=delete&value={id}"),
        format!("mode=queue&name=priority&value={id}&value2=2"),
        format!("mode=history&name=delete&value={id}"),
    ] {
        for (label, key) in [
            ("no key", String::new()),
            ("the nzb key", serve.key("nzb_key")),
        ] {
            let response = serve
                .get(&format!("/api?{query}&apikey={key}&output=json"))
                .await;
            assert_eq!(response.status, 403, "{query} with {label}");
        }
    }
    assert_eq!(order(&serve).await, std::slice::from_ref(&id));
    assert!(!queue(&serve).await.get("queue").get("paused").bool());
}
