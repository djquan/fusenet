//! `shutdown`, `restart` and `restart_repair` against the running binary. Each answers
//! `{"status":true}` on the wire, whole, and then the process stops the way SIGTERM stops it:
//! the clean-exit flag is written, the job that was downloading stays `active` for the next
//! start, and the exit code is 0 for `shutdown` and 75 for the two restarts, which is the code a
//! supervisor that restarts on failure acts on.
//!
//! The stop is one stop: a second request while it runs is answered and changes nothing, the
//! first one's way stands, and a SIGTERM during it exits at once as a second signal does.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::path::Path;
use std::time::{Duration, Instant};

use fusenet_testserver::Faults;
use rusqlite::Connection;
use support::json::Json;
use support::serve::{Opts, Req, Resp, Serve, config_text, connect, parse};
use support::stack::{Make, Stack};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const DONE: &str = r#"{"status":true}"#;
const DONE_XML: &str =
    "<?xml version=\"1.0\" encoding=\"UTF-8\" ?>\n<result><status>True</status>\n</result>\n\n";

/// The code a supervisor is told to restart on: `EX_TEMPFAIL` of sysexits.
const RESTART: i32 = 75;

fn meta(dir: &Path, key: &str) -> Option<Vec<u8>> {
    let conn = Connection::open(dir.join("fusenet.db")).unwrap();
    conn.query_row("SELECT value FROM meta WHERE key = ?1", [key], |row| {
        row.get(0)
    })
    .ok()
}

fn phase(dir: &Path, nzo_id: &str) -> String {
    let conn = Connection::open(dir.join("fusenet.db")).unwrap();
    conn.query_row("SELECT phase FROM job WHERE nzo_id = ?1", [nzo_id], |row| {
        row.get(0)
    })
    .unwrap()
}

/// 20 kB a second on each of four connections, so that 400 kB takes about five seconds.
fn slow() -> Make {
    Make {
        files: vec![("big.bin", 400_000)],
        part_size: 20_000,
        faults: Faults {
            slow_bytes_per_sec: Some(20_000),
            ..Faults::default()
        },
        ..Make::default()
    }
}

fn fetched_some(list: &str, slot: &Json) -> bool {
    list == "queue"
        && slot.get("status").str() == "Downloading"
        && slot.get("mbleft").str().parse::<f64>().unwrap()
            < 0.9 * slot.get("mb").str().parse::<f64>().unwrap()
}

/// What was said on the wire: the whole answer, which must be as long as it says it is.
fn assert_whole(response: &Resp, body: &str, content_type: &str) {
    assert_eq!(response.status, 200, "{}", response.text());
    assert_eq!(response.text(), body);
    assert_eq!(response.header("content-type"), Some(content_type));
    assert_eq!(
        response.header("content-length"),
        Some(body.len().to_string().as_str()),
        "the answer says how long it is"
    );
}

async fn ask(serve: &Serve, query: &str) -> Resp {
    let key = serve.key("api_key");
    serve
        .send(&Req::get(&format!("/api?{query}&apikey={key}")))
        .await
}

async fn the_job_that_was_downloading_is_kept_and_finished(mode: &str, code: i32, said: &str) {
    let mut stack = Stack::start(&format!("process-{mode}"), slow()).await;
    let id = stack.add("Big").await;
    stack.until(&id, "downloading", fetched_some).await;
    let data = stack.serve.data_dir();
    assert_eq!(meta(&data, "clean_exit"), Some(b"0".to_vec()), "running");

    let response = ask(&stack.serve, &format!("mode={mode}")).await;
    assert_whole(&response, DONE, "application/json;charset=UTF-8");
    let status = stack.serve.exit_status().await;
    assert_eq!(status.code(), Some(code), "the exit code of {mode}");

    assert_eq!(
        meta(&data, "clean_exit"),
        Some(b"1".to_vec()),
        "a stop that was asked for is a clean one"
    );
    assert_eq!(
        phase(&data, &id),
        "active",
        "the job the stop interrupted is not held or failed"
    );
    assert!(
        stack.serve.log().contains(said),
        "{said:?} is not in the log:\n{}",
        stack.serve.log()
    );
    assert!(
        std::net::TcpStream::connect(stack.serve.addr).is_err(),
        "the listener is closed"
    );

    stack.news.set_faults(Faults::default());
    stack.serve.restart().await;
    assert!(
        !stack.serve.log().contains("did not stop cleanly"),
        "{}",
        stack.serve.log()
    );
    let slot = stack.completed(&id).await;
    assert_eq!(slot.get("nzo_id").str(), id.as_str());
    let hash = support::sha256_file(&stack.folder("Big").join("big.bin"));
    assert_eq!(hash, stack.source.expected_sha256(0).unwrap());
    assert_eq!(stack.serve.stop().await.code(), Some(0));
}

#[tokio::test(flavor = "multi_thread")]
async fn shutdown_answers_whole_and_stops_with_0_and_the_job_that_was_downloading_finishes_after_a_start()
 {
    the_job_that_was_downloading_is_kept_and_finished(
        "shutdown",
        0,
        "the SABnzbd API asked for a shutdown",
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn restart_answers_whole_and_stops_with_75_and_the_job_that_was_downloading_finishes_after_a_start()
 {
    the_job_that_was_downloading_is_kept_and_finished(
        "restart",
        RESTART,
        "the SABnzbd API asked for a restart",
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn restart_repair_is_a_restart_that_says_so_and_the_start_after_it_finds_the_job_without_a_repair_step()
 {
    the_job_that_was_downloading_is_kept_and_finished(
        "restart_repair",
        RESTART,
        "the SABnzbd API asked for a restart with a repair of the queue",
    )
    .await;
}

#[tokio::test]
async fn in_xml_each_answers_the_document_of_report_and_the_process_still_stops() {
    let mut serve = Serve::start(
        "process-xml",
        Opts {
            config: Some(config_text("")),
            ..Opts::default()
        },
    )
    .await;
    // Twice over, because an answer that the exit overtakes shows as a short read now and then.
    for round in 0..2 {
        for (mode, code) in [
            ("shutdown", 0),
            ("restart", RESTART),
            ("restart_repair", RESTART),
        ] {
            let response = ask(&serve, &format!("mode={mode}&output=xml")).await;
            assert_whole(&response, DONE_XML, "text/xml;charset=utf-8");
            let status = serve.exit_status().await;
            assert_eq!(status.code(), Some(code), "{mode}, round {round}");
            serve.restart().await;
        }
    }
    assert_eq!(serve.stop().await.code(), Some(0));
}

#[tokio::test]
async fn the_nzb_key_the_feed_key_a_wrong_key_and_none_stop_nothing() {
    let mut serve = Serve::start(
        "process-refused",
        Opts {
            config: Some(config_text("")),
            ..Opts::default()
        },
    )
    .await;
    let nzb = serve.key("nzb_key");
    let feed = serve.key("feed_key");
    for mode in ["shutdown", "restart", "restart_repair"] {
        for (what, key, text) in [
            ("no key", String::new(), "API Key Required"),
            ("a wrong key", "wrong".to_owned(), "API Key Incorrect"),
            ("the NZB key", nzb.clone(), "API Key Incorrect"),
            ("the feed key", feed.clone(), "API Key Incorrect"),
        ] {
            let response = serve.get(&format!("/api?mode={mode}&apikey={key}")).await;
            assert_eq!(response.status, 403, "{mode} with {what}");
            assert_eq!(response.text(), text, "{mode} with {what}");
        }
    }
    let alive = serve.get("/ping").await;
    assert_eq!(alive.status, 200, "the server is still there");
    assert_eq!(
        meta(&serve.data_dir(), "clean_exit"),
        Some(b"0".to_vec()),
        "and still running"
    );
    assert_eq!(serve.stop().await.code(), Some(0));
}

/// A request that is in flight and stays so: the head of a form post and the first bytes of its
/// body. It holds the stop open for the grace the accept loop gives a request, until it is
/// finished with [`Hanging::finish`] or the grace ends.
struct Hanging {
    stream: tokio::net::TcpStream,
    rest: String,
}

async fn hang(serve: &Serve, form: String) -> Hanging {
    let mut stream = connect(serve.addr, None).await;
    let head = format!(
        "POST /api HTTP/1.1\r\nHost: {}\r\nContent-Type: application/x-www-form-urlencoded\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n",
        serve.addr,
        form.len()
    );
    stream.write_all(head.as_bytes()).await.unwrap();
    stream.write_all(&form.as_bytes()[..6]).await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    Hanging {
        stream,
        rest: form[6..].to_owned(),
    }
}

impl Hanging {
    /// Sends the rest of the body and reads the answer to its end.
    async fn finish(mut self) -> Resp {
        self.stream.write_all(self.rest.as_bytes()).await.unwrap();
        let mut raw = Vec::new();
        tokio::time::timeout(Duration::from_secs(20), self.stream.read_to_end(&mut raw))
            .await
            .expect("the answer did not end")
            .ok();
        parse(&raw)
    }
}

fn alive(serve: &Serve) {
    serve.signal("0");
}

#[tokio::test]
async fn a_second_stop_during_the_first_is_answered_changes_nothing_and_the_first_ones_way_stands()
{
    let mut serve = Serve::start(
        "process-two",
        Opts {
            config: Some(config_text("")),
            ..Opts::default()
        },
    )
    .await;
    let key = serve.key("api_key");
    let second = hang(&serve, format!("mode=shutdown&apikey={key}&output=json")).await;

    let first = ask(&serve, "mode=restart").await;
    assert_whole(&first, DONE, "application/json;charset=UTF-8");
    tokio::time::sleep(Duration::from_millis(200)).await;
    alive(&serve);

    let answered = second.finish().await;
    assert_whole(&answered, DONE, "application/json;charset=UTF-8");
    let status = serve.exit_status().await;
    assert_eq!(
        status.code(),
        Some(RESTART),
        "the shutdown that came second did not turn the restart into a shutdown"
    );
    assert_eq!(meta(&serve.data_dir(), "clean_exit"), Some(b"1".to_vec()));
    let log = serve.log();
    assert_eq!(
        log.matches("stopping").count(),
        1,
        "one stop, not two:\n{log}"
    );
}

#[tokio::test]
async fn a_sigterm_during_a_requested_stop_exits_at_once_and_a_request_that_hangs_does_not_hold_it()
{
    let mut serve = Serve::start(
        "process-sigterm",
        Opts {
            config: Some(config_text("")),
            ..Opts::default()
        },
    )
    .await;
    let key = serve.key("api_key");
    let hanging = hang(&serve, format!("mode=queue&apikey={key}&output=json")).await;

    let response = ask(&serve, "mode=shutdown").await;
    assert_whole(&response, DONE, "application/json;charset=UTF-8");
    tokio::time::sleep(Duration::from_millis(200)).await;
    alive(&serve);

    serve.signal("TERM");
    let status = serve.exit_status().await;
    // A stop that waited out the grace ends cleanly with 0 and sets the flag, as the next test
    // shows: 143 and no flag are an exit that did not wait.
    assert_eq!(status.code(), Some(143), "a second signal exits at once");
    assert_eq!(
        meta(&serve.data_dir(), "clean_exit"),
        Some(b"0".to_vec()),
        "a forced exit is not a clean one"
    );
    drop(hanging);
}

#[tokio::test]
async fn a_request_that_never_ends_holds_a_requested_stop_for_the_grace_and_no_longer() {
    let mut serve = Serve::start(
        "process-grace",
        Opts {
            config: Some(config_text("")),
            ..Opts::default()
        },
    )
    .await;
    let key = serve.key("api_key");
    let hanging = hang(&serve, format!("mode=queue&apikey={key}&output=json")).await;

    let asked = Instant::now();
    let response = ask(&serve, "mode=shutdown").await;
    assert_whole(&response, DONE, "application/json;charset=UTF-8");
    // The request never ends, so a stop that waited for it would not exit at all.
    let status = serve.exit_status().await;
    assert_eq!(status.code(), Some(0));
    let took = asked.elapsed();
    // timing: the stop's own 3 s grace sets this floor, counted from before the request.
    assert!(
        took >= Duration::from_secs(3),
        "the stop waited the 3 s grace: {took:?}"
    );
    assert_eq!(meta(&serve.data_dir(), "clean_exit"), Some(b"1".to_vec()));
    drop(hanging);
}
