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
//! or the link and the key it was added with). [`Store::retry_each`] is the same for many jobs in
//! one transaction. What cannot be one transaction is here: the
//! engine's work directory, which the power-loss rule marked untrusted and so must go before the
//! new job can be submitted, and telling whoever runs the new job that it exists.

use std::collections::{HashMap, HashSet};
use std::io;

use fusenet::{DiscardError, Engine, JobId};

use crate::add::Grabber;
use crate::dispatch::Dispatcher;
use crate::domain::{NzoId, Outcome, Phase, PhaseKind, Timestamp};
use crate::settings::EngineSlot;
use crate::store::{HISTORY_LIMIT, HistoryQuery, ReviewedFailures, Store, StoreError};

/// Why a job was not retried. In each of these but the last the store is as it was.
#[derive(Debug, thiserror::Error)]
pub enum RetryError {
    /// No such job, or it is not a failure, or its saved NZB cannot be verified.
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

/// How a failed job runs again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Way {
    /// Its script, on the folder that is there, under its own id.
    Script,
    /// A new job fetches its link.
    Link,
    /// A new job downloads its NZB.
    Nzb,
}

/// File checks shared only by retries in one request.
#[derive(Default)]
struct Batch {
    checked: HashMap<JobId, bool>,
    in_use: Option<HashSet<JobId>>,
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
        let way = self.prepare(old, &mut Batch::default(), None).await?;
        if way == Way::Script {
            self.run_script_again(old).await?;
            return Ok(Retried::Script(old.clone()));
        }
        let new = NzoId::generate().map_err(|_| StoreError::Closed)?;
        match self
            .store
            .retry(old, new.clone(), Timestamp::now(), password)
            .await
        {
            Ok(()) => {}
            Err(
                StoreError::NoSuchJob(_) | StoreError::JobMoved { .. } | StoreError::ImportPending,
            ) => {
                return Err(RetryError::NothingToRetry(old.clone()));
            }
            Err(error) => return Err(error.into()),
        }
        if way == Way::Link {
            self.grabber.spawn(new.clone());
        } else {
            self.dispatcher.wake();
        }
        Ok(Retried::Download(new))
    }

    /// Everything a retry of `old` needs before its row changes, and how it runs again.
    async fn prepare(
        &self,
        old: &NzoId,
        batch: &mut Batch,
        review: Option<&ReviewedFailures>,
    ) -> Result<Way, RetryError> {
        let nothing = || RetryError::NothingToRetry(old.clone());
        let row = self.store.job(old).await?.ok_or_else(nothing)?;
        // Before doing anything with a work folder or running a script,
        // restrict a group retry to ordinary, trusted download failures.
        if let Some(review) = review {
            let Phase::Finished(Outcome::Failed {
                kind,
                finished,
                journal_untrusted: false,
                ..
            }) = &row.phase
            else {
                return Err(nothing());
            };
            if row.archived
                || *kind != review.kind
                || !kind.shared_problem()
                || !review
                    .shown
                    .iter()
                    .any(|(id, at)| id == old && *at == finished.secs())
            {
                return Err(nothing());
            }
        }
        if self.store.import_reserved(old.clone()).await? {
            return Err(nothing());
        }
        if let Some(folder) = row.script_folder()
            && tokio::fs::try_exists(folder)
                .await
                .map_err(StoreError::from)?
        {
            return Ok(Way::Script);
        }
        let Phase::Finished(Outcome::Failed {
            nzb,
            journal_untrusted,
            ..
        }) = &row.phase
        else {
            return Err(nothing());
        };
        let Some(nzb) = nzb else {
            return Ok(Way::Link);
        };
        // Check the saved bytes before discarding work or replacing the only
        // record of the failure. Dispatch still checks again at the point of use.
        let content = nzb.content;
        let valid = match batch.checked.entry(content) {
            std::collections::hash_map::Entry::Occupied(entry) => *entry.get(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                let path = self.store.nzb_path(&content);
                let checked = tokio::task::spawn_blocking(move || {
                    crate::store::stream_nzb(&path, content, io::sink())
                })
                .await
                .map_err(|_| StoreError::Closed)?;
                *entry.insert(checked.is_ok())
            }
        };
        if !valid {
            return Err(nothing());
        }
        if *journal_untrusted {
            self.discard(old, content, &mut batch.in_use).await?;
        }
        Ok(Way::Nzb)
    }

    /// The server step again for `id`, which the dispatcher takes up: it acknowledges the job
    /// with the engine, so there must be one.
    async fn run_script_again(&self, id: &NzoId) -> Result<(), RetryError> {
        if self.engine.get().is_none() {
            return Err(RetryError::NoEngine(id.clone()));
        }
        match self.store.run_script_again(id).await {
            Ok(()) => {}
            Err(
                StoreError::NoSuchJob(_) | StoreError::JobMoved { .. } | StoreError::ImportPending,
            ) => {
                return Err(RetryError::NothingToRetry(id.clone()));
            }
            Err(error) => return Err(error.into()),
        }
        self.dispatcher.wake();
        Ok(())
    }

    /// Retries every failed job that history lists (the archived ones are not listed), the one
    /// that failed last first, and says the ids that run now, as [`Retrier::retry_each`] does.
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
        self.retry_each(&failed).await
    }

    /// Retries each of the failed jobs `ids`, in that order, and says the ids that run now: a new
    /// one for a job downloaded again, its own for one whose script runs again. A job that cannot
    /// be retried is passed over and the rest go on.
    ///
    /// The jobs that are downloaded again change places in one write, so a history of failures
    /// comes back at once or, when the store fails, not at all. The jobs whose script runs again
    /// are one write each before it.
    pub async fn retry_each(&self, ids: &[NzoId]) -> Result<Vec<NzoId>, StoreError> {
        self.batch(ids, None).await
    }

    pub(crate) async fn retry_shown(
        &self,
        review: ReviewedFailures,
    ) -> Result<Vec<NzoId>, StoreError> {
        let ids: Vec<_> = review.shown.iter().map(|(id, _)| id.clone()).collect();
        self.batch(&ids, Some(review)).await
    }

    async fn batch(
        &self,
        ids: &[NzoId],
        review: Option<ReviewedFailures>,
    ) -> Result<Vec<NzoId>, StoreError> {
        let mut batch = Batch::default();
        let mut runs = Vec::with_capacity(ids.len());
        let mut fresh = Vec::new();
        let mut links = HashSet::new();
        for old in ids {
            let way = match self.prepare(old, &mut batch, review.as_ref()).await {
                Ok(Way::Script) => self.run_script_again(old).await.map(|()| Way::Script),
                way => way,
            };
            match way {
                Ok(Way::Script) => runs.push(old.clone()),
                Ok(way) => {
                    let new = NzoId::generate().map_err(|_| StoreError::Closed)?;
                    if way == Way::Link {
                        links.insert(new.clone());
                    }
                    runs.push(new.clone());
                    fresh.push((old.clone(), new));
                }
                Err(RetryError::Store(error)) => return Err(error),
                Err(RetryError::NothingToRetry(_)) => {}
                Err(error) => tracing::warn!(%error, "a failed job was not retried with the rest"),
            }
        }
        if fresh.is_empty() {
            return Ok(runs);
        }
        let asked: HashSet<NzoId> = fresh.iter().map(|(_, new)| new.clone()).collect();
        let made: HashSet<NzoId> = self
            .store
            .retry_batch(fresh, Timestamp::now(), review)
            .await?
            .into_iter()
            .collect();
        runs.retain(|id| made.contains(id) || !asked.contains(id));
        for link in links.intersection(&made) {
            self.grabber.spawn(link.clone());
        }
        self.dispatcher.wake();
        Ok(runs)
    }

    /// Discards the work directory of the NZB `content`, unless a job that is not finished has it.
    async fn discard(
        &self,
        job: &NzoId,
        content: JobId,
        in_use: &mut Option<HashSet<JobId>>,
    ) -> Result<(), RetryError> {
        let in_use = match in_use {
            Some(known) => known,
            None => in_use.insert(
                self.store
                    .jobs_in(&[PhaseKind::Waiting, PhaseKind::Held, PhaseKind::Active])
                    .await?
                    .iter()
                    .filter_map(|other| other.nzb().map(|nzb| nzb.content))
                    .collect(),
            ),
        };
        if in_use.contains(&content) {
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
            })?;
        in_use.insert(content);
        Ok(())
    }
}
