//! The edits of the queue and of one job that SABnzbd's Tier 2 adds to the actions of Tier 1:
//! what each reads of a request (`api.py`, `_api_queue_*`, `_api_change_*`), and its answer.
//! Doing them is `http/edit.rs`.

use serde::Serialize;

use super::error::SabError;
use super::params::SabParams;
use super::reply::SabAnswer;
use crate::domain::order::{Direction, SortKey};
use crate::domain::{Pp, Priority, is_no_script};

/// Where `switch` puts a job: the second parameter, which is an index when it is a number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Second {
    /// The place of the job with this id.
    Job(String),
    /// The place at this index of the queue.
    Index(i64),
}

/// A change to the queue or to jobs in it, with the ids as the client wrote them. An id that is
/// not shaped like one names no job, and is answered as SABnzbd answers an id it does not know.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobEdit {
    /// `queue` `change_complete_action` with nothing to set. Every action word it could set shuts
    /// something down, which this build cannot do.
    ClearCompleteAction,
    /// `queue` `rename`: the job's name and, when `value3` is there, however empty, its password.
    Rename {
        id: String,
        name: String,
        password: Option<String>,
    },
    /// `queue` `purge`: every job the queue lists, or those whose name has `search` in it, which
    /// is lower case. With `del_files` the engine's work directories go too.
    Purge {
        search: Option<String>,
        del_files: bool,
    },
    /// `queue` `sort`. `key` is none for a name that SABnzbd does not sort by, which it answers as
    /// it does a sort.
    Sort {
        key: Option<SortKey>,
        direction: Direction,
    },
    /// `switch`: the job `first` takes the place of `second`.
    Switch { first: String, second: Second },
    /// `change_cat`: the category's name as the client wrote it, which may be `*` or one that does
    /// not exist.
    ChangeCategory { ids: Vec<String>, category: String },
    /// `change_opts`: how far post-processing goes, for each job.
    ChangePp { ids: Vec<String>, pp: Pp },
    /// `change_script`: the name the request gave, `None` for SABnzbd's `None` in any case. The
    /// edit takes a name only if a listing of `scripts_dir` holds it.
    ChangeScript {
        ids: Vec<String>,
        script: Option<String>,
    },
}

#[derive(Serialize)]
struct Status {
    status: bool,
}

/// `{"status":<done>}`: whether the edit found a job to act on.
pub fn status(done: bool) -> SabAnswer {
    SabAnswer::json(&Status { status: done })
}

#[derive(Serialize)]
struct Place {
    position: i64,
    priority: i64,
}

#[derive(Serialize)]
struct Switched {
    result: Place,
}

/// `{"result":{"position":<n>,"priority":<p>}}`: where `switch` put the job and the priority it
/// has there, or -1 and 0 when it put nothing anywhere.
pub fn switched(placed: Option<(usize, Priority)>) -> SabAnswer {
    let (position, priority) = placed.map_or((-1, 0), |(at, priority)| {
        (i64::try_from(at).unwrap_or(i64::MAX), priority.number())
    });
    SabAnswer::json(&Switched {
        result: Place { position, priority },
    })
}

/// `queue` `name=<action>`, or `None` when `name` is none of the edits of this module.
pub(super) fn of_queue(params: &SabParams<'_>) -> Option<Result<JobEdit, SabError>> {
    Some(match params.name() {
        "change_complete_action" => complete_action(params.text("value").unwrap_or_default()),
        "rename" => rename(params),
        "sort" => sort(params),
        "purge" => Ok(JobEdit::Purge {
            search: params.text("search").map(str::to_lowercase),
            del_files: params.flag("del_files"),
        }),
        _ => return None,
    })
}

fn ids(params: &SabParams<'_>) -> Vec<String> {
    params
        .list(&["value"])
        .into_iter()
        .map(str::to_owned)
        .collect()
}

/// `_api_queue_rename`: the id, the new name and a password that is there even when it is empty.
fn rename(params: &SabParams<'_>) -> Result<JobEdit, SabError> {
    match (params.text("value"), params.text("value2")) {
        (Some(id), Some(name)) => Ok(JobEdit::Rename {
            id: id.to_owned(),
            name: name.to_owned(),
            password: params.given("value3").map(str::to_owned),
        }),
        _ => Err(SabError::ExpectsTwoParameters),
    }
}

/// `_api_queue_sort`: a key, which may be one SABnzbd does not sort by, and a direction.
fn sort(params: &SabParams<'_>) -> Result<JobEdit, SabError> {
    match params.text("sort") {
        Some(key) => Ok(JobEdit::Sort {
            key: SortKey::parse(key),
            direction: Direction::parse(params.text("dir").unwrap_or_default()),
        }),
        None => Err(SabError::ExpectsTwoParameters),
    }
}

/// `_api_switch`: the job and where it goes, which is an index when it is a number.
pub(super) fn switch(params: &SabParams<'_>) -> Result<JobEdit, SabError> {
    match (params.text("value"), params.text("value2")) {
        (Some(first), Some(second)) => Ok(JobEdit::Switch {
            first: first.to_owned(),
            second: params
                .integer("value2")
                .map_or_else(|| Second::Job(second.to_owned()), Second::Index),
        }),
        _ => Err(SabError::ExpectsTwoParameters),
    }
}

/// `_api_change_cat`: ids and a category, which may be one that does not exist.
pub(super) fn change_category(params: &SabParams<'_>) -> Result<JobEdit, SabError> {
    let ids = ids(params);
    match params.text("value2") {
        Some(category) if !ids.is_empty() => Ok(JobEdit::ChangeCategory {
            ids,
            category: category.to_owned(),
        }),
        _ => Err(SabError::NoValue),
    }
}

/// `_api_change_opts`: ids and a `value2` that is digits, or else the item does not exist.
pub(super) fn change_opts(params: &SabParams<'_>) -> Result<JobEdit, SabError> {
    match params.text("value2") {
        Some(pp) if pp.bytes().all(|byte| byte.is_ascii_digit()) => {
            let ids = ids(params);
            if ids.is_empty() {
                Err(SabError::NoItem)
            } else {
                Ok(JobEdit::ChangePp { ids, pp: pp_of(pp) })
            }
        }
        _ => Err(SabError::NoItem),
    }
}

/// `_api_change_script`: ids and a script name, or else one parameter is missing.
pub(super) fn change_script(params: &SabParams<'_>) -> Result<JobEdit, SabError> {
    let ids = ids(params);
    match params.text("value2") {
        Some(script) if !ids.is_empty() => Ok(JobEdit::ChangeScript {
            ids,
            script: (!is_no_script(script)).then(|| script.to_owned()),
        }),
        _ => Err(SabError::NoValue),
    }
}

/// What `queue` `change_complete_action` sets that this build cannot do: it cannot shut the
/// computer or itself down.
const SHUTDOWNS: [&str; 4] = [
    "shutdown_pc",
    "hibernate_pc",
    "standby_pc",
    "shutdown_program",
];

/// `change_queue_complete_action`: an action word that shuts something down is not built, and
/// any other value, `none` and the empty one included, sets nothing.
fn complete_action(value: &str) -> Result<JobEdit, SabError> {
    if SHUTDOWNS
        .iter()
        .any(|word| value.eq_ignore_ascii_case(word))
    {
        Err(SabError::NotImplemented)
    } else {
        Ok(JobEdit::ClearCompleteAction)
    }
}

/// `pp_to_opts`: 0, 1 and 2 are those levels and every other number is all of them.
fn pp_of(digits: &str) -> Pp {
    digits
        .parse::<i64>()
        .ok()
        .and_then(Pp::from_number)
        .unwrap_or(Pp::UnpackDelete)
}
