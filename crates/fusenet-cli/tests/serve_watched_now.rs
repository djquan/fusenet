//! `watched_now` through the running binary: the watched folder is looked at now, by the rule that
//! a file is taken only once it has been unchanged for a whole second, and the answer does not wait
//! for the look. The poll is the plan's 5 s here, so a file that is added within a few seconds of
//! the ask was added by the ask: the poll alone needs a look to see the file and another, 5 s
//! later, to find it unchanged.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use fusenet_server::watch;
use rusqlite::Connection;
use support::json::Json;
use support::stack::{Make, Stack};

const FILES: [(&str, usize); 1] = [("alpha.bin", 60_000)];

/// A folder that exists before the server starts, as a watched folder does, and goes with the
/// test.
struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

async fn start(name: &str, watching: bool) -> (Stack, PathBuf, Folder) {
    let watch = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("watched-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&watch);
    std::fs::create_dir_all(&watch).unwrap();
    let downloads = if watching {
        format!("watch_dir = \"{}\"\n", watch.display())
    } else {
        String::new()
    };
    let stack = Stack::start(
        name,
        Make {
            files: FILES.to_vec(),
            part_size: 20_000,
            downloads,
            ..Make::default()
        },
    )
    .await;
    (stack, watch.clone(), Folder(watch))
}

fn status_true(answer: &Json) {
    assert!(answer.get("status").bool(), "{answer:?}");
    assert!(
        !answer.has("error"),
        "`{{\"status\":true}}` is the whole answer: {answer:?}"
    );
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// The names of the jobs, as `mode=queue` and `mode=history` list them.
async fn jobs(stack: &Stack) -> Vec<String> {
    let queue = stack.call("mode=queue").await;
    let history = stack.call("mode=history&limit=0").await;
    let mut names: Vec<String> = queue
        .get("queue")
        .get("slots")
        .arr()
        .iter()
        .map(|slot| slot.get("filename").str().to_owned())
        .collect();
    names.extend(
        history
            .get("history")
            .get("slots")
            .arr()
            .iter()
            .map(|slot| slot.get("name").str().to_owned()),
    );
    names
}

async fn until(what: &str, stack: &Stack, check: impl Fn(&[String]) -> bool) {
    let started = Instant::now();
    loop {
        if check(&jobs(stack).await) {
            return;
        }
        assert!(
            started.elapsed() < support::PATIENCE,
            "{what}: {:?}",
            jobs(stack).await
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn warnings(stack: &Stack) -> Vec<(String, String)> {
    let conn = Connection::open(stack.serve.data_dir().join("fusenet.db")).unwrap();
    let mut statement = conn
        .prepare("SELECT kind, text FROM warning WHERE kind = 'watch' ORDER BY id")
        .unwrap();
    statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn watched_now_adds_a_file_that_was_just_dropped_in_a_few_seconds_and_answers_at_once() {
    let (stack, watch, _folder) = start("watched-now-drop", true).await;
    let written = Instant::now();
    std::fs::write(watch.join("Dropped.Now.nzb"), stack.nzb.as_bytes()).unwrap();

    let asked = Instant::now();
    status_true(&stack.call("mode=watched_now").await);
    // timing: an answer that waited for the looks would take their 1 s settle; this one is a
    // request's milliseconds.
    assert!(
        asked.elapsed() < watch::SETTLE,
        "the answer waited for the look: {:?}",
        asked.elapsed()
    );
    until("the file becomes a job", &stack, |jobs| {
        jobs.iter().any(|name| name == "Dropped.Now")
    })
    .await;
    // timing: the server's own 5 s polls cannot take a file sooner than 5 s after it is written
    // (one poll sees it, and the next takes it if it is unchanged); the looks asked for take it
    // a second after the call.
    assert!(
        written.elapsed() < watch::POLL,
        "the file was taken by a poll, not by the look asked for: {:?}",
        written.elapsed()
    );
    until("the file is moved", &stack, |_| {
        !watch.join("Dropped.Now.nzb").exists()
    })
    .await;
    assert_eq!(names(&watch), ["added"]);
    assert!(warnings(&stack).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn watched_now_does_not_make_a_job_of_a_file_that_is_still_being_written() {
    let (stack, watch, _folder) = start("watched-now-growing", true).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let bytes = stack.nzb.clone().into_bytes();
    let path = watch.join("Growing.nzb");
    // A copy that adds a piece every 150 ms for about 3 s, with a look asked for every 400 ms.
    let writer = {
        let path = path.clone();
        std::thread::spawn(move || {
            let chunk = bytes.len().div_ceil(20);
            for piece in bytes.chunks(chunk) {
                let mut file = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&path)
                    .unwrap();
                file.write_all(piece).unwrap();
                drop(file);
                std::thread::sleep(Duration::from_millis(150));
            }
        })
    };
    while !writer.is_finished() {
        status_true(&stack.call("mode=watched_now").await);
        assert!(
            jobs(&stack).await.is_empty(),
            "a file that is being written was taken"
        );
        tokio::time::sleep(Duration::from_millis(400)).await;
    }
    writer.join().unwrap();
    assert!(
        warnings(&stack).is_empty(),
        "half a file was read: {:?}",
        warnings(&stack)
    );

    status_true(&stack.call("mode=watched_now").await);
    until("the whole file becomes a job", &stack, |jobs| {
        jobs.iter().any(|name| name == "Growing")
    })
    .await;
    assert!(warnings(&stack).is_empty(), "{:?}", warnings(&stack));
}

#[tokio::test(flavor = "multi_thread")]
async fn watched_now_with_no_watched_folder_answers_true_and_does_nothing() {
    let (stack, watch, _folder) = start("watched-now-none", false).await;
    std::fs::write(watch.join("Unwatched.nzb"), stack.nzb.as_bytes()).unwrap();
    status_true(&stack.call("mode=watched_now").await);
    tokio::time::sleep(Duration::from_millis(1_800)).await;
    assert!(jobs(&stack).await.is_empty());
    assert!(watch.join("Unwatched.nzb").exists());
    assert!(warnings(&stack).is_empty());
    status_true(&stack.call("mode=watched_now&value=x&name=y").await);
}

#[tokio::test(flavor = "multi_thread")]
async fn watched_now_is_the_full_keys_and_in_xml_is_the_result_of_the_json() {
    let (stack, watch, _folder) = start("watched-now-keys", true).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    std::fs::write(watch.join("Refused.nzb"), stack.nzb.as_bytes()).unwrap();
    let key = stack.serve.key("nzb_key");
    let response = stack
        .serve
        .get(&format!("/api?mode=watched_now&apikey={key}&output=json"))
        .await;
    assert_eq!(response.status, 403);
    tokio::time::sleep(Duration::from_millis(1_800)).await;
    assert!(
        jobs(&stack).await.is_empty(),
        "a refused key asked for nothing"
    );

    let response = stack
        .serve
        .get(&format!(
            "/api?mode=watched_now&apikey={}&output=xml",
            stack.key()
        ))
        .await;
    assert_eq!(response.status, 200);
    assert_eq!(
        response.text(),
        "<?xml version=\"1.0\" encoding=\"UTF-8\" ?>\n<result><status>True</status>\n</result>\n\n"
    );
}
