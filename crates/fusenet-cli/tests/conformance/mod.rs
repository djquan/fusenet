//! What the replays of the running binary share: a server with what the recordings' session had,
//! and a request sent with the recording's keys, ids and ports swapped for this server's own.
//! `sab_conformance.rs` replays M2 to M9, `sab_conformance_m11.rs` replays Tier 3.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::time::Duration;

use fusenet_testserver::TestServer;

use crate::kit::curl::{CurlRequest, FormPart};
use crate::kit::rawhttp;
use crate::kit::replay::{FULL, NZB, ROTATED};
use crate::kit::shape::Response;
use crate::support::serve::{Opts, Serve};
use crate::support::{PASSWORD, USER};

/// What the recording's session had, so that every list that is not empty in a recording is not
/// empty here: one news server, a category besides the default, a name in the host whitelist and
/// a warning.
pub async fn start(news: &TestServer, downloads: &str) -> Serve {
    start_named(news, downloads, "news").await
}

/// As [`start`], with the news server named `name`.
pub async fn start_named(news: &TestServer, downloads: &str, name: &str) -> Serve {
    let config = format!(
        "work_dir = \"~/dl/incomplete\"\n\n[web]\nlisten = \"{{listen}}\"\nallowed_hosts = [\"box1\"]\n\n\
         [downloads]\ncomplete_dir = \"~/dl/complete\"\n{downloads}\n\
         [[server]]\nname = \"{name}\"\nhost = \"127.0.0.1\"\nport = {}\ntls = false\n\
         username = \"{USER}\"\npassword = \"{PASSWORD}\"\n",
        news.addr().port()
    );
    let serve = Serve::start(
        "sab-conformance",
        Opts {
            config: Some(config),
            ..Opts::default()
        },
    )
    .await;
    // A refused key is written down as a warning row, which `fullstatus` lists.
    let refused = serve.get("/api?mode=queue&apikey=wrong").await;
    assert_eq!(refused.status, 403);
    for _ in 0..100 {
        let key = serve.key("api_key");
        let status = serve
            .get(&format!(
                "/api?mode=fullstatus&skip_dashboard=1&apikey={key}"
            ))
            .await
            .json();
        if !status.get("status").get("warnings").arr().is_empty() {
            return serve;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the refused key was never written down as a warning");
}

/// What a recording says that this run has to say its own way: the keys, the ids of the jobs the
/// recording named, the port of the link server, and the counter of the history.
#[derive(Default)]
pub struct Swaps {
    pub ids: BTreeMap<String, String>,
    pub link_port: Option<u16>,
    pub counter: Option<u64>,
}

pub fn swap(serve: &Serve, swaps: &Swaps, text: &str) -> String {
    let mut text = text
        .replace(FULL, &serve.key("api_key"))
        .replace(ROTATED, &serve.key("api_key"))
        .replace(NZB, &serve.key("nzb_key"));
    for (recorded, actual) in &swaps.ids {
        text = text.replace(&format!("SABnzbd_nzo_{recorded}"), actual);
    }
    if let Some(port) = swaps.link_port {
        text = text
            .replace("127.0.0.1:18091", &format!("127.0.0.1:{port}"))
            .replace("127.0.0.1%3A18091", &format!("127.0.0.1%3A{port}"));
    }
    if let Some(counter) = swaps.counter {
        text = text.replace(
            "last_history_update=24",
            &format!("last_history_update={counter}"),
        );
    }
    text
}

pub async fn answer_with(serve: &Serve, swaps: &Swaps, request: &CurlRequest) -> Response {
    answer_with_files(serve, swaps, request, crate::kit::curl::stand_in_file).await
}

/// As [`answer_with`], with `file` giving the bytes of each file the request uploads.
pub async fn answer_with_files(
    serve: &Serve,
    swaps: &Swaps,
    request: &CurlRequest,
    file: impl Fn(&str) -> Vec<u8>,
) -> Response {
    let mut request = request.clone();
    request.target = swap(serve, swaps, &request.target);
    for (_, value) in &mut request.headers {
        *value = swap(serve, swaps, value);
    }
    for (_, value) in &mut request.urlencoded {
        *value = swap(serve, swaps, value);
    }
    for part in &mut request.form {
        if let FormPart::Text { value, .. } = part {
            *value = swap(serve, swaps, value);
        }
    }
    let raw = request.to_raw_with(file);
    let response = rawhttp::send(serve.addr, &raw).await.unwrap();
    Response {
        status: response.status,
        content_type: response.header("content-type").map(str::to_owned),
        body: response.body,
        body_not_recorded: false,
    }
}

pub async fn answer(serve: &Serve, request: &CurlRequest) -> Response {
    assert!(
        request.form.is_empty() && !request.has_data,
        "{request:?} has a body"
    );
    answer_with(serve, &Swaps::default(), request).await
}
