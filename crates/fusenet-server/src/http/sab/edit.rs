//! The edits of the queue and of one job that SABnzbd's Tier 2 adds to the actions of Tier 1:
//! what each reads of a request (`api.py`, `_api_queue_*`, `_api_change_*`), and its answer.
//! Doing them is `http/edit.rs`.

use serde::Serialize;

use super::error::SabError;
use super::params::SabParams;
use super::reply::SabAnswer;
use crate::domain::Pp;

/// A change to the queue or to jobs in it, with the ids as the client wrote them. An id that is
/// not shaped like one names no job, and is answered as SABnzbd answers an id it does not know.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobEdit {
    /// `queue` `change_complete_action` with nothing to set. Every action word it could set shuts
    /// something down, which this build cannot do.
    ClearCompleteAction,
    /// `change_opts`: how far post-processing goes, for each job.
    ChangePp { ids: Vec<String>, pp: Pp },
    /// `change_script`. A script is M11's, so `accepted` is only whether the name is one that
    /// runs nothing: `None` or `Default`.
    ChangeScript { ids: Vec<String>, accepted: bool },
}

#[derive(Serialize)]
struct Status {
    status: bool,
}

/// `{"status":<done>}`: whether the edit found a job to act on.
pub fn status(done: bool) -> SabAnswer {
    SabAnswer::json(&Status { status: done })
}

/// `queue` `name=<action>`, or `None` when `name` is none of the edits of this module.
pub(super) fn of_queue(_params: &SabParams<'_>) -> Option<Result<JobEdit, SabError>> {
    None
}

/// `mode=change_opts` and `mode=change_script`.
pub(super) fn of_mode(_params: &SabParams<'_>) -> Result<JobEdit, SabError> {
    Err(SabError::NotImplemented)
}
