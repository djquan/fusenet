//! The two modes that answer without a key: `version` and `auth`.

use serde::Serialize;

use super::VERSION;
use super::params::Output;
use super::reply::SabAnswer;
use crate::http::key::{Credentials, KeyLevel, KeySource};

#[derive(Serialize)]
struct VersionBody {
    version: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    fusenet_version: Option<&'static str>,
}

/// `{"version":"4.5.0","fusenet_version":"<ours>"}`. The version is one that Mylar's PEP 440
/// check and CouchPotato's `split('.')` read and the arrs accept (plan Q8). For `output=xml` it is
/// the version alone, so that the root is `<version>` as in 4.5.4, since a client of XML reads the
/// text of the root and a second member would make it `<result>`.
pub fn version(output: Output) -> SabAnswer {
    SabAnswer::json(&VersionBody {
        version: VERSION,
        fusenet_version: (output == Output::Json).then_some(env!("CARGO_PKG_VERSION")),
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
