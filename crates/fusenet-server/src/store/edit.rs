//! The edits the SABnzbd API makes of a job that is in the queue: its post-processing level, its
//! name, its category and the order of the queue.

use super::{Store, StoreError, job};
use crate::domain::{JobRow, NzoId, Pp};

impl Store {
    /// Changes how far a job's post-processing goes. A job that is finished or in its server step
    /// is `JobMoved`.
    pub async fn set_pp(&self, id: &NzoId, pp: Pp) -> Result<(), StoreError> {
        let id = id.clone();
        self.sql(move |conn| job::apply(conn, &id, |row: &mut JobRow| row.set_pp(pp)))
            .await
    }
}
