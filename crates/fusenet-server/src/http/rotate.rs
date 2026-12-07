//! `config&name=set_apikey` and `set_nzbkey`: the key the config writer makes, stores and applies,
//! and the answer of 4.5.4 for it (`sab::keys`). A key that cannot be changed is told in words that
//! name where to change it, and the log says why with no key in it: the writer's errors name a
//! variable or a file, never a value.

use fusenet_config::WriteError;

use super::api::Call;
use super::sab::{SabAnswer, SabError, keys};
use crate::config_writer::ConfigWriterError;

pub(super) async fn run(call: &Call<'_>, which: keys::Rotated) -> SabAnswer {
    match call.app.writer().rotate_key(which.key()).await {
        Ok(key) => keys::rotated(which, &key),
        Err(
            error @ (ConfigWriterError::Write(
                WriteError::FromEnv { .. } | WriteError::FromFile { .. },
            )
            | ConfigWriterError::Shadowed { .. }),
        ) => {
            tracing::warn!(%error, "a key set outside the settings file was not rotated through the SABnzbd API");
            SabAnswer::error(SabError::KeyPinned)
        }
        Err(error @ ConfigWriterError::Sessions(_)) => {
            tracing::warn!(%error, "a key was rotated through the SABnzbd API, but its sessions did not end");
            SabAnswer::internal_error()
        }
        Err(error) => {
            tracing::warn!(%error, "a key could not be rotated through the SABnzbd API");
            SabAnswer::error(SabError::NotSaved)
        }
    }
}
