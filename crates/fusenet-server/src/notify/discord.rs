//! Discord webhook delivery. A title supplied by an indexer cannot mention a user or role.

use fusenet_config::Secret;
use serde_json::json;

use super::transport::{Outgoing, SendError, endpoint, post};
use crate::outbound::Outbound;

pub(super) async fn send(
    client: &Outbound,
    url: &Secret,
    message: &Outgoing,
) -> Result<(), SendError> {
    let body = json!({"content": message.text(2000), "allowed_mentions": {"parse": []}});
    post(client, endpoint(url.expose())?, body)
        .await
        .map(|_| ())
}
