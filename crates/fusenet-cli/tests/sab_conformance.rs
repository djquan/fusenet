//! The SABnzbd conformance replay of M2 against the running binary: every recorded 4.5.4 request
//! that the mapping answers (`fusenet-server/tests/support/replay.rs` picks them) is sent over
//! HTTP to a real `fusenet serve`, with the recording's keys swapped for the server's own, and
//! each answer is compared with the recording by status, content type and JSON type tree. The
//! only differences allowed are those of `crates/fusenet-server/tests/sab-deviations.toml`, each
//! with its reason. `fusenet-server/tests/sab_conformance.rs` replays the same fixtures through
//! the mapping alone, so a difference that only the router, the handler or the real settings
//! make shows here.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

/// The harness of `fusenet-server/tests/support`, which the server's own tests use.
#[path = "../../fusenet-server/tests/support/kit.rs"]
mod kit;

use std::collections::BTreeMap;
use std::time::Duration;

use fusenet_testserver::{Faults, ServerConfig, TestServer};
use kit::curl::CurlRequest;
use kit::rawhttp;
use kit::replay::{self, FULL, NZB, ROTATED};
use kit::shape::Response;
use support::serve::{Opts, Serve};
use support::{PASSWORD, USER, files_source};

/// What the recording's session had, so that every list that is not empty in a recording is not
/// empty here: one news server, a category besides the default, and a warning.
async fn start(news: &TestServer) -> Serve {
    let config = format!(
        "work_dir = \"~/dl/incomplete\"\n\n[web]\nlisten = \"{{listen}}\"\n\n\
         [downloads]\ncomplete_dir = \"~/dl/complete\"\n\n\
         [[server]]\nname = \"news\"\nhost = \"127.0.0.1\"\nport = {}\ntls = false\n\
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

fn swap_keys(serve: &Serve, text: &str) -> String {
    text.replace(FULL, &serve.key("api_key"))
        .replace(ROTATED, &serve.key("api_key"))
        .replace(NZB, &serve.key("nzb_key"))
}

async fn answer(serve: &Serve, request: &CurlRequest) -> Response {
    let mut request = request.clone();
    request.target = swap_keys(serve, &request.target);
    for (_, value) in &mut request.headers {
        *value = swap_keys(serve, value);
    }
    assert!(
        request.form.is_empty() && !request.has_data,
        "{request:?} has a body"
    );
    let raw = request.to_raw();
    let response = rawhttp::send(serve.addr, &raw).await.unwrap();
    Response {
        status: response.status,
        content_type: response.header("content-type").map(str::to_owned),
        body: response.body,
        body_not_recorded: false,
    }
}

#[tokio::test]
async fn every_m2_fixture_matches_its_recording_or_deviates_on_purpose_through_the_binary() {
    let news = TestServer::start(ServerConfig {
        credentials: Some((USER.into(), PASSWORD.into())),
        faults: Faults::default(),
        ..ServerConfig::new(files_source(&[("a.bin", 1000)], 500))
    })
    .await
    .unwrap();
    let serve = start(&news).await;

    let mut answers = BTreeMap::new();
    for (fixture, request) in replay::selected() {
        answers.insert(fixture.name.clone(), answer(&serve, &request).await);
    }
    let report = replay::judge(&answers);
    report.assert_clean("through the binary");

    // Why the two fixtures the router and the Host check could have changed still deviate: the
    // router answers /sabnzbd/api where 4.5.4 404s, and a request with a key is not checked for
    // its Host (plan, URL dispatch and HP8).
    let deviated: Vec<&str> = report.deviated.iter().map(|(n, _)| n.as_str()).collect();
    for name in ["version_sabnzbd_prefix", "err_hostname_check"] {
        assert!(deviated.contains(&name), "{name} {deviated:?}");
    }
    let prefix = &answers["version_sabnzbd_prefix"];
    assert_eq!(prefix.status, 200);
    assert!(
        String::from_utf8_lossy(&prefix.body).contains("\"version\""),
        "{prefix:?}"
    );
    let hostname = &answers["err_hostname_check"];
    assert_eq!(hostname.status, 200);
    let body = String::from_utf8_lossy(&hostname.body);
    assert!(
        body.starts_with(r#"{"queue":{"version":"4.5.0""#) && body.contains(r#""slots":[]"#),
        "{body}"
    );
}
