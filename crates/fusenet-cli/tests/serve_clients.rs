//! Prowlarr and NZBHydra2 against the running binary, with the requests of the client corpus
//! (`fusenet-server/tests/client-requests/`, each written from the client's source with a
//! citation). The links they send are swapped for a link server on loopback, and the key for the
//! server's own; nothing else of the request changes. The jobs really download from a news
//! server, and the files are compared with `expected.sha256`.
//!
//! What each client reads (`docs/web-server/research/sabnzbd-api.md` 2.2 and 2.3):
//!
//! - Prowlarr: every category it maps exists, and `addurl` with every parameter in the query and
//!   an empty body.
//! - NZBHydra2: the test is `mode=queue` with a JSON content type, `queue.paused` is not null,
//!   `percentage` is read with `Integer.parseInt`, `timeleft` is `H:MM:SS` or `M:SS`, `get_cats`
//!   lists the category, `addfile` is a part `name` of type `application/xml`, and `addurl` is a
//!   POST with the parameters in the query. History is read with `archive=0`, newest first.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::time::{Duration, Instant};

use fusenet_testserver::{Faults, ServerConfig, TestServer};
use support::corpus::{RECORDED_KEY, entry};
use support::json::Json;
use support::origin::{Origin, Page};
use support::sab::{api, urlencode};
use support::serve::{Opts, Serve};
use support::{PASSWORD, USER, expected_outputs, fixture_source, tree_hashes};

const CASE: &str = "dod2-repair";

/// A news server with the fixture, a link server that serves its NZB, and a `fusenet serve`.
struct World {
    serve: Serve,
    origin: Origin,
    nzb: String,
    news: TestServer,
}

/// With `held`, the news server sends 25 kB/s a connection and holds the last article of the
/// fixture's first file, so the jobs of it download until [`World::release`].
async fn world(name: &str, held: bool) -> World {
    let source = fixture_source(CASE, 10_000);
    let nzb = source.nzb("news.test");
    let faults = if held {
        Faults {
            slow_bytes_per_sec: Some(25_000),
            hold: [support::last_article(&source, 0)].into(),
            ..Faults::default()
        }
    } else {
        Faults::default()
    };
    let news = TestServer::start(ServerConfig {
        credentials: Some((USER.into(), PASSWORD.into())),
        faults,
        ..ServerConfig::new(source)
    })
    .await
    .unwrap();
    let origin = Origin::start().await;
    origin.set("/getnzb/abc123.nzb", Page::ok(nzb.clone().into_bytes()));
    origin.set("/getnzb/second.nzb", Page::ok(nzb.clone().into_bytes()));
    let config = format!(
        "work_dir = \"~/dl/incomplete\"\n\n[web]\nlisten = \"{{listen}}\"\n\n\
         [downloads]\ncomplete_dir = \"~/dl/complete\"\n\n\
         [[server]]\nname = \"news\"\nhost = \"127.0.0.1\"\nport = {}\ntls = false\n\
         username = \"{USER}\"\npassword = \"{PASSWORD}\"\nconnections = 4\n",
        news.addr().port()
    );
    let serve = Serve::start(
        name,
        Opts {
            config: Some(config),
            ..Opts::default()
        },
    )
    .await;
    World {
        serve,
        origin,
        nzb,
        news,
    }
}

impl World {
    /// Lets the held article go, so the jobs can finish.
    fn release(&self) {
        self.news.set_faults(Faults::default());
    }

    fn key(&self) -> String {
        self.serve.key("api_key")
    }

    /// The path of a corpus request with the server's key, and the link of the indexer replaced
    /// by one of the link server's, which keeps its own path.
    fn corpus(&self, name: &str, link_path: &str) -> support::corpus::Entry {
        entry(name).replace(RECORDED_KEY, &self.key()).replace(
            "https%3A%2F%2Findexer.example%2Fgetnzb%2Fabc123.nzb",
            &urlencode(&self.origin.url(link_path)),
        )
    }

    fn complete(&self) -> std::path::PathBuf {
        self.serve.scratch.root.join("dl/complete")
    }

    async fn history(&self, query: &str) -> Json {
        api(&self.serve, &format!("mode=history&{query}"), &self.key()).await
    }

    /// Waits for `id` to be completed in the history, and gives its slot.
    async fn completed(&self, id: &str) -> Json {
        let started = Instant::now();
        loop {
            let history = self.history("limit=0&archive=0").await;
            let slot = history
                .get("history")
                .get("slots")
                .arr()
                .iter()
                .find(|slot| slot.get("nzo_id").str() == id)
                .cloned();
            if let Some(slot) = slot {
                match slot.get("status").str() {
                    "Completed" => return slot,
                    "Failed" => panic!("{slot:?}"),
                    _ => {}
                }
            }
            assert!(
                started.elapsed() < Duration::from_secs(60),
                "{id} never completed"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

fn first_id(answer: &Json) -> String {
    assert!(answer.get("status").bool(), "{answer:?}");
    answer.get("nzo_ids").arr()[0].str().to_owned()
}

#[tokio::test(flavor = "multi_thread")]
async fn prowlarr_adds_a_link_with_an_empty_post_and_the_job_downloads_into_the_category_folder() {
    let world = world("prowlarr-addurl", false).await;

    // Prowlarr's test: every category it maps exists, so the three defaults are there.
    let cats = api(&world.serve, "mode=get_cats", &world.key()).await;
    let cats: Vec<&str> = cats.get("categories").arr().iter().map(Json::str).collect();
    for wanted in ["tv", "movies", "music"] {
        assert!(cats.contains(&wanted), "{cats:?}");
    }

    let request = world.corpus("prowlarr-addurl", "/getnzb/abc123.nzb");
    let response = world.serve.send(&request.request()).await;
    assert_eq!(response.status, 200, "{}", response.text());
    let id = first_id(&response.json());
    let slot = world.completed(&id).await;

    let folder = world.complete().join("tv").join("abc123");
    assert_eq!(
        slot.get("name").str(),
        "abc123",
        "the name is the link's file"
    );
    assert_eq!(slot.get("storage").str(), folder.to_str().unwrap());
    assert_eq!(slot.get("category").str(), "tv");
    assert_eq!(tree_hashes(&folder), expected_outputs(CASE));
    assert_eq!(world.origin.requests().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn nzbhydra2_tests_adds_by_upload_and_by_link_and_reads_the_queue_and_the_history() {
    let world = world("hydra2", true).await;

    // Its test: mode=queue with a JSON content type, and a paused that is not null.
    let response = world
        .serve
        .get(&format!(
            "/api?apikey={}&output=json&mode=queue",
            world.key()
        ))
        .await;
    assert_eq!(response.status, 200);
    assert!(
        response
            .header("content-type")
            .is_some_and(|value| value.starts_with("application/json")),
        "{:?}",
        response.header("content-type")
    );
    assert!(matches!(
        response.json().get("queue").get("paused"),
        Json::Bool(_)
    ));
    let cats = api(&world.serve, "mode=get_cats", &world.key()).await;
    assert!(cats.get("categories").arr().iter().any(|c| c.str() == "tv"));

    // addfile, as OkHttp writes it: a part `name`, whose type is application/xml.
    let upload = entry("nzbhydra2-addfile").replace(RECORDED_KEY, &world.key());
    let boundary = upload
        .headers
        .iter()
        .find(|(name, _)| name == "Content-Type")
        .and_then(|(_, value)| value.split("boundary=").nth(1))
        .unwrap()
        .to_owned();
    let mut body = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"name\"; \
         filename=\"Show.S01E01.720p.nzb\"\r\nContent-Type: application/xml\r\n\
         Content-Length: {}\r\n\r\n",
        world.nzb.len()
    )
    .into_bytes();
    body.extend_from_slice(world.nzb.as_bytes());
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    let mut sent = upload.request();
    sent = sent.body(body);
    let response = world.serve.send(&sent).await;
    assert_eq!(response.status, 200, "{}", response.text());
    let by_upload = first_id(&response.json());

    // addurl: a POST with every parameter in the query and nothing in the body.
    let link = world
        .corpus("nzbhydra2-addurl", "/getnzb/second.nzb")
        .replace("Show.S01E01.720p.nzb", "Second.Release.nzb");
    let response = world.serve.send(&link.request()).await;
    assert_eq!(response.status, 200, "{}", response.text());
    let by_link = first_id(&response.json());

    // While the first downloads, the queue says what its parsers can read.
    let started = Instant::now();
    let mut saw_downloading = false;
    while !saw_downloading {
        let queue = api(&world.serve, "mode=queue", &world.key()).await;
        for slot in queue.get("queue").get("slots").arr() {
            let percentage = slot.get("percentage").str();
            assert!(
                percentage.parse::<i32>().is_ok(),
                "Integer.parseInt of {percentage:?}"
            );
            let timeleft = slot.get("timeleft").str();
            let parts: Vec<&str> = timeleft.split(':').collect();
            assert!(
                (parts.len() == 2 || parts.len() == 3)
                    && parts.iter().all(|part| part.parse::<u32>().is_ok()),
                "H:MM:SS or M:SS, not {timeleft:?}"
            );
            saw_downloading |= slot.get("status").str() == "Downloading";
        }
        assert!(started.elapsed() < support::PATIENCE, "{queue:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    world.release();
    let first = world.completed(&by_upload).await;
    let second = world.completed(&by_link).await;
    // `.nzb` is no part of a job's name: SABnzbd strips it from nzbname and from a file name.
    assert_eq!(first.get("name").str(), "Show.S01E01.720p");
    assert_eq!(second.get("name").str(), "Second.Release");
    for (slot, name) in [(first, "Show.S01E01.720p"), (second, "Second.Release")] {
        let folder = world.complete().join("tv").join(name);
        assert_eq!(slot.get("storage").str(), folder.to_str().unwrap());
        assert_eq!(tree_hashes(&folder), expected_outputs(CASE), "{name}");
    }

    // History as it reads it: archive=0, the newest first.
    let history = world.history("archive=0&limit=10").await;
    let order: Vec<&str> = history
        .get("history")
        .get("slots")
        .arr()
        .iter()
        .map(|slot| slot.get("nzo_id").str())
        .collect();
    assert_eq!(order, [by_link.as_str(), by_upload.as_str()]);
    let times: Vec<f64> = history
        .get("history")
        .get("slots")
        .arr()
        .iter()
        .map(|slot| slot.get("completed").num())
        .collect();
    assert!(times[0] >= times[1], "{times:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_corpus_request_with_the_nzb_key_adds_and_the_full_key_is_not_needed_for_it() {
    let world = world("corpus-nzb-key", false).await;
    let request = world
        .corpus("prowlarr-addurl", "/getnzb/abc123.nzb")
        .replace(&world.key(), &world.serve.key("nzb_key"));
    let response = world.serve.send(&request.request()).await;
    assert_eq!(response.status, 200, "{}", response.text());
    let id = first_id(&response.json());
    // The NZB key does not reach this machine: the job ends at once, naming the setting.
    let started = Instant::now();
    loop {
        let history = world.history("limit=0").await;
        if let Some(slot) = history
            .get("history")
            .get("slots")
            .arr()
            .iter()
            .find(|slot| slot.get("nzo_id").str() == id)
        {
            assert_eq!(slot.get("status").str(), "Failed");
            assert!(
                slot.get("fail_message")
                    .str()
                    .contains("addurl_allowed_hosts"),
                "{slot:?}"
            );
            break;
        }
        assert!(started.elapsed() < Duration::from_secs(20));
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(world.origin.connections(), 0);
}
