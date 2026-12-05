//! `set_config` and `del_config`: what a request may ask for, and the answers.
//!
//! The reader is the allowlist of the plan's "SABnzbd API tiers" (S-B12). It turns a request
//! into a [`ConfigChange`], a type that can name no other keyword, or refuses it:
//!
//! 1. A section that is not `categories`, or a field of a category that is not on the list
//!    (`script`, `order`, `newzbin`), is [`SabError::NotAllowed`], whatever else the request says.
//! 2. A request with no category to change is [`SabError::NoValue`].
//! 3. A value that is not one the setting takes is [`SabError::InvalidValue`]. What the file's own
//!    checks refuse later (a name that is too long, a Newznab number out of range) is the same
//!    answer, from the caller.
//!
//! An answer never holds what the request gave, so a refusal says nothing of the value.
//! The answers of a change that was made are `get_config`'s own, read from the settings the config
//! writer applied, so the two modes cannot disagree.

use fusenet_config::{Pp, Priority};

use super::config::get_config;
use super::error::SabError;
use super::params::SabParams;
use super::reply::SabAnswer;
use super::{Facts, act};
use crate::config_edit::{CategorySet, ConfigChange, Deletable, Field, RelativeDir};
use crate::http::key::KeyLevel;

/// The fields of a category that 4.5.4 has and `set_config` may not write here: the order is the
/// file's, a script is a file name in `scripts_dir`, and `newzbin` is not a setting of this server.
const REFUSED_FIELDS: [&str; 3] = ["order", "script", "newzbin"];

/// `mode=set_config`.
pub(super) fn of_set(params: &SabParams<'_>) -> Result<ConfigChange, SabError> {
    match params.given("section") {
        Some("categories") => category(params),
        _ => Err(SabError::NotAllowed),
    }
}

/// `mode=del_config`.
pub(super) fn of_del(params: &SabParams<'_>) -> Result<ConfigChange, SabError> {
    match params.given("section") {
        Some("categories") => {
            let keyword = params.text("keyword").ok_or(SabError::NoValue)?;
            Deletable::new(keyword)
                .map(ConfigChange::DeleteCategory)
                .ok_or(SabError::NotAllowed)
        }
        _ => Err(SabError::NotAllowed),
    }
}

/// `set_config` on `categories`, as `handle_cat_api` reads it: the category is the `keyword`, or
/// the `name` when there is none.
fn category(params: &SabParams<'_>) -> Result<ConfigChange, SabError> {
    if REFUSED_FIELDS.iter().any(|key| params.given(key).is_some()) {
        return Err(SabError::NotAllowed);
    }
    let name = ["keyword", "name"]
        .iter()
        .find_map(|key| params.text(key))
        .ok_or(SabError::NoValue)?;
    let dir = params
        .given("dir")
        .map(|dir| RelativeDir::new(dir).ok_or(SabError::InvalidValue))
        .transpose()?;
    let pp = match params.given("pp") {
        None => Field::Keep,
        Some("") => Field::Clear,
        Some(text) => Field::Set(pp(text)?),
    };
    let priority = params.given("priority").map(priority).transpose()?;
    let newznab = params.given("newznab").map(numbers).transpose()?;
    Ok(ConfigChange::SetCategory(CategorySet {
        name: name.to_owned(),
        dir,
        pp,
        priority,
        newznab,
    }))
}

/// A level of post-processing, 0 to 3.
fn pp(text: &str) -> Result<Pp, SabError> {
    text.trim()
        .parse::<u8>()
        .ok()
        .and_then(Pp::from_number)
        .ok_or(SabError::InvalidValue)
}

/// SABnzbd's priority numbers for a category: -100 is "whatever the default says".
fn priority(text: &str) -> Result<Priority, SabError> {
    match text.trim().parse::<i64>() {
        Ok(-100) => Ok(Priority::Default),
        Ok(-1) => Ok(Priority::Low),
        Ok(0) => Ok(Priority::Normal),
        Ok(1) => Ok(Priority::High),
        Ok(2) => Ok(Priority::Force),
        _ => Err(SabError::InvalidValue),
    }
}

/// A comma list of whole numbers, with the empty entries left out.
fn numbers(text: &str) -> Result<Vec<i64>, SabError> {
    text.split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(|entry| entry.parse().map_err(|_| SabError::InvalidValue))
        .collect()
}

/// The answer to a change that was made, from the `facts` of the settings after it. A category
/// is what `get_config` shows of it, and a deletion is `{"status":true}`.
pub fn answer(facts: &Facts<'_>, level: Option<KeyLevel>, change: &ConfigChange) -> SabAnswer {
    match change {
        ConfigChange::SetCategory(set) => {
            let lower = set.name.to_lowercase();
            let stored = facts
                .settings
                .categories
                .iter()
                .find(|category| category.name.to_lowercase() == lower)
                .map_or(lower.as_str(), |category| category.name.as_str());
            get_config(facts, level, Some("categories"), Some(stored))
        }
        ConfigChange::DeleteCategory(_) => act::done(),
    }
}
