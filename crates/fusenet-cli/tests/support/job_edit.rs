//! What `serve_job_edit.rs` and `serve_queue_edit.rs` share: a server whose jobs wait, an NZB added
//! to it, the calls that edit the queue, and how an edit's answer and its refusals are read.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::json::Json;
use super::sab::{added, api, nzb, upload};
use super::serve::{Opts, Serve};
use super::stack::{Make, Stack};

pub const STRANGER: &str = "SABnzbd_nzo_nope1234";

/// A news server with one file of 100 kB for each name, in articles of 20 kB.
pub fn news(names: &[&'static str]) -> Make {
    Make {
        files: names.iter().map(|name| (*name, 100_000)).collect(),
        part_size: 20_000,
        ..Make::default()
    }
}

pub async fn downloading(stack: &Stack, id: &str) {
    stack
        .until(id, "downloading", |list, slot| {
            list == "queue" && slot.get("status").str() == "Downloading"
        })
        .await;
}

/// A server with no news server, so that its jobs wait, which is the state every edit acts on.
pub async fn start(name: &str) -> Serve {
    let config = "work_dir = \"~/incomplete\"\n\n[web]\nlisten = \"{listen}\"\n\n\
         [downloads]\ncomplete_dir = \"~/complete\"\n\n\
         [[category]]\nname = \"*\"\npp = 1\npriority = \"low\"\n\n\
         [[category]]\nname = \"tv\"\ndir = \"tv\"\npp = 2\npriority = \"high\"\n\n\
         [[category]]\nname = \"movies\"\ndir = \"films\"\n\n\
         [[category]]\nname = \"docs\"\ndir = \"docs\"\npp = 0\npriority = \"normal\"\n";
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
pub async fn add(serve: &Serve, tag: &str, query: &str) -> String {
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

pub async fn call(serve: &Serve, query: &str) -> Json {
    api(serve, query, &serve.key("api_key")).await
}

pub async fn queue(serve: &Serve) -> Json {
    call(serve, "mode=queue").await
}

pub fn raw(answer: &Json) -> String {
    format!("{answer:?}")
}

/// What `answer` says: `{"status":<done>}` and nothing else, as 4.5.4 answers an edit.
pub fn assert_status(answer: &Json, done: bool) {
    assert_eq!(answer.get("status").bool(), done, "{}", raw(answer));
    assert!(!answer.has("error"), "{}", raw(answer));
}

/// What `answer` says of an edit it refused: `{"status":false,"error":<text>}`.
pub fn assert_refused(answer: &Json, text: &str) {
    assert!(!answer.get("status").bool(), "{}", raw(answer));
    assert_eq!(answer.get("error").str(), text, "{}", raw(answer));
}

/// The 403 an edit gets for the NZB key, which opens only `addfile`, `addurl` and
/// `addlocalfile`, and the proof that it changed nothing.
pub async fn assert_nzb_key_is_refused(serve: &Serve, query: &str) {
    let key = serve.key("nzb_key");
    let response = serve
        .get(&format!("/api?{query}&apikey={key}&output=json"))
        .await;
    assert_eq!(response.status, 403, "{query}: {}", response.text());
    assert!(!response.text().contains(&key));
}
