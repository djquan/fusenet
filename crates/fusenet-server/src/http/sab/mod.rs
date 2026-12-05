//! The SABnzbd API as pure mapping: a request's parameters in, the answer SABnzbd 4.5.4 would
//! give from the settings and a few measured numbers out. No IO, no clock, no shared state, so
//! every answer is a function of its arguments and the recorded fixtures can hold it to 4.5.4.
//!
//! ```text
//!   Routed.params ──► SabParams ──► required_access(mode) ──► authorize(Presented)
//!                                                │ Err(Denial)  403, plain text
//!                                                ▼ Ok
//!                         output=xml? ──► Format not supported (until M11)
//!                                                ▼
//!                                    SabRequest::parse ──► Version  Auth  GetConfig  GetCats
//!                                                          FullStatus  Error(SabError)
//!                                                ▼
//!                                       SabAnswer: status, content type, JSON bytes
//! ```
//!
//! [`answer`] runs the whole of it. The handler behind rows 1 and 4 of the router calls it with
//! the request's merged `Params` and what the router found it `Presented`, builds [`Facts`] from
//! the app state, and sends [`SabAnswer::into_response`].

pub mod config;
pub mod format;
pub mod status;

mod access;
mod error;
mod params;
mod probe;
mod reply;
mod request;

use std::path::Path;

use fusenet_config::Settings;

use crate::http::body::Params;
use crate::http::key::{Credentials, Presented};

pub use access::{Access, Denial, authorize, required_access, reveals_secrets};
pub use error::SabError;
pub use params::{Output, SabParams};
pub use reply::SabAnswer;
pub use request::SabRequest;
pub use status::{DiskSpace, StatusInput, Warning, WarningKind};

/// What `mode=version` says. It is numeric and dotted, because Mylar parses it as PEP 440 and
/// CouchPotato splits it on dots, and no lower than the 3.2.0 Mylar needs for `nzo_ids` polling
/// (plan Q8). fusenet's own version is `fusenet_version` beside it.
pub const VERSION: &str = "4.5.0";

/// Everything an answer reads besides the request.
#[derive(Debug, Clone, Copy)]
pub struct Facts<'a> {
    pub settings: &'a Settings,
    /// The full key, resolved. The settings hold where a secret comes from, not its value.
    pub api_key: &'a str,
    /// The NZB key, resolved.
    pub nzb_key: &'a str,
    /// Where jobs in progress live: `download_dir`, as an absolute path.
    pub work_dir: &'a Path,
    /// Where finished jobs go, as an absolute path, so the arrs never need `fullstatus` for it.
    pub complete_dir: &'a Path,
    /// The data directory.
    pub data_dir: &'a Path,
    /// The settings file.
    pub config_file: &'a Path,
    pub status: &'a StatusInput,
}

/// Whether [`answer`] reads the measured [`StatusInput`] for this request: `fullstatus`, and
/// `status` with no action, for a caller the key check lets in. A handler measures the disks and
/// the warnings only then, so a poll of `version` and a flood of refused keys cost no reads.
pub fn needs_status(params: &Params, presented: Presented) -> bool {
    let params = SabParams::new(params);
    authorize(required_access(params.mode()), presented).is_ok()
        && params.output() == Output::Json
        && matches!(SabRequest::parse(&params), SabRequest::FullStatus { .. })
}

/// The answer to a request to `/api` that reached row 1 or row 4 of the router.
///
/// A mode this build does not know has the full key's level, so only the full key is told it is
/// not implemented. `output=xml` is refused after the key check and before the mode runs.
pub fn answer(
    params: &Params,
    presented: Presented,
    credentials: &dyn Credentials,
    facts: &Facts<'_>,
) -> SabAnswer {
    let params = SabParams::new(params);
    if let Err(denial) = authorize(required_access(params.mode()), presented) {
        return SabAnswer::denied(denial);
    }
    if params.output() == Output::Xml {
        return SabAnswer::error(SabError::FormatNotSupported);
    }
    let level = presented.level();
    match SabRequest::parse(&params) {
        SabRequest::Version => probe::version(),
        SabRequest::Auth { key } => probe::auth(credentials, key.as_deref()),
        SabRequest::GetConfig { section, keyword } => {
            config::get_config(facts, level, section.as_deref(), keyword.as_deref())
        }
        SabRequest::GetCats => config::get_cats(facts),
        SabRequest::FullStatus { skip_dashboard } => {
            status::full_status(facts, level, skip_dashboard)
        }
        SabRequest::Error(error) => SabAnswer::error(error),
    }
}
