//! `retry`: what a request reads, and its answer, as `_api_retry` of 4.5.4 has them.

use serde::Serialize;

use super::act::Action;
use super::error::SabError;
use super::params::SabParams;
use super::reply::SabAnswer;
use crate::domain::NzoId;

/// `retry`: `value` names the job and `password` is tried before the job's own. SABnzbd calls a
/// retry with no job `item does not exist`, as it does one that fails. The `nzbfile` of 4.5.4,
/// which replaces the NZB, is a part of the request that the handler holds.
pub(super) fn of_retry(params: &SabParams<'_>) -> Result<Action, SabError> {
    let id = params.text("value").ok_or(SabError::NoItem)?;
    Ok(Action::Retry {
        id: id.to_owned(),
        password: params.text("password").map(str::to_owned),
    })
}

#[derive(Serialize)]
struct Retried<'a> {
    status: bool,
    nzo_id: &'a str,
}

/// `{"status":true,"nzo_id":"<the new id>"}`: a retry replaces the job with another that has an
/// id of its own.
pub fn retried(id: &NzoId) -> SabAnswer {
    SabAnswer::json(&Retried {
        status: true,
        nzo_id: id.as_str(),
    })
}

#[derive(Serialize)]
struct RetriedAll<'a> {
    status: Vec<&'a str>,
}

/// What `retry_all` answers in 4.5.4: `report(keyword="status", data=nzo_ids)`, so the new ids
/// are the list `status` holds, and no job to retry is `{"status":[]}`.
pub fn retried_all(ids: &[NzoId]) -> SabAnswer {
    SabAnswer::json(&RetriedAll {
        status: ids.iter().map(NzoId::as_str).collect(),
    })
}
