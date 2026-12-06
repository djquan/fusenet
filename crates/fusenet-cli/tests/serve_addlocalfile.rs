//! `mode=addlocalfile` through the running binary (M9, plan HP12 and S-B15): an NZB that is a file
//! on the server's disk is added with the full key, from under `[downloads] local_roots` only,
//! and every path that may not be read gets one answer that says nothing of why or of the path.
//!
//! Run with `cargo test -p fusenet-cli --test cli serve_addlocalfile::`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use rusqlite::Connection;
use support::json::Json;
use support::sab::{added, api, nzb, slot, urlencode};
use support::serve::{Opts, Req, Resp, Serve};
use support::stack::{Make, Stack};
use support::{Scratch, tree_hashes};

/// The one answer to every path that may not be read: SABnzbd's own words for a path that is not
/// there.
const REFUSED: &str = r#"{"status":false,"error":"file does not exist"}"#;

/// The folder `local_roots` names and, beside it, folders it does not: `in/` is the root, `in2/`
/// a sibling whose name starts with the root's, `out/` is elsewhere.
struct Folders {
    scratch: Scratch,
}

impl Folders {
    fn new(name: &str) -> Self {
        let scratch = Scratch::new(name);
        for sub in ["in", "in2", "out"] {
            std::fs::create_dir_all(scratch.root.join(sub)).unwrap();
        }
        Self { scratch }
    }

    fn root(&self) -> PathBuf {
        self.scratch.root.join("in")
    }

    fn dir(&self, name: &str) -> PathBuf {
        self.scratch.root.join(name)
    }

    fn roots(&self) -> String {
        format!("local_roots = [{:?}]\n", self.root().display().to_string())
    }

    fn put(&self, relative: &str, bytes: &[u8]) -> PathBuf {
        let path = self.scratch.root.join(relative);
        std::fs::write(&path, bytes).unwrap();
        path
    }
}

/// A server with no news server, two categories, and `extra` lines in `[downloads]`.
async fn start(name: &str, extra: &str) -> Serve {
    let config = format!(
        "work_dir = \"~/incomplete\"\n\n[web]\nlisten = \"{{listen}}\"\n\n\
         [downloads]\ncomplete_dir = \"~/complete\"\n{extra}\n\
         [[category]]\nname = \"tv\"\ndir = \"tv\"\n\n[[category]]\nname = \"movies\"\ndir = \"movies\"\n"
    );
    Serve::start(
        name,
        Opts {
            config: Some(config),
            ..Opts::default()
        },
    )
    .await
}

fn request(path: &Path, key: &str, extra: &str) -> String {
    format!(
        "/api?mode=addlocalfile&name={}&apikey={key}&output=json{extra}",
        urlencode(&path.display().to_string())
    )
}

async fn add(serve: &Serve, path: &Path, extra: &str) -> Resp {
    serve
        .get(&request(path, &serve.key("api_key"), extra))
        .await
}

/// What a client can see of an answer, without the headers that differ by the second.
fn seen(response: &Resp) -> (u16, Option<String>, String) {
    (
        response.status,
        response.header("content-type").map(str::to_owned),
        response.text(),
    )
}

fn warnings(serve: &Serve) -> Vec<(String, String)> {
    let conn = Connection::open(serve.data_dir().join("fusenet.db")).unwrap();
    let mut statement = conn
        .prepare("SELECT kind, text FROM warning ORDER BY id")
        .unwrap();
    statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn jobs(serve: &Serve) -> i64 {
    let conn = Connection::open(serve.data_dir().join("fusenet.db")).unwrap();
    conn.query_row("SELECT count(*) FROM job", [], |row| row.get(0))
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_local_nzb_is_downloaded_to_completion_and_the_file_is_left_where_it_was() {
    let folders = Folders::new("addlocal-e2e");
    let stack = Stack::start(
        "addlocal-e2e",
        Make {
            files: vec![("alpha.bin", 150_000), ("beta.bin", 60_000)],
            part_size: 20_000,
            downloads: folders.roots(),
            ..Make::default()
        },
    )
    .await;
    let path = folders.put("in/Show.S01E01.720p.nzb", stack.nzb.as_bytes());
    let before = std::fs::metadata(&path).unwrap().modified().unwrap();

    let answer = stack
        .call(&format!(
            "mode=addlocalfile&name={}&cat=tv",
            urlencode(&path.display().to_string())
        ))
        .await;
    let id = added(&answer);
    let slot = stack.completed(&id).await;
    assert_eq!(slot.get("name").str(), "Show.S01E01.720p");
    let expected: std::collections::BTreeMap<String, String> = [("alpha.bin", 0), ("beta.bin", 1)]
        .into_iter()
        .map(|(name, file)| {
            (
                name.to_owned(),
                support::hex(&stack.source.expected_sha256(file).unwrap()),
            )
        })
        .collect();
    assert_eq!(
        tree_hashes(&stack.folder("Show.S01E01.720p")),
        expected,
        "what the news server sent is what was downloaded"
    );
    assert!(stack.news.stats().body_bytes > 0);

    assert_eq!(std::fs::read(&path).unwrap(), stack.nzb.as_bytes());
    assert_eq!(
        std::fs::metadata(&path).unwrap().modified().unwrap(),
        before,
        "the caller's file was neither moved nor touched"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn nzbname_category_priority_pp_and_password_are_what_the_client_said() {
    let folders = Folders::new("addlocal-params");
    let serve = start("addlocal-params", &folders.roots()).await;
    let path = folders.put("in/File.Name.nzb", &nzb("params", Some("Title")));
    let answer = add(
        &serve,
        &path,
        "&nzbname=Given.Name%20%7B%7Bs3cret%7D%7D&cat=MOVIES&priority=1&pp=1&password=hunter2",
    )
    .await;
    assert_eq!(answer.status, 200, "{}", answer.text());
    let id = added(&answer.json());
    let queue = api(&serve, "mode=queue", &serve.key("api_key")).await;
    let slot = slot(&queue, &id);
    assert_eq!(slot.get("filename").str(), "Given.Name");
    assert_eq!(slot.get("cat").str(), "movies");
    assert_eq!(slot.get("priority").str(), "High");
    assert_eq!(slot.get("unpackopts").str(), "1");
    assert_eq!(slot.get("password").str(), "hunter2");

    let plain = add(&serve, &path, "").await;
    let plain = added(&plain.json());
    let queue = api(&serve, "mode=queue", &serve.key("api_key")).await;
    assert_eq!(
        self::slot(&queue, &plain).get("filename").str(),
        "File.Name",
        "without nzbname the job is named for the file"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_full_key_adds_a_local_file_and_the_nzb_key_does_not() {
    let folders = Folders::new("addlocal-keys");
    let serve = start("addlocal-keys", &folders.roots()).await;
    let path = folders.put("in/a.nzb", &nzb("keys", None));
    for (key, body) in [
        (serve.key("nzb_key"), "API Key Incorrect"),
        (serve.key("feed_key"), "API Key Incorrect"),
        ("wrong".to_owned(), "API Key Incorrect"),
        (String::new(), "API Key Required"),
    ] {
        let response = serve.get(&request(&path, &key, "")).await;
        assert_eq!(
            (response.status, response.text().as_str()),
            (403, body),
            "key {key:?}"
        );
        assert_eq!(
            response.header("content-type"),
            Some("text/html;charset=utf-8")
        );
    }
    let missing = serve
        .get(&format!(
            "/api?mode=addlocalfile&name={}&output=json",
            urlencode(&path.display().to_string())
        ))
        .await;
    assert_eq!(
        (missing.status, missing.text().as_str()),
        (403, "API Key Required")
    );
    assert_eq!(jobs(&serve), 0, "no refused request added a job");

    let by_header = serve
        .send(
            &Req::get(&format!(
                "/api?mode=addlocalfile&name={}&output=json",
                urlencode(&path.display().to_string())
            ))
            .header("X-Api-Key", &serve.key("api_key")),
        )
        .await;
    assert_eq!(by_header.status, 200);
    added(&by_header.json());
    assert_eq!(jobs(&serve), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn no_name_is_one_parameter_too_few_and_a_file_that_is_no_nzb_answers_false_with_no_ids() {
    let folders = Folders::new("addlocal-shapes");
    let serve = start("addlocal-shapes", &folders.roots()).await;
    let key = serve.key("api_key");
    for query in ["mode=addlocalfile", "mode=addlocalfile&name="] {
        let answer = api(&serve, query, &key).await;
        assert_eq!(*answer.get("status"), Json::Bool(false), "{query}");
        assert_eq!(
            answer.get("error").str(),
            "expects one parameter",
            "{query}"
        );
    }
    for (name, bytes) in [
        ("junk.nzb", b"box1\n".to_vec()),
        ("empty.nzb", Vec::new()),
        ("notes.txt", b"just text".to_vec()),
    ] {
        let path = folders.put(&format!("in/{name}"), &bytes);
        let answer = add(&serve, &path, "").await;
        assert_eq!(
            seen(&answer),
            (
                200,
                Some("application/json;charset=UTF-8".to_owned()),
                r#"{"status":false,"nzo_ids":[]}"#.to_owned()
            ),
            "{name}"
        );
    }
    assert_eq!(jobs(&serve), 0);
    assert_eq!(
        std::fs::read(folders.root().join("junk.nzb")).unwrap(),
        b"box1\n"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_link_under_the_root_is_followed_only_to_a_file_under_it() {
    let folders = Folders::new("addlocal-links");
    let serve = start("addlocal-links", &folders.roots()).await;
    let real = folders.put("in/Real.Name.nzb", &nzb("real", None));
    let outside = folders.put("out/Secret.nzb", &nzb("secret", None));
    let stays = folders.root().join("Stays.nzb");
    symlink(&real, &stays).unwrap();
    let leaves = folders.root().join("Leaves.nzb");
    symlink(&outside, &leaves).unwrap();

    let id = added(&add(&serve, &stays, "").await.json());
    let queue = api(&serve, "mode=queue", &serve.key("api_key")).await;
    assert_eq!(
        slot(&queue, &id).get("filename").str(),
        "Stays",
        "the name is the one asked for, the file is where the link ends"
    );
    let refused = add(&serve, &leaves, "").await;
    assert_eq!(refused.text(), REFUSED);
    assert_eq!(jobs(&serve), 1);
}

/// Everything that is not a regular file under the root answers alike: the bytes, the status and
/// the content type, with nothing in them, in the log or in a warning of the path. A request for
/// a FIFO returns, and the file the root does hold still adds.
#[tokio::test(flavor = "multi_thread")]
async fn every_refusal_is_the_same_answer_and_neither_the_answer_nor_the_log_names_the_path() {
    let folders = Folders::new("addlocal-refusals");
    let serve = start("addlocal-refusals", &folders.roots()).await;
    let valid = nzb("canary", None);
    let secret = folders.put("out/zz-canary-secret.nzb", &valid);
    folders.put("in2/zz-canary-sibling.nzb", &valid);
    let link = folders.root().join("zz-canary-link.nzb");
    symlink(&secret, &link).unwrap();
    let directory = folders.root().join("zz-canary-dir");
    std::fs::create_dir(&directory).unwrap();
    let fifo = folders.root().join("zz-canary-fifo.nzb");
    assert!(
        Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success()
    );
    let escape = format!("{}/../out/zz-canary-secret.nzb", folders.root().display());
    let sibling = format!("{}/zz-canary-sibling.nzb", folders.dir("in2").display());
    let cases: Vec<(&str, String)> = vec![
        ("outside the root", secret.display().to_string()),
        ("a sibling named like the root", sibling),
        ("a link that leaves", link.display().to_string()),
        ("a dotdot that leaves", escape),
        (
            "missing",
            format!("{}/zz-canary-missing.nzb", folders.root().display()),
        ),
        ("a directory", directory.display().to_string()),
        ("a FIFO", fifo.display().to_string()),
        ("relative", "zz-canary-relative.nzb".to_owned()),
        ("a device", "/dev/null".to_owned()),
        ("a file of /proc", "/proc/self/environ".to_owned()),
        ("the root itself", folders.root().display().to_string()),
    ];
    let key = serve.key("api_key");
    for (what, path) in &cases {
        let query = format!(
            "/api?mode=addlocalfile&name={}&apikey={key}&output=json",
            urlencode(path)
        );
        let response = serve.get(&query).await;
        assert_eq!(
            seen(&response),
            (
                200,
                Some("application/json;charset=UTF-8".to_owned()),
                REFUSED.to_owned()
            ),
            "{what}"
        );
    }
    let raw_nul = serve
        .get(&format!(
            "/api?mode=addlocalfile&name={}%2Fa%00.nzb&apikey={key}&output=json",
            urlencode(&folders.root().display().to_string())
        ))
        .await;
    assert_eq!(raw_nul.text(), REFUSED, "a real NUL byte in the name");
    assert_eq!(jobs(&serve), 0, "no refusal added a job");

    let good = folders.put("in/zz-canary-good.nzb", &valid);
    added(&add(&serve, &good, "").await.json());

    let started = Instant::now();
    let rows = loop {
        let rows = warnings(&serve);
        if !rows.is_empty() {
            break rows;
        }
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "no warning row of a refusal"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(rows.len(), 1, "one row a minute for one address: {rows:?}");
    assert!(rows[0].1.contains("addlocalfile"), "{rows:?}");
    let everything = format!(
        "{rows:?}\n{}\n{}\n{}",
        serve.log(),
        serve.stdout_text(),
        serve.stderr_text()
    );
    assert!(
        !everything.contains("canary"),
        "a refusal named a path: {everything}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn without_local_roots_every_path_is_refused_with_the_same_answer() {
    let folders = Folders::new("addlocal-no-roots");
    let serve = start("addlocal-no-roots", "").await;
    let path = folders.put("in/a.nzb", &nzb("no-roots", None));
    let refused = add(&serve, &path, "").await;
    assert_eq!(
        seen(&refused),
        (
            200,
            Some("application/json;charset=UTF-8".to_owned()),
            REFUSED.to_owned()
        )
    );
    let missing = add(&serve, &folders.root().join("missing.nzb"), "").await;
    assert_eq!(seen(&missing), seen(&refused), "present or not");
    assert_eq!(jobs(&serve), 0);
}

/// The directory a request names is a real folder and then a link to `out/`, over and over, with
/// real renames, while requests for a file in it run. Each request that adds a job must have
/// read the file under the root: the outside file is the same kind of NZB with another size, and
/// no job may have it.
#[tokio::test(flavor = "multi_thread")]
async fn a_folder_swapped_for_a_link_under_the_requests_never_adds_the_outside_file() {
    const REQUESTS: u64 = 300;
    const SWAPS: u64 = 300;
    let folders = Folders::new("addlocal-race");
    let serve = start("addlocal-race", &folders.roots()).await;
    let inside = nzb("inside", None);
    let outside = {
        let text = String::from_utf8(nzb("outside", None)).unwrap();
        text.replace("bytes=\"1000\"", "bytes=\"700000\"")
            .replace("bytes=\"500\"", "bytes=\"700000\"")
            .into_bytes()
    };
    std::fs::create_dir_all(folders.root().join("swap")).unwrap();
    folders.put("in/swap/x.nzb", &inside);
    folders.put("out/x.nzb", &outside);

    // What each file's job looks like in the queue, from control adds that no swap touches.
    let key = serve.key("api_key");
    let control_in = folders.put("in/control-in.nzb", &inside);
    let control_out = folders.put("in/control-out.nzb", &outside);
    let inside_id = added(&add(&serve, &control_in, "").await.json());
    let outside_id = added(&add(&serve, &control_out, "").await.json());
    let queue = api(&serve, "mode=queue&limit=0", &key).await;
    let inside_size = slot(&queue, &inside_id).get("size").str().to_owned();
    let outside_size = slot(&queue, &outside_id).get("size").str().to_owned();
    assert_ne!(
        inside_size, outside_size,
        "the two files must be told apart"
    );

    let stop = Arc::new(AtomicBool::new(false));
    let swaps = Arc::new(AtomicU64::new(0));
    let swapper = {
        let (stop, swaps) = (Arc::clone(&stop), Arc::clone(&swaps));
        let (real, parked) = (folders.root().join("swap"), folders.root().join("parked"));
        let out = folders.dir("out");
        std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                std::fs::rename(&real, &parked).unwrap();
                symlink(&out, &real).unwrap();
                std::fs::remove_file(&real).unwrap();
                std::fs::rename(&parked, &real).unwrap();
                swaps.fetch_add(1, Ordering::Relaxed);
            }
        })
    };
    let target = folders.root().join("swap/x.nzb");
    let (mut sent, mut taken) = (0u64, 0u64);
    let started = Instant::now();
    while sent < REQUESTS || swaps.load(Ordering::Relaxed) < SWAPS {
        assert!(
            started.elapsed() < Duration::from_secs(120),
            "{sent} requests"
        );
        let response = add(&serve, &target, &format!("&nzbname=Race{sent}")).await;
        sent += 1;
        match response.text().as_str() {
            REFUSED => {}
            _ => {
                added(&response.json());
                taken += 1;
            }
        }
    }
    stop.store(true, Ordering::Relaxed);
    swapper.join().unwrap();

    assert!(taken > 0, "no request found the file: nothing was tested");
    let queue = api(&serve, "mode=queue&limit=0", &key).await;
    let sizes: Vec<&str> = queue
        .get("queue")
        .get("slots")
        .arr()
        .iter()
        .map(|slot| slot.get("size").str())
        .collect();
    assert_eq!(sizes.len() as u64, taken + 2);
    assert_eq!(
        sizes.iter().filter(|size| **size == outside_size).count(),
        1,
        "only the control job has the outside file's size: {sizes:?}"
    );
}
