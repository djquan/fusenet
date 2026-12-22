//! What the task that keeps every app in step does as apps come and go: the syncer of
//! `fusenet serve` on short waits, with the settings, the store and the outbound client the server
//! has, against apps on real sockets that keep what they are given.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use fusenet_config::{ConfigFile, Env};
use fusenet_server::admin::Key;
use fusenet_server::apps::{AppSync, Pace};
use fusenet_server::config_writer::ConfigWriter;
use fusenet_server::indexers::{Clock, Indexers};
use fusenet_server::redact::Redactor;
use fusenet_server::settings::Live;
use fusenet_server::store::Store;
use serde_json::{Value, json};

use crate::common::{TempDir, lock};
use crate::outbound_support::{Answer, Origin, Seen};

/// Less than an app may take to answer (`TIMEOUTS`), so that no wait ends because a call to
/// another app did.
const PATIENCE: Duration = Duration::from_secs(60);

fn recorded(name: &str) -> Vec<u8> {
    std::fs::read(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/apps/sonarr")
            .join(name),
    )
    .unwrap()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mood {
    Up,
    /// A proxy answers in its place.
    Away,
    /// It takes a request and does not answer it, until it is in another mood.
    Hangs,
}

struct State {
    mood: Mood,
    clients: Vec<Value>,
    asked: usize,
}

/// A Sonarr with no indexer: its status, its schema and the download clients it was given.
struct Sonarr {
    origin: Origin,
    state: Arc<Mutex<State>>,
    gone: Arc<AtomicBool>,
}

impl Sonarr {
    fn start(mood: Mood) -> Self {
        let state = Arc::new(Mutex::new(State {
            mood,
            clients: Vec::new(),
            asked: 0,
        }));
        let gone = Arc::new(AtomicBool::new(false));
        let origin = {
            let (state, gone) = (Arc::clone(&state), Arc::clone(&gone));
            Origin::start(move |seen| Self::answer(&state, &gone, seen))
        };
        Self {
            origin,
            state,
            gone,
        }
    }

    fn answer(state: &Arc<Mutex<State>>, gone: &Arc<AtomicBool>, seen: &Seen) -> Answer {
        let mut now = state.lock().unwrap();
        now.asked += 1;
        match now.mood {
            Mood::Up => {}
            Mood::Away => return Answer::status(502, "<html>Bad Gateway</html>"),
            Mood::Hangs => {
                let (state, gone) = (Arc::clone(state), Arc::clone(gone));
                return Answer::Raw(Box::new(move |_| {
                    while state.lock().unwrap().mood == Mood::Hangs && !gone.load(Ordering::SeqCst)
                    {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Ok(())
                }));
            }
        }
        let path = seen.path().strip_prefix("/api/v3/").unwrap();
        match (seen.method.as_str(), path) {
            ("GET", "system/status") => Answer::ok(recorded("system-status.json")),
            ("GET", "downloadclient/schema") => Answer::ok(recorded("downloadclient-schema.json")),
            ("GET", "downloadclient") => {
                Answer::ok(Value::Array(now.clients.clone()).to_string())
            }
            ("GET", "indexer") => Answer::ok("[]"),
            ("POST", "downloadclient") => {
                let mut made: Value = serde_json::from_slice(&seen.body).unwrap();
                made["id"] = json!(now.clients.len() + 1);
                now.clients.push(made.clone());
                Answer::status(201, made.to_string())
            }
            ("PUT", "downloadclient/1") => {
                now.clients[0] = serde_json::from_slice(&seen.body).unwrap();
                Answer::status(202, "{}")
            }
            other => panic!("{other:?}"),
        }
    }

    fn set(&self, mood: Mood) {
        self.state.lock().unwrap().mood = mood;
    }

    fn asked(&self) -> usize {
        self.state.lock().unwrap().asked
    }

    /// The key of fusenet's download client here, once there is one.
    fn key(&self) -> Option<String> {
        let state = self.state.lock().unwrap();
        let fields = state.clients.first()?["fields"].as_array()?;
        let key = fields.iter().find(|field| field["name"] == "apiKey")?;
        Some(key["value"].as_str()?.to_owned())
    }
}

impl Drop for Sonarr {
    fn drop(&mut self) {
        self.gone.store(true, Ordering::SeqCst);
    }
}

struct Rig {
    live: Arc<Live>,
    writer: ConfigWriter,
    syncing: tokio::task::JoinHandle<()>,
    _dir: TempDir,
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.syncing.abort();
    }
}

impl Rig {
    async fn start(apps: &[(&str, &Sonarr)]) -> Self {
        let dir = TempDir::new("app-sync");
        let mut text = "[web]\nlisten = \"127.0.0.1:7272\"\n".to_owned();
        for (name, app) in apps {
            text.push_str(&format!(
                "\n[[app]]\nname = \"{name}\"\nkind = \"sonarr\"\nurl = \"{}\"\napi_key = \"0123\"\n\
                 fusenet_url = \"http://fusenet:7272\"\ncategory = \"tv\"\n",
                app.origin.url("")
            ));
        }
        text.push_str("\n[[category]]\nname = \"tv\"\n");
        let env = Env::fixed(Some(dir.path().to_owned()), None, None);
        let mut file = ConfigFile::create(dir.path().join("config.toml"), env, &text).unwrap();
        file.ensure_keys().unwrap();
        let store = Store::open(lock(dir.path())).unwrap();
        let live = Arc::new(Live::start(&file, Redactor::new()).unwrap());
        let writer = ConfigWriter::spawn(file, Arc::clone(&live), store.clone()).unwrap();
        let indexers = Indexers::open(store.clone(), Arc::clone(&live), Clock::manual())
            .await
            .unwrap();
        let apps = AppSync::new(Arc::clone(&live), store, indexers, writer.clone()).unwrap();
        let syncing = apps.spawn(Pace::quick());
        Self {
            live,
            writer,
            syncing,
            _dir: dir,
        }
    }

    fn full_key(&self) -> String {
        self.live.snapshot().keys.api_key().to_owned()
    }
}

async fn eventually(what: &str, done: impl Fn() -> bool) {
    let started = Instant::now();
    while !done() {
        assert!(started.elapsed() < PATIENCE, "never {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_app_that_does_not_answer_keeps_no_other_waiting_for_a_sync_or_for_a_new_key() {
    let (hung, up) = (Sonarr::start(Mood::Hangs), Sonarr::start(Mood::Up));
    let rig = Rig::start(&[("a", &hung), ("b", &up)]).await;
    eventually("asked the first app", || hung.asked() > 0).await;
    eventually("synced the second app", || up.key().is_some()).await;
    let old = rig.full_key();
    assert_eq!(up.key().unwrap(), old);

    rig.writer.rotate_key(Key::Api).await.unwrap();
    let new = rig.full_key();
    assert_ne!(new, old);
    eventually("gave the second app the new key", || {
        up.key().as_ref() == Some(&new)
    })
    .await;
    assert!(hung.key().is_none(), "the first app has answered nothing");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_app_that_was_away_is_synced_soon_after_it_is_back() {
    let app = Sonarr::start(Mood::Away);
    let rig = Rig::start(&[("sonarr", &app)]).await;
    eventually("asked an app again that did not answer", || app.asked() > 2).await;
    app.set(Mood::Up);
    eventually("synced the app", || app.key() == Some(rig.full_key())).await;
}
