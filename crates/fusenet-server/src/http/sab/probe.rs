//! The two modes that answer without a key: `version` and `auth`.

use serde::Serialize;

use super::VERSION;
use super::reply::SabAnswer;
use crate::http::key::{Credentials, KeyLevel, KeySource};

#[derive(Serialize)]
struct VersionBody {
    version: &'static str,
    fusenet_version: &'static str,
}

/// `{"version":"4.5.0","fusenet_version":"<ours>"}`. The version is one that Mylar's PEP 440
/// check and CouchPotato's `split('.')` read and the arrs accept (plan Q8).
pub fn version() -> SabAnswer {
    SabAnswer::json(&VersionBody {
        version: VERSION,
        fusenet_version: env!("CARGO_PKG_VERSION"),
    })
}

#[derive(Serialize)]
struct AuthBody {
    auth: &'static str,
}

/// Which key `key=` is, as `_api_auth` words it. No key says `apikey`. The feed key is not a
/// SABnzbd key, so it is a `badkey`. The credentials compare in constant time.
pub fn auth(credentials: &dyn Credentials, key: Option<&str>) -> SabAnswer {
    let auth = match key.map(|key| credentials.level(key, KeySource::Param)) {
        None | Some(Some(KeyLevel::Full)) => "apikey",
        Some(Some(KeyLevel::Nzb)) => "nzbkey",
        Some(Some(KeyLevel::Feed) | None) => "badkey",
    };
    SabAnswer::json(&AuthBody { auth })
}
