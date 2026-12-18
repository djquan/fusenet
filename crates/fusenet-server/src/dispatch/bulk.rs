//! The bulk words of a history delete: `all`, `failed` and `completed`, which SABnzbd's
//! `history_delete` reads as a whole value and not as an id.
//!
//! ```text
//!   for each kind the word names (failed, then completed):
//!     page of 500 rows that are not archived ─▶ Dispatcher::delete_history ─▶ the next page, from
//!         the top, since what was taken has left the list (archived, or gone)
//!     archived_too (the API, not the History page's buttons):
//!       archive=0: the same for the archived rows, which 4.5.4's `remove_with_status` takes too
//!       archive, failed, del_files: the leftovers of the archived failed rows, which stay in the
//!           list, so a page at a time from an offset
//! ```
//!
//! The paging is here, in the caller of the dispatcher, so that one command is one page: the
//! dispatcher's own task takes a command at a time and looks at the queue between two, so a
//! history of thousands of rows is never one long hold of it, one transaction or one list in
//! memory. Only finished rows are read, so a job that the engine is verifying or unpacking, which
//! history lists beside them (SABnzbd's `ppslots`), is never touched by the word.

use super::{DispatchError, Dispatcher, Files};
use crate::domain::NzoId;
use crate::store::{HistoryQuery, Removal, Store};

/// Which finished jobs the word takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Which {
    /// `all`: the failed jobs, then the completed ones.
    All,
    /// `failed`.
    Failed,
    /// `completed`.
    Completed,
}

/// `history` `delete` with a bulk word, and what 4.5.4 reads beside it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryBulk {
    /// The word.
    pub which: Which,
    /// Keeps the jobs whose name has this text in it, as the history list's `search` does.
    pub search: Option<String>,
    /// Archive the rows, which is the default, or delete them for good.
    pub archive: bool,
    /// What goes with each failed job it takes: [`Files::Delete`] for the API's `del_files`,
    /// which takes a folder the job's server step published to as well as its work directory,
    /// [`Files::Leftovers`] for the work directory alone, or [`Files::Keep`]. A completed job's
    /// folder is never touched by a bulk word.
    pub failed_files: Files,
    /// Take the jobs already in the archive too, as 4.5.4 does: deleted for good when `archive`
    /// is off, and with their files deleted with `del_files` when it is on. The
    /// History page's buttons take only the jobs its list shows, which are the ones they count.
    pub archived_too: bool,
}

/// Rows in one command.
const PAGE: u32 = 500;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Failed,
    Completed,
}

impl Which {
    fn kinds(self) -> &'static [Kind] {
        match self {
            Self::All => &[Kind::Failed, Kind::Completed],
            Self::Failed => &[Kind::Failed],
            Self::Completed => &[Kind::Completed],
        }
    }
}

/// The rows of `kind` that match, `archived` or not, a page from `start`.
async fn page(
    store: &Store,
    search: Option<String>,
    kind: Kind,
    archived: bool,
    start: u32,
) -> Result<Vec<NzoId>, DispatchError> {
    let page = store
        .history(HistoryQuery {
            start,
            limit: PAGE,
            search,
            failed_only: kind == Kind::Failed,
            completed_only: kind == Kind::Completed,
            archived,
            ..HistoryQuery::default()
        })
        .await?;
    Ok(page.jobs.into_iter().map(|row| row.nzo_id).collect())
}

/// For a confirmation in the UI, bind each page to the revision the user saw.
/// Read the ids *before* checking the counter so a new arrival can never join
/// a confirmed batch. Each removed job advances the counter once in moves::delete_history.
pub(crate) async fn delete_confirmed_history(
    store: &Store,
    dispatcher: &Dispatcher,
    which: Which,
    revision: u64,
) -> Result<Option<u64>, DispatchError> {
    let [kind] = which.kinds() else {
        return Ok(None);
    };
    let files = if *kind == Kind::Failed {
        Files::Leftovers
    } else {
        Files::Keep
    };
    let mut taken = 0;
    loop {
        let ids = page(store, None, *kind, false, 0).await?;
        if store.history_counter().await? != revision.saturating_add(taken) {
            return Ok(None);
        }
        let last = ids.len() < PAGE as usize;
        if ids.is_empty() {
            return Ok(Some(taken));
        }
        let removed = dispatcher
            .delete_history(ids, Removal::Delete, files)
            .await?;
        taken += removed.len() as u64;
        if last || removed.is_empty() {
            return Ok(Some(taken));
        }
    }
}

/// Takes what the word names out of history and says how many rows it took. A row that finishes
/// while this runs is taken if the pass for its kind has not read the list past it, and left
/// where it is if it has. A failure of the store ends it, with the pages before it done.
pub async fn delete_history(
    store: &Store,
    dispatcher: &Dispatcher,
    bulk: &HistoryBulk,
) -> Result<u64, DispatchError> {
    let how = if bulk.archive {
        Removal::Archive
    } else {
        Removal::Delete
    };
    let mut taken = 0;
    for &kind in bulk.which.kinds() {
        let files = match kind {
            Kind::Failed => bulk.failed_files,
            Kind::Completed => Files::Keep,
        };
        taken += take(store, dispatcher, bulk, kind, false, how, files).await?;
        if !bulk.archived_too {
            continue;
        }
        if !bulk.archive {
            taken += take(store, dispatcher, bulk, kind, true, how, files).await?;
        } else if kind == Kind::Failed && bulk.failed_files == Files::Delete {
            clean(store, dispatcher, bulk).await?;
        }
    }
    Ok(taken)
}

/// Every page of the rows of `kind` until none is left that a delete takes. Each page is read
/// from the top, because what a command took is no longer in the list it was read from.
async fn take(
    store: &Store,
    dispatcher: &Dispatcher,
    bulk: &HistoryBulk,
    kind: Kind,
    archived: bool,
    how: Removal,
    files: Files,
) -> Result<u64, DispatchError> {
    let mut taken = 0;
    loop {
        let ids = page(store, bulk.search.clone(), kind, archived, 0).await?;
        if ids.is_empty() {
            return Ok(taken);
        }
        let removed = dispatcher.delete_history(ids, how, files).await?;
        if removed.is_empty() {
            return Ok(taken);
        }
        taken += removed.len() as u64;
    }
}

/// The work directories of the failed rows that were archived before, which stay in the
/// archive and keep what they had until something takes it. 4.5.4's `del_files` takes the paths
/// of every failed row, archived or not. The list does not change under this pass, so each
/// page is read from where the last ended.
async fn clean(
    store: &Store,
    dispatcher: &Dispatcher,
    bulk: &HistoryBulk,
) -> Result<(), DispatchError> {
    let mut start = 0;
    loop {
        let ids = page(store, bulk.search.clone(), Kind::Failed, true, start).await?;
        let read = u32::try_from(ids.len()).unwrap_or(u32::MAX);
        if read == 0 {
            return Ok(());
        }
        dispatcher.clean_failed(ids).await?;
        if read < PAGE {
            return Ok(());
        }
        start = start.saturating_add(read);
    }
}
