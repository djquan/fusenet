//! `set_config` and `del_config`: what a request may ask for, and the answers.
//!
//! The reader is the allowlist of the plan's "SABnzbd API tiers" (S-B12). It turns a request
//! into a [`ConfigChange`], a type that can name no other keyword, or refuses it:
//!
//! 1. A section that is not `categories` or `misc`, a `misc` keyword that is not on the list, or a
//!    field of a category that is not (`script`, `order`, `newzbin`), is [`SabError::NotAllowed`],
//!    whatever else the request says. A keyword is matched exactly.
//! 2. A request with no category to change, or no `value` for a keyword, is [`SabError::NoValue`].
//! 3. A value that is not one the setting takes is [`SabError::InvalidValue`]. What the file's own
//!    checks refuse later (a name that is too long, a Newznab number out of range) is the same
//!    answer, from the caller.
//!
//! The values are 4.5.4's, translated for the file by the parsers of `fusenet_config`: `no_dupes`
//! is 0 to 4, a size is a number with one of K, M and G that counts in 1024s, a retention is an
//! option and a number (or the one text `30d` or `500` of before 4.5).
//!
//! `set_config_default` is held to the same list. It puts a keyword back to its default, which is a
//! write, so it may reset only what `set_config` may write (see [`of_default`]).
//!
//! An answer never holds what the request gave, so a refusal says nothing of the value.
//! The answers of a change that was made are `get_config`'s own, read from the settings the config
//! writer applied, so the two modes cannot disagree.

use fusenet_config::{HistoryRetention, NoDupes, Pp, Priority, parse_rate, parse_size};

use super::config::get_config;
use super::config_table::Setting;
use super::error::SabError;
use super::params::SabParams;
use super::reply::SabAnswer;
use super::{Facts, act};
use crate::config_edit::{
    CategorySet, ConfigChange, Deletable, Field, RelativeDir, Resettable, RetentionChange,
    RetentionKind,
};
use crate::http::key::KeyLevel;

/// The fields of a category that 4.5.4 has and `set_config` may not write here: the order is the
/// file's, a script is a file name in `scripts_dir`, and `newzbin` is not a setting of this server.
const REFUSED_FIELDS: [&str; 3] = ["order", "script", "newzbin"];

/// `mode=set_config`.
pub(super) fn of_set(params: &SabParams<'_>) -> Result<ConfigChange, SabError> {
    match params.given("section") {
        Some("categories") => category(params),
        Some("misc") => misc(params),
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

/// `mode=set_config_default`: every `keyword` of the request, as it was sent, put back to its
/// default, as `_api_set_config_default` of 4.5.4 does for each of the `misc` keys it has, and
/// skips silently for one it has not, so a repeated `keyword` is a list and a comma is part of a
/// name. Each keyword is one of three kinds:
///
/// 1. One that `set_config` may write: it is reset, by taking its key out of the file.
/// 2. A key of `misc` that is a setting of this server and that `set_config` may not write
///    (paths, keys, the password, the address, `url_base`, `permissions`, the speed share): the
///    request is [`SabError::NotAllowed`], since a reset is a write.
/// 3. Any other, whether 4.5.4 has it (a notification, an e-mail or a schedule key, which this
///    server has no setting for and so cannot differ from its default) or not (`enable_tv_sorting`,
///    which the recording asks for): nothing to do.
///
/// Every keyword is read before anything is reset, so one of the second kind refuses the whole
/// request and nothing is written. The `section`, the `value` and the `name` mean nothing to it.
pub(super) fn of_default(params: &SabParams<'_>) -> Result<ConfigChange, SabError> {
    let mut resets = Vec::new();
    for keyword in params.all("keyword") {
        match resettable(keyword) {
            Some(reset) if !resets.contains(&reset) => resets.push(reset),
            Some(_) => {}
            None if Setting::of(keyword).is_some() => return Err(SabError::NotAllowed),
            None => {}
        }
    }
    Ok(ConfigChange::Reset(resets))
}

/// The keywords `set_config` may write on `misc`, as the settings they reset.
fn resettable(keyword: &str) -> Option<Resettable> {
    match keyword {
        "no_dupes" => Some(Resettable::NoDupes),
        "history_retention" | "history_retention_option" | "history_retention_number" => {
            Some(Resettable::HistoryRetention)
        }
        "download_free" => Some(Resettable::DownloadFree),
        "bandwidth_max" => Some(Resettable::BandwidthMax),
        "default_pp" => Some(Resettable::DefaultPp),
        _ => None,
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

/// `set_config` on `misc`: the `keyword` and its `value`.
fn misc(params: &SabParams<'_>) -> Result<ConfigChange, SabError> {
    let value = || params.given("value").ok_or(SabError::NoValue);
    match params.given("keyword").unwrap_or_default() {
        "no_dupes" => no_dupes(value()?).map(ConfigChange::SetNoDupes),
        "history_retention_option" => retention_kind(value()?)
            .map(RetentionChange::Kind)
            .map(ConfigChange::SetRetention),
        "history_retention_number" => count(value()?)
            .map(RetentionChange::Count)
            .map(ConfigChange::SetRetention),
        "history_retention" => whole_retention(value()?)
            .map(RetentionChange::Whole)
            .map(ConfigChange::SetRetention),
        "download_free" => optional(value()?, parse_size).map(ConfigChange::SetDownloadFree),
        "bandwidth_max" => optional(value()?, parse_rate).map(ConfigChange::SetBandwidthMax),
        "default_pp" => pp(value()?).map(ConfigChange::SetDefaultPp),
        _ => Err(SabError::NotAllowed),
    }
}

/// 4.5.4's `no_dupes`: 0 is off, then discard, pause, fail and tag (plan HP14).
fn no_dupes(text: &str) -> Result<NoDupes, SabError> {
    match text.trim().parse::<u8>() {
        Ok(0) => Ok(NoDupes::Off),
        Ok(1) => Ok(NoDupes::Discard),
        Ok(2) => Ok(NoDupes::Pause),
        Ok(3) => Ok(NoDupes::Fail),
        Ok(4) => Ok(NoDupes::Tag),
        _ => Err(SabError::InvalidValue),
    }
}

/// The options of `history_retention_option` that this server has. 4.5.4 also archives a job
/// rather than deleting it, and deletes every finished job at once; neither is a retention here.
fn retention_kind(text: &str) -> Result<RetentionKind, SabError> {
    match text {
        "all" => Ok(RetentionKind::All),
        "days-delete" => Ok(RetentionKind::Days),
        "number-delete" => Ok(RetentionKind::Number),
        _ => Err(SabError::InvalidValue),
    }
}

/// The number of days or of jobs, at least 1.
fn count(text: &str) -> Result<u32, SabError> {
    text.trim()
        .parse::<u32>()
        .ok()
        .filter(|count| *count >= 1)
        .ok_or(SabError::InvalidValue)
}

/// The one text 4.5.4 had for a retention before it split it in two: `30d` for 30 days, `500` for
/// the last 500 jobs.
fn whole_retention(text: &str) -> Result<HistoryRetention, SabError> {
    let text = text.trim();
    match text.strip_suffix('d') {
        Some(days) => count(days).map(HistoryRetention::Days),
        None => count(text).map(HistoryRetention::Number),
    }
}

/// A size or a rate, or none for an empty value, which is how 4.5.4 takes a limit away. A number
/// and one of K, M and G is in 1024s, as `from_units` reads it. Any other text is for the file's
/// own parser, so `10GB` is 10 billion bytes and `50MB/s` a rate.
fn optional<T, E>(
    text: &str,
    parse: impl FnOnce(&str) -> Result<T, E>,
) -> Result<Option<T>, SabError> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    parse(&binary_units(text))
        .map(Some)
        .map_err(|_| SabError::InvalidValue)
}

/// `10G` as `10GiB`, so that the file's parser reads the letter as 4.5.4 does.
fn binary_units(text: &str) -> String {
    match text.char_indices().last() {
        Some((at, 'K' | 'M' | 'G' | 'k' | 'm' | 'g'))
            if text[..at].ends_with(|c: char| c.is_ascii_digit() || c == '.') =>
        {
            format!("{text}iB")
        }
        _ => text.to_owned(),
    }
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
/// or a `misc` keyword is what `get_config` shows of it, with the keyword the request named, and
/// a deletion or a reset is `{"status":true}`.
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
        ConfigChange::DeleteCategory(_) | ConfigChange::Reset(_) => act::done(),
        ConfigChange::SetNoDupes(_) => get_config(facts, level, Some("misc"), Some("no_dupes")),
        ConfigChange::SetRetention(change) => {
            let keyword = match change {
                RetentionChange::Kind(_) => "history_retention_option",
                RetentionChange::Count(_) => "history_retention_number",
                RetentionChange::Whole(_) => "history_retention",
            };
            get_config(facts, level, Some("misc"), Some(keyword))
        }
        ConfigChange::SetDownloadFree(_) => {
            get_config(facts, level, Some("misc"), Some("download_free"))
        }
        ConfigChange::SetBandwidthMax(_) => {
            get_config(facts, level, Some("misc"), Some("bandwidth_max"))
        }
        ConfigChange::SetDefaultPp(_) => get_config(facts, level, Some("misc"), Some("default_pp")),
    }
}
