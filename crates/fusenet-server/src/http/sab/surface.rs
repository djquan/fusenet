//! The modes of 4.5.4 that act on the history as a whole, on the engine's folders and on work in
//! progress: what each reads of a request (`api.py`) and what it answers. Doing them is
//! `http/surface.rs`.

use super::edit::JobEdit;
use super::error::SabError;
use super::params::SabParams;
use crate::dispatch::{HistoryBulk, Which};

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
        del_files: params.flag("del_files"),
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
