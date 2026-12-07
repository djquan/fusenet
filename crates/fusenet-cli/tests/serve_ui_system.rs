//! The System page through the real binary: what the server is, its disks, what each news server
//! sent, what needs attention, and the warnings with their way to clear them.
//!
//! Run with `cargo test -p fusenet-cli --test serve_ui_system`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::time::{Duration, Instant};

use support::serve::{Req, Resp};
use support::stack::Stack;
use support::ui::{HOSTILE, HOSTILE_ESCAPED, Visit, stack};

async fn system(stack: &Stack, visit: &Visit) -> String {
    let response = stack.serve.send(&visit.get("/system/status")).await;
    assert_eq!(response.status, 200);
    response.text()
}

async fn post(stack: &Stack, visit: &Visit, path: &str) -> Resp {
    stack
        .serve
        .send(
            &Req::post(path)
                .cookie(&visit.session)
                .header("Origin", &format!("http://{}", stack.serve.addr))
                .form(&[("csrf", &visit.token)]),
        )
        .await
}

/// The part of the page that is the section with this id.
fn section<'a>(html: &'a str, id: &str) -> &'a str {
    let marker = format!("<section class=\"panel\" id=\"{id}\">");
    let rest = html.split(&marker).nth(1).unwrap();
    rest.split("</section>").next().unwrap()
}

/// The text of the readout (`<dt>label</dt><dd>text</dd>`) with this label.
fn readout(html: &str, label: &str) -> String {
    let rest = html.split(&format!("<dt>{label}</dt><dd>")).nth(1).unwrap();
    rest.split("</dd>").next().unwrap().to_owned()
}

async fn until_a_warning(stack: &Stack, what: &str) {
    let started = Instant::now();
    while stack.warnings().is_empty() {
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "no warning: {what}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_page_says_what_the_server_is_and_where_its_files_and_disks_are() {
    let stack = stack("system-status", false, "").await;
    let visit = Visit::another(&stack, "/system/status").await;
    let html = system(&stack, &visit).await;
    assert_eq!(readout(&html, "Version"), env!("CARGO_PKG_VERSION"));
    assert_eq!(readout(&html, "Downloader"), "Running");
    assert_eq!(readout(&html, "Queue"), "Running");
    assert!(readout(&html, "Running for").contains(':'), "an uptime");
    let status = section(&html, "status");
    let config = stack.serve.config.display().to_string();
    let data = stack.serve.data_dir().display().to_string();
    assert!(
        status.contains(&format!("<code>{config}</code>")),
        "{status}"
    );
    assert!(status.contains(&format!("<code>{data}</code>")), "{status}");
    assert!(status.contains(&format!("<code>{}</code>", stack.serve.addr)));
    assert_eq!(status.matches("<progress").count(), 2, "both disks");
    assert!(status.contains("free of"));
    assert!(status.contains("Downloads in progress") && status.contains("Finished downloads"));
    assert!(
        status.contains(&format!("<dd>{}</dd>", stack.serve.pid())),
        "the process"
    );
    for tab in ["Status", "Log", "Orphans"] {
        assert!(html.contains(&format!(">{tab}</a>")), "{tab}");
    }
    assert!(
        section(&html, "health").contains("Nothing."),
        "a healthy server has nothing to say: {}",
        section(&html, "health")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn each_news_server_shows_what_it_sent_and_the_articles_it_answered_today() {
    let stack = stack("system-servers", false, "").await;
    let visit = Visit::another(&stack, "/system/status").await;
    let before = section(&system(&stack, &visit).await, "servers").to_owned();
    assert!(
        before.contains("<th scope=\"row\">news <span class=\"hint\">In use</span></th>"),
        "{before}"
    );
    assert!(before.contains("0 of 0"), "{before}");

    let id = stack.add("Counted.Job").await;
    stack.completed(&id).await;
    let bodies = stack.news.stats().total_bodies();
    let after = system(&stack, &visit).await;
    let servers = section(&after, "servers");
    assert!(
        servers.contains(&format!("{bodies} of {bodies}")),
        "{servers}"
    );
    let row = servers.split("<tbody>").nth(1).unwrap();
    let cells: Vec<&str> = row
        .split("<td>")
        .skip(1)
        .map(|c| c.split("</td>").next().unwrap())
        .collect();
    assert_eq!(cells.len(), 5);
    assert!(cells[3] != "0 B", "all time: {cells:?}");
    assert_eq!(
        cells[0], cells[3],
        "the first run's bytes are today's and all of it: {cells:?}"
    );
    assert!(servers.contains("All servers together"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_is_off_or_gone_is_listed_with_what_it_is() {
    let stack = stack("system-server-states", false, "").await;
    let mut text = std::fs::read_to_string(&stack.serve.config).unwrap();
    text.push_str("\n[[server]]\nname = \"spare\"\nhost = \"spare.example\"\nenabled = false\n");
    std::fs::write(&stack.serve.config, &text).unwrap();
    stack.serve.reload().await;
    let visit = Visit::another(&stack, "/system/status").await;
    let html = system(&stack, &visit).await;
    let servers = section(&html, "servers");
    assert!(
        servers.contains(">news <span class=\"hint\">In use<"),
        "{servers}"
    );
    assert!(
        servers.contains(">spare <span class=\"hint\">Turned off<"),
        "{servers}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn what_needs_attention_is_listed_with_where_to_fix_it() {
    let stack = stack("system-health", true, "").await;
    let visit = Visit::another(&stack, "/system/status").await;
    let html = system(&stack, &visit).await;
    let health = section(&html, "health");
    assert!(health.contains("No news server is turned on"), "{health}");
    assert!(health.contains("href=\"/settings/servers\""));
    assert_eq!(
        readout(&html, "Downloader"),
        "Not started: no news server is turned on"
    );

    let mut text = std::fs::read_to_string(&stack.serve.config).unwrap();
    text.push_str(&support::stack::server_table(stack.news.addr().port()));
    std::fs::write(&stack.serve.config, &text).unwrap();
    stack.serve.reload().await;
    let html = system(&stack, &visit).await;
    assert!(section(&html, "health").contains("Nothing."));
    assert_eq!(readout(&html, "Downloader"), "Running");

    let moved = text.replace("~/dl/incomplete", "~/dl/elsewhere");
    std::fs::write(&stack.serve.config, moved).unwrap();
    stack.serve.reload().await;
    let html = system(&stack, &visit).await;
    assert!(
        section(&html, "health").contains("needs a restart"),
        "{html}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn requests_with_forwarded_headers_from_a_peer_that_is_not_trusted_raise_the_proxy_warning() {
    let stack = stack("system-proxy", true, "").await;
    let visit = Visit::another(&stack, "/system/status").await;
    let quiet = system(&stack, &visit).await;
    assert!(
        !section(&quiet, "health").contains("X-Forwarded"),
        "nothing forwarded yet"
    );

    let forwarded = stack
        .serve
        .send(
            &visit
                .get("/queue")
                .header("X-Forwarded-For", "203.0.113.9")
                .header("X-Forwarded-Proto", "https"),
        )
        .await;
    assert_eq!(forwarded.status, 200);
    let html = system(&stack, &visit).await;
    let health = section(&html, "health");
    assert!(health.contains("X-Forwarded-*"), "{health}");
    assert!(health.contains("127.0.0.1"), "it names the peer: {health}");
    assert!(health.contains("trusted proxy"));
    assert!(health.contains("href=\"/settings/security\""));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_trusted_proxy_raises_no_warning() {
    let stack = stack("system-proxy-trusted", true, "").await;
    let text = std::fs::read_to_string(&stack.serve.config)
        .unwrap()
        .replace("[web]\n", "[web]\ntrusted_proxies = [\"127.0.0.1\"]\n");
    std::fs::write(&stack.serve.config, text).unwrap();
    stack.serve.reload().await;
    let visit = Visit::another(&stack, "/system/status").await;
    let forwarded = stack
        .serve
        .send(
            &visit
                .get("/system/status")
                .header("X-Forwarded-For", "203.0.113.9"),
        )
        .await;
    assert_eq!(forwarded.status, 200);
    assert!(!forwarded.text().contains("X-Forwarded-*"));
    assert!(!system(&stack, &visit).await.contains("X-Forwarded-*"));
}

#[tokio::test(flavor = "multi_thread")]
async fn warnings_are_listed_newest_first_as_text_and_clear_removes_them() {
    let (stack, visit) = {
        let stack = stack("system-warnings", false, "").await;
        let visit = Visit::another(&stack, "/system/status").await;
        (stack, visit)
    };
    let empty = system(&stack, &visit).await;
    assert!(section(&empty, "warnings").contains("None."));
    assert!(!empty.contains("Clear warnings"));

    let bad_key = stack
        .serve
        .get("/api?mode=queue&apikey=wrong&output=json")
        .await;
    assert_eq!(bad_key.status, 403);
    until_a_warning(&stack, "a refused key").await;
    stack.call("mode=config&name=speedlimit&value=50").await;
    let started = Instant::now();
    while stack.warnings().len() < 2 {
        assert!(started.elapsed() < support::PATIENCE, "no second warning");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let html = system(&stack, &visit).await;
    let warnings = section(&html, "warnings");
    assert_eq!(warnings.matches("<li>").count(), 2, "{warnings}");
    assert!(warnings.contains(" UTC</time>"), "a time in UTC");
    assert!(warnings.contains("Clear warnings"));
    let first = warnings.find("settings").unwrap();
    let second = warnings.find("auth").unwrap();
    assert!(first < second, "the newest is first: {warnings}");

    let cleared = post(&stack, &visit, "/system/warnings/clear").await;
    assert_eq!(cleared.status, 303);
    assert!(
        cleared
            .header("location")
            .unwrap()
            .ends_with("/system/status")
    );
    assert!(stack.warnings().is_empty());
    assert!(section(&system(&stack, &visit).await, "warnings").contains("None."));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_warning_with_a_hostile_file_name_is_text() {
    let stack = stack("system-hostile-warning", false, "").await;
    let visit = Visit::another(&stack, "/system/status").await;
    let watch = stack.serve.scratch.root.join("watch");
    std::fs::create_dir_all(&watch).unwrap();
    std::fs::write(watch.join(format!("{HOSTILE}.nzb")), "this is not an NZB").unwrap();
    let saved = stack
        .serve
        .send(&visit.htmx(&stack, "/settings/downloads/save").form(&[
            ("watch_dir", watch.to_str().unwrap()),
            ("default_pp", "3"),
            ("no_dupes", "off"),
            ("retention", "all"),
            ("work_dir", "~/dl/incomplete"),
        ]))
        .await;
    assert_eq!(saved.status, 200, "{}", saved.text());
    until_a_warning(&stack, "the watched file").await;
    let html = system(&stack, &visit).await;
    assert!(!html.contains("<img"), "a file name is text");
    assert!(
        html.contains(HOSTILE_ESCAPED),
        "{}",
        section(&html, "warnings")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_changed_outside_is_found_on_the_system_page_and_reload_takes_it_up() {
    let stack = stack("system-reload", false, "").await;
    let visit = Visit::another(&stack, "/system/status").await;
    assert!(!system(&stack, &visit).await.contains("Reload config"));
    let mut text = std::fs::read_to_string(&stack.serve.config).unwrap();
    text.push_str("\n# by hand\n");
    std::fs::write(&stack.serve.config, &text).unwrap();
    let html = system(&stack, &visit).await;
    assert!(section(&html, "health").contains("Reload config"), "{html}");
    assert!(
        html.contains("action=\"/settings/reload\"") || html.contains("action=\"/system/reload\"")
    );
    let reloaded = post(&stack, &visit, "/system/reload").await;
    assert_eq!(reloaded.status, 303);
    assert!(!system(&stack, &visit).await.contains("Reload config"));
}
