//! The edits of the queue and of one job that `sab::plan` hands over as a [`JobEdit`]: what each
//! reads of the store and does through it and the dispatcher, and the answer of SABnzbd 4.5.4.

use super::api::{Call, dispatch_failed, is_gone, parsed};
use super::sab::act;
use super::sab::edit::status;
use super::sab::{JobEdit, SabAnswer, SabError};
use crate::add::Wanted;
use crate::add::choice::choose;
use crate::add::name::{name_job, password_list};
use crate::dispatch::{DispatchError, JobChange};
use crate::domain::{NzoId, Pp};

/// Runs `edit` and answers it.
pub(super) async fn run(call: &Call<'_>, edit: JobEdit) -> SabAnswer {
    let found = match edit {
        JobEdit::ClearCompleteAction => return act::done(),
        JobEdit::Sort { .. } | JobEdit::Switch { .. } => {
            return SabAnswer::error(SabError::NotImplemented);
        }
        JobEdit::Rename { id, name, password } => {
            rename(call, &id, &name, password.as_deref()).await
        }
        JobEdit::ChangeCategory { ids, category } => change_category(call, &ids, &category).await,
        JobEdit::ChangePp { ids, pp } => change_pp(call, &ids, pp).await,
        JobEdit::ChangeScript { ids, accepted } => {
            if accepted {
                any_listed(call, &ids).await
            } else {
                Ok(false)
            }
        }
    };
    found.map_or_else(|error| dispatch_failed(&error), status)
}

/// The job is changed, or SABnzbd's queue does not hold it: it moved on, or it is not there.
async fn changed(call: &Call<'_>, id: &NzoId, change: JobChange) -> Result<bool, DispatchError> {
    let work_dir = call.snap.dirs.work.clone();
    match call.app.dispatcher().change_job(id, change, work_dir).await {
        Ok(()) => Ok(true),
        Err(error) if is_gone(&error) => Ok(false),
        Err(error) => Err(error),
    }
}

/// `queue` `rename`. The name has its password taken out as an add's has, and passwords come with
/// it when the request gave one, however empty, or the name carried one.
async fn rename(
    call: &Call<'_>,
    id: &str,
    name: &str,
    password: Option<&str>,
) -> Result<bool, DispatchError> {
    let (Some(id), Some(named)) = (NzoId::parse(id), name_job([name])) else {
        return Ok(false);
    };
    let passwords = (password.is_some() || named.password.is_some())
        .then(|| password_list(password, named.password));
    let change = JobChange::Rename {
        name: named.name,
        passwords,
    };
    changed(call, &id, change).await
}

/// `change_cat`: each job takes what the category gives, as `cat_to_opts` has it, and the answer
/// says whether there was a job.
async fn change_category(
    call: &Call<'_>,
    ids: &[String],
    category: &str,
) -> Result<bool, DispatchError> {
    let wanted = Wanted {
        cat: Some(category.to_owned()),
        ..Wanted::default()
    };
    let chosen = choose(&call.snap.settings, &call.snap.dirs.complete, &wanted, None);
    let mut found = false;
    for id in parsed(ids) {
        let change = JobChange::Category {
            category: chosen.category.clone(),
            pp: chosen.pp,
            priority: chosen.priority,
            output_dir: chosen.output_dir.clone(),
        };
        found |= changed(call, &id, change).await?;
    }
    Ok(found)
}

/// Sets the pp of each job the queue lists, and says whether there was one.
async fn change_pp(call: &Call<'_>, ids: &[String], pp: Pp) -> Result<bool, DispatchError> {
    let mut found = false;
    for id in parsed(ids) {
        match call.app.store().set_pp(&id, pp).await {
            Ok(()) => found = true,
            Err(error) => {
                let error = DispatchError::from(error);
                if !is_gone(&error) {
                    return Err(error);
                }
            }
        }
    }
    Ok(found)
}

/// Whether the queue lists any of the jobs the ids name.
async fn any_listed(call: &Call<'_>, ids: &[String]) -> Result<bool, DispatchError> {
    for id in parsed(ids) {
        if call
            .app
            .store()
            .job(&id)
            .await?
            .is_some_and(|row| !row.in_history())
        {
            return Ok(true);
        }
    }
    Ok(false)
}
