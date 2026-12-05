//! The modes that change the queue: pause and resume of the whole queue or of jobs, the queue
//! delete, a priority, and the history delete. What each reads of a request, and the answer of
//! each, are here. Doing them is the dispatcher's, in `http/api.rs`.

use serde::Serialize;

use super::error::SabError;
use super::params::{SabParams, is_integer};
use super::reply::SabAnswer;
use super::speed::SpeedLimit;

/// A change to the queue or the history, with the ids as the client wrote them. An id that is not
/// shaped like one names no job, and is answered as SABnzbd answers an id it does not know.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// `mode=pause`.
    PauseAll,
    /// `mode=resume`.
    ResumeAll,
    /// `config` `speedlimit`: the limit `value` asks for.
    SetSpeedLimit(SpeedLimit),
    /// `config` `set_pause`: pause the queue for `minutes`. Zero or less resumes it, as in
    /// SABnzbd, where a pause for no time is the end of one.
    PauseFor { minutes: i64 },
    /// `queue` `pause`.
    PauseJobs { ids: Vec<String> },
    /// `queue` `resume`.
    ResumeJobs { ids: Vec<String> },
    /// `queue` `delete`. With `del_files` the engine's work directory goes too.
    DeleteQueued { ids: Vec<String>, del_files: bool },
    /// `queue` `priority`: SABnzbd's number, which is -2 for paused and anything outside -2 to 2
    /// for Normal.
    SetPriority { ids: Vec<String>, priority: i64 },
    /// `history` `delete`. `archive` is true unless the client said `archive=0`.
    DeleteHistory {
        ids: Vec<String>,
        del_files: bool,
        archive: bool,
    },
    /// `retry`: the failed job `id` again, as a new job, with `password` tried first.
    Retry {
        id: String,
        password: Option<String>,
    },
    /// `retry_all`: every failed job in history, again.
    RetryAll,
    /// `history` `mark_as_completed`: the failed jobs among `ids` leave the failed list.
    MarkCompleted { ids: Vec<String> },
}

/// The words that stand for many jobs in `value`. SABnzbd deletes every job they match, and this
/// build does not yet, so it says so instead of reading a word as an id that names nothing.
const BULK: [&str; 3] = ["all", "failed", "completed"];

/// `queue` `name=<action>`, or `None` when `name` is not one of the four this module does.
pub(super) fn of_queue(params: &SabParams<'_>) -> Option<Result<Action, SabError>> {
    let ids = || {
        params
            .list(&["value"])
            .into_iter()
            .map(str::to_owned)
            .collect()
    };
    Some(match params.name() {
        "delete" => {
            let ids: Vec<String> = ids();
            if ids.is_empty() {
                Err(SabError::NoValue)
            } else if ids.iter().any(|id| is_bulk(id)) {
                Err(SabError::NotImplemented)
            } else {
                Ok(Action::DeleteQueued {
                    ids,
                    del_files: params.flag("del_files"),
                })
            }
        }
        "pause" => Ok(Action::PauseJobs { ids: ids() }),
        "resume" => Ok(Action::ResumeJobs { ids: ids() }),
        "priority" => priority(params, ids()),
        _ => return None,
    })
}

/// `config` `name=speedlimit` and `name=set_pause`, or `None` for any other name, which this build
/// does not answer.
pub(super) fn of_config(params: &SabParams<'_>) -> Option<Action> {
    match params.name() {
        "speedlimit" => Some(Action::SetSpeedLimit(SpeedLimit::parse(
            params.text("value").unwrap_or("0"),
        ))),
        "set_pause" => Some(Action::PauseFor {
            minutes: params.integer("value").unwrap_or(0),
        }),
        _ => None,
    }
}

/// `_api_queue_priority` (`api.py:241`) checks its parameters before it looks at a job. With ids
/// and a priority that is not an integer it says so; with either missing it wants two.
fn priority(params: &SabParams<'_>, ids: Vec<String>) -> Result<Action, SabError> {
    match (ids.is_empty(), params.text("value2")) {
        (false, Some(text)) if is_integer(text) => Ok(Action::SetPriority {
            ids,
            priority: params.integer("value2").unwrap_or(0),
        }),
        (false, Some(_)) => Err(SabError::ExpectsInteger),
        _ => Err(SabError::ExpectsTwoParameters),
    }
}

/// `history` `delete`.
pub(super) fn history_delete(params: &SabParams<'_>) -> Result<Action, SabError> {
    let ids: Vec<String> = params
        .list(&["value"])
        .into_iter()
        .map(str::to_owned)
        .collect();
    if ids.is_empty() {
        return Err(SabError::NoValue);
    }
    if ids.iter().any(|id| is_bulk(id)) {
        return Err(SabError::NotImplemented);
    }
    Ok(Action::DeleteHistory {
        ids,
        del_files: params.flag("del_files"),
        archive: params.text("archive").is_none() || params.flag("archive"),
    })
}

fn is_bulk(id: &str) -> bool {
    BULK.iter().any(|word| id.eq_ignore_ascii_case(word))
}

#[derive(Serialize)]
struct Handled<'a> {
    status: bool,
    nzo_ids: &'a [String],
}

#[derive(Serialize)]
struct Status {
    status: bool,
}

#[derive(Serialize)]
struct Position {
    position: i64,
}

/// `{"status":true}`: what the pause and resume of the queue and the history delete answer.
pub fn done() -> SabAnswer {
    SabAnswer::json(&Status { status: true })
}

/// `{"status":<any>,"nzo_ids":[...]}`: the jobs a pause, a resume or a delete took in hand. Status
/// is false exactly when the list is empty, so a delete that found nothing says so.
pub fn handled(ids: &[String]) -> SabAnswer {
    SabAnswer::json(&Handled {
        status: !ids.is_empty(),
        nzo_ids: ids,
    })
}

/// `{"position":n}`: where a job stands in the queue after a priority, or -1 for no such job.
pub fn position(place: i64) -> SabAnswer {
    SabAnswer::json(&Position { position: place })
}
