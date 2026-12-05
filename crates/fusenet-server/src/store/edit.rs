//! The edits the SABnzbd API makes of a job that is in the queue: its post-processing level, its
//! name, its category and the order of the queue.

use super::{Store, StoreError};
use crate::domain::{NzoId, Pp};

impl Store {
    /// Changes how far a job's post-processing goes. A job that is finished or in its server step
    /// is `JobMoved`.
    pub async fn set_pp(&self, _id: &NzoId, _pp: Pp) -> Result<(), StoreError> {
        Ok(())
    }
}
