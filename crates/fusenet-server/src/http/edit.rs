//! The edits of the queue and of one job that `sab::plan` hands over as a [`JobEdit`]: what each
//! reads of the store and does through it and the dispatcher, and the answer of SABnzbd 4.5.4.

use super::api::{Call, failed, parsed};
use super::sab::act;
use super::sab::edit::status;
use super::sab::{JobEdit, SabAnswer, SabError};
use crate::domain::Pp;
use crate::store::{Store, StoreError};

/// Runs `edit` and answers it.
pub(super) async fn run(call: &Call<'_>, edit: JobEdit) -> SabAnswer {
    let store = call.app.store();
    let found = match edit {
        JobEdit::ClearCompleteAction => return act::done(),
        JobEdit::Rename { .. } | JobEdit::ChangeCategory { .. } => {
            return SabAnswer::error(SabError::NotImplemented);
        }
        JobEdit::ChangePp { ids, pp } => change_pp(store, &ids, pp).await,
        JobEdit::ChangeScript { ids, accepted } => {
            if accepted {
                any_listed(store, &ids).await
            } else {
                Ok(false)
            }
        }
    };
    found.map_or_else(|error| failed(&error), status)
}

/// A job that moved on or is not there is a job SABnzbd's queue does not hold, not a failure.
fn is_gone(error: &StoreError) -> bool {
    matches!(
        error,
        StoreError::JobMoved { .. } | StoreError::NoSuchJob(_)
    )
}

/// Sets the pp of each job the queue lists, and says whether there was one.
async fn change_pp(store: &Store, ids: &[String], pp: Pp) -> Result<bool, StoreError> {
    let mut found = false;
    for id in parsed(ids) {
        match store.set_pp(&id, pp).await {
            Ok(()) => found = true,
            Err(error) if is_gone(&error) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(found)
}

/// Whether the queue lists any of the jobs the ids name.
async fn any_listed(store: &Store, ids: &[String]) -> Result<bool, StoreError> {
    for id in parsed(ids) {
        if store.job(&id).await?.is_some_and(|row| !row.in_history()) {
            return Ok(true);
        }
    }
    Ok(false)
}
