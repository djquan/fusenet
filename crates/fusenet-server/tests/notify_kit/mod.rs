//! A world whose settings name destinations on a fake Pushover, for the tests of the
//! notifications. Nothing here can reach the real one: the settings a [`Phone`] writes always give
//! the address of its fake.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::{Duration, Instant};

use fusenet_server::domain::Timestamp;
use fusenet_server::domain::notice::Event;
use fusenet_server::notify::Notify;
use fusenet_testserver::{HttpFaults, PushedMessage, PushoverConfig, PushoverServer};

use crate::common;
use crate::dispatch_kit::PATIENCE;
use crate::series_watch_kit::{Spec, World};

pub const USER: &str = "uleakuserkey000000000000000000";
pub const TOKEN: &str = "aleakapptoken00000000000000000";
pub const SITE: &str = "https://fusenet.example";

/// A `[[notify]]` with the keys the fake knows and the lines `more`.
pub fn destination(name: &str, more: &str) -> String {
    destination_with(name, USER, TOKEN, more)
}

pub fn destination_with(name: &str, user: &str, token: &str, more: &str) -> String {
    format!(
        "\n[[notify]]\nname = \"{name}\"\nkind = \"pushover\"\nuser_key = \"{user}\"\n\
         app_token = \"{token}\"\n{more}\n"
    )
}

pub struct Phone {
    pub world: World,
    pub pushover: PushoverServer,
    pub notify: Notify,
    /// The settings without the destinations.
    bare: String,
}

impl Phone {
    /// A world of `spec` with these `[[notify]]` tables.
    pub async fn start(spec: Spec, destinations: &str) -> Self {
        Self::on(spec, destinations, PushoverConfig::new(TOKEN, USER)).await
    }

    pub async fn on(spec: Spec, destinations: &str, config: PushoverConfig) -> Self {
        let world = World::start(spec).await;
        let pushover = PushoverServer::start(config).await.unwrap();
        let bare = std::fs::read_to_string(world.dir.path().join("config.toml")).unwrap();
        let bare = bare.replacen("[web]\n", &format!("[web]\npublic_url = \"{SITE}\"\n"), 1);
        let bare = format!("{bare}\n[pushover]\nurl = \"{}\"\n", pushover.url());
        let phone = Self {
            notify: Notify::new(world.app.clone()),
            world,
            pushover,
            bare,
        };
        phone.tell(destinations).await;
        phone
    }

    /// Makes these the destinations.
    pub async fn tell(&self, destinations: &str) {
        let path = self.world.dir.path().join("config.toml");
        std::fs::write(path, format!("{}{destinations}", self.bare)).unwrap();
        self.world.app.writer().reload().await.unwrap();
    }

    /// Something happens now.
    pub async fn happens(&self, event: Event) {
        let now = Timestamp::from_secs(self.world.now());
        self.world.store.add_notice(event, now).await.unwrap();
    }

    /// A download that nothing watches for finishes now.
    pub async fn finishes(&self, n: u32) {
        let name = format!("Job {n}");
        self.happens(Event::download_finished(&common::nzo(n), &name))
            .await;
    }

    pub async fn step(&mut self) {
        assert!(self.notify.step().await, "the store is closed");
    }

    /// Lets the window of what happened last pass, and looks.
    pub async fn told(&mut self) {
        self.world.advance(31);
        self.step().await;
    }

    pub fn messages(&self) -> Vec<PushedMessage> {
        self.pushover.messages()
    }

    /// How many requests the fake got.
    pub fn asked(&self) -> usize {
        self.pushover.requests().len()
    }

    pub fn faults(&self, faults: HttpFaults) {
        self.pushover.set_faults(faults);
    }

    /// What Needs attention says of each destination.
    pub async fn trouble(&self) -> Vec<(String, String)> {
        let app = &self.world.app;
        fusenet_server::notify::trouble(app, &app.snapshot()).await
    }

    pub async fn waiting(&self) -> usize {
        self.world.store.waiting_messages().await.unwrap().len()
    }
}

/// The title and the body of a message.
pub fn said(message: &PushedMessage) -> (&str, &str) {
    let field = |name| message.field(name).unwrap_or_default();
    (field("title"), field("message"))
}

/// Waits until `holds`. Only a hang trips [`PATIENCE`].
pub async fn eventually(what: &str, holds: impl Fn() -> bool) {
    let started = Instant::now();
    while !holds() {
        assert!(started.elapsed() < PATIENCE, "it never came to: {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}
