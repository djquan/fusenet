//! Refresh one Plex library section. A test only reads the section.

use fusenet_config::Secret;

use super::transport::{SendError, deliver, endpoint};
use crate::outbound::{Method, Outbound};

pub(super) async fn send(
    client: &Outbound,
    server: &str,
    section: u32,
    token: &Secret,
    test: bool,
) -> Result<(), SendError> {
    let action = if test { "" } else { "/refresh" };
    let mut url = endpoint(&format!("{server}/library/sections/{section}{action}"))?;
    url.query_pairs_mut()
        .append_pair("X-Plex-Token", token.expose());
    deliver(client, Method::GET, url, None).await.map(|_| ())
}
