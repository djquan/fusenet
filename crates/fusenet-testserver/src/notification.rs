//! A local receiver for the notification transports. It keeps each delivered request for tests.

use std::io;
use std::sync::{Mutex, PoisonError};

use axum::body::Body;
use axum::http::{Response, header};
use serde_json::{Value, json};

use crate::web::{Asked, Fake, HttpFaults, Service, json_reply, reply};

/// One delivery observed at the receiver.
#[derive(Debug, Clone)]
pub struct Delivery {
    /// HTTP method.
    pub method: String,
    /// Request path without the query.
    pub path: String,
    /// The JSON body, or null on a refresh.
    pub json: Value,
    /// The server token for a library refresh.
    pub token: Option<String>,
}

#[derive(Default)]
struct Receiver(Mutex<Vec<Delivery>>);

impl Service for Receiver {
    fn answer(&self, origin: &str, asked: &Asked) -> Response<Body> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(Delivery {
                method: asked.method.to_string(),
                path: asked.path.clone(),
                json: serde_json::from_slice(&asked.body).unwrap_or_default(),
                token: asked.param("X-Plex-Token").map(str::to_owned),
            });
        match asked.path.as_str() {
            "/redirect" => reply(
                307,
                &[(header::LOCATION, &format!("{origin}/leak"))],
                Vec::new(),
            ),
            "/discord/hook" => reply(204, &[], Vec::new()),
            _ => json_reply(200, &json!({"ok":true})),
        }
    }

    fn error(&self, status: u16) -> Response<Body> {
        json_reply(status, &json!({"ok":false, "error_code":status}))
    }
}

/// A loopback web service for notification tests.
pub struct NotificationServer(Fake<Receiver>);

impl NotificationServer {
    /// Listen on an ephemeral port.
    pub async fn start() -> io::Result<Self> {
        Fake::start(Receiver::default(), HttpFaults::default())
            .await
            .map(Self)
    }

    /// Its HTTP origin.
    pub fn url(&self) -> String {
        self.0.url()
    }

    /// Received requests apart from those a fault rejected.
    pub fn calls(&self) -> Vec<Delivery> {
        self.0
            .service()
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Fail the next calls as requested.
    pub fn set_faults(&self, faults: HttpFaults) {
        self.0.set_faults(faults);
    }
}
