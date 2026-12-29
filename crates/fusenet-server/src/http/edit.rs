//! The edits of the queue and of one job that `sab::plan` hands over as a [`JobEdit`]: what each
//! reads of the store and does through it and the dispatcher, and the answer of SABnzbd 4.5.4.

use super::api::{Call, dispatch_failed, files, is_gone, live, parsed};
use super::sab::act;
use super::sab::edit::{self, Second, status};
use super::sab::slot::{Listed, classify};
use super::sab::{JobEdit, SabAnswer};
use crate::add::Wanted;
use crate::add::choice::choose;
use crate::add::name::{name_job, password_list};
use crate::dispatch::{DispatchError, JobChange};
use crate::domain::order::{self, Direction, SortKey, SwitchTo};
use crate::domain::{JobRow, NzoId, PhaseKind, Pp, Priority};
use crate::post::script::listed;

/// Runs `edit` and answers it.
pub(super) async fn run(call: &Call<'_>, edit: JobEdit) -> SabAnswer {
    let answered = match edit {
        JobEdit::ClearCompleteAction => Ok(act::done()),
        JobEdit::Rename { id, name, password } => rename(call, &id, &name, password.as_deref())
            .await
            .map(status),
        JobEdit::ChangeCategory { ids, category } => {
            change_category(call, &parsed(&ids), &category)
                .await
                .map(|done| status(done != 0))
        }
        JobEdit::ChangePp { ids, pp } => change_pp(call, &ids, pp).await.map(status),
        JobEdit::ChangeScript { ids, script } => change_script(call, &ids, script.as_deref())
            .await
            .map(status),
        JobEdit::Purge { search, del_files } => purge(call, search.as_deref(), del_files)
            .await
            .map(|ids| act::handled(&ids)),
        JobEdit::Sort { key, direction } => sort(call, key, direction).await.map(|()| status(true)),
        JobEdit::Switch { first, second } => {
            switch(call, &first, &second).await.map(edit::switched)
        }
    };
    answered.unwrap_or_else(|error| dispatch_failed(&error))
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
pub(super) async fn rename(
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
/// counts jobs that were still in the queue.
pub(super) async fn change_category(
    call: &Call<'_>,
    ids: &[NzoId],
    category: &str,
) -> Result<usize, DispatchError> {
    let wanted = Wanted {
        cat: Some(category.to_owned()),
        ..Wanted::default()
    };
    let chosen = choose(&call.snap.settings, &call.snap.dirs.complete, &wanted, None);
    let mut done = 0;
    for id in ids {
        let change = JobChange::Category {
            category: chosen.category.clone(),
            pp: chosen.pp,
            priority: chosen.priority,
            script: chosen.script.clone(),
            output_dir: chosen.output_dir.clone(),
        };
        done += usize::from(changed(call, id, change).await?);
    }
    Ok(done)
}

/// Sets the pp of each job the queue lists, and says whether there was one.
pub(super) async fn change_pp(
    call: &Call<'_>,
    ids: &[String],
    pp: Pp,
) -> Result<bool, DispatchError> {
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

/// `change_script`: `None` takes the script away, and a name is taken only when a fresh listing of
/// `scripts_dir` holds it, as 4.5.4's `is_valid_script` asks. The answer says whether a job the
/// queue lists took it; one in history or in its server step keeps the script it has.
async fn change_script(
    call: &Call<'_>,
    ids: &[String],
    script: Option<&str>,
) -> Result<bool, DispatchError> {
    let script = match script {
        None => None,
        Some(name) => {
            let (dir, name) = (call.snap.dirs.scripts.clone(), name.to_owned());
            let found = tokio::task::spawn_blocking(move || listed(dir.as_deref(), &name))
                .await
                .ok()
                .flatten();
            match found {
                Some(found) => Some(found),
                None => return Ok(false),
            }
        }
    };
    let mut found = false;
    for id in parsed(ids) {
        match call.app.store().set_script(&id, script.clone()).await {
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

/// `queue` `sort`: the jobs the queue lists in their new order, and the dispatcher looks again,
/// because the head of the queue may be another job.
async fn sort(
    call: &Call<'_>,
    key: Option<SortKey>,
    direction: Direction,
) -> Result<(), DispatchError> {
    let Some(key) = key else {
        return Ok(());
    };
    let order = move |rows: &[JobRow]| Some((order::sort(rows, key, direction), ()));
    call.app.store().reorder(order).await?;
    call.app.dispatcher().wake();
    Ok(())
}

/// `switch`: where the job went and its priority there, or none when it went nowhere. An id that is
/// not shaped like one names no job.
async fn switch(
    call: &Call<'_>,
    first: &str,
    second: &Second,
) -> Result<Option<(usize, Priority)>, DispatchError> {
    let to = match second {
        Second::Index(index) => Some(SwitchTo::Index(*index)),
        Second::Job(id) => NzoId::parse(id).map(SwitchTo::Job),
    };
    let (Some(first), Some(to)) = (NzoId::parse(first), to) else {
        return Ok(None);
    };
    let place = move |rows: &[JobRow]| {
        let done = order::switch(rows, &first, &to)?;
        Some((done.order, (done.position, done.priority)))
    };
    let placed = call.app.store().reorder(place).await?;
    call.app.dispatcher().wake();
    Ok(placed)
}

/// `queue` `purge`: every job the queue lists whose name has `search` in it (which is lower
/// case), through the dispatcher, which cancels the one the engine runs. The ids it took are the
/// answer. A job the engine is verifying or unpacking is in history's list, not the queue's, and
/// is left to it.
async fn purge(
    call: &Call<'_>,
    search: Option<&str>,
    del_files: bool,
) -> Result<Vec<String>, DispatchError> {
    let stages = [
        PhaseKind::Grabbing,
        PhaseKind::Waiting,
        PhaseKind::Held,
        PhaseKind::Active,
    ];
    let rows = call.app.store().jobs_in(&stages).await?;
    let live = live(call);
    let ids: Vec<NzoId> = rows
        .iter()
        .filter(|row| matches!(classify(row, &live, false), Listed::Queue(_)))
        .filter(|row| search.is_none_or(|part| row.name.to_lowercase().contains(part)))
        .map(|row| row.nzo_id.clone())
        .collect();
    let removed = call
        .app
        .dispatcher()
        .delete_queued(ids, files(del_files))
        .await?;
    Ok(removed
        .iter()
        .map(|gone| gone.row.nzo_id.to_string())
        .collect())
}
