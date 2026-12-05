//! What the modes of the SABnzbd API that act on the engine's folders and on work in progress ask
//! of the dispatcher, beyond the deletes and edits of `remove.rs` and `edit.rs`. They are one
//! command, [`Surface`], so that the dispatcher's task and its handle name a mode in one place.

use super::handle::{Command, Reply};
use super::{Actor, DispatchError, Dispatcher, Files};
use crate::domain::dispatch::Gone;
use crate::domain::{NzoId, Outcome, Phase};
use crate::store::StoreError;

pub(super) enum Surface {
    CleanFailed { ids: Vec<NzoId>, reply: Reply<u64> },
}

impl Dispatcher {
    /// Discards the work directory of each failed job among `ids`, archived or not, unless
    /// another job that is not finished has the same NZB, and leaves every row as it is. Says how
    /// many failed jobs it looked at.
    pub async fn clean_failed(&self, ids: Vec<NzoId>) -> Result<u64, DispatchError> {
        self.ask(|reply| Command::Surface(Surface::CleanFailed { ids, reply }))
            .await
    }
}

impl Actor {
    pub(super) async fn surface(&mut self, command: Surface) {
        match command {
            Surface::CleanFailed { ids, reply } => {
                let done = self.clean_failed(&ids).await;
                let _ = reply.send(done.map_err(DispatchError::from));
            }
        }
    }

    async fn clean_failed(&mut self, ids: &[NzoId]) -> Result<u64, StoreError> {
        let mut looked_at = 0;
        for one in self.store.finished(ids).await? {
            if matches!(one.row.phase, Phase::Finished(Outcome::Failed { .. })) {
                self.clean(&one, Gone::History, Files::Delete).await;
                looked_at += 1;
            }
        }
        Ok(looked_at)
    }
}
