//! Which credential each SABnzbd mode needs, and what a refusal says.
//!
//! SABnzbd 4.5.4 gives every mode a level (`api.py`, `_api_table`). Level 1 takes the NZB key or
//! the full key, levels 2 and 3 take the full key, and a mode that is not in the table is level
//! 4, so the full key too. `version` and `auth` are level 1 but skip the key check altogether
//! (`interface.py`, `check_apikey`). No name within a mode lowers its level, so a mode decides.
//!
//! One mode is higher here than in 4.5.4: `addlocalfile` is level 1 there and the full key's
//! here, because it reads a path the caller chose (plan S-B15).

use crate::http::key::{KeyLevel, Presented};

/// What a mode needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// No key at all.
    Open,
    /// The NZB key or the full key: the modes that add a job.
    Nzb,
    /// The full key.
    Full,
}

/// The modes that need no key.
const OPEN: [&str; 2] = ["version", "auth"];

/// The modes of level 1 that do need one.
const NZB: [&str; 2] = ["addfile", "addurl"];

pub fn required_access(mode: &str) -> Access {
    if OPEN.contains(&mode) {
        Access::Open
    } else if NZB.contains(&mode) {
        Access::Nzb
    } else {
        Access::Full
    }
}

/// Why a request was refused. SABnzbd answers both with 403 and a plain text body, even when
/// the request asked for JSON or XML (plan HP8, Q13).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Denial {
    /// No key came with the request.
    Required,
    /// A key came and it does not open this mode: wrong, the NZB key on a mode of the full key,
    /// or a key that is not SABnzbd's at all, such as the feed key.
    Incorrect,
}

impl Denial {
    /// The body, which Medusa and others match on.
    pub fn text(self) -> &'static str {
        match self {
            Self::Required => "API Key Required",
            Self::Incorrect => "API Key Incorrect",
        }
    }
}

pub fn authorize(access: Access, presented: Presented) -> Result<(), Denial> {
    let level = match (access, presented) {
        (Access::Open, _) => return Ok(()),
        (_, Presented::Nothing) => return Err(Denial::Required),
        (_, Presented::Wrong) => return Err(Denial::Incorrect),
        (_, Presented::Key(level)) => level,
    };
    match (access, level) {
        (Access::Nzb, KeyLevel::Full | KeyLevel::Nzb) | (Access::Full, KeyLevel::Full) => Ok(()),
        _ => Err(Denial::Incorrect),
    }
}

/// Whether a credential of this level may read a secret's value, as plan "Secret fields" has it:
/// the full key does, and every other credential sees the field absent.
pub fn reveals_secrets(level: Option<KeyLevel>) -> bool {
    level == Some(KeyLevel::Full)
}
