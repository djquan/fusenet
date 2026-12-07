//! `GET /metrics` through the running binary (M9): Prometheus text exposition format 0.0.4, for
//! the full key only, with the numbers of a real job read back from the news server's own count,
//! and names that are hostile text written so that they cannot break the format.
//!
//! Run with `cargo test -p fusenet-cli --test cli serve_metrics::`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

#[path = "../../fusenet-server/tests/support/prometheus.rs"]
mod prometheus;

use std::time::{Duration, Instant};

use fusenet_server::domain::Timestamp;
use fusenet_server::domain::stats::Calendar;
use fusenet_testserver::{Faults, ServerConfig, TestServer};
use prometheus::Exposition;
use support::fleet::{Fleet, Spec};
use support::sab::{added, api, upload, urlencode};
use support::serve::{Opts, Req, Resp, Serve};
use support::{PASSWORD, USER, files_source};

const CONTENT_TYPE: &str = "text/plain; version=0.0.4; charset=utf-8";

/// A name of a server and of an indexer that no one should write, and that is a valid name in the
/// file: a quote, a backslash, a newline, a line that would be a metric if it were a line, a brace
/// and text that is not ASCII.
const HOSTILE: &str = "quo\"te\\back\nfusenet_evil 1\n} { # ünïcödé 日本語";

fn today() -> String {
    Calendar::of(Timestamp::now()).today
}

/// `text` as the contents of a TOML basic string.
fn toml_string(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
}

struct World {
    serve: Serve,
    news: TestServer,
    nzb: String,
}

/// A server with a news server named `server`, an indexer named `indexer` that is switched off,
/// and `web` lines in `[web]`.
async fn start(name: &str, server: &str, indexer: &str, web: &str, faults: Faults) -> World {
    let post = files_source(&[("a.bin", 300_000)], 50_000);
    let nzb = post.nzb("news.test");
    let news = TestServer::start(ServerConfig {
        credentials: Some((USER.into(), PASSWORD.into())),
        faults,
        ..ServerConfig::new(post)
    })
    .await
    .unwrap();
    let config = format!(
        "work_dir = \"~/dl/incomplete\"\n\n[web]\nlisten = \"{{listen}}\"\n{web}\n\
         [downloads]\ncomplete_dir = \"~/dl/complete\"\n\n\
         [[server]]\nname = \"{}\"\nhost = \"127.0.0.1\"\nport = {}\ntls = false\n\
         username = \"{USER}\"\npassword = \"{PASSWORD}\"\nconnections = 4\n\n\
         [[indexer]]\nid = 3\nname = \"{}\"\nurl = \"https://indexer.example\"\n\
         api_key = \"not-a-real-indexer-key\"\nenabled = false\n",
        toml_string(server),
        news.addr().port(),
        toml_string(indexer),
    );
    let serve = Serve::start(
        name,
        Opts {
            config: Some(config),
            ..Opts::default()
        },
    )
    .await;
    World { serve, news, nzb }
}

impl World {
    async fn scrape(&self) -> Resp {
        let request = Req::get("/metrics").header("X-Api-Key", &self.serve.key("api_key"));
        self.serve.send(&request).await
    }

    async fn read(&self) -> Exposition {
        let response = self.scrape().await;
        assert_eq!(response.status, 200, "{}", response.text());
        let text = response.text();
        Exposition::parse(&text).unwrap_or_else(|why| panic!("{why}\n{text}"))
    }

    async fn add(&self, name: &str) -> String {
        added(
            &upload(
                &self.serve,
                &format!("mode=addfile&nzbname={}", urlencode(name)),
                &self.serve.key("api_key"),
                &[("name", &format!("{name}.nzb"), self.nzb.as_bytes())],
            )
            .await,
        )
    }

    async fn call(&self, query: &str) -> support::json::Json {
        api(&self.serve, query, &self.serve.key("api_key")).await
    }

    async fn completed(&self, id: &str) {
        let started = Instant::now();
        loop {
            let history = self.call("mode=history&limit=0").await;
            let status = history
                .get("history")
                .get("slots")
                .arr()
                .iter()
                .find(|slot| slot.get("nzo_id").str() == id)
                .map(|slot| slot.get("status").str().to_owned());
            match status.as_deref() {
                Some("Completed") => return,
                Some("Failed") => panic!("{id} failed: {history:?}"),
                _ => {}
            }
            assert!(started.elapsed() < Duration::from_secs(60), "{history:?}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Polls the scrape until `check` holds of it.
    async fn until(&self, what: &str, check: impl Fn(&Exposition) -> bool) -> Exposition {
        let started = Instant::now();
        loop {
            let found = self.read().await;
            if check(&found) {
                return found;
            }
            assert!(started.elapsed() < Duration::from_secs(60), "{what}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

fn slow() -> Faults {
    Faults {
        slow_bytes_per_sec: Some(40_000),
        ..Faults::default()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_full_key_gets_the_exposition_with_its_content_type_and_no_other_credential_gets_anything()
 {
    let world = start("metrics-keys", "news", "Fake", "", Faults::default()).await;
    let response = world.scrape().await;
    assert_eq!(response.status, 200);
    assert_eq!(response.header("content-type"), Some(CONTENT_TYPE));
    assert_eq!(response.header("cache-control"), Some("no-store"));
    assert!(response.header("set-cookie").is_none());
    let text = response.text();
    let found = Exposition::parse(&text).unwrap_or_else(|why| panic!("{why}\n{text}"));
    assert_eq!(
        found.value(
            "fusenet_build_info",
            &[("version", env!("CARGO_PKG_VERSION"))]
        ),
        Some(1.0)
    );
    assert!(found.value("fusenet_uptime_seconds", &[]).unwrap() >= 0.0);

    // The same key by the other two ways an app sends it.
    let key = world.serve.key("api_key");
    for request in [
        Req::get(&format!("/metrics?apikey={key}")),
        Req::get("/metrics").header("Authorization", &format!("Bearer {key}")),
    ] {
        let response = world.serve.send(&request).await;
        assert_eq!(response.status, 200);
        assert_eq!(response.header("content-type"), Some(CONTENT_TYPE));
    }

    for (what, request) in [
        ("no key", Req::get("/metrics")),
        (
            "the NZB key",
            Req::get("/metrics").header("X-Api-Key", &world.serve.key("nzb_key")),
        ),
        (
            "the feed key",
            Req::get("/metrics").header("X-Api-Key", &world.serve.key("feed_key")),
        ),
        (
            "a wrong key",
            Req::get("/metrics").header("X-Api-Key", "not-a-key"),
        ),
        (
            "the NZB key in the query",
            Req::get(&format!("/metrics?apikey={}", world.serve.key("nzb_key"))),
        ),
        ("an empty key", Req::get("/metrics?apikey=")),
    ] {
        let response = world.serve.send(&request).await;
        assert_eq!((response.status, response.body.len()), (401, 0), "{what}");
        assert!(response.header("content-type").is_none(), "{what}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_url_base_nests_metrics_and_the_key_check_goes_with_it() {
    let world = start(
        "metrics-base",
        "news",
        "Fake",
        "url_base = \"/fusenet\"\n",
        Faults::default(),
    )
    .await;
    let key = world.serve.key("api_key");
    let nested = world
        .serve
        .send(&Req::get("/fusenet/metrics").header("X-Api-Key", &key))
        .await;
    assert_eq!(nested.status, 200);
    assert_eq!(nested.header("content-type"), Some(CONTENT_TYPE));
    Exposition::parse(&nested.text()).unwrap();
    let refused = world.serve.get("/fusenet/metrics").await;
    assert_eq!((refused.status, refused.body.len()), (401, 0));
}

#[tokio::test(flavor = "multi_thread")]
async fn before_any_job_every_series_is_at_zero_and_the_servers_in_the_settings_are_listed() {
    let world = start("metrics-idle", "news", "Fake", "", Faults::default()).await;
    let found = world.read().await;
    for state in [
        "grabbing",
        "queued",
        "held",
        "downloading",
        "post-processing",
        "paused",
    ] {
        assert_eq!(
            found.value("fusenet_queue_jobs", &[("state", state)]),
            Some(0.0),
            "{state}"
        );
    }
    assert_eq!(found.value("fusenet_queue_paused", &[]), Some(0.0));
    assert_eq!(
        found.value("fusenet_download_speed_bytes_per_second", &[]),
        Some(0.0)
    );
    assert_eq!(found.value("fusenet_queue_bytes_remaining", &[]), Some(0.0));
    for outcome in ["completed", "failed"] {
        assert_eq!(
            found.value("fusenet_history_jobs", &[("outcome", outcome)]),
            Some(0.0)
        );
    }
    assert_eq!(
        found.value("fusenet_server_bytes_total", &[("server", "news")]),
        Some(0.0)
    );
    for result in ["requested", "received"] {
        assert_eq!(
            found.value(
                "fusenet_server_articles_total",
                &[("server", "news"), ("result", result)]
            ),
            Some(0.0)
        );
    }
    assert!(found.series("fusenet_server_day_bytes").is_empty());
    assert_eq!(
        found.value("fusenet_indexer_grabs_total", &[("indexer", "Fake")]),
        Some(0.0)
    );
    for cache in ["responses", "searches"] {
        assert_eq!(
            found.value("fusenet_indexer_cache_bytes", &[("cache", cache)]),
            Some(0.0),
            "{cache}"
        );
    }
}

/// A search through two indexers fills both caches of the indexer client, each indexer's
/// response and the merged search, and /metrics counts what each holds, under its 8 MiB (HP16).
#[tokio::test(flavor = "multi_thread")]
async fn a_search_shows_in_both_indexer_caches_and_neither_passes_8_mib() {
    let fleet = Fleet::start(
        "metrics-caches",
        vec![Spec::new(1, "Alpha", 1001), Spec::new(2, "Beta", 1002)],
    )
    .await;
    let searched = fleet.get("/api?t=tvsearch&cat=5000").await;
    assert_eq!(searched.status, 200, "{}", searched.text());
    let request = Req::get("/metrics").header("X-Api-Key", &fleet.full_key());
    let response = fleet.stack.serve.send(&request).await;
    assert_eq!(response.status, 200, "{}", response.text());
    let text = response.text();
    let found = Exposition::parse(&text).unwrap_or_else(|why| panic!("{why}\n{text}"));
    for cache in ["responses", "searches"] {
        let bytes = found
            .value("fusenet_indexer_cache_bytes", &[("cache", cache)])
            .unwrap_or_else(|| panic!("no {cache} series in\n{text}"));
        assert!(bytes > 1000.0, "{cache}: {bytes}");
        assert!(bytes <= 8.0 * 1024.0 * 1024.0, "{cache}: {bytes}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_bytes_and_articles_of_a_server_are_the_news_servers_own_count_after_a_job_completes() {
    let world = start("metrics-count", "news", "Fake", "", Faults::default()).await;
    let id = world.add("Counted.Job").await;
    world.completed(&id).await;
    let sent = world.news.stats().body_bytes;
    let bodies = world.news.stats().total_bodies();
    assert!(sent > 0 && bodies > 0);

    let found = world.read().await;
    assert_eq!(
        found.value("fusenet_server_bytes_total", &[("server", "news")]),
        Some(sent as f64)
    );
    assert_eq!(
        found.value(
            "fusenet_server_articles_total",
            &[("server", "news"), ("result", "requested")]
        ),
        Some(bodies as f64)
    );
    assert_eq!(
        found.value(
            "fusenet_server_articles_total",
            &[("server", "news"), ("result", "received")]
        ),
        Some(bodies as f64)
    );
    assert_eq!(
        found.value(
            "fusenet_server_day_bytes",
            &[("server", "news"), ("day", &today())]
        ),
        Some(sent as f64)
    );
    assert_eq!(
        found.value("fusenet_history_jobs", &[("outcome", "completed")]),
        Some(1.0)
    );
    assert_eq!(
        found.value("fusenet_history_jobs", &[("outcome", "failed")]),
        Some(0.0)
    );
    for state in ["queued", "downloading", "post-processing", "paused"] {
        assert_eq!(
            found.value("fusenet_queue_jobs", &[("state", state)]),
            Some(0.0),
            "{state}"
        );
    }
    assert_eq!(found.value("fusenet_queue_bytes_remaining", &[]), Some(0.0));
    assert!(found.value("fusenet_uptime_seconds", &[]).unwrap() > 0.0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_job_on_its_way_is_downloading_with_a_speed_and_bytes_left_and_a_pause_shows() {
    // Both jobs are the same post. The server holds its last article, so the first job downloads
    // and the second waits its turn until the test lets the article go. The speed is the engine's
    // average of the articles that came, which decays over about ten seconds once they stop.
    let last = support::last_article(&files_source(&[("a.bin", 300_000)], 50_000), 0);
    let world = start(
        "metrics-live",
        "news",
        "Fake",
        "",
        support::holding(&slow(), [last]),
    )
    .await;
    let first = world.add("Slow.One").await;
    let second = world.add("Slow.Two").await;
    let found = world
        .until("a job downloading with a speed", |found| {
            found.value("fusenet_queue_jobs", &[("state", "downloading")]) == Some(1.0)
                && found
                    .value("fusenet_download_speed_bytes_per_second", &[])
                    .is_some_and(|speed| speed > 0.0)
        })
        .await;
    assert_eq!(
        found.value("fusenet_queue_jobs", &[("state", "queued")]),
        Some(1.0),
        "the other job waits its turn"
    );
    let left = found.value("fusenet_queue_bytes_remaining", &[]).unwrap();
    assert!(left > 0.0 && left <= 2.0 * 300_000.0 + 2_000.0, "{left}");

    let paused = world.call("mode=pause").await;
    assert!(paused.get("status").bool());
    let found = world
        .until("the queue paused", |found| {
            found.value("fusenet_queue_paused", &[]) == Some(1.0)
        })
        .await;
    assert_eq!(found.series("fusenet_queue_paused").len(), 1);
    let resumed = world.call("mode=resume").await;
    assert!(resumed.get("status").bool());
    world
        .until("the queue running again", |found| {
            found.value("fusenet_queue_paused", &[]) == Some(0.0)
        })
        .await;

    let held = world
        .call(&format!("mode=queue&name=pause&value={second}"))
        .await;
    assert!(held.get("status").bool());
    world
        .until("the second job paused", |found| {
            found.value("fusenet_queue_jobs", &[("state", "paused")]) == Some(1.0)
        })
        .await;
    world
        .call(&format!("mode=queue&name=resume&value={second}"))
        .await;
    world.news.set_faults(slow());
    world.completed(&first).await;
    world.completed(&second).await;
    let found = world.read().await;
    assert_eq!(
        found.value("fusenet_history_jobs", &[("outcome", "completed")]),
        Some(2.0)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_and_an_indexer_named_with_every_character_that_could_break_the_text_come_back_as_named()
 {
    let world = start("metrics-hostile", HOSTILE, HOSTILE, "", Faults::default()).await;
    let id = world.add("Hostile.Names").await;
    world.completed(&id).await;
    let sent = world.news.stats().body_bytes;

    let response = world.scrape().await;
    assert_eq!(response.status, 200);
    let text = response.text();
    let found = Exposition::parse(&text).unwrap_or_else(|why| panic!("{why}\n{text}"));
    assert_eq!(
        found.label_values("fusenet_server_bytes_total", "server"),
        [HOSTILE]
    );
    assert_eq!(
        found.value("fusenet_server_bytes_total", &[("server", HOSTILE)]),
        Some(sent as f64)
    );
    assert_eq!(
        found.value(
            "fusenet_server_day_bytes",
            &[("server", HOSTILE), ("day", &today())]
        ),
        Some(sent as f64)
    );
    assert_eq!(
        found.value("fusenet_indexer_grabs_total", &[("indexer", HOSTILE)]),
        Some(0.0)
    );
    assert!(
        !text.lines().any(|line| line.starts_with("fusenet_evil")),
        "the name wrote a line of its own: {text}"
    );
    assert_eq!(found.names().len(), 12);
}

#[tokio::test(flavor = "multi_thread")]
async fn no_key_no_password_and_no_path_is_in_the_text_and_twenty_scrapes_at_once_all_pass() {
    let world = start("metrics-secrets", "news", "Fake", "", Faults::default()).await;
    let id = world.add("Secrets.Job").await;
    world.completed(&id).await;
    let text = world.scrape().await.text();
    Exposition::parse(&text).unwrap();
    let mut secrets = vec![
        world.serve.key("api_key"),
        world.serve.key("nzb_key"),
        world.serve.key("feed_key"),
        PASSWORD.to_owned(),
        USER.to_owned(),
        "not-a-real-indexer-key".to_owned(),
        world.serve.data_dir().display().to_string(),
        world.serve.scratch.root.display().to_string(),
        "Secrets.Job".to_owned(),
        id.clone(),
        "127.0.0.1".to_owned(),
    ];
    secrets.retain(|secret| !secret.is_empty());
    for secret in secrets {
        assert!(!text.contains(&secret), "the text holds {secret:?}: {text}");
    }

    let request = Req::get("/metrics").header("X-Api-Key", &world.serve.key("api_key"));
    let addr = world.serve.addr;
    let scrapes: Vec<_> = (0..20)
        .map(|_| {
            let request = request.clone();
            tokio::spawn(async move { support::serve::send(addr, None, &request).await })
        })
        .collect();
    for scrape in scrapes {
        let response = scrape.await.unwrap();
        assert_eq!(response.status, 200);
        Exposition::parse(&response.text()).unwrap();
    }
}
