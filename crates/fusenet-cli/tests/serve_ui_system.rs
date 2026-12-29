//! The System page through the real binary: what the server is, its disks, what each news server
//! sent, what needs attention, and the warnings with their way to clear them.
//!
//! Run with `cargo test -p fusenet-cli --test serve_ui_system`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::time::{Duration, Instant};

use crate::serve_orphans::{dirs, orphan, orphan_of, stack as orphan_stack};
use fusenet_testserver::{ErrorReply, IndexerFaults};
use support::fleet::{Fleet, Spec};
use support::sab::{added, nzb as bogus_nzb, upload, urlencode};
use support::serve::{Opts, Req, Resp, Serve, config_text, fusenet};
use support::stack::Stack;
use support::ui::{HOSTILE, HOSTILE_ESCAPED, PASSWORD as UI_PASSWORD, Visit, set_password, stack};
use support::{PASSWORD as NEWS_PASSWORD, USER};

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

/// The number beside the heading of a list: an empty one shows its count and nothing else.
fn count_of(html: &str, id: &str) -> String {
    support::markup::unescape(
        section(html, id)
            .split("<span class=\"count\">")
            .nth(1)
            .unwrap_or_else(|| panic!("{id} has no count"))
            .split("</span>")
            .next()
            .unwrap(),
    )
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
    let broken = |path: &str| path.replace('/', "/<wbr>");
    assert!(
        status.contains(&format!("<code>{}</code>", broken(&config))),
        "a path breaks after a slash and nowhere else: {status}"
    );
    assert!(
        status.contains(&format!("<code>{}</code>", broken(&data))),
        "{status}"
    );
    assert!(status.contains(&format!("<code>{}</code>", stack.serve.addr)));
    assert_eq!(status.matches("<progress").count(), 2, "both disks");
    assert!(status.contains("free of"));
    assert!(status.contains("Downloads in progress") && status.contains("Finished downloads"));
    for tab in ["Status", "Log", "Orphans"] {
        assert!(html.contains(&format!(">{tab}</a>")), "{tab}");
    }
    assert!(
        count_of(&html, "health") == "0",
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
        before.contains("<th scope=\"row\">news <span class=\"hint\">On</span></th>"),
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
        .split("<td ")
        .skip(1)
        .map(|c| c.split_once('>').unwrap().1.split("</td>").next().unwrap())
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
        servers.contains(">news <span class=\"hint\">On<"),
        "{servers}"
    );
    assert!(
        servers.contains(">spare <span class=\"hint\">Off<"),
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
    assert!(count_of(&html, "health") == "0");
    assert_eq!(readout(&html, "Downloader"), "Running");

    let moved = text.replace("~/dl/incomplete", "~/dl/elsewhere");
    std::fs::write(&stack.serve.config, moved).unwrap();
    stack.serve.reload().await;
    let html = system(&stack, &visit).await;
    let health = section(&html, "health");
    assert!(
        health.contains("The folder for downloads in progress changes to ")
            && health.contains("/dl/elsewhere after a restart."),
        "{health}"
    );
    assert!(
        health.contains("action=\"/system/restart\"") && health.contains(">Restart now</button>"),
        "System has the button too: {health}"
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
    assert!(count_of(&empty, "warnings") == "0");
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
    assert_eq!(count_of(&html, "warnings"), "2");
    assert_eq!(warnings.matches("<li>").count(), 2, "{warnings}");
    assert!(
        warnings.contains("data-ts=\""),
        "a time the page turns to the visitor's own"
    );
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
    assert!(count_of(&system(&stack, &visit).await, "warnings") == "0");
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

/// A stack whose news server holds each job half way, so that a job paused and deleted with its
/// files kept leaves a real orphan, with a password and a visit to the Orphans page.
async fn orphans_stack(name: &str, files: usize) -> (Stack, Visit) {
    let stack = orphan_stack(name, files).await;
    set_password(&stack);
    let visit = Visit::another(&stack, "/system/orphans").await;
    (stack, visit)
}

async fn orphans_page(stack: &Stack, visit: &Visit) -> String {
    let response = stack.serve.send(&visit.get("/system/orphans")).await;
    assert_eq!(response.status, 200);
    response.text()
}

/// The page's markup with the places a path may break taken out, so a path can be looked for.
fn unbroken(html: &str) -> String {
    html.replace("<wbr>", "")
}

async fn until_running(stack: &Stack, id: &str) {
    stack
        .until(id, "downloading", |list, slot| {
            list == "queue" && slot.get("status").str() == "Downloading"
        })
        .await;
}

/// What a button of the Orphans page sends through htmx.
async fn press(stack: &Stack, visit: &Visit, path: &str) -> Resp {
    stack.serve.send(&visit.htmx(stack, path).form(&[])).await
}

fn notice_of(response: &Resp) -> (String, String) {
    let header = response.header("hx-trigger").unwrap_or_default();
    let json = support::json::Json::parse(header);
    let notice = json.get("notice");
    (
        notice.get("kind").str().to_owned(),
        notice.get("text").str().to_owned(),
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn the_orphans_page_lists_the_folder_no_job_owns_and_not_the_one_a_job_is_using() {
    let (stack, visit) = orphans_stack("ui-orphans-list", 2).await;
    let html = orphans_page(&stack, &visit).await;
    assert!(
        html.contains("href=\"/system/orphans\" aria-current=\"page\""),
        "its tab is the current one"
    );
    assert!(!html.contains("not built yet"));
    assert!(
        section(&html, "orphans").contains(">0 leftover folders</h2>"),
        "{}",
        section(&html, "orphans")
    );

    let left = orphan(&stack, "Left.Behind", 0).await;
    let running = stack.add_nzb("Still.Here", &stack.nzb_of(1), "").await;
    until_running(&stack, &running).await;
    assert_eq!(dirs(&stack).len(), 2, "one orphan and one job's folder");

    let html = orphans_page(&stack, &visit).await;
    let list = section(&html, "orphans");
    let text = unbroken(list);
    let folder = stack.work.join(&left).display().to_string();
    assert!(text.contains(&folder), "its folder: {text}");
    assert_eq!(list.matches("<li class=\"item").count(), 1, "{list}");
    assert!(list.contains("a.bin"), "named by its NZB: {list}");
    assert!(list.contains("<dt>Size</dt>"), "{list}");
    assert!(list.contains("<dt>Last written</dt>"), "{list}");
    assert!(
        list.contains("data-ts="),
        "a time the page writes in local time: {list}"
    );
    assert!(
        list.contains("hx-confirm=\"Delete a.bin?"),
        "the dialog names the item: {list}"
    );
    assert!(
        text.contains(&format!("{folder} and the")),
        "and the folder it removes: {text}"
    );
    assert!(
        !list.contains("Delete all"),
        "one folder needs no Delete all: {list}"
    );
    let other = dirs(&stack).into_iter().find(|name| *name != left).unwrap();
    assert!(
        !text.contains(&other),
        "the folder of the job that runs is not listed: {text}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn delete_removes_one_orphan_and_says_so_and_a_folder_a_job_owns_is_refused() {
    let (stack, visit) = orphans_stack("ui-orphans-delete", 2).await;
    let left = orphan(&stack, "Left.Behind", 0).await;
    let running = stack.add_nzb("Still.Here", &stack.nzb_of(1), "").await;
    until_running(&stack, &running).await;
    let owned = dirs(&stack).into_iter().find(|name| *name != left).unwrap();

    let refused = press(&stack, &visit, &format!("/system/orphans/{owned}/delete")).await;
    assert_eq!(refused.status, 200, "{}", refused.text());
    let (kind, text) = notice_of(&refused);
    assert_eq!(kind, "error", "{text}");
    assert!(text.contains("belongs to a job"), "{text}");
    assert!(
        dirs(&stack).contains(&owned),
        "a job's folder is never deleted"
    );

    let gone = press(&stack, &visit, &format!("/system/orphans/{left}/delete")).await;
    assert_eq!(gone.status, 200, "{}", gone.text());
    let (kind, text) = notice_of(&gone);
    assert_eq!(kind, "ok", "{text}");
    assert!(text.contains("Deleted a.bin"), "{text}");
    assert!(!dirs(&stack).contains(&left), "the orphan's folder is gone");
    assert!(dirs(&stack).contains(&owned));
    let list = gone.text();
    assert!(
        list.contains("id=\"orphans\"") && list.contains(">0 leftover folders</h2>"),
        "the answer is the list, with nothing left: {list}"
    );
    assert!(!list.contains("<nav"), "a piece of the page, not the page");

    let again = press(&stack, &visit, &format!("/system/orphans/{left}/delete")).await;
    assert_eq!(
        notice_of(&again).0,
        "error",
        "an orphan that is gone is said"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plain_form_deletes_too_and_goes_back_to_the_page() {
    let (stack, visit) = orphans_stack("ui-orphans-plain", 1).await;
    let left = orphan(&stack, "Left.Behind", 0).await;
    let answer = stack
        .serve
        .send(
            &Req::post(&format!("/system/orphans/{left}/delete"))
                .cookie(&visit.session)
                .header("Origin", &format!("http://{}", stack.serve.addr))
                .form(&[("csrf", &visit.token)]),
        )
        .await;
    assert_eq!(answer.status, 303);
    assert!(
        answer
            .header("location")
            .unwrap()
            .ends_with("/system/orphans")
    );
    assert!(!dirs(&stack).contains(&left));
}

#[tokio::test(flavor = "multi_thread")]
async fn delete_all_removes_every_orphan_and_no_folder_of_a_job() {
    let (stack, visit) = orphans_stack("ui-orphans-all", 3).await;
    let first = orphan(&stack, "First.Left", 0).await;
    let second = orphan(&stack, "Second.Left", 1).await;
    let running = stack.add_nzb("Still.Here", &stack.nzb_of(2), "").await;
    until_running(&stack, &running).await;
    let owned = dirs(&stack)
        .into_iter()
        .find(|name| *name != first && *name != second)
        .unwrap();

    let html = orphans_page(&stack, &visit).await;
    let list = section(&html, "orphans");
    assert_eq!(list.matches("<li class=\"item").count(), 2, "{list}");
    assert!(
        list.contains("hx-confirm=\"Delete all 2 leftover folders?"),
        "the count is in the question: {list}"
    );

    let answer = press(&stack, &visit, "/system/orphans/delete-all").await;
    assert_eq!(answer.status, 200, "{}", answer.text());
    let (kind, text) = notice_of(&answer);
    assert_eq!((kind.as_str(), text.as_str()), ("ok", "Deleted 2 folders."));
    let left = dirs(&stack);
    assert!(
        !left.contains(&first) && !left.contains(&second),
        "{left:?}"
    );
    assert!(left.contains(&owned), "the job's folder stays: {left:?}");
    assert!(answer.text().contains(">0 leftover folders</h2>"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_post_without_the_token_or_from_another_site_deletes_nothing() {
    let (stack, visit) = orphans_stack("ui-orphans-gate", 1).await;
    let left = orphan(&stack, "Left.Behind", 0).await;
    let origin = format!("http://{}", stack.serve.addr);
    for path in [
        format!("/system/orphans/{left}/delete"),
        "/system/orphans/delete-all".to_owned(),
    ] {
        let no_token = Req::post(&path)
            .cookie(&visit.session)
            .header("Origin", &origin)
            .form(&[]);
        assert_eq!(stack.serve.send(&no_token).await.status, 403, "{path}");
        let elsewhere = Req::post(&path)
            .cookie(&visit.session)
            .header("Origin", "http://evil.example")
            .form(&[("csrf", &visit.token)]);
        assert_eq!(stack.serve.send(&elsewhere).await.status, 403, "{path}");
        let signed_out = Req::post(&path)
            .header("Origin", &origin)
            .form(&[("csrf", &visit.token)]);
        assert_ne!(stack.serve.send(&signed_out).await.status, 200, "{path}");
    }
    assert!(dirs(&stack).contains(&left), "nothing was deleted");
    for path in [
        "/system/orphans/not-an-id/delete",
        "/system/orphans/..%2f..%2fetc/delete",
        "/system/orphans/delete",
    ] {
        assert_eq!(press(&stack, &visit, path).await.status, 404, "{path}");
    }
    assert!(dirs(&stack).contains(&left));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_name_of_an_orphan_comes_from_its_nzb_and_is_text() {
    let (stack, visit) = orphans_stack("ui-orphans-hostile", 1).await;
    let title = HOSTILE.replace('<', "&lt;").replace('>', "&gt;");
    let nzb = String::from_utf8(stack.nzb_of(0)).unwrap().replace(
        "<nzb xmlns=\"http://www.newzbin.com/DTD/2003/nzb\">\n",
        &format!(
            "<nzb xmlns=\"http://www.newzbin.com/DTD/2003/nzb\">\n<head><meta type=\"title\">{title}</meta></head>\n"
        ),
    );
    orphan_of(&stack, "Titled", nzb.as_bytes()).await;
    let html = orphans_page(&stack, &visit).await;
    assert!(!html.contains("<img"), "a name is text");
    assert!(
        section(&html, "orphans").contains(HOSTILE_ESCAPED),
        "{}",
        section(&html, "orphans")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn with_no_news_server_the_page_says_it_cannot_tell() {
    let stack = stack("ui-orphans-no-engine", true, "").await;
    let visit = Visit::another(&stack, "/system/orphans").await;
    let html = orphans_page(&stack, &visit).await;
    let list = section(&html, "orphans");
    assert!(list.contains("not running"), "{list}");
    assert!(list.contains("href=\"/settings/servers\""), "{list}");
}

async fn log_page(serve: &Serve, session: &str) -> Resp {
    serve.send(&Req::get("/system/log").cookie(session)).await
}

async fn sign_in(serve: &Serve) -> String {
    let attempt = Req::post("/login")
        .header("Origin", &format!("http://{}", serve.addr))
        .form(&[("password", UI_PASSWORD)]);
    serve
        .send(&attempt)
        .await
        .session_cookie()
        .expect("the login gives a session")
}

fn log_file(serve: &Serve) -> std::path::PathBuf {
    serve.data_dir().join("logs").join("fusenet.log")
}

fn append_to_log(serve: &Serve, text: &str) {
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(log_file(serve))
        .unwrap();
    file.write_all(text.as_bytes()).unwrap();
}

/// The `<li>` lines of the page's log, in the order the page has them.
fn log_lines(html: &str) -> Vec<String> {
    let list = html.split("id=\"log-lines\"").nth(1).unwrap();
    let list = list.split("</ol>").next().unwrap();
    list.split("<li")
        .skip(1)
        .map(|line| line.split("</li>").next().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn the_log_page_shows_the_newest_lines_first_with_the_level_of_each() {
    let serve = Serve::start(
        "ui-log-lines",
        Opts {
            config: Some(config_text("")),
            password: Some(UI_PASSWORD),
            ..Opts::default()
        },
    )
    .await;
    let session = sign_in(&serve).await;
    let started = log_page(&serve, &session).await;
    assert_eq!(started.status, 200);
    let html = started.text();
    assert!(
        html.contains("href=\"/system/log\" aria-current=\"page\""),
        "its tab is the current one"
    );
    assert!(!html.contains("not built yet"));
    assert!(
        log_lines(&html)
            .iter()
            .any(|line| line.contains("listening")),
        "a line the server wrote itself: {html}"
    );

    append_to_log(
        &serve,
        "2026-12-07T10:00:00.000000Z  INFO test: first line\n\
         2026-12-07T10:00:01.000000Z  WARN test: second line\n\
         a continuation of the second\n\
         2026-12-07T10:00:02.000000Z ERROR test: third line\n\
         2026-12-07T10:00:03.000000Z DEBUG test: fourth <img src=x onerror=alert(1)>\n",
    );
    let html = log_page(&serve, &session).await.text();
    let lines = log_lines(&html);
    let at = |needle: &str| {
        lines
            .iter()
            .position(|line| line.contains(needle))
            .unwrap_or_else(|| panic!("no line with {needle}: {lines:?}"))
    };
    assert!(at("fourth") < at("third") && at("third") < at("second") && at("second") < at("first"));
    assert!(
        lines[at("first")].contains("data-level=\"info\""),
        "{lines:?}"
    );
    assert!(lines[at("second")].contains("data-level=\"warn\""));
    assert!(lines[at("third")].contains("data-level=\"error\""));
    assert!(lines[at("fourth")].contains("data-level=\"debug\""));
    assert!(
        lines[at("continuation")].contains("data-level=\"warn\""),
        "a line with no level of its own has its parent's: {lines:?}"
    );
    assert!(!html.contains("<img"), "a log line is text");
    assert!(html.contains(HOSTILE_ESCAPED));
}

#[tokio::test]
async fn the_page_holds_the_last_500_lines_and_says_so() {
    let serve = Serve::start(
        "ui-log-tail",
        Opts {
            config: Some(config_text("")),
            password: Some(UI_PASSWORD),
            ..Opts::default()
        },
    )
    .await;
    let session = sign_in(&serve).await;
    let mut text = String::new();
    for n in 1..=1200 {
        text.push_str(&format!(
            "2026-12-07T10:00:00.000000Z  INFO test: seeded line number {n}\n"
        ));
    }
    append_to_log(&serve, &text);
    let html = log_page(&serve, &session).await.text();
    let lines = log_lines(&html);
    assert_eq!(lines.len(), 500, "{}", lines.len());
    assert!(lines[0].contains("seeded line number 1200"));
    assert!(
        lines[499].ends_with("seeded line number 701"),
        "{}",
        lines[499]
    );
    assert!(!html.contains("seeded line number 700<"));
    assert!(html.contains(">Newest 500 lines<"), "{html}");
}

#[tokio::test]
async fn a_server_with_no_log_file_says_so() {
    let serve = Serve::start(
        "ui-log-none",
        Opts {
            config: Some(config_text("")),
            password: Some(UI_PASSWORD),
            ..Opts::default()
        },
    )
    .await;
    let session = sign_in(&serve).await;
    std::fs::remove_file(log_file(&serve)).unwrap();
    let html = log_page(&serve, &session).await.text();
    assert!(html.contains("There is no log file"), "{html}");
    assert!(log_lines(&html).is_empty());
}

const FULL: &str = "a1b2c3d4e5f60718293a4b5c6d7e8f90";
const NZB: &str = "0f1e2d3c4b5a69788796a5b4c3d2e1f0";
const INDEXER_KEY: &str = "indexer-key-aaaa1111bbbb2222";
const APP_KEY: &str = "app-key-cccc3333dddd4444";

#[tokio::test]
async fn nothing_secret_is_on_the_log_page_or_in_its_download_though_the_log_holds_every_secret() {
    let config = config_text(&format!(
        "api_key = \"{FULL}\"\nnzb_key = \"{NZB}\"\n\n\
         [[server]]\nhost = \"127.0.0.1\"\nport = 9\ntls = false\nusername = \"{USER}\"\npassword = \"{NEWS_PASSWORD}\"\n\n\
         [[indexer]]\nid = 3\nname = \"Test indexer\"\nurl = \"https://indexer.example\"\napi_key = \"{INDEXER_KEY}\"\n\n\
         [[app]]\nname = \"sonarr\"\nkind = \"sonarr\"\nurl = \"http://sonarr:8989\"\napi_key = \"{APP_KEY}\"\nfusenet_url = \"http://fusenet:7272\"\ncategory = \"tv\"\n"
    ));
    let mut serve = Serve::start(
        "ui-log-secrets",
        Opts {
            config: Some(config),
            password: Some(UI_PASSWORD),
            ..Opts::default()
        },
    )
    .await;
    let hash = serve.key("password_hash");
    let secrets = [
        ("the full key", FULL.to_owned()),
        ("the NZB key", NZB.to_owned()),
        ("the password hash", hash),
        ("the news server's password", NEWS_PASSWORD.to_owned()),
        ("the indexer's key", INDEXER_KEY.to_owned()),
        ("the app's key", APP_KEY.to_owned()),
    ];
    assert!(serve.stop().await.success());
    for (_, secret) in &secrets {
        append_to_log(
            &serve,
            &format!(
                "WARN seeded bare {secret} end\nWARN seeded GET /api?apikey={secret}&mode=queue\nWARN seeded field password=\"{secret}\" end\n"
            ),
        );
    }
    serve.restart().await;
    let seeded = serve.log();
    for (name, secret) in &secrets {
        assert!(
            seeded.contains(secret.as_str()),
            "the control failed: {name} is not in the log the page is made of"
        );
    }
    let session = sign_in(&serve).await;
    let page = log_page(&serve, &session).await;
    assert_eq!(page.status, 200);
    let download = serve
        .send(&Req::get("/system/log/download").cookie(&session))
        .await;
    assert_eq!(download.status, 200);
    for (what, answer) in [
        ("the page", page.everything()),
        ("the download", download.everything()),
    ] {
        for (name, secret) in &secrets {
            assert!(
                !answer.contains(secret.as_str()),
                "{name} is in {what}:\n{answer}"
            );
        }
        assert!(
            answer.contains("seeded"),
            "{what} still shows the line around it"
        );
    }
}

#[tokio::test]
async fn the_setup_token_is_in_the_log_file_and_not_on_the_page_or_in_the_download() {
    let serve = Serve::start(
        "ui-log-token",
        Opts {
            config: Some(config_text("")),
            ..Opts::default()
        },
    )
    .await;
    let token = serve.token().await;
    assert!(
        serve
            .log()
            .contains(&format!("fusenet: setup token: {token}")),
        "the control failed: the log does not show the token"
    );
    let set = fusenet(
        &[
            "auth",
            "set-password",
            "--config",
            serve.config.to_str().unwrap(),
        ],
        Some(&format!("{UI_PASSWORD}\n")),
        &serve.scratch.root,
    );
    assert!(set.status.success());
    let session = sign_in(&serve).await;
    let page = log_page(&serve, &session).await;
    let download = serve
        .send(&Req::get("/system/log/download").cookie(&session))
        .await;
    for (what, answer) in [
        ("the page", page.everything()),
        ("the download", download.everything()),
    ] {
        assert!(!answer.contains(&token), "the token is in {what}");
        assert!(!answer.contains("setup token:"), "{what}");
        assert!(
            answer.contains("fusenet: first run."),
            "{what} keeps the line before it"
        );
    }
}

#[tokio::test]
async fn the_download_is_the_redacted_log_as_an_attachment_and_only_for_a_visitor() {
    let serve = Serve::start(
        "ui-log-download",
        Opts {
            config: Some(config_text("")),
            password: Some(UI_PASSWORD),
            ..Opts::default()
        },
    )
    .await;
    let session = sign_in(&serve).await;
    append_to_log(
        &serve,
        "2026-12-07T10:00:00.000000Z  INFO test: a marker line\n",
    );
    let download = serve
        .send(&Req::get("/system/log/download").cookie(&session))
        .await;
    assert_eq!(download.status, 200);
    assert_eq!(
        download.header("content-disposition"),
        Some("attachment; filename=\"fusenet.log\"")
    );
    assert!(
        download
            .header("content-type")
            .unwrap()
            .starts_with("text/plain"),
        "{:?}",
        download.header("content-type")
    );
    assert!(download.text().contains("a marker line"));
    assert!(
        download.text().contains("config.toml (usernames"),
        "the same text as showlog"
    );
    let nobody = serve.send(&Req::get("/system/log/download")).await;
    assert_eq!(
        nobody.status, 303,
        "a visitor with no session is sent to the login"
    );
    assert!(!nobody.text().contains("marker"));
    let nobody = serve.send(&Req::get("/system/log")).await;
    assert_eq!(nobody.status, 303);
}

/// The server that is in the settings and does not resolve, as a `[[server]]` table of `[downloads]`'s
/// extra lines.
const LOST: &str = "[[server]]\nname = \"Primary\"\nhost = \"nothing.invalid\"\nport = 563\ntls = true\nconnections = 2\n";

async fn until_the_page_says(stack: &Stack, visit: &Visit, path: &str, text: &str) -> String {
    let started = Instant::now();
    loop {
        let html = stack.serve.send(&visit.get(path)).await.text();
        if html.contains(text) {
            return html;
        }
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "{path} never said {text}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_news_server_that_does_not_work_is_on_the_servers_page_on_system_and_in_the_api() {
    let stack = stack("system-lost-server", false, LOST).await;
    let visit = Visit::another(&stack, "/system/status").await;

    let html = until_the_page_says(&stack, &visit, "/settings/servers", "does not resolve").await;
    let list = html.split("id=\"server-0\"").nth(1).unwrap();
    let primary = list.split("</li>").next().unwrap();
    assert!(
        primary.contains("</time>: The name nothing.invalid does not resolve."),
        "{primary}"
    );
    assert!(primary.contains(">On</span>"), "On, not In use: {primary}");
    assert!(!primary.contains("In use"), "{primary}");
    let working = html
        .split("id=\"server-1\"")
        .nth(1)
        .unwrap()
        .split("</li>")
        .next()
        .unwrap();
    assert!(working.contains("Working"), "{working}");

    let system = until_the_page_says(&stack, &visit, "/system/status", "Primary").await;
    let health = section(&system, "health");
    assert!(
        health.contains("Primary cannot be reached")
            && health.contains("The name nothing.invalid does not resolve."),
        "{health}"
    );
    assert!(
        health.contains("href=\"/settings/servers#server-0\"") && health.contains("Edit server"),
        "{health}"
    );

    let status = stack.call("mode=fullstatus").await;
    let servers = status.get("status").get("servers").arr().to_vec();
    let found: Vec<_> = servers
        .iter()
        .map(|server| {
            (
                server.get("servername").str().to_owned(),
                server.get("servererror").str().to_owned(),
            )
        })
        .collect();
    assert_eq!(
        found,
        [
            (
                "Primary".to_owned(),
                "The name nothing.invalid does not resolve.".to_owned()
            ),
            ("news".to_owned(), String::new())
        ],
        "{found:?}"
    );
}

/// Writes `count` failed jobs into the store of `stack`, as another tool would, the n-th with id
/// `SABnzbd_nzo_<tag><n>` (seven digits), finished at `finished` and archived or not.
fn failed_rows(stack: &Stack, tag: char, count: u32, finished: i64, archived: bool) {
    let db = rusqlite::Connection::open(stack.serve.data_dir().join("fusenet.db")).unwrap();
    db.busy_timeout(Duration::from_secs(5)).unwrap();
    db.execute(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < ?1) \
         INSERT INTO job (nzo_id, content, name, output_dir, folder, category, priority, \
         position, pp, source, source_name, added, phase, outcome, fail_kind, fail_message, \
         finished, archived, download_secs, postproc_secs, bytes_fetched, stage_log) \
         SELECT printf('SABnzbd_nzo_%s%07d', ?2, i), randomblob(32), 'Failed.' || ?2 || i, \
         '/o', ?2 || i, 'tv', 0, i, 3, 'upload', 'x.nzb', ?3, 'finished', 'failed', \
         'damaged', 'gone', ?3, ?4, 1, 1, 1, '[]' FROM n",
        rusqlite::params![count, tag.to_string(), finished, archived],
    )
    .unwrap();
}

/// Old failures still need attention. The archive stays out of the list.
#[tokio::test(flavor = "multi_thread")]
async fn attention_pages_old_failures_without_listing_archived_ones() {
    let stack = stack("system-many-failed", false, "").await;
    let visit = Visit::another(&stack, "/system/status").await;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let now = i64::try_from(now).unwrap();
    failed_rows(&stack, 'a', 150, now - 60, false);
    failed_rows(&stack, 'b', 40, now - 2 * 86_400, false);
    failed_rows(&stack, 'c', 30, now - 60, true);

    let html = system(&stack, &visit).await;
    let health = section(&html, "health");
    assert!(health.contains(">190</span>"), "{health}");
    assert_eq!(health.matches("name=\"finished\"").count(), 20);
    assert!(health.contains("?failures=2"));
    let last = stack
        .serve
        .send(&visit.get("/system/status?failures=10"))
        .await
        .text();
    let last = section(&last, "health");
    assert_eq!(last.matches("name=\"finished\"").count(), 10);
    assert!(last.contains("Failed.b") && !last.contains("Failed.c"));
    let home = stack.serve.send(&visit.get("/")).await.text();
    assert_eq!(home.matches("name=\"finished\"").count(), 5);
    assert!(home.contains("/system/status#health"));
    assert!(last.contains(r#"name="failures" value="10""#));
    let response = stack
        .serve
        .send(
            &Req::post("/history/SABnzbd_nzo_b0000001/dismiss")
                .cookie(&visit.session)
                .header("Origin", &format!("http://{}", stack.serve.addr))
                .form(&[
                    ("csrf", &visit.token),
                    ("finished", &(now - 2 * 86_400).to_string()),
                    ("from", "system"),
                    ("failures", "10"),
                ]),
        )
        .await;
    assert_eq!(response.status, 303);
    assert_eq!(
        response.header("location"),
        Some("/system/status?failures=10#health")
    );
    let last = stack
        .serve
        .send(&visit.get("/system/status?failures=10"))
        .await
        .text();
    assert_eq!(
        section(&last, "health")
            .matches("name=\"finished\"")
            .count(),
        9
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failing_app_a_failed_job_and_a_server_are_listed_and_the_rail_counts_them() {
    let closed = support::ClosedPort::new();
    let dead = closed.url();
    let extra = format!(
        "{LOST}\n[[app]]\nname = \"sonarr\"\nkind = \"sonarr\"\nurl = \"{dead}\"\napi_key = \"0123456789abcdef0123456789abcdef\"\nfusenet_url = \"http://fusenet:7272\"\ncategory = \"tv\"\n"
    );
    let stack = stack("system-attention", false, &extra).await;
    let visit = Visit::another(&stack, "/system/status").await;
    let sync = stack
        .serve
        .send(
            &Req::post("/settings/apps/0/sync")
                .cookie(&visit.session)
                .header("Origin", &format!("http://{}", stack.serve.addr))
                .form(&[("csrf", &visit.token), ("was", "sonarr")]),
        )
        .await;
    assert_eq!(sync.status, 303);
    let missing = bogus_nzb("missing", None);
    let id = added(
        &upload(
            &stack.serve,
            &format!("mode=addfile&cat=tv&nzbname={}", urlencode("Never.There")),
            &stack.key(),
            &[("name", "Never.There.nzb", &missing)],
        )
        .await,
    );
    stack.failed(&id).await;

    let html = until_the_page_says(
        &stack,
        &visit,
        "/system/status",
        "Primary cannot be reached",
    )
    .await;
    let health = section(&html, "health");
    assert!(
        health.contains("sonarr cannot sync")
            && health.contains("Nothing answers at")
            && health.contains("href=\"/settings/apps#app-0\""),
        "{health}"
    );
    assert!(
        health.contains("Never.There") && health.contains(&format!("/history/{id}/dismiss")),
        "{health}"
    );
    for (path, count) in [
        ("/queue", 3),
        ("/search", 3),
        ("/settings/indexers", 3),
        ("/settings/servers", 3),
        ("/settings/categories", 3),
        ("/settings/downloads", 3),
        ("/settings/apps", 3),
        ("/settings/security", 3),
        ("/settings/import", 3),
        ("/system/status", 3),
        ("/system/log", 3),
        ("/system/orphans", 3),
        ("/no-such-page", 3),
        ("/history", 3),
    ] {
        let page = stack
            .serve
            .send(&visit.get(path).header("Accept", "text/html"))
            .await
            .text();
        let nav = page
            .split("<nav class=\"nav\"")
            .nth(1)
            .unwrap_or_else(|| panic!("{path} has no rail: {page}"));
        let nav = nav.split("</nav>").next().unwrap();
        assert!(
            nav.contains(&format!("System<span class=\"nav-badge\">{count}</span>")),
            "the rail says how many things need attention, from every page, {path} too: {nav}"
        );
        assert!(!nav.contains("Queue<span"), "{path}: {nav}");
    }
}

#[tokio::test]
async fn an_indexer_that_is_held_or_whose_key_is_refused_is_listed_with_a_link_to_the_indexers() {
    let fleet = Fleet::start("system-indexer-held", vec![Spec::new(1, "Alpha", 1001)]).await;
    set_password(&fleet.stack);
    let visit = Visit::of(&fleet.stack).await;
    fleet.indexer(1).set_faults(IndexerFaults {
        error: Some(ErrorReply {
            status: 200,
            code: 100,
            description: "Incorrect user credentials".to_owned(),
        }),
        ..IndexerFaults::default()
    });
    let tested = fleet
        .stack
        .serve
        .send(
            &visit
                .htmx(&fleet.stack, "/settings/indexers/1/test")
                .form(&[]),
        )
        .await;
    assert_eq!(tested.status, 200);
    let html = system(&fleet.stack, &visit).await;
    let health = section(&html, "health");
    assert!(
        health.contains("<p>Fake 1: The API key was refused.</p>")
            && health.contains("href=\"/settings/indexers#indexer-1\""),
        "the error says it, so the chip is not said again: {health}"
    );
    assert!(
        health.contains("Open Indexers<span class=\"sr-only\"> Fake 1</span>"),
        "a screen reader can tell one indexer's link from another's: {health}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn times_and_counts_are_in_words_a_person_reads() {
    let stack = stack("system-words", false, "").await;
    let visit = Visit::another(&stack, "/system/status").await;
    stack
        .serve
        .get("/api?mode=queue&apikey=wrong&output=json")
        .await;
    until_a_warning(&stack, "a refused key").await;
    let html = system(&stack, &visit).await;
    assert!(
        section(&html, "warnings").contains("<time datetime=\"")
            && section(&html, "warnings").contains("data-ts=\""),
        "a warning's time is the visitor's own: {}",
        section(&html, "warnings")
    );
    assert!(!html.contains(" UTC</time>"), "no raw UTC time");
    let servers = section(&html, "servers");
    assert!(servers.contains("Articles found today"), "{servers}");
    assert!(servers.contains(" asked"), "{servers}");
    let status = section(&html, "status");
    assert!(
        !status.contains(&format!("process {}", stack.serve.pid())),
        "the process id is not the page's to say: {status}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn restart_now_answers_a_page_that_waits_and_ends_the_process_with_the_code_a_supervisor_restarts_on()
 {
    let mut stack = stack("system-restart", false, "").await;
    let visit = Visit::another(&stack, "/system/status").await;
    let html = system(&stack, &visit).await;
    assert!(
        section(&html, "status").contains("action=\"/system/restart\""),
        "System has Restart on its own: {}",
        section(&html, "status")
    );
    let answer = post(&stack, &visit, "/system/restart").await;
    assert_eq!(answer.status, 200, "{}", answer.text());
    let page = answer.text();
    assert!(page.contains("id=\"restarting\""), "{page}");
    assert!(page.contains("Restarting"), "{page}");
    let status = stack.serve.exit_status().await;
    assert_eq!(
        status.code(),
        Some(75),
        "the code `restart: on-failure` and systemd restart on"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn status_and_log_say_each_thing_once_and_times_are_the_visitors_own() {
    let stack = stack("system-plain", false, "").await;
    let visit = Visit::another(&stack, "/system/status").await;
    let html = system(&stack, &visit).await;
    assert!(
        html.contains("<title>Status - System - fusenet</title>"),
        "the tab's own name"
    );
    assert!(
        !html.contains(", process "),
        "the table has the version already"
    );
    let head = html
        .split("<section class=\"panel\" id=\"status\">")
        .nth(1)
        .unwrap()
        .split("</header>")
        .next()
        .unwrap();
    assert!(
        head.contains("action=\"/system/restart\""),
        "Restart now is beside the Status heading: {head}"
    );

    let log = stack.serve.send(&visit.get("/system/log")).await.text();
    assert!(!log.contains("Times are UTC."), "{log}");
    let line = log
        .split("<li class=\"log-line\"")
        .nth(1)
        .expect("a line of the log");
    assert!(
        line.split("</li>")
            .next()
            .unwrap()
            .contains("<time datetime=\"")
            && line.contains(" data-ts=\""),
        "a line's time is a <time> the page shows in the visitor's zone: {line}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_disk_hold_is_said_with_the_folder_its_room_and_keep_disk_free() {
    let stack = stack(
        "system-disk-hold",
        false,
        "download_free = \"9000000000000000\"\n",
    )
    .await;
    let visit = Visit::another(&stack, "/system/status").await;
    let html = until_the_page_says(&stack, &visit, "/system/status", "below Keep disk free").await;
    let queue = html
        .split("<dt>Queue</dt><dd>")
        .nth(1)
        .unwrap()
        .split("</dd>")
        .next()
        .unwrap();
    assert!(queue.starts_with("Paused: "), "{queue}");
    assert!(queue.contains(" free on /"), "{queue}");
    assert!(
        queue.ends_with(", below Keep disk free (8.0 PB)."),
        "{queue}"
    );
    support::ui::assert_edit_limit_lands_on_keep_disk_free(&stack, &visit, &html).await;
}

#[tokio::test]
async fn dismiss_shown_only_takes_the_failure_occurrences_the_page_actually_listed() {
    let stack = stack("system-dismiss-shown", false, "").await;
    let visit = Visit::another(&stack, "/system/status").await;
    failed_rows(&stack, 'a', 22, 500, false);
    failed_rows(&stack, 'c', 1, 500, true);
    let html = system(&stack, &visit).await;
    let path = "/history/bulk/dismiss";
    assert!(html.contains(&format!("action=\"{path}\"")));
    let shown: Vec<_> = section(&html, "health")
        .split("name=\"occurrence\" value=\"")
        .skip(1)
        .map(|value| value.split_once('"').unwrap().0)
        .collect();
    assert_eq!(shown.len(), 20);
    let send = |occurrences: &[&str]| {
        let mut fields = vec![("csrf", visit.token.as_str()), ("from", "system")];
        fields.extend(occurrences.iter().map(|value| ("occurrence", *value)));
        Req::post(path)
            .cookie(&visit.session)
            .header("Origin", &format!("http://{}", stack.serve.addr))
            .form(&fields)
    };
    let mut invalid = shown.clone();
    invalid[19] = "bad";
    assert_eq!(stack.serve.send(&send(&invalid)).await.status, 400);
    let mut excessive = shown.clone();
    excessive.push("SABnzbd_nzo_a0000002:500");
    assert_eq!(stack.serve.send(&send(&excessive)).await.status, 400);
    assert_eq!(stack.serve.send(&send(&[])).await.status, 400);
    let db = rusqlite::Connection::open(stack.serve.data_dir().join("fusenet.db")).unwrap();
    db.busy_timeout(Duration::from_secs(5)).unwrap();
    let dismissed = || {
        db.query_row(
            "SELECT count(*) FROM job WHERE dismissed_failure IS NOT NULL",
            [],
            |r| r.get::<_, i64>(0),
        )
        .unwrap()
    };
    assert_eq!(dismissed(), 0);

    // A new failure and another failure of a job we saw both stay visible.
    failed_rows(&stack, 'b', 1, 600, false);
    db.execute(
        "UPDATE job SET finished=601 WHERE nzo_id='SABnzbd_nzo_a0000022'",
        [],
    )
    .unwrap();
    let request = send(&shown);
    for _ in 0..2 {
        let response = stack.serve.send(&request).await;
        assert_eq!(response.status, 303, "{}", response.text());
        assert_eq!(response.header("location"), Some("/system/status#health"));
        assert_eq!(dismissed(), 19);
    }
    assert_eq!(
        db.query_row("SELECT count(*) FROM job", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        24
    );
    let html = system(&stack, &visit).await;
    let health = section(&html, "health");
    for name in ["a1", "a2", "a22", "b1"] {
        assert!(
            health.contains(&format!("Failed.{name}</strong>")),
            "{health}"
        );
    }
    assert!(!health.contains("Failed.c"));
}

#[tokio::test]
async fn dismissing_shown_alerts_on_a_phone_takes_a_confirmation() {
    use support::browser::{Browser, FACES};
    let Some(browser) = Browser::start(344, 780, "dark").await else {
        return;
    };
    let stack = stack("system-dismiss-mobile", false, "").await;
    let visit = Visit::another(&stack, "/system/status").await;
    failed_rows(&stack, 'a', 3, 500, false);
    let base = format!("http://{}", stack.serve.addr);
    browser.sign_in(&base, &visit.session).await;
    browser.goto(&format!("{base}/system/status")).await;
    let click = "document.querySelector('#dismiss-shown button').click()";
    for face in FACES {
        browser.face(face).await;
        browser.eval(click).await;
        browser
            .wait_for(
                "document.querySelector('#confirm[open] #confirm-text')?.textContent.includes('3')",
                10,
            )
            .await;
        assert_eq!(
            browser
                .eval("document.documentElement.scrollWidth <= innerWidth")
                .await,
            serde_json::json!(true)
        );
        browser.click("#confirm [value=no]").await;
        assert_eq!(
            browser
                .eval("document.querySelectorAll('#health .failure-notice').length")
                .await,
            serde_json::json!(3)
        );
    }
    browser.eval(click).await;
    browser.click("#confirm-yes").await;
    browser.wait_for("document.querySelector('#health') && !document.querySelector('#health .failure-notice')", 30).await;
    browser.assert_clean("dismiss shown").await;
}

#[tokio::test]
async fn an_alert_opens_its_exact_history_row_past_the_first_page_and_after_archiving() {
    let stack = stack("history-locate", false, "").await;
    let visit = Visit::another(&stack, "/system/status").await;
    failed_rows(&stack, 'a', 100, 500, false);
    failed_rows(&stack, 'b', 52, 600, true);
    let health = stack
        .serve
        .send(&visit.get("/system/status?failures=5"))
        .await
        .text();
    let id = "SABnzbd_nzo_a0000001";
    assert!(health.contains(&format!("href=\"/history?job={id}#job-{id}\"")));
    let target = format!("/history?job={id}");
    for (archived, first) in [(false, "a50"), (true, "b2")] {
        let page = stack.serve.send(&visit.get(&target)).await.text();
        let focus = page
            .split(&format!("id=\"job-{id}\""))
            .nth(1)
            .expect("the requested job must be on this History page")
            .split("</li>")
            .next()
            .unwrap();
        assert!(focus.contains("<details class=\"entry-panel\" open>"));
        assert_eq!(page.matches("class=\"entry-panel\" open").count(), 1);
        assert!(page.contains(&format!("Failed.{first}")));
        assert_eq!(page.contains("aria-current=\"page\">Archive"), archived);
        if !archived {
            let path = format!("/history/{id}/archive");
            let answer = stack.serve.send(&visit.htmx(&stack, &path)).await;
            assert!(answer.status < 300, "{}", answer.text());
        }
    }
}

#[tokio::test]
async fn an_older_history_bookmark_finds_the_job_on_a_phone_and_stays_closed_when_requested() {
    use support::browser::Browser;
    let Some(browser) = Browser::start(344, 780, "light").await else {
        return;
    };
    let stack = stack("history-link-phone", false, "").await;
    let visit = Visit::another(&stack, "/history").await;
    failed_rows(&stack, 'a', 101, 500, false);
    let base = format!("http://{}", stack.serve.addr);
    let id = "SABnzbd_nzo_a0000002";
    browser.sign_in(&base, &visit.session).await;
    browser.goto(&format!("{base}/history#job-{id}")).await;
    let details = format!("document.querySelector('#job-{id} details.entry-panel')");
    browser.wait_for(&format!("{details}?.open"), 20).await;
    browser.eval(&format!("{details}.open = false")).await;
    let new = stack
        .add_nzb("Another", &bogus_nzb("newfail", None), "")
        .await;
    stack.failed(&new).await;
    // A fresh job pushes this one from the end of page two to page three.
    browser
        .wait_for("!!document.getElementById('job-SABnzbd_nzo_a0000001')", 30)
        .await;
    assert_eq!(
        browser.eval(&format!("{details}?.open")).await,
        serde_json::json!(false)
    );
    browser.assert_clean("job link after a new failure").await;
}

#[tokio::test]
async fn signing_in_from_a_notification_opens_the_old_job_instead_of_page_one() {
    let stack = stack("history-login-target", false, "").await;
    failed_rows(&stack, 'a', 100, 500, false);
    let id = "SABnzbd_nzo_a0000001";
    let target = format!("/history?job={id}");
    let next = format!("{target}#job-{id}");
    let signed_out = stack.serve.send(&Req::get(&target)).await;
    let login = signed_out.header("location").unwrap();
    assert_eq!(login, format!("/login?next={}", urlencode(&next)));
    let form = stack.serve.send(&Req::get(login)).await.text();
    assert!(form.contains(&format!("name=\"next\" value=\"{next}\"")));
    let signed_in = stack
        .serve
        .send(
            &Req::post("/login")
                .header("Origin", &format!("http://{}", stack.serve.addr))
                .form(&[("password", UI_PASSWORD), ("next", &next)]),
        )
        .await;
    assert_eq!(signed_in.header("location"), Some(next.as_str()));
    let session = signed_in.session_cookie().unwrap();
    let first = stack
        .serve
        .send(&Req::get("/history").cookie(&session))
        .await
        .text();
    assert!(!first.contains(&format!("id=\"job-{id}\"")));
    let page = stack
        .serve
        .send(&Req::get(&target).cookie(&session))
        .await
        .text();
    let row = page
        .split(&format!("id=\"job-{id}\""))
        .nth(1)
        .unwrap()
        .split("</li>")
        .next()
        .unwrap();
    assert!(row.contains("<details class=\"entry-panel\" open>"));
}
