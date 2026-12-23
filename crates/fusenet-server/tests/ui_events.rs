//! The live stream of the Queue page as the router answers it, on real parts: what a stream is sent
//! that is read later than the queue changes, and how one ends when the server stops. The test
//! reads the answer's body itself, so a stream is as slow as it says.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use axum::body::Body;
use axum::http::Request;
use fusenet_config::{ConfigFile, Env};
use fusenet_server::domain::NzoId;
use fusenet_server::http::body::BodyLimits;
use fusenet_server::http::router::{Router, RouterConfig};
use futures_util::StreamExt;

use crate::common::{TempDir, nzo};
use crate::dispatch_kit::{PATIENCE, Places};
use crate::jobs_kit::add_waiting;
use crate::series_watch_kit::Running;

struct Rig {
    running: Running,
    key: String,
    _dir: TempDir,
    _places: Places,
}

/// An answer that is read when the test asks.
struct Stream {
    body: axum::body::BodyDataStream,
    text: String,
}

impl Rig {
    async fn start(name: &str) -> Self {
        let dir = TempDir::new(name);
        let places = Places::new();
        let text = format!(
            "work_dir = \"{}\"\n\n[web]\nlisten = \"127.0.0.1:7272\"\n\n[downloads]\ncomplete_dir = \"{}\"\n",
            places.path().join("work").display(),
            places.path().join("complete").display(),
        );
        let env = Env::fixed(Some(dir.path().to_owned()), None, None);
        let mut file = ConfigFile::create(dir.path().join("config.toml"), env, &text).unwrap();
        file.ensure_keys().unwrap();
        let key = file
            .web_secret(fusenet_config::WebSecret::ApiKey)
            .unwrap()
            .unwrap()
            .expose()
            .to_owned();
        Self {
            running: Running::open(dir.path()).await,
            key,
            _dir: dir,
            _places: places,
        }
    }

    async fn stream(&self) -> Stream {
        let app = &self.running.app;
        let router = Router::new(
            RouterConfig {
                url_base: app.startup().url_base.clone(),
                upload_dir: app.startup().upload_dir(),
                body: BodyLimits::default(),
            },
            Arc::new(app.clone()),
            app.clone(),
        );
        let request = Request::get("/native/v1/events")
            .header("Host", "127.0.0.1:7272")
            .header("X-Api-Key", &self.key)
            .body(Body::empty())
            .unwrap();
        let answer = router
            .respond("127.0.0.1:50000".parse().unwrap(), request)
            .await;
        assert_eq!(answer.status(), 200);
        Stream {
            body: answer.into_body().into_data_stream(),
            text: String::new(),
        }
    }

    async fn pause(&self, id: &NzoId) {
        self.running.dispatcher.pause_job(id).await.unwrap();
        self.running.app.hub().refresh().await;
    }
}

impl Stream {
    /// Reads events, each a chunk of its own, up to the first that has `mark`, and gives them all.
    async fn until(&mut self, mark: &str) -> String {
        let read = async {
            while !self.text.contains(mark) {
                let chunk = self.body.next().await.expect("the stream goes on").unwrap();
                self.text.push_str(std::str::from_utf8(&chunk).unwrap());
            }
        };
        if tokio::time::timeout(PATIENCE, read).await.is_err() {
            panic!("no {mark}: {}", self.text);
        }
        std::mem::take(&mut self.text)
    }
}

/// A stream sees the newest frame only. One that did not come to read the frame before is sent the
/// queue as it is, with the numbers of the rows its page keeps.
#[tokio::test]
async fn a_stream_that_missed_a_frame_is_sent_the_queue_as_it_is_and_the_number_of_every_row() {
    let rig = Rig::start("ui-events-missed").await;
    for n in 1..=3 {
        add_waiting(&rig.running.store, n).await;
    }
    let mut stream = rig.stream().await;
    stream.until("event: numbers").await;
    rig.pause(&nzo(1)).await;
    rig.pause(&nzo(3)).await;
    let sent = stream.until("event: numbers").await;
    assert!(sent.contains("<ol id=\"queue\""), "{sent}");
    assert_eq!(sent.matches(">Paused<").count(), 2, "{sent}");
    let numbers = sent.split("event: numbers").nth(1).unwrap();
    for n in 1..=3 {
        assert!(numbers.contains(nzo(n).as_str()), "{numbers}");
    }
}

/// A page may ask for its stream as the server is told to stop, and the stop waits for what it still
/// answers.
#[tokio::test]
async fn a_stream_that_begins_as_the_server_stops_ends() {
    let rig = Rig::start("ui-events-stop").await;
    rig.running.app.hub().close();
    let mut stream = rig.stream().await;
    let ends = async { while stream.body.next().await.is_some() {} };
    tokio::time::timeout(PATIENCE, ends)
        .await
        .expect("the stream ends");
}
