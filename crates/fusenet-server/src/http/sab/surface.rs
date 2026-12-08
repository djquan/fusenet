//! The modes of 4.5.4 that act on the history as a whole, on the engine's folders and on work in
//! progress: what each reads of a request (`api.py`) and what it answers. Doing them is
//! `http/surface.rs`.

use super::edit::JobEdit;
use super::error::SabError;
use super::params::SabParams;
use super::reply::SabAnswer;
use crate::dispatch::{Files, HistoryBulk, Which};

/// A request of one of these modes, with its values as the client wrote them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Surface {
    /// `history` `delete` with `all`, `failed` or `completed` for `value`.
    HistoryBulk(HistoryBulk),
    /// `status` `delete_orphan`: the work directory this name is, when it is an orphan's.
    DeleteOrphan(String),
    /// `status` `delete_all_orphan`.
    DeleteAllOrphans,
    /// `status` `add_orphan`: the orphan this name is, as a job again.
    AddOrphan(String),
    /// `status` `add_all_orphan`.
    AddAllOrphans,
    /// `status` `unblock_server`: the servers are asked now about a queue held for them.
    UnblockServer,
    /// `disconnect`.
    Disconnect,
    /// `watched_now`.
    WatchedNow,
    /// `cancel_pp`: the jobs whose post-processing is to stop.
    CancelPost(Vec<String>),
    /// `queue` `delete_nzf`: files of the job to take out of it.
    DeleteNzf { job: String, nzf_ids: Vec<String> },
    /// `move_nzf_bulk`: files of the job to put elsewhere in it. Where to is checked and not
    /// kept, because no answer depends on it.
    MoveNzf { job: String, nzf_ids: Vec<String> },
}

/// `queue` `delete` with `all` for `value`, which is `purge` here. 4.5.4 reads `value.lower() ==
/// "all"` before it reads a list, so `all` is the whole value and `all,a` is two ids that name
/// nothing.
pub(super) fn queue_delete_all(params: &SabParams<'_>) -> Option<JobEdit> {
    params
        .given("value")
        .is_some_and(|value| value.eq_ignore_ascii_case("all"))
        .then(|| JobEdit::Purge {
            search: params.text("search").map(str::to_lowercase),
            del_files: params.flag("del_files"),
        })
}

/// `history` `delete` when `value`, in any case and as a whole, is one of the three words.
pub(super) fn history_delete_bulk(params: &SabParams<'_>, archive: bool) -> Option<Surface> {
    let which = match params.given("value")?.to_lowercase().as_str() {
        "all" => Which::All,
        "failed" => Which::Failed,
        "completed" => Which::Completed,
        _ => return None,
    };
    Some(Surface::HistoryBulk(HistoryBulk {
        which,
        search: params.text("search").map(str::to_owned),
        archive,
        failed_files: if params.flag("del_files") {
            Files::Delete
        } else {
            Files::Keep
        },
        archived_too: true,
    }))
}

/// The actions of `mode=status` that act on folders, or `None` for any other `name`, which is
/// `fullstatus`. `delete_orphan` and `add_orphan` need a `value`, which is the name of a folder
/// in 4.5.4's download directory and is the id of a work directory here; with none they say the
/// item does not exist, as `_api_delete_orphan` does.
pub(super) fn of_status(params: &SabParams<'_>) -> Option<Result<Surface, SabError>> {
    let named = || {
        params
            .text("value")
            .map(str::to_owned)
            .ok_or(SabError::NoItem)
    };
    Some(match params.name() {
        "delete_orphan" => named().map(Surface::DeleteOrphan),
        "delete_all_orphan" => Ok(Surface::DeleteAllOrphans),
        "add_orphan" => named().map(Surface::AddOrphan),
        "add_all_orphan" => Ok(Surface::AddAllOrphans),
        "unblock_server" => Ok(Surface::UnblockServer),
        _ => return None,
    })
}

/// `queue` `delete_nzf`, or `None` for any other `name`. `_api_queue_delete_nzf` wants the job in
/// `value` and a list of files in `value2`, and says it wants two parameters when either is empty.
pub(super) fn delete_nzf(params: &SabParams<'_>) -> Option<Result<Surface, SabError>> {
    (params.name() == "delete_nzf").then(|| {
        match (params.text("value"), params.list(&["value2"])) {
            (Some(job), nzf_ids) if !nzf_ids.is_empty() => Ok(Surface::DeleteNzf {
                job: job.to_owned(),
                nzf_ids: nzf_ids.into_iter().map(str::to_owned).collect(),
            }),
            _ => Err(SabError::ExpectsTwoParameters),
        }
    })
}

/// `move_nzf_bulk`: `_api_move_nzf_bulk` moves nothing, and says it wants one parameter, unless it
/// has a job in `value`, files in `nzf_ids` and a way in `name`: `top` or `bottom`, or `up` or
/// `down` with a `size` that is a number but not zero.
pub(super) fn move_nzf_bulk(params: &SabParams<'_>) -> Result<Surface, SabError> {
    let nzf_ids = params.list(&["nzf_ids"]);
    let way = params.name().to_ascii_lowercase();
    let sized = params.integer("size").is_some_and(|size| size != 0);
    let known = match way.as_str() {
        "top" | "bottom" => true,
        "up" | "down" => sized,
        _ => false,
    };
    match params.text("value") {
        Some(job) if known && !nzf_ids.is_empty() => Ok(Surface::MoveNzf {
            job: job.to_owned(),
            nzf_ids: nzf_ids.into_iter().map(str::to_owned).collect(),
        }),
        _ => Err(SabError::NoValue),
    }
}

/// `cancel_pp`: a list of jobs in `value`, or else the item does not exist.
pub(super) fn cancel_pp(params: &SabParams<'_>) -> Result<Surface, SabError> {
    let ids: Vec<String> = params
        .list(&["value"])
        .into_iter()
        .map(str::to_owned)
        .collect();
    if ids.is_empty() {
        Err(SabError::NoItem)
    } else {
        Ok(Surface::CancelPost(ids))
    }
}

/// `{"status":false,"nzf_ids":[]}`: what `delete_nzf` answers when it took no file, in 4.5.4's
/// shape, and what `move_nzf_bulk` answers here when there was no file of the job to move.
pub fn no_file_changed() -> SabAnswer {
    SabAnswer::json(&NoFile {
        status: false,
        nzf_ids: &[],
    })
}

#[derive(serde::Serialize)]
struct NoFile<'a> {
    status: bool,
    nzf_ids: &'a [String],
}
