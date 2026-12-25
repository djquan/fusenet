//! A plain-text message to one Telegram chat.

use fusenet_config::Secret;
use serde_json::json;

use super::transport::{Outgoing, SendError, endpoint, post};
use crate::outbound::Outbound;

pub(super) async fn send(
    client: &Outbound,
    api: &str,
    token: &Secret,
    chat: &Secret,
    message: &Outgoing,
) -> Result<(), SendError> {
    let value = token.expose();
    if !value.contains(':')
        || !value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b':' | b'_' | b'-'))
    {
        return Err(SendError::Refused("Invalid bot token".to_owned()));
    }
    let url = endpoint(&format!("{api}/bot{value}/sendMessage"))?;
    let body = json!({"chat_id": chat.expose(), "text": message.text(4096)});
    let reply = post(client, url, body).await?;
    let result: serde_json::Value = serde_json::from_slice(&reply.body)
        .map_err(|_| SendError::Later("Invalid bot reply".to_owned()))?;
    match result["ok"].as_bool() {
        Some(true) => Ok(()),
        Some(false) if matches!(result["error_code"].as_u64(), Some(400..=428 | 430..=499)) => {
            Err(SendError::Refused("The bot refused the message".to_owned()))
        }
        _ => Err(SendError::Later(
            "The bot did not accept the message".to_owned(),
        )),
    }
}
