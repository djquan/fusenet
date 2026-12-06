//! `config&name=set_apikey` and `set_nzbkey`: SABnzbd 4.5.4 makes a new key, saves it and answers it
//! (`_api_config_set_apikey`). Here the config writer makes, stores and applies it (`http/rotate.rs`)
//! and this file reads the request and writes the answer, which is the key under the name 4.5.4
//! gives it.
//!
//! Level 3 in 4.5.4 and the full key's here, like every mode that is not an add. The feed key has
//! no mode, since 4.5.4 has no such key.

use std::collections::BTreeMap;

use fusenet_config::Secret;

use super::reply::SabAnswer;
use crate::admin::Key;

/// The key a request asks to change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rotated {
    /// `set_apikey`: the full key.
    Api,
    /// `set_nzbkey`: the NZB key.
    Nzb,
}

impl Rotated {
    /// The key a `config` request names, exactly.
    pub(super) fn of(name: &str) -> Option<Self> {
        match name {
            "set_apikey" => Some(Self::Api),
            "set_nzbkey" => Some(Self::Nzb),
            _ => None,
        }
    }

    /// The key of the settings this is.
    pub fn key(self) -> Key {
        match self {
            Self::Api => Key::Api,
            Self::Nzb => Key::Nzb,
        }
    }

    /// The name 4.5.4 answers it under.
    fn answered_as(self) -> &'static str {
        match self {
            Self::Api => "apikey",
            Self::Nzb => "nzbkey",
        }
    }
}

/// `{"apikey":"<key>"}` or `{"nzbkey":"<key>"}`: the key that was made, which opens the API as the
/// old one no longer does.
pub fn rotated(which: Rotated, key: &Secret) -> SabAnswer {
    SabAnswer::json(&BTreeMap::from([(which.answered_as(), key.expose())]))
}
