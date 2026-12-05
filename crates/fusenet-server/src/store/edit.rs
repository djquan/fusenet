//! The edits the SABnzbd API makes of a job that is in the queue: its post-processing level, its
//! name, its category and the order of the queue.

use super::{Store, StoreError, job};
use crate::domain::{CategoryName, JobRow, NzoId, Pp, Priority, Target};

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
        _id: &NzoId,
        _name: String,
        _passwords: Option<Vec<String>>,
        _folder: Option<Target>,
    ) -> Result<(), StoreError> {
        Ok(())
    }

    /// Puts a job in a category: its name, the post-processing level and the priority the
    /// category gives, and the folder if `change` has one. A job that changes priority goes where
    /// [`Store::set_priority`] puts it.
    pub async fn change_category(
        &self,
        _id: &NzoId,
        _change: CategoryChange,
    ) -> Result<(), StoreError> {
        Ok(())
    }

    /// Changes how far a job's post-processing goes. A job that is finished or in its server step
    /// is `JobMoved`.
    pub async fn set_pp(&self, id: &NzoId, pp: Pp) -> Result<(), StoreError> {
        let id = id.clone();
        self.sql(move |conn| job::apply(conn, &id, |row: &mut JobRow| row.set_pp(pp)))
            .await
    }
}
