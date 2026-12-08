//! Retry: a failed job comes back in the place its kind of failure needs.
//!
//! ```text
//!   its script failed, folder there ─────────────────► Store::run_script_again ──► Moving ──► wake
//!   failed, with an NZB ──► journal untrusted? ──► Engine::discard ──► Store::retry ──► Waiting ──► wake
//!                              │ no                  │ refused: the old row stays
//!                              └─────────────────────┘
//!   failed fetch (no NZB) ───────────────────────────► Store::retry ──► Grabbing ──► Grabber::spawn
//! ```
//!
//! A job whose files are whole and published, and whose script failed, keeps its id and goes back
//! to its server step, which runs the script again on its folder: downloading it again would
//! publish a second copy beside the first. Every other failure is [`Store::retry`], one
//! transaction that replaces the old row with a new one under a new id (the NZB and target kept,
//! or the link and the key it was added with). What cannot be one transaction is here: the
//! engine's work directory, which the power-loss rule marked untrusted and so must go before the
//! new job can be submitted, and telling whoever runs the new job that it exists.

use fusenet::{DiscardError, Engine, JobId};

use crate::add::Grabber;
use crate::dispatch::Dispatcher;
use crate::domain::{NzoId, Outcome, Phase, PhaseKind, Timestamp};
use crate::settings::EngineSlot;
use crate::store::{HISTORY_LIMIT, HistoryQuery, Store, StoreError};

/// Why a job was not retried. In each of these but the last the store is as it was.
#[derive(Debug, thiserror::Error)]
pub enum RetryError {
    /// No such job, or it is not a failure, or its NZB file is gone.
    #[error("no failed job {0} can be retried")]
    NothingToRetry(NzoId),
    /// The engine has to discard the job's work directory, or to acknowledge the job before its
    /// script runs again, and there is none: no news server was ever set up in this run.
    #[error("{0} needs the engine to be retried, and there is none")]
    NoEngine(NzoId),
    /// The engine would not discard the work directory of the job.
    #[error("the work directory of {job} could not be discarded: {source}")]
    Discard {
        /// The failed job.
        job: NzoId,
        /// What the engine said.
        source: DiscardError,
    },
    /// The store failed.
    #[error(transparent)]
    Store(#[from] StoreError),
}

/// What a retry did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Retried {
    /// A new job, under this id, downloads the failed one again.
    Download(NzoId),
    /// The job keeps its id and runs its script again on its folder.
    Script(NzoId),
}

impl Retried {
    /// The id of the job that runs now.
    pub fn id(&self) -> &NzoId {
        match self {
            Self::Download(id) | Self::Script(id) => id,
        }
    }
}

/// What a retry needs: the store for the rows, the engine for a work directory that cannot be
/// trusted, the grabber that fetches a link again, and the dispatcher to wake.
#[derive(Clone, Copy)]
pub struct Retrier<'a> {
    store: &'a Store,
    engine: &'a EngineSlot,
    grabber: &'a Grabber,
    dispatcher: &'a Dispatcher,
}

impl<'a> Retrier<'a> {
    /// A retrier over these parts.
    pub fn new(
        store: &'a Store,
        engine: &'a EngineSlot,
        grabber: &'a Grabber,
        dispatcher: &'a Dispatcher,
    ) -> Self {
        Self {
            store,
            engine,
            grabber,
            dispatcher,
        }
    }

    /// Retries the failed job `old`, and says how. A job its script failed, whose folder is still
    /// there, runs the script again under its own id, and `password` is not needed. Any other
    /// becomes a new job that keeps the NZB and the target, and is not judged by `no_dupes`
    /// again; a failed fetch fetches its link again with the key it was added with. A `password`
    /// that is not empty is tried before the job's own.
    ///
    /// When the power-loss rule marked the job's journal untrusted, the engine discards its work
    /// directory first, unless another job that is not finished has the same NZB: that job's own
    /// directory was discarded by the same rule, and what is there now is its own, not the
    /// failed job's. A discard that does not happen leaves the old row, so that the retry can
    /// be asked for again.
    pub async fn retry(&self, old: &NzoId, password: Option<&str>) -> Result<Retried, RetryError> {
        let nothing = || RetryError::NothingToRetry(old.clone());
        let row = self.store.job(old).await?.ok_or_else(nothing)?;
        if let Some(folder) = row.script_folder()
            && tokio::fs::try_exists(folder)
                .await
                .map_err(StoreError::from)?
        {
            return self.run_script_again(old).await;
        }
        let Phase::Finished(Outcome::Failed {
            nzb,
            journal_untrusted,
            ..
        }) = &row.phase
        else {
            return Err(nothing());
        };
        if let Some(nzb) = nzb {
            let kept = tokio::fs::try_exists(self.store.nzb_path(&nzb.content))
                .await
                .map_err(StoreError::from)?;
            if !kept {
                return Err(nothing());
            }
            if *journal_untrusted {
                self.discard(old, nzb.content).await?;
            }
        }
        let new = NzoId::generate().map_err(|_| StoreError::Closed)?;
        match self
            .store
            .retry(old, new.clone(), Timestamp::now(), password)
            .await
        {
            Ok(()) => {}
            Err(StoreError::NoSuchJob(_) | StoreError::JobMoved { .. }) => return Err(nothing()),
            Err(error) => return Err(error.into()),
        }
        if nzb.is_some() {
            self.dispatcher.wake();
        } else {
            self.grabber.spawn(new.clone());
        }
        Ok(Retried::Download(new))
    }

    /// The server step again for `id`, which the dispatcher takes up: it acknowledges the job
    /// with the engine, so there must be one.
    async fn run_script_again(&self, id: &NzoId) -> Result<Retried, RetryError> {
        if self.engine.get().is_none() {
            return Err(RetryError::NoEngine(id.clone()));
        }
        match self.store.run_script_again(id).await {
            Ok(()) => {}
            Err(StoreError::NoSuchJob(_) | StoreError::JobMoved { .. }) => {
                return Err(RetryError::NothingToRetry(id.clone()));
            }
            Err(error) => return Err(error.into()),
        }
        self.dispatcher.wake();
        Ok(Retried::Script(id.clone()))
    }

    /// Retries every failed job that history lists (the archived ones are not listed), the one
    /// that failed last first, and says the ids that run now: a new one for a job downloaded
    /// again, its own for one whose script runs again. A job that cannot be retried is passed over
    /// and the rest go on. A store that fails ends it, with the jobs retried so far retried.
    pub async fn retry_all(&self) -> Result<Vec<NzoId>, StoreError> {
        let mut failed = Vec::new();
        loop {
            let page = self
                .store
                .history(HistoryQuery {
                    start: u32::try_from(failed.len()).unwrap_or(u32::MAX),
                    limit: HISTORY_LIMIT,
                    failed_only: true,
                    ..HistoryQuery::default()
                })
                .await?;
            failed.extend(page.jobs.into_iter().map(|row| row.nzo_id));
            if page.total <= failed.len() as u64 {
                break;
            }
        }
        let mut retried = Vec::with_capacity(failed.len());
        for old in &failed {
            match self.retry(old, None).await {
                Ok(new) => retried.push(new.id().clone()),
                Err(RetryError::Store(error)) => return Err(error),
                Err(RetryError::NothingToRetry(_)) => {}
                Err(error) => tracing::warn!(%error, "a failed job was passed over by retry_all"),
            }
        }
        Ok(retried)
    }

    async fn discard(&self, job: &NzoId, content: JobId) -> Result<(), RetryError> {
        let running = self
            .store
            .jobs_in(&[PhaseKind::Waiting, PhaseKind::Held, PhaseKind::Active])
            .await?;
        if running
            .iter()
            .any(|other| other.nzb().is_some_and(|nzb| nzb.content == content))
        {
            return Ok(());
        }
        let engine: Engine = self
            .engine
            .get()
            .ok_or_else(|| RetryError::NoEngine(job.clone()))?;
        engine
            .discard(content)
            .await
            .map_err(|source| RetryError::Discard {
                job: job.clone(),
                source,
            })
    }
}
