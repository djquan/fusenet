//! The edits the SABnzbd API makes of a job that is in the queue: its post-processing level, its
//! name, its category and the order of the queue.

use std::collections::HashMap;

use super::{Store, StoreError, job, moves, target};
use crate::domain::{CategoryName, JobRow, NzoId, PhaseKind, Pp, Priority, ScriptName, Target};

/// What a change of category gives a job: the category and what it says (HP13), and where the
/// job's folder goes if it can still move.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CategoryChange {
    /// The category's name as the settings spell it, or `*`.
    pub category: CategoryName,
    /// The post-processing level the category gives.
    pub pp: Pp,
    /// The priority the category gives.
    pub priority: Priority,
    /// The script the category gives.
    pub script: Option<ScriptName>,
    /// The folder the job asks for, when the engine has not begun it: the category's directory
    /// and the job's own folder name. `None` keeps the job's target.
    pub target: Option<Target>,
}

impl Store {
    /// Gives a job a new name and, when `passwords` is given, a new list of passwords. `folder`
    /// asks for the job's folder to follow the name, and says which one: it is picked as
    /// [`Store::retarget`] picks it, in the same transaction. A job that is finished or in its
    /// server step is `JobMoved`, and so is a job with no NZB yet that asks for a folder.
    pub async fn rename(
        &self,
        id: &NzoId,
        name: String,
        passwords: Option<Vec<String>>,
        folder: Option<Target>,
    ) -> Result<(), StoreError> {
        let id = id.clone();
        self.sql(move |conn| {
            let wanted = folder
                .map(|wanted| target::free(conn, &wanted, Some(&id)))
                .transpose()?;
            job::apply(conn, &id, |row| {
                row.rename(name, passwords)?;
                wanted.map_or(Ok(()), |target| row.retarget(target))
            })
        })
        .await
    }

    /// Puts a job in a category, with the post-processing level and the priority the category
    /// gives, and the folder if `change` has one. A job that changes priority goes where
    /// [`Store::set_priority`] puts it.
    pub async fn change_category(
        &self,
        id: &NzoId,
        change: CategoryChange,
    ) -> Result<(), StoreError> {
        let id = id.clone();
        self.sql(move |conn| {
            let CategoryChange {
                category,
                pp,
                priority,
                script,
                target,
            } = change;
            let wanted = target
                .map(|wanted| target::free(conn, &wanted, Some(&id)))
                .transpose()?;
            let range = job::position_range(conn)?;
            job::apply(conn, &id, |row| {
                row.set_category(category, pp, script)?;
                row.set_priority(priority, moves::place_for(range, row, priority))?;
                wanted.map_or(Ok(()), |target| row.retarget(target))
            })
        })
        .await
    }

    /// Changes how far a job's post-processing goes. A job that is finished or in its server step
    /// is `JobMoved`.
    pub async fn set_pp(&self, id: &NzoId, pp: Pp) -> Result<(), StoreError> {
        let id = id.clone();
        self.sql(move |conn| job::apply(conn, &id, |row| row.set_pp(pp)))
            .await
    }

    /// Changes the script a job runs. A job that is finished or in its server step is
    /// `JobMoved`.
    pub async fn set_script(
        &self,
        id: &NzoId,
        script: Option<ScriptName>,
    ) -> Result<(), StoreError> {
        let id = id.clone();
        self.sql(move |conn| job::apply(conn, &id, |row| row.set_script(script)))
            .await
    }

    /// Puts the jobs the queue lists in the order `plan` says, in one transaction. `plan` gets
    /// them as they are, in dispatch order, and answers the order they are to have, each with the
    /// priority it is to have, and what the caller wants to know of it; it answers none to change
    /// nothing. A job in history or in its server step is not one of them, and is left alone.
    pub async fn reorder<T: Send + 'static>(
        &self,
        plan: impl FnOnce(&[JobRow]) -> Option<(Vec<(NzoId, Priority)>, T)> + Send + 'static,
    ) -> Result<Option<T>, StoreError> {
        self.sql(move |conn| {
            let listed = [
                PhaseKind::Grabbing,
                PhaseKind::Waiting,
                PhaseKind::Held,
                PhaseKind::Active,
            ];
            let rows: Vec<JobRow> = job::in_phases(conn, &listed)?
                .into_iter()
                .filter(|row| !row.in_history())
                .collect();
            let Some((order, answer)) = plan(&rows) else {
                return Ok(None);
            };
            let had: HashMap<&NzoId, &JobRow> = rows.iter().map(|row| (&row.nzo_id, row)).collect();
            let mut changes = job::Changes::new(conn)?;
            for (index, (id, priority)) in order.iter().enumerate() {
                let position = i64::try_from(index).unwrap_or(i64::MAX).saturating_add(1);
                let changed = had
                    .get(id)
                    .is_none_or(|row| row.priority != *priority || row.position != position);
                if changed {
                    changes.apply(id, |row| row.set_priority(*priority, position))?;
                }
            }
            Ok(Some(answer))
        })
        .await
    }
}
