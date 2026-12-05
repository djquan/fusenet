//! The media managers that add to the SABnzbd API and poll it (Tier 2), played against the
//! running binary the way each of them sends its requests, from their source
//! (`docs/web-server/research/sabnzbd-api.md` 2.3 and trap T17):
//!
//! - Mylar3: `version` with no key and at least 3.2.0, the key read back with
//!   `get_config&section=misc&keyword=api_key`, `addurl` with every parameter in a urlencoded
//!   POST body, then `queue` and `history` with `nzo_ids` of the new id.
//! - LazyLibrarian: `auth`, then `get_cats` with its category in it, `status` a real JSON bool.
//! - Medusa and SickChill: `auth`, the 403 texts, and `addfile` with the parameters in the
//!   multipart body (Medusa) or in the query (SickChill).
//! - Headphones: `addfile` with the part named `nzbfile`, and `get_config&section=misc` with
//!   `replace_spaces` and `replace_dots`.
//! - CouchPotato: `version` split on dots into integers, `addfile` with `nzbfile`, the polls and
//!   the removals.
//!
//! The server has a news server behind it, so the jobs they add complete.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use support::clients::{World, dotted, expect_kinds, ids, is_json, kind, raw, slot_in};
use support::corpus::{RECORDED_KEY, entry};
use support::json::Json;
use support::origin::{Origin, Page};
use support::sab::urlencode;
use support::serve::Req;
use support::stack::{Make, Stack};
use support::{hex, tree_hashes};

const KEY_REQUIRED: &str = "API Key Required";
const KEY_INCORRECT: &str = "API Key Incorrect";
const WRONG_KEY: &str = "0123456789abcdef0123456789abcdef";

/// A news server with one file of three articles, and a category `books` besides the three
/// the server starts with.
async fn start(name: &str) -> Stack {
    Stack::start(
        name,
        Make {
            files: vec![("book.bin", 60_000)],
            part_size: 20_000,
            downloads: "[[category]]\nname = \"books\"\ndir = \"books\"\n".to_owned(),
            ..Make::default()
        },
    )
    .await
}

/// A multipart body as `requests` writes one: the fields first, then the file, whose part has a
/// `Content-Disposition` and no `Content-Type`.
fn requests_body(
    boundary: &str,
    fields: &[(&str, &str)],
    part: &str,
    file_name: &str,
    data: &[u8],
) -> Vec<u8> {
    let mut body = Vec::new();
    for (name, value) in fields {
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
            )
            .as_bytes(),
        );
    }
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"{part}\"; \
             filename=\"{file_name}\"\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(data);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    body
}

fn post_multipart(path: &str, user_agent: &str, body: Vec<u8>) -> Req {
    Req::post(path)
        .header("User-Agent", user_agent)
        .header("Accept", "*/*")
        .header(
            "Content-Type",
            &format!("multipart/form-data; boundary={BOUNDARY}"),
        )
        .body(body)
}

const BOUNDARY: &str = "a1b2c3d4e5f60718293a4b5c6d7e8f90";

/// The ids an add answered, as every one of these clients reads them: a real `true`, and
/// `nzo_ids[0]`.
fn first_id(answer: &Json) -> String {
    assert_eq!(answer.get("status"), &Json::Bool(true), "{answer:?}");
    assert!(!answer.has("error"), "{answer:?}");
    let ids = answer.get("nzo_ids").arr();
    assert_eq!(ids.len(), 1, "{answer:?}");
    ids[0].str().to_owned()
}

async fn until_listed(
    stack: &Stack,
    query: &str,
    what: &str,
    check: impl Fn(&Json) -> bool,
) -> Json {
    let started = Instant::now();
    loop {
        let answer = stack.call(query).await;
        if check(&answer) {
            return answer;
        }
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "{what}: {answer:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn mylar_tests_with_a_keyless_version_reads_the_key_back_and_adds_a_link_in_a_form_body() {
    let stack = start("mgr-mylar").await;
    let key = stack.key();
    let origin = Origin::start().await;
    origin.set("/api", Page::ok(stack.nzb.clone().into_bytes()));

    // The test: `version` with no key, which must be numeric and dotted, and 3.2.0 or later for
    // Mylar to poll with `nzo_ids`.
    let response = stack.serve.get("/api?mode=version&output=json").await;
    assert_eq!(response.status, 200);
    assert!(is_json(&response));
    let version = dotted(response.json().get("version").str());
    assert!(version >= vec![3, 2, 0], "{version:?}");

    // Then the key: Mylar stores what comes back, so it must be the full key, alone.
    let answer = stack
        .call("mode=get_config&section=misc&keyword=api_key")
        .await;
    assert_eq!(
        answer,
        Json::parse(&format!(r#"{{"config":{{"misc":{{"api_key":"{key}"}}}}}}"#))
    );
    let add_only = stack.serve.key("nzb_key");
    let refused = raw(
        &stack.serve,
        "mode=get_config&section=misc&keyword=api_key",
        &add_only,
    )
    .await;
    assert_eq!(
        (refused.status, refused.text()),
        (403, KEY_INCORRECT.to_owned())
    );
    assert!(
        !refused.everything().contains(&key),
        "{}",
        refused.everything()
    );

    // `addurl` with every parameter, the key included, in the urlencoded body of a POST.
    assert!(stack.call("mode=pause").await.get("status").bool());
    let other = stack.add("Other.Job").await;
    let link = origin.url("/api?apikey=downloadkey&cmd=downloadNZB&nzbname=Series+%231");
    let recorded = entry("mylar-addurl");
    assert_eq!(recorded.path, "/api", "nothing in the query");
    let body = String::from_utf8(recorded.body.clone())
        .unwrap()
        .replace(RECORDED_KEY, &key)
        .replace(
            "http%3A%2F%2Fmylar%3A8090%2Fapi%3Fapikey%3Ddownloadkey%26cmd%3DdownloadNZB%26nzbname%3DSeries%2B%25231",
            &urlencode(&link),
        );
    assert!(body.contains(&key) && body.contains(&urlencode(&link)));
    let keyless = recorded
        .request()
        .body(body.replace(&format!("apikey={key}&"), "").into_bytes());
    let refused = stack.serve.send(&keyless).await;
    assert_eq!(
        (refused.status, refused.text()),
        (403, KEY_REQUIRED.to_owned())
    );

    let response = stack
        .serve
        .send(&recorded.request().body(body.into_bytes()))
        .await;
    assert_eq!(response.status, 200, "{}", response.text());
    assert!(is_json(&response));
    let id = first_id(&response.json());
    assert_ne!(id, other);

    // The queue, as Mylar polls it: the one slot of its id, though another job is queued.
    let queue = until_listed(
        &stack,
        &format!("mode=queue&nzo_ids={id}"),
        "the link was never fetched",
        |answer| {
            answer
                .get("queue")
                .get("slots")
                .arr()
                .first()
                .is_some_and(|slot| slot.get("status").str() != "Grabbing")
        },
    )
    .await;
    let header = queue.get("queue");
    assert_eq!(header.get("noofslots").num(), 1.0);
    let slot = &header.get("slots").arr()[0];
    assert_eq!(slot.get("nzo_id").str(), id);
    assert_eq!(
        slot.get("filename").str(),
        "Series #1",
        "`+` and `%23` of the form body"
    );
    assert_eq!(slot.get("status").str(), "Queued");
    assert_eq!(origin.requests().len(), 1, "fetched once");
    for field in ["mbleft", "timeleft"] {
        assert_eq!(kind(slot.get(field)), "string", "{field}");
    }
    let waiting = stack
        .call(&format!("mode=history&nzo_ids={id}&failed=0"))
        .await;
    assert_eq!(waiting.get("history").get("noofslots").num(), 0.0);
    assert!(waiting.get("history").get("slots").arr().is_empty());

    // The history, once it ran: the one slot, with what Mylar reads of it.
    assert!(stack.call("mode=resume").await.get("status").bool());
    let started = Instant::now();
    let answer = loop {
        let answer = stack
            .call(&format!("mode=history&nzo_ids={id}&failed=0"))
            .await;
        if let Some(slot) = answer.get("history").get("slots").arr().first() {
            // Mylar acts on `Completed`, and on `Running` for a job that has a script.
            if matches!(slot.get("status").str(), "Completed" | "Running" | "Failed") {
                break answer;
            }
        }
        assert!(started.elapsed() < Duration::from_secs(60), "{answer:?}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    };
    let slot = slot_in(&answer, "history", &id).clone();
    assert_eq!(slot.get("status").str(), "Completed", "{slot:?}");
    let first_read = Path::new(slot.get("storage").str());
    assert!(
        !slot.get("storage").str().is_empty(),
        "an empty storage is a job still moving, and Mylar waits for it"
    );
    assert_eq!(
        tree_hashes(first_read),
        BTreeMap::from([(
            "book.bin".to_owned(),
            hex(&stack.source.expected_sha256(0).unwrap())
        )]),
        "the folder is final the first time a poll sees Completed"
    );
    assert_eq!(answer.get("history").get("noofslots").num(), 1.0);
    assert_eq!(ids(&answer, "history"), [id.as_str()]);
    let found = slot_in(&answer, "history", &id);
    expect_kinds(
        "history slot",
        found,
        &[
            ("script", "string"),
            ("nzb_name", "string"),
            ("storage", "string"),
            ("bytes", "number"),
            ("stage_log", "array"),
        ],
    );
    for stage in found.get("stage_log").arr() {
        expect_kinds("stage", stage, &[("name", "string"), ("actions", "array")]);
    }
    let storage = Path::new(found.get("storage").str());
    assert!(
        storage.is_absolute() && storage.is_dir(),
        "Mylar splits storage into a name and a folder: {storage:?}"
    );
    assert_eq!(
        storage.file_name().unwrap().to_str().unwrap(),
        found.get("name").str()
    );
    assert_eq!(found.get("fail_message").str(), "");
}

#[tokio::test(flavor = "multi_thread")]
async fn lazylibrarian_checks_auth_then_its_category_and_reads_status_as_a_json_bool() {
    let stack = start("mgr-lazylibrarian").await;
    let key = stack.key();
    let origin = Origin::start().await;
    origin.set("/getnzb/book.nzb", Page::ok(stack.nzb.clone().into_bytes()));
    let sab =
        |query: &str| format!("{query}&output=json&ma_username=ll&ma_password=pw&apikey={key}");

    // Its test: `auth` with `apikey=` and no `key=`, then `get_cats` with its category in it.
    let auth = stack.serve.get(&format!("/api?{}", sab("mode=auth"))).await;
    assert_eq!(auth.status, 200);
    assert_eq!(auth.json(), Json::parse(r#"{"auth":"apikey"}"#));
    let cats = stack
        .serve
        .get(&format!("/api?{}", sab("mode=get_cats")))
        .await;
    assert!(is_json(&cats));
    let names: Vec<String> = cats
        .json()
        .get("categories")
        .arr()
        .iter()
        .map(|name| name.str().to_owned())
        .collect();
    assert!(names.iter().any(|name| name == "books"), "{names:?}");
    // A wrong key shows as a body that is not JSON, which is its "check the API key".
    let wrong = raw(&stack.serve, "mode=get_cats", WRONG_KEY).await;
    assert_eq!(
        (wrong.status, wrong.text()),
        (403, KEY_INCORRECT.to_owned())
    );
    assert!(!is_json(&wrong));

    // The polls, with its limit.
    for (mode, list) in [("queue", "queue"), ("history", "history")] {
        let answer = stack
            .serve
            .get(&format!("/api?{}", sab(&format!("mode={mode}&limit=100"))))
            .await;
        assert!(answer.json().has(list), "{mode}");
    }

    // The add: `status is True` in Python is a JSON `true`, and `nzo_ids[0]` the id.
    let title = "Some Book - An Author";
    let query = sab(&format!(
        "mode=addurl&name={}&nzbname={}&cat=books&maxage=0",
        urlencode(&origin.url("/getnzb/book.nzb")),
        urlencode(title)
    ));
    let answer = stack.serve.get(&format!("/api?{query}")).await.json();
    let id = first_id(&answer);
    let done = stack.completed(&id).await;
    assert_eq!(done.get("name").str(), title);
    assert_eq!(done.get("category").str(), "books");
    let folder = stack.complete.join("books").join(title);
    assert_eq!(done.get("storage").str(), folder.to_str().unwrap());

    // Its removals answer `status` as a bool too.
    assert!(stack.call("mode=pause").await.get("status").bool());
    let queued = stack.add("Queued.Book").await;
    let removed = stack
        .serve
        .get(&format!(
            "/api?{}",
            sab(&format!(
                "mode=queue&name=delete&value={queued}&del_files=1"
            ))
        ))
        .await
        .json();
    assert_eq!(removed.get("status"), &Json::Bool(true), "{removed:?}");
    let gone = stack
        .serve
        .get(&format!(
            "/api?{}",
            sab(&format!("mode=history&name=delete&value={id}&del_files=1"))
        ))
        .await
        .json();
    assert_eq!(gone.get("status"), &Json::Bool(true), "{gone:?}");
    assert!(
        stack
            .find(&id)
            .await
            .is_none_or(|(list, _)| list != "history")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn medusa_and_sickchill_authenticate_get_the_403_texts_and_add_a_file_with_their_parameters()
{
    let stack = start("mgr-medusa").await;
    let key = stack.key();
    let serve = &stack.serve;

    // SickChill's `auth` carries no key at all; Medusa's carries `apikey` and the old `ma_` pair.
    for path in [
        "/api?mode=auth&output=json".to_owned(),
        format!("/api?mode=auth&output=json&ma_username=u&ma_password=p&apikey={key}"),
    ] {
        let auth = serve.get(&path).await;
        assert_eq!(auth.status, 200, "{path}");
        assert_eq!(auth.json(), Json::parse(r#"{"auth":"apikey"}"#), "{path}");
    }

    // The connection test: `queue` with the pair and the key; an `error` key is the failure.
    let queue = serve
        .get(&format!(
            "/api?mode=queue&output=json&ma_username=u&ma_password=p&apikey={key}"
        ))
        .await;
    assert_eq!(queue.status, 200);
    assert!(is_json(&queue));
    assert!(queue.json().has("queue") && !queue.json().has("error"));

    // No key, a blank one and a wrong one are the two 403 texts, and not JSON.
    for (what, key, text) in [
        ("no key", None, KEY_REQUIRED),
        ("a blank key", Some(""), KEY_REQUIRED),
        ("a wrong key", Some(WRONG_KEY), KEY_INCORRECT),
    ] {
        let mut path = "/api?mode=queue&output=json&ma_username=u&ma_password=p".to_owned();
        if let Some(key) = key {
            path.push_str(&format!("&apikey={key}"));
        }
        let response = serve.get(&path).await;
        assert_eq!(response.status, 403, "{what}");
        assert_eq!(response.text(), text, "{what}");
        assert!(!is_json(&response), "{what}");
    }

    // Medusa's `addfile`: the key and every parameter are fields before the file part, which is
    // named `name` and has no type.
    assert!(stack.call("mode=pause").await.get("status").bool());
    let body = requests_body(
        BOUNDARY,
        &[
            ("output", "json"),
            ("ma_username", "u"),
            ("ma_password", "p"),
            ("apikey", &key),
            ("cat", "tv"),
            ("priority", "1"),
            ("mode", "addfile"),
            ("nzbname", "Show.Name.S01E01"),
        ],
        "name",
        "name",
        stack.nzb.as_bytes(),
    );
    let response = serve.send(&post_multipart("/api", "Medusa", body)).await;
    assert_eq!(response.status, 200, "{}", response.text());
    let medusa = first_id(&response.json());
    let queue = stack.call("mode=queue").await;
    let slot = slot_in(&queue, "queue", &medusa);
    assert_eq!(slot.get("filename").str(), "Show.Name.S01E01");
    assert_eq!(slot.get("cat").str(), "tv");
    assert_eq!(slot.get("priority").str(), "High");

    // SickChill's: the parameters in the query, the file as `nzbfile`, no `nzbname`.
    let body = requests_body(
        BOUNDARY,
        &[],
        "nzbfile",
        "Show.Name.S01E02.nzb",
        stack.nzb.as_bytes(),
    );
    let path = format!(
        "/api?output=json&mode=addfile&ma_username=u&ma_password=p&apikey={key}&cat=tv&priority=1"
    );
    let response = serve.send(&post_multipart(&path, "SickChill", body)).await;
    assert_eq!(response.status, 200, "{}", response.text());
    let sickchill = first_id(&response.json());
    let queue = stack.call("mode=queue").await;
    assert_eq!(
        slot_in(&queue, "queue", &sickchill).get("filename").str(),
        "Show.Name.S01E02"
    );

    assert!(stack.call("mode=resume").await.get("status").bool());
    stack.completed(&medusa).await;
    stack.completed(&sickchill).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn headphones_uploads_the_part_nzbfile_and_reads_replace_spaces_and_replace_dots() {
    let stack = start("mgr-headphones").await;
    let key = stack.key();
    let recorded = entry("headphones-addfile").replace(RECORDED_KEY, &key);
    let boundary = recorded
        .headers
        .iter()
        .find(|(name, _)| name == "Content-Type")
        .and_then(|(_, value)| value.split("boundary=").nth(1))
        .unwrap()
        .to_owned();
    let body = requests_body(
        &boundary,
        &[],
        "nzbfile",
        "Artist - Album.nzb",
        stack.nzb.as_bytes(),
    );
    let response = stack.serve.send(&recorded.request().body(body)).await;
    assert_eq!(response.status, 200, "{}", response.text());
    let answer = response.json();
    assert!(
        answer.get("status").bool(),
        "`if response['status']`: {answer:?}"
    );
    let id = first_id(&answer);
    let done = stack.completed(&id).await;
    assert_eq!(done.get("name").str(), "Artist - Album");
    assert_eq!(done.get("category").str(), "music");

    // Only the parts `name` and `nzbfile` are read (T12).
    let other = requests_body(
        &boundary,
        &[],
        "nzb",
        "Artist - Album.nzb",
        stack.nzb.as_bytes(),
    );
    let response = stack.serve.send(&recorded.request().body(other)).await;
    assert_eq!(response.status, 200);
    assert!(!response.json().get("status").bool(), "{}", response.text());

    // `get_config&section=misc`, with no keyword: both renaming switches, as numbers.
    let config = raw(
        &stack.serve,
        "mode=get_config&section=misc&ma_username=u&ma_password=p",
        &key,
    )
    .await;
    assert!(is_json(&config));
    let misc = config.json();
    let misc = misc.get("config").get("misc");
    for field in ["replace_spaces", "replace_dots"] {
        assert_eq!(kind(misc.get(field)), "number", "{field}");
        assert!(matches!(misc.get(field).num() as u8, 0 | 1), "{field}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn couchpotato_splits_the_version_on_dots_uploads_nzbfile_and_removes_a_failed_job_both_ways()
{
    let world = World::start("mgr-couchpotato").await;
    let stack = &world.stack;
    let key = world.key();

    // `v = version.split('.')`, then `int(v[0]) == 0 and int(v[1]) < 7`.
    let version = world.raw("mode=version").await.json();
    let version = version.get("version").str().to_owned();
    assert_ne!(version, "develop");
    let parts = dotted(&version);
    assert!(
        parts.len() >= 2 && !(parts[0] == 0 && parts[1] < 7),
        "{version}"
    );

    // Its upload: the parameters in the query and a file part `nzbfile` named by the release.
    assert!(stack.call("mode=pause").await.get("status").bool());
    let body = requests_body(
        BOUNDARY,
        &[],
        "nzbfile",
        "Some.Movie.2020.nzb",
        &stack.nzb_of(0),
    );
    let path = format!(
        "/api?apikey={key}&output=json&mode=addfile&cat=movies&nzbname=Some.Movie.2020&priority=0"
    );
    let response = stack
        .serve
        .send(&post_multipart(&path, "CouchPotato", body))
        .await;
    assert_eq!(response.status, 200, "{}", response.text());
    let id = first_id(&response.json());

    // The poll of the queue: `paused` at the top and the four fields of a slot.
    let queue = stack.call("mode=queue").await;
    assert!(queue.get("queue").get("paused").bool());
    let slot = slot_in(&queue, "queue", &id);
    for field in ["nzo_id", "filename", "status", "timeleft"] {
        assert_eq!(kind(slot.get(field)), "string", "{field}");
    }
    assert!(!slot.get("filename").str().starts_with("ENCRYPTED / "));
    assert!(stack.call("mode=resume").await.get("status").bool());
    stack.completed(&id).await;

    // The poll of the history, `limit=15`: a completed job has no `fail_message`, a failed one has,
    // and `storage` is the folder.
    let history = stack.call("mode=history&limit=15").await;
    let done = slot_in(&history, "history", &id);
    assert_eq!(done.get("status").str(), "Completed");
    assert_eq!(done.get("fail_message").str(), "");
    assert!(Path::new(done.get("storage").str()).is_dir());
    let failed = slot_in(&history, "history", &world.failed);
    assert_eq!(failed.get("status").str(), "Failed");
    assert!(!failed.get("fail_message").str().is_empty());

    // `removeFailed` sends `del_files=1` to the queue and then to the history for the same id.
    // A job that is not in the queue is not an error, and a top-level `error` would be one.
    let from_queue = stack
        .call(&format!(
            "mode=queue&name=delete&del_files=1&value={}",
            world.failed
        ))
        .await;
    assert!(!from_queue.has("error"), "{from_queue:?}");
    let from_history = stack
        .call(&format!(
            "mode=history&name=delete&del_files=1&value={}",
            world.failed
        ))
        .await;
    assert_eq!(from_history, Json::parse(r#"{"status":true}"#));
    // `processComplete` removes a completed job without its files.
    let kept = stack
        .call(&format!("mode=history&name=delete&del_files=0&value={id}"))
        .await;
    assert_eq!(kept, Json::parse(r#"{"status":true}"#));
    assert!(
        Path::new(done.get("storage").str()).is_dir(),
        "the files stay"
    );
    let history = stack.call("mode=history&limit=15").await;
    assert_eq!(ids(&history, "history"), [world.done.as_str()]);
}
