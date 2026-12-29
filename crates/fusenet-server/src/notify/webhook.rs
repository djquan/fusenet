//! A JSON webhook. The URL is a secret including the path and query.

use fusenet_config::Secret;
use serde_json::json;

use super::transport::{Outgoing, SendError, endpoint, post};
use crate::outbound::Outbound;

pub(super) async fn send(
    client: &Outbound,
    url: &Secret,
    message: &Outgoing,
) -> Result<(), SendError> {
    let body = json!({
        "kind": message.kind,
        "title": message.title,
        "body": message.body,
        "link": message.link,
        "action": message.link.as_ref().map(|_| message.action),
        "timestamp": message.at.secs(),
    });
    post(client, endpoint(url.expose())?, body)
        .await
        .map(|_| ())
}
