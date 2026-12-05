//! The SABnzbd conformance replay against the running binary: every recorded 4.5.4 request that
//! the server answers (`fusenet-server/tests/support/replay.rs` picks them) is sent over HTTP to a
//! real `fusenet serve`, with the recording's keys, ids and ports swapped for the server's own,
//! and each answer is compared with the recording by status, content type and JSON type tree.
//! The only differences allowed are those of `crates/fusenet-server/tests/sab-deviations.toml`,
//! each with its reason.
//!
//! Five sets run. M2's 28 (`version`, `auth`, `get_config`, `get_cats`, `fullstatus` and the
//! refusals) are answered from the settings alone. M3's 54 add a job or list the queue or the
//! history, against a scenario built through the same API: jobs that completed, one that
//! failed, one that was archived, one downloading, jobs waiting at each priority and one whose
//! link is being tried again. M3's 23 Tier 1 actions (pause and resume of the queue, and of
//! jobs, delete, priority, and the history delete) each get a job made for them to act on.
//! M5's 5 (`config` `speedlimit` and `set_pause`, and `server_stats`) change the settings file and the
//! queue, so only this file replays them. M9's 27 are the Tier 2 modes: the edits of the queue and
//! of a job, `retry`, `addlocalfile` and `set_config`, each against a job or a file made for it. `fusenet-server/tests/sab_conformance*.rs` replay the first two sets through the mapping
//! alone, so a difference that only the router, the handler, the dispatcher or the real settings
//! make shows here.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

/// The harness of `fusenet-server/tests/support`, which the server's own tests use.
#[path = "../../fusenet-server/tests/support/kit.rs"]
mod kit;

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use fusenet_testserver::{Faults, ServerConfig, TestServer};
use kit::curl::{CurlRequest, FormPart};
use kit::rawhttp;
use kit::replay::{self, FULL, NZB, ROTATED};
use kit::shape::Response;
use support::json::Json;
use support::origin::{Origin, Page};
use support::sab::{added, api, nzb as small_nzb, upload, urlencode};
use support::serve::{Opts, Serve};
use support::{PASSWORD, Scratch, USER, files_source};

/// What the recording's session had, so that every list that is not empty in a recording is not
/// empty here: one news server, a category besides the default, and a warning.
async fn start(news: &TestServer, downloads: &str) -> Serve {
    start_named(news, downloads, "news").await
}

/// As [`start`], with the news server named `name`.
async fn start_named(news: &TestServer, downloads: &str, name: &str) -> Serve {
    let config = format!(
        "work_dir = \"~/dl/incomplete\"\n\n[web]\nlisten = \"{{listen}}\"\n\n\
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
struct Swaps {
    ids: BTreeMap<String, String>,
    link_port: Option<u16>,
    counter: Option<u64>,
}

fn swap(serve: &Serve, swaps: &Swaps, text: &str) -> String {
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

async fn answer_with(serve: &Serve, swaps: &Swaps, request: &CurlRequest) -> Response {
    answer_with_files(serve, swaps, request, kit::curl::stand_in_file).await
}

/// As [`answer_with`], with `file` giving the bytes of each file the request uploads.
async fn answer_with_files(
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

async fn answer(serve: &Serve, request: &CurlRequest) -> Response {
    assert!(
        request.form.is_empty() && !request.has_data,
        "{request:?} has a body"
    );
    answer_with(serve, &Swaps::default(), request).await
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
    let serve = start(&news, "").await;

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

/// A server, a news server behind it, and a server of links, with the jobs the recordings had.
struct World {
    serve: Serve,
    news: TestServer,
    origin: Origin,
    /// The folder `local_roots` names, where `addlocalfile` may read.
    local: Scratch,
    ids: BTreeMap<String, String>,
}

async fn call(serve: &Serve, query: &str) -> Json {
    api(serve, query, &serve.key("api_key")).await
}

fn slots<'a>(answer: &'a Json, list: &str) -> &'a [Json] {
    answer.get(list).get("slots").arr()
}

/// Polls until `check` holds of the answer to `query`, and gives that answer.
async fn until(serve: &Serve, what: &str, query: &str, check: impl Fn(&Json) -> bool) -> Json {
    let started = Instant::now();
    loop {
        let answer = call(serve, query).await;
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

/// The history lists `id` with `status`.
async fn finished(serve: &Serve, id: &str, status: &str) {
    until(
        serve,
        &format!("{id} never was {status}"),
        "mode=history&limit=0",
        |answer| {
            slots(answer, "history")
                .iter()
                .any(|slot| slot.get("nzo_id").str() == id && slot.get("status").str() == status)
        },
    )
    .await;
}

/// The queue lists `id` with `status`.
async fn queued(serve: &Serve, id: &str, status: &str) {
    until(
        serve,
        &format!("{id} never was {status}"),
        "mode=queue",
        |answer| {
            slots(answer, "queue")
                .iter()
                .any(|slot| slot.get("nzo_id").str() == id && slot.get("status").str() == status)
        },
    )
    .await;
}

impl World {
    async fn start() -> Self {
        let post = files_source(
            &[
                ("Show.S01E01.720p.mkv", 300_000),
                ("Show.S01E01.nfo", 1_200),
            ],
            50_000,
        );
        let nzb = post.nzb("news.test");
        let missing = files_source(&[("Broken.Release.mkv", 60_000)], 50_000).nzb("news.test");
        let news = TestServer::start(ServerConfig {
            credentials: Some((USER.into(), PASSWORD.into())),
            faults: Faults::default(),
            ..ServerConfig::new(post)
        })
        .await
        .unwrap();
        let origin = Origin::start().await;
        origin.set("/Show.S01E01.720p.nzb", Page::ok(nzb.into_bytes()));
        origin.set("/Broken.Release.nzb", Page::ok(missing.into_bytes()));
        origin.set("/gone.nzb", Page::status(404));
        let local = Scratch::new("sab-local");
        let serve = start(
            &news,
            &format!(
                "addurl_allowed_hosts = [\"127.0.0.1\"]\nlocal_roots = [{:?}]\n",
                local.root.display().to_string()
            ),
        )
        .await;
        Self {
            serve,
            news,
            origin,
            local,
            ids: BTreeMap::new(),
        }
    }

    fn swaps(&self) -> Swaps {
        Swaps {
            ids: self.ids.clone(),
            link_port: Some(self.origin.addr.port()),
            counter: None,
        }
    }

    /// Adds the post of the news server as `name`, with `extra` in the query.
    async fn add_post(&self, name: &str, extra: &str) -> String {
        let nzb = files_source(
            &[
                ("Show.S01E01.720p.mkv", 300_000),
                ("Show.S01E01.nfo", 1_200),
            ],
            50_000,
        )
        .nzb("news.test");
        let query = format!("mode=addfile&nzbname={}{extra}", urlencode(name));
        added(
            &upload(
                &self.serve,
                &query,
                &self.serve.key("api_key"),
                &[("name", &format!("{name}.nzb"), nzb.as_bytes())],
            )
            .await,
        )
    }

    /// Adds an NZB of its own that no server has, which waits.
    async fn add_waiting(&self, name: &str, extra: &str) -> String {
        let query = format!("mode=addfile&nzbname={}{extra}", urlencode(name));
        added(
            &upload(
                &self.serve,
                &query,
                &self.serve.key("api_key"),
                &[("name", &format!("{name}.nzb"), &small_nzb(name, None))],
            )
            .await,
        )
    }

    /// Adds a link to `path` of the link server.
    async fn add_link(&self, path: &str, name: &str, extra: &str) -> String {
        self.add_link_to(&self.origin.url(path), name, extra).await
    }

    async fn add_link_to(&self, link: &str, name: &str, extra: &str) -> String {
        let query = format!(
            "mode=addurl&name={}&nzbname={}{extra}&apikey={}&output=json",
            urlencode(link),
            urlencode(name),
            self.serve.key("api_key")
        );
        let response = self
            .serve
            .send(&support::serve::Req::post(&format!("/api?{query}")))
            .await;
        added(&response.json())
    }

    /// What the recordings had in the history, and then in the queue. The history is built in
    /// the order the recorded session finished its jobs, newest last: an upload that completed,
    /// a link that failed, an upload, a link that completed, an upload, and a link that was
    /// archived, so that `start=1` and `limit=1` land on the slots the recordings show.
    async fn populate(&mut self) {
        let shown = self.add_post("Show.S01E01.720p", "").await;
        finished(&self.serve, &shown, "Completed").await;
        let broken = self
            .add_link("/Broken.Release.nzb", "Form.Body.Add", "")
            .await;
        finished(&self.serve, &broken, "Failed").await;
        let dup = self.add_post("Dup.Test", "").await;
        finished(&self.serve, &dup, "Completed").await;
        let from_url = self
            .add_link("/Show.S01E01.720p.nzb", "From.Url", "&cat=tv")
            .await;
        finished(&self.serve, &from_url, "Completed").await;
        self.ids.insert("vjooqceu".into(), from_url);
        // The newest row of the history, which `limit=1` shows: an episode, as the recording's
        // was, so that its series key is a string there and here.
        let dup = self.add_post("Show.S01E01.720p", "").await;
        finished(&self.serve, &dup, "Completed").await;
        let archived = self
            .add_link("/Show.S01E01.720p.nzb", "Archived.Job", "&cat=tv")
            .await;
        finished(&self.serve, &archived, "Completed").await;
        let deleted = call(
            &self.serve,
            &format!("mode=history&name=delete&value={archived}&archive=1"),
        )
        .await;
        assert!(deleted.get("status").bool());

        // From here the news server is too slow for a job to finish while the replay runs.
        self.news.set_faults(Faults {
            slow_bytes_per_sec: Some(3_000),
            ..Faults::default()
        });
        let running = self.add_post("Running.Now", "").await;
        queued(&self.serve, &running, "Downloading").await;
        let first = self.add_waiting("Show.S01E01.720p", "&cat=tv").await;
        self.ids.insert("63jseyib".into(), first);
        let second = self.add_waiting("Renamed.By.Client", "&cat=tv").await;
        self.ids.insert("iyb3p50y".into(), second);
        for name in ["Force.One", "Force.Two"] {
            self.add_waiting(name, "&priority=2").await;
        }
        self.add_waiting("Dup.Test.Alternative", "").await;
        // A link that does not answer is tried again after a wait, which its slot says in a label.
        let unreachable = self
            .add_link_to("http://127.0.0.1:9/nope.nzb", "Dup.Link.Retry", "")
            .await;
        until(
            &self.serve,
            "a link is tried again",
            "mode=queue",
            |answer| {
                slots(answer, "queue").iter().any(|slot| {
                    slot.get("nzo_id").str() == unreachable && !slot.get("labels").arr().is_empty()
                })
            },
        )
        .await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn every_m3_fixture_matches_its_recording_or_deviates_on_purpose_through_the_binary() {
    let mut world = World::start().await;
    world.populate().await;
    let mut swaps = world.swaps();
    let mut answers = BTreeMap::new();
    for (fixture, request) in replay::selected_m3() {
        swaps.counter = Some(
            call(&world.serve, "mode=history&limit=1")
                .await
                .get("history")
                .get("last_history_update")
                .num() as u64,
        );
        let answer = answer_with(&world.serve, &swaps, &request).await;
        if std::env::var("SHOW").is_ok_and(|name| name == fixture.name) {
            println!("{}", String::from_utf8_lossy(&answer.body));
        }
        answers.insert(fixture.name.clone(), answer);
    }
    replay::judge_m3(&answers).assert_clean("through the binary, M3");
}

#[tokio::test(flavor = "multi_thread")]
async fn every_tier_1_action_matches_its_recording_or_deviates_on_purpose_through_the_binary() {
    let world = World::start().await;
    let mut answers = BTreeMap::new();
    for (fixture, request) in replay::selected_actions() {
        // The job each recorded id stood for, made for this request to act on. A queue action
        // acts on a job that waits, and the history delete on one that failed at once.
        let history = request.target.contains("mode=history");
        let mut swaps = world.swaps();
        let text = format!("{request:?}");
        for recorded in recorded_ids(&text) {
            let id = if recorded == "nope" {
                continue;
            } else if history {
                let id = world.add_link("/gone.nzb", &recorded, "").await;
                finished(&world.serve, &id, "Failed").await;
                id
            } else {
                world.add_waiting(&format!("For.{recorded}"), "").await
            };
            swaps.ids.insert(recorded, id);
        }
        answers.insert(
            fixture.name.clone(),
            answer_with(&world.serve, &swaps, &request).await,
        );
    }
    replay::judge_actions(&answers).assert_clean("through the binary, Tier 1 actions");
}

/// The Tier 2 recordings whose job is one that has finished, not one that waits.
const HISTORY_SIDE: &[&str] = &["history_mark_completed", "retry_failed"];

/// Where the `addlocalfile` recording read its NZB, and the file's name in it.
const RECORDED_LOCAL_DIR: &str = "/tmp/sabrun/web";
const RECORDED_LOCAL_FILE: &str = "Show.S01E01.720p.nzb";

#[tokio::test(flavor = "multi_thread")]
async fn every_tier_2_fixture_matches_its_recording_or_deviates_on_purpose_through_the_binary() {
    let world = World::start().await;
    std::fs::write(
        world.local.root.join(RECORDED_LOCAL_FILE),
        small_nzb("Local.Add", None),
    )
    .unwrap();
    // The `warnings` recording lists some. A percent speed limit with no `bandwidth_max` changes
    // nothing and writes a warning before it answers, so the list has an entry whatever else
    // the server wrote down.
    call(&world.serve, "mode=config&name=speedlimit&value=50").await;
    let mut answers = BTreeMap::new();
    for (fixture, mut request) in replay::selected_m9() {
        // The job each recorded id stood for, made for this request to act on: one that
        // waits, or for the two modes that act on history, one that failed at once.
        let history = HISTORY_SIDE.contains(&fixture.name.as_str());
        let mut swaps = world.swaps();
        for recorded in recorded_ids(&format!("{request:?}")) {
            if recorded == "nope" || recorded == "nonexistent" {
                continue;
            }
            let id = if history {
                let id = world.add_link("/gone.nzb", &recorded, "").await;
                finished(&world.serve, &id, "Failed").await;
                id
            } else {
                world.add_waiting(&format!("For.{recorded}"), "").await
            };
            swaps.ids.insert(recorded, id);
        }
        request.target = request
            .target
            .replace(RECORDED_LOCAL_DIR, &world.local.root.display().to_string());
        answers.insert(
            fixture.name.clone(),
            answer_with(&world.serve, &swaps, &request).await,
        );
    }
    replay::judge_m9(&answers).assert_clean("through the binary, Tier 2");
}

/// The ids a request names, without their prefix, each once.
fn recorded_ids(text: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for part in text.split("SABnzbd_nzo_").skip(1) {
        let id: String = part
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        if !found.contains(&id) {
            found.push(id);
        }
    }
    found
}

/// Sets `no_dupes` as the recordings `dup_set_discard`, `dup_set_pause` and `dup_set_fail` did,
/// through `set_config`, and reads the policy back as they answered.
async fn set_policy(serve: &Serve, policy: &str) {
    let number = ["off", "discard", "pause", "fail", "tag"]
        .iter()
        .position(|name| *name == policy)
        .unwrap();
    let answer = call(
        serve,
        &format!("mode=set_config&section=misc&keyword=no_dupes&value={number}"),
    )
    .await;
    assert_eq!(
        answer.get("config").get("misc").get("no_dupes").num(),
        number as f64
    );
}

/// Sends the recorded request `name`, uploading `nzb` where the recording uploaded a file, and
/// says the recording and our answer after the type trees, the status and the content type are
/// found to be the same.
async fn replay_one(
    serve: &Serve,
    recorded: &BTreeMap<String, (kit::fixtures::Fixture, CurlRequest)>,
    nzb: &[u8],
    name: &str,
) -> (Response, Response) {
    let (fixture, request) = &recorded[name];
    let answer = answer_with_files(serve, &Swaps::default(), request, |_| nzb.to_vec()).await;
    let found: Vec<String> =
        kit::shape::compare(&fixture.response, &answer, kit::shape::Mode::Exact)
            .iter()
            .map(ToString::to_string)
            .collect();
    assert!(found.is_empty(), "{name}: {found:?}");
    (fixture.response.clone(), answer)
}

/// The one id an add answered.
fn id_of(answer: &Response) -> String {
    let body: serde_json::Value = serde_json::from_slice(&answer.body).unwrap();
    body["nzo_ids"][0].as_str().unwrap().to_owned()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_duplicate_fixtures_get_their_recorded_answers_under_each_policy_through_the_binary() {
    let post = files_source(
        &[
            ("Show.S01E01.720p.mkv", 300_000),
            ("Show.S01E01.nfo", 1_200),
        ],
        50_000,
    );
    let nzb = post.nzb("news.test").into_bytes();
    let news = TestServer::start(ServerConfig {
        credentials: Some((USER.into(), PASSWORD.into())),
        faults: Faults::default(),
        ..ServerConfig::new(post)
    })
    .await
    .unwrap();
    let serve = start(&news, "no_dupes = \"discard\"\n").await;
    let recorded = replay::selected_duplicates();
    let send = |name: &'static str| replay_one(&serve, &recorded, &nzb, name);

    // A queued job, and a duplicate of it under each of the three policies that hold it back.
    let (recording, answer) = send("addfile_dup_first").await;
    replay::assert_same_values("addfile_dup_first", &recording, &answer);
    let first = id_of(&answer);
    let (recording, answer) = send("addfile_dup_discard").await;
    replay::assert_same_values("addfile_dup_discard", &recording, &answer);
    let second = id_of(&answer);
    set_policy(&serve, "pause").await;
    let (recording, answer) = send("addfile_dup_pause").await;
    replay::assert_same_values("addfile_dup_pause", &recording, &answer);
    let third = id_of(&answer);
    set_policy(&serve, "fail").await;
    let (recording, answer) = send("addfile_dup_fail").await;
    replay::assert_same_values("addfile_dup_fail", &recording, &answer);
    let fourth = id_of(&answer);
    let (recording, answer) = send("queue_dups").await;
    replay::assert_same_values("queue_dups", &recording, &answer);

    // With the alternatives gone and the first job run, a duplicate of a completed job is
    // judged by the policy: discarded under discard, failed under fail.
    let gone = call(
        &serve,
        &format!("mode=queue&name=delete&value={second},{third},{fourth}"),
    )
    .await;
    assert!(gone.get("status").bool());
    let (recording, answer) = send("history_dups").await;
    replay::assert_same_values("history_dups", &recording, &answer);
    let resumed = call(&serve, &format!("mode=queue&name=resume&value={first}")).await;
    assert!(resumed.get("status").bool());
    finished(&serve, &first, "Completed").await;

    set_policy(&serve, "discard").await;
    let (recording, answer) = send("addfile_dup_of_history_discard").await;
    replay::assert_same_values("addfile_dup_of_history_discard", &recording, &answer);
    set_policy(&serve, "fail").await;
    let (recording, answer) = send("addfile_dup_of_history_fail").await;
    replay::assert_same_values("addfile_dup_of_history_fail", &recording, &answer);
    finished(&serve, &id_of(&answer), "Failed").await;

    // The failed duplicate is the newest row, with its message and no run behind it.
    let (recording, answer) = send("history_dups_after").await;
    replay::assert_same_values("history_dups_after", &recording, &answer);
}

#[tokio::test(flavor = "multi_thread")]
async fn every_m5_fixture_matches_its_recording_or_deviates_on_purpose_through_the_binary() {
    let news = TestServer::start(ServerConfig {
        credentials: Some((USER.into(), PASSWORD.into())),
        faults: Faults::default(),
        ..ServerConfig::new(files_source(&[("a.bin", 1000)], 500))
    })
    .await
    .unwrap();
    let serve = start_named(
        &news,
        "bandwidth_max = \"1MB/s\"\n",
        replay::RECORDED_SERVER,
    )
    .await;
    let mut answers = BTreeMap::new();
    for (fixture, request) in replay::selected_m5() {
        answers.insert(fixture.name.clone(), answer(&serve, &request).await);
    }
    let today =
        fusenet_server::domain::stats::Calendar::of(fusenet_server::domain::Timestamp::now()).today;
    replay::judge_m5(&answers, &today).assert_clean("through the binary, M5");
}
