//! `output=xml` through the running binary (M11): the status, headers and bytes of an XML answer,
//! the modes that read the store, the one `{"status":true}` that 4.5.4 writes two ways, names and
//! text that come from the user's own data, and every request the SABnzbd replays send, asked in
//! JSON and in XML so that the XML says what the JSON says. The replays of the recordings
//! (`sab_conformance.rs`) hold the XML to the nine answers 4.5.4 wrote.
//!
//! Run with `cargo test -p fusenet-cli --test cli serve_xml::`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use crate::kit;

use std::collections::BTreeMap;

use fusenet_server::http::sab::VERSION;
use fusenet_testserver::{Faults, ServerConfig, TestServer};
use kit::curl::{CurlRequest, FormPart};
use kit::rawhttp::{self, RawResponse};
use kit::replay::{self, FULL, NZB, ROTATED};
use kit::xml::{self as reader, PROLOG};
use serde_json::Value;
use support::sab::{added, nzb, upload, urlencode};
use support::serve::{Opts, Req, Resp, Serve};
use support::stack::{Make, Stack};
use support::{PASSWORD, Scratch, USER, files_source};

const XML: &str = "text/xml;charset=utf-8";
const JSON: &str = "application/json;charset=UTF-8";

fn document(body: &str) -> String {
    format!("{PROLOG}{body}\n")
}

async fn ask(serve: &Serve, query: &str, output: &str) -> Resp {
    serve
        .get(&format!(
            "/api?{query}&apikey={}&output={output}",
            serve.key("api_key")
        ))
        .await
}

async fn xml_text(serve: &Serve, query: &str) -> String {
    ask(serve, query, "xml").await.text()
}

fn json_of(response: &Resp) -> Value {
    assert_eq!(response.header("content-type"), Some(JSON));
    serde_json::from_slice(&response.body).unwrap_or_else(|e| panic!("{e}: {}", response.text()))
}

fn assert_xml_headers(response: &Resp, what: &str) {
    assert_eq!(response.status, 200, "{what}");
    assert_eq!(response.header("content-type"), Some(XML), "{what}");
    assert_eq!(response.header("pragma"), Some("no-cache"), "{what}");
    assert_eq!(
        response.header("access-control-allow-origin"),
        Some("*"),
        "{what}"
    );
    assert_eq!(
        response.header("x-frame-options"),
        Some("SameOrigin"),
        "{what}"
    );
}

/// The answer to `query` in JSON, in XML and in JSON again, and the XML says what one of the
/// JSON answers says: a clock or a speed can move between two asks.
async fn same_content(serve: &Serve, query: &str) {
    let first = ask(serve, query, "json").await;
    let xml = ask(serve, query, "xml").await;
    let second = ask(serve, query, "json").await;
    assert_xml_headers(&xml, query);
    let root = reader::parse(&xml.body).unwrap_or_else(|e| panic!("{query}: {e}\n{}", xml.text()));
    let check = |json: &Resp| {
        let mut value = json_of(json);
        if query.starts_with("mode=version") {
            value.as_object_mut().unwrap().remove("fusenet_version");
        }
        take_the_disk_from(&mut value, &root);
        reader::is_document_of(&value, &root, false)
    };
    let (one, two) = (check(&first), check(&second));
    assert!(
        one.is_ok() || two.is_ok(),
        "{query}: {one:?} {two:?}\n{}",
        xml.text()
    );
}

async fn small_stack(name: &str) -> Stack {
    Stack::start(
        name,
        Make {
            files: vec![("alpha.bin", 60_000), ("beta.bin", 20_000)],
            part_size: 20_000,
            ..Make::default()
        },
    )
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn an_xml_answer_has_the_status_the_headers_and_the_bytes_of_4_5_4() {
    let stack = small_stack("xml-headers").await;
    let serve = &stack.serve;
    for path in ["/api", "/api/", "/sabnzbd/api"] {
        let response = serve.get(&format!("{path}?mode=version&output=xml")).await;
        assert_xml_headers(&response, path);
        assert_eq!(
            response.text(),
            document(&format!("<version>{VERSION}</version>\n")),
            "{path}"
        );
    }
    let body = Req::post("/api").form(&[("mode", "version"), ("output", "xml")]);
    let posted = serve.send(&body).await;
    assert_xml_headers(&posted, "output in a form body");
    let json = serve.get("/api?mode=version&output=json").await;
    assert_eq!(json.header("content-type"), Some(JSON));
    assert!(json.text().contains("fusenet_version"), "{}", json.text());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_mode_is_the_result_status_false_of_the_recording() {
    let stack = small_stack("xml-error").await;
    let response = ask(&stack.serve, "mode=bogus", "xml").await;
    assert_xml_headers(&response, "bogus");
    assert_eq!(
        response.text(),
        document("<result><status>False</status>\n<error>not implemented</error>\n</result>\n")
    );
    let recorded = std::fs::read(kit::fixtures::fixtures_dir().join("error_xml.body")).unwrap();
    assert_eq!(response.body, recorded);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_key_is_the_plain_text_403_in_xml_too() {
    let stack = small_stack("xml-refused").await;
    let serve = &stack.serve;
    let nzb_key = serve.key("nzb_key");
    for (query, text) in [
        ("mode=queue&apikey=wrong".to_owned(), "API Key Incorrect"),
        ("mode=queue".to_owned(), "API Key Required"),
        (format!("mode=queue&apikey={nzb_key}"), "API Key Incorrect"),
        (
            "mode=fullstatus&apikey=wrong".to_owned(),
            "API Key Incorrect",
        ),
    ] {
        let xml = serve.get(&format!("/api?{query}&output=xml")).await;
        let json = serve.get(&format!("/api?{query}&output=json")).await;
        assert_eq!(xml.status, 403, "{query}");
        assert_eq!(
            xml.header("content-type"),
            Some("text/html;charset=utf-8"),
            "{query}"
        );
        assert_eq!(xml.text(), text, "{query}");
        assert_eq!(xml.body, json.body, "{query}");
    }
}

/// What the store modes have something to say about: a job that finished, a job in the queue, a
/// warning, and the news server's counts.
async fn with_jobs(name: &str) -> (Stack, String, String) {
    let stack = small_stack(name).await;
    let done = stack.add("Done.One").await;
    stack.completed(&done).await;
    let paused = stack.call("mode=pause").await;
    assert!(paused.get("status").bool(), "{paused:?}");
    let queued = stack.add("Queued.Two").await;
    let warned = stack.call("mode=config&name=speedlimit&value=50").await;
    assert!(warned.get("status").bool(), "{warned:?}");
    (stack, done, queued)
}

#[tokio::test(flavor = "multi_thread")]
async fn the_modes_that_read_the_store_answer_the_xml_of_their_json() {
    let (stack, done, queued) = with_jobs("xml-store").await;
    let serve = &stack.serve;
    for query in [
        "mode=version".to_owned(),
        "mode=queue".to_owned(),
        "mode=queue&limit=1".to_owned(),
        "mode=queue&search=queued".to_owned(),
        "mode=history".to_owned(),
        "mode=history&limit=1".to_owned(),
        "mode=history&limit=0".to_owned(),
        format!("mode=get_files&value={queued}"),
        format!("mode=get_files&value={done}"),
        "mode=get_files&value=SABnzbd_nzo_nope".to_owned(),
        "mode=warnings".to_owned(),
        "mode=server_stats".to_owned(),
        "mode=fullstatus".to_owned(),
        "mode=get_config".to_owned(),
        "mode=get_config&section=servers".to_owned(),
        "mode=get_cats".to_owned(),
        "mode=get_scripts".to_owned(),
        "mode=translate&value=hello".to_owned(),
    ] {
        same_content(serve, &query).await;
    }
    let queue = ask(serve, "mode=queue", "xml").await;
    let root = reader::parse(&queue.body).unwrap();
    assert_eq!(root.name, "queue");
    let slots = &root.child("slots").unwrap().children;
    assert_eq!(slots.len(), 1);
    assert_eq!(slots[0].name, "slot");
    assert_eq!(slots[0].child("nzo_id").unwrap().text, queued);
    assert_eq!(slots[0].child("labels").unwrap().children.len(), 0);
    let history = reader::parse(&ask(serve, "mode=history", "xml").await.body).unwrap();
    let stages = history.child("slots").unwrap().children[0]
        .child("stage_log")
        .unwrap();
    assert!(stages.children.iter().all(|stage| stage.name == "slot"));
    let first = &stages.children[0];
    assert!(
        first
            .child("actions")
            .unwrap()
            .children
            .iter()
            .all(|action| action.name == "item"),
        "the actions of a stage are items"
    );
    let files = reader::parse(
        &ask(serve, &format!("mode=get_files&value={queued}"), "xml")
            .await
            .body,
    )
    .unwrap();
    assert_eq!(files.name, "files");
    assert!(files.children.iter().all(|file| file.name == "file"));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_three_modes_that_report_a_status_as_a_keyword_say_so_and_the_rest_do_not() {
    let (stack, _, queued) = with_jobs("xml-status").await;
    let serve = &stack.serve;
    let element = "<status>True</status>\n";
    let result = "<result><status>True</status>\n</result>\n";
    for (query, expected) in [
        (format!("mode=change_cat&value={queued}&value2=*"), element),
        (format!("mode=change_opts&value={queued}&value2=1"), element),
        (
            format!("mode=change_script&value={queued}&value2=None"),
            element,
        ),
        (
            format!("mode=queue&name=rename&value={queued}&value2=Renamed.Two"),
            result,
        ),
        ("mode=queue&name=sort&sort=name".to_owned(), result),
        ("mode=pause".to_owned(), result),
        ("mode=resume".to_owned(), result),
    ] {
        let json = json_of(&ask(serve, &query, "json").await);
        assert_eq!(json, serde_json::json!({"status": true}), "{query}");
        let xml = ask(serve, &query, "xml").await;
        assert_xml_headers(&xml, &query);
        assert_eq!(xml.text(), document(expected), "{query}");
    }
    let missing = ask(
        serve,
        "mode=change_cat&value=SABnzbd_nzo_nonesuch&value2=*",
        "xml",
    )
    .await;
    assert_eq!(missing.text(), document("<status>False</status>\n"));
    let refused = ask(serve, "mode=change_cat&value=x", "xml").await;
    assert_eq!(
        refused.text(),
        document(
            "<result><status>False</status>\n<error>expects one parameter</error>\n</result>\n"
        ),
        "an error is result, whichever mode raised it"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn names_and_text_from_the_users_own_data_cannot_break_the_document() {
    let news = TestServer::start(ServerConfig {
        credentials: Some((USER.into(), PASSWORD.into())),
        faults: Faults::default(),
        ..ServerConfig::new(files_source(&[("a.bin", 1000)], 500))
    })
    .await
    .unwrap();
    let hostile_server = "usenet <&> \"one\"";
    let config = format!(
        "work_dir = \"~/dl/incomplete\"\n\n[web]\nlisten = \"{{listen}}\"\n\n\
         [downloads]\ncomplete_dir = \"~/dl/complete\"\n\n\
         [[server]]\nname = {hostile_server:?}\nhost = \"127.0.0.1\"\nport = {}\ntls = false\n\
         username = \"{USER}\"\npassword = \"{PASSWORD}\"\n\n\
         [[category]]\nname = \"tv <b> & \\\"co\\\"\"\ndir = \"tv\"\n",
        news.addr().port()
    );
    let serve = Serve::start(
        "xml-hostile",
        Opts {
            config: Some(config),
            ..Opts::default()
        },
    )
    .await;
    let key = serve.key("api_key");
    let paused = ask(&serve, "mode=pause", "json").await;
    assert!(json_of(&paused)["status"].as_bool().unwrap());
    let hostile_job = "Show <b>&amp; \"q\" ]]> 1";
    let query = format!(
        "mode=addfile&nzbname={}&cat={}&apikey={key}&output=json",
        urlencode(hostile_job),
        urlencode("tv <b> & \"co\"")
    );
    let body = nzb("hostile", None);
    let answer = serve
        .send(&support::sab::multipart(
            &format!("/api?{query}"),
            &[("name", "x.nzb", body.as_slice())],
            &[],
        ))
        .await;
    assert_eq!(answer.status, 200);
    let added = json_of(&answer);
    assert!(added["status"].as_bool().unwrap(), "{added}");

    for query in [
        "mode=queue",
        "mode=get_cats",
        "mode=get_config",
        "mode=get_config&section=servers",
        "mode=get_config&section=categories",
        "mode=fullstatus",
        "mode=server_stats",
    ] {
        same_content(&serve, query).await;
    }

    let queue = xml_text(&serve, "mode=queue").await;
    assert!(
        queue.contains("Show &lt;b&gt;&amp;amp; \"q\" ]]&gt; 1"),
        "{queue}"
    );
    let cats = xml_text(&serve, "mode=get_cats").await;
    assert!(
        cats.contains("<category>tv &lt;b&gt; &amp; \"co\"</category>"),
        "{cats}"
    );
    let stats = xml_text(&serve, "mode=server_stats").await;
    let element = reader::element_name(hostile_server);
    assert_eq!(element, "usenet______one_");
    assert!(stats.contains(&format!("<{element}>")), "{stats}");
    let day =
        fusenet_server::domain::stats::Calendar::of(fusenet_server::domain::Timestamp::now()).today;
    assert!(
        stats.contains(&format!("<_{day}>")),
        "a day is not a name until it has an underscore before it: {stats}"
    );
}

/// A server, a news server behind it, and the jobs the recordings had in the queue and the
/// history, with a folder `addlocalfile` may read.
async fn sweep_world() -> (Stack, Scratch) {
    let local = Scratch::new("xml-local");
    std::fs::write(
        local.root.join("Show.S01E01.720p.nzb"),
        nzb("Local.Add", None),
    )
    .unwrap();
    let stack = Stack::start(
        "xml-sweep",
        Make {
            files: vec![
                ("Show.S01E01.720p.mkv", 300_000),
                ("Show.S01E01.nfo", 1_200),
            ],
            part_size: 50_000,
            downloads: format!(
                "addurl_allowed_hosts = [\"127.0.0.1\"]\nlocal_roots = [{:?}]\n",
                local.root.display().to_string()
            ),
            ..Make::default()
        },
    )
    .await;
    for name in ["Show.S01E01.720p", "Dup.Test"] {
        let done = stack.add(name).await;
        stack.completed(&done).await;
    }
    let raised = stack.call("mode=config&name=speedlimit&value=50").await;
    assert!(raised.get("status").bool(), "{raised:?}");
    // From here the news server answers for no article, so that a job goes on downloading while the
    // sweep runs, and has the same speed and time left each time it is asked of.
    let source = &stack.source;
    let ids = (0..source.file_count()).flat_map(|file| {
        (1..=source.part_count(file).unwrap()).map(move |part| source.message_id(file, part))
    });
    stack
        .news
        .set_faults(support::holding(&Faults::default(), ids));
    let running = stack.add("Running.Now").await;
    stack
        .until(&running, "downloading", |list, slot| {
            list == "queue" && slot.get("status").str() == "Downloading"
        })
        .await;
    // The speed is of the last ten seconds, so for as long it falls from what the jobs before had.
    let started = std::time::Instant::now();
    loop {
        let queue = stack.call("mode=queue").await;
        let speed = queue.get("queue").get("kbpersec").str().to_owned();
        if speed == "0.00" {
            break;
        }
        assert!(started.elapsed() < support::PATIENCE, "{speed}");
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    (stack, local)
}

/// The recording's keys and ids, as this server has them.
#[derive(Default)]
struct Swaps {
    ids: BTreeMap<String, String>,
    counter: Option<u64>,
    /// The folder `addlocalfile` reads from.
    local: String,
}

fn swap(serve: &Serve, swaps: &Swaps, text: &str) -> String {
    let mut text = text
        .replace(FULL, &serve.key("api_key"))
        .replace(ROTATED, &serve.key("api_key"))
        .replace(NZB, &serve.key("nzb_key"))
        .replace("/tmp/sabrun/web", &swaps.local)
        .replace("127.0.0.1:18091", "127.0.0.1:9")
        .replace("127.0.0.1%3A18091", "127.0.0.1%3A9");
    for (recorded, actual) in &swaps.ids {
        text = text.replace(&format!("SABnzbd_nzo_{recorded}"), actual);
    }
    if let Some(counter) = swaps.counter {
        text = text.replace(
            "last_history_update=24",
            &format!("last_history_update={counter}"),
        );
    }
    text
}

/// `request` with `output=<output>` and nothing else that says the output, keys and ids swapped.
async fn send_as(serve: &Serve, swaps: &Swaps, request: &CurlRequest, output: &str) -> RawResponse {
    let mut request = request.clone();
    let target = swap(serve, swaps, &request.target);
    let (path, query) = target.split_once('?').unwrap_or((&target, ""));
    let mut pairs: Vec<&str> = query
        .split('&')
        .filter(|pair| !pair.is_empty() && pair.split('=').next() != Some("output"))
        .collect();
    let output = format!("output={output}");
    pairs.push(&output);
    request.target = format!("{path}?{}", pairs.join("&"));
    for (_, value) in &mut request.headers {
        *value = swap(serve, swaps, value);
    }
    request.urlencoded.retain(|(name, _)| name != "output");
    for (_, value) in &mut request.urlencoded {
        *value = swap(serve, swaps, value);
    }
    request
        .form
        .retain(|part| !matches!(part, FormPart::Text { name, .. } if name == "output"));
    for part in &mut request.form {
        if let FormPart::Text { value, .. } = part {
            *value = swap(serve, swaps, value);
        }
    }
    let raw = request.to_raw_with(kit::curl::stand_in_file);
    rawhttp::send(serve.addr, &raw).await.unwrap()
}

/// The ids in a body, each by where it first appears, so that two answers about two jobs that
/// were made alike read alike.
fn by_appearance(text: &str) -> String {
    const MARK: &str = "SABnzbd_nzo_";
    let mut seen: Vec<String> = Vec::new();
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find(MARK) {
        out.push_str(&rest[..at]);
        let after = &rest[at + MARK.len()..];
        let len = after
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(after.len());
        let id = after[..len].to_owned();
        let position = seen
            .iter()
            .position(|known| *known == id)
            .unwrap_or_else(|| {
                seen.push(id);
                seen.len() - 1
            });
        out.push_str(&format!("{MARK}{position}"));
        rest = &after[len..];
    }
    out.push_str(rest);
    out
}

/// Whether the modes of a request only read, so that asking it twice finds the same state.
fn reads(request: &CurlRequest) -> bool {
    let (mode, name) = replay::mode_and_name(request);
    match mode.as_str() {
        "version" | "auth" | "get_config" | "get_cats" | "fullstatus" | "status"
        | "server_stats" | "get_files" | "get_scripts" | "translate" => true,
        "warnings" => name != "clear",
        "queue" => !matches!(
            name.as_str(),
            "delete"
                | "delete_nzf"
                | "rename"
                | "change_complete_action"
                | "purge"
                | "pause"
                | "resume"
                | "priority"
                | "sort"
        ),
        "history" => !matches!(name.as_str(), "delete" | "mark_as_completed"),
        "" => true,
        _ => false,
    }
}

/// Makes a job for each id the request names, so that it has something to act on.
async fn jobs_for(stack: &Stack, local: &Scratch, request: &CurlRequest, round: usize) -> Swaps {
    let mut swaps = Swaps {
        local: local.root.display().to_string(),
        ..Swaps::default()
    };
    for part in format!("{request:?}").split("SABnzbd_nzo_").skip(1) {
        let recorded: String = part
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        if recorded == "nope" || recorded == "nonexistent" || swaps.ids.contains_key(&recorded) {
            continue;
        }
        let name = format!("For.{recorded}.{round}");
        let body = nzb(&name, None);
        let query = format!("mode=addfile&nzbname={}", urlencode(&name));
        let id = added(
            &upload(
                &stack.serve,
                &query,
                &stack.key(),
                &[("name", &format!("{name}.nzb"), body.as_slice())],
            )
            .await,
        );
        swaps.ids.insert(recorded, id);
    }
    swaps
}

/// The fields that say how much room a disk has. They are the machine's, and any process on it
/// changes them between two requests, so the XML is held to the JSON for everything else and these
/// are read from the XML, which still has to say them as text.
const DISK: [&str; 6] = [
    "diskspace1",
    "diskspace2",
    "diskspace1_norm",
    "diskspace2_norm",
    "diskspacetotal1",
    "diskspacetotal2",
];

fn take_the_disk_from(value: &mut Value, xml: &reader::Element) {
    match value {
        Value::Object(members) => {
            for (key, member) in members.iter_mut() {
                if DISK.contains(&key.as_str()) && member.is_string() {
                    if let Some(element) = element_called(xml, key) {
                        *member = Value::String(element.text.clone());
                    }
                } else {
                    take_the_disk_from(member, xml);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                take_the_disk_from(item, xml);
            }
        }
        _ => {}
    }
}

fn element_called<'a>(element: &'a reader::Element, name: &str) -> Option<&'a reader::Element> {
    if element.name == name {
        return Some(element);
    }
    element
        .children
        .iter()
        .find_map(|child| element_called(child, name))
}

#[tokio::test(flavor = "multi_thread")]
async fn every_request_the_replays_send_answers_in_xml_what_it_answers_in_json() {
    let (stack, local) = sweep_world().await;
    let mut requests: BTreeMap<String, CurlRequest> = BTreeMap::new();
    for set in [
        replay::selected(),
        replay::selected_m3(),
        replay::selected_actions(),
        replay::selected_m5(),
        replay::selected_m9(),
    ] {
        for (fixture, request) in set {
            requests.insert(fixture.name, request);
        }
    }
    assert!(requests.len() >= 130, "{}", requests.len());
    let (reading, acting): (Vec<_>, Vec<_>) =
        requests.iter().partition(|(_, request)| reads(request));

    let mut problems: Vec<String> = Vec::new();
    let mut compared = 0;
    for (name, request) in reading.into_iter().chain(acting) {
        let mutates = !reads(request);
        // A request that reads is asked three times of the same jobs. One that acts is asked of
        // jobs made for each ask, in an empty queue, so that they stand where the last ones did
        // and a position the answer says is the same.
        let mut acts_on = Swaps::default();
        if !mutates {
            acts_on = jobs_for(&stack, &local, request, 0).await;
        }
        let mut rounds: Vec<RawResponse> = Vec::new();
        for (round, output) in ["json", "xml", "json"].into_iter().enumerate() {
            if mutates {
                stack.call("mode=queue&name=purge").await;
                acts_on = jobs_for(&stack, &local, request, round).await;
            }
            acts_on.counter = Some(
                stack
                    .call("mode=history&limit=1")
                    .await
                    .get("history")
                    .get("last_history_update")
                    .num() as u64,
            );
            rounds.push(send_as(&stack.serve, &acts_on, request, output).await);
        }
        let [first, xml, second] = <[RawResponse; 3]>::try_from(rounds).unwrap();
        compared += 1;
        if first.header("content-type") != Some(JSON) {
            // A refusal or a page: the same in XML.
            let same = xml.status == first.status
                && xml.header("content-type") == first.header("content-type")
                && xml.body == first.body;
            if !same {
                problems.push(format!(
                    "{name}: a {} answer changed with the output",
                    first.status
                ));
            }
            continue;
        }
        if xml.header("content-type") != Some(XML) || xml.status != first.status {
            problems.push(format!(
                "{name}: {} {:?} for the XML of a {} answer",
                xml.status,
                xml.header("content-type"),
                first.status
            ));
            continue;
        }
        let (mode, _) = replay::mode_and_name(request);
        let is_status_element =
            ["change_cat", "change_opts", "change_script"].contains(&mode.as_str());
        let xml_text = by_appearance(&String::from_utf8_lossy(&xml.body));
        let root = match reader::parse(xml_text.as_bytes()) {
            Ok(root) => root,
            Err(error) => {
                problems.push(format!("{name}: {error}\n{xml_text}"));
                continue;
            }
        };
        let check = |json: &RawResponse| -> Result<(), String> {
            let text = by_appearance(&String::from_utf8_lossy(&json.body));
            let mut value: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
            if mode == "version" {
                value.as_object_mut().unwrap().remove("fusenet_version");
            }
            take_the_disk_from(&mut value, &root);
            reader::is_document_of(&value, &root, is_status_element)
        };
        let (one, two) = (check(&first), check(&second));
        if one.is_err() && two.is_err() {
            problems.push(format!(
                "{name}: {one:?} / {two:?}\nxml: {xml_text}\njson: {}",
                String::from_utf8_lossy(&first.body)
            ));
        }
    }
    println!("{compared} requests asked in JSON and in XML");
    assert!(problems.is_empty(), "{}", problems.join("\n\n"));
    assert!(compared >= 130, "{compared}");
}
