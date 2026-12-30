//! What the rest of the server asks of the store about jobs and the global pause. Each write is
//! one command on the writer thread, answered after its transaction committed. A move names the
//! stage it needs, and a job that is not in it, because another task moved it first, is
//! [`StoreError::JobMoved`] with nothing written.

use std::path::PathBuf;
use std::sync::Arc;

use fusenet::JobId;
use fusenet_config::HistoryRetention;

use super::library;
use super::moves::{self, Place, Removal, Removed};
use super::writer::{Command, Sql};
use super::{
    Counted, Fetch, HistoryPage, HistoryQuery, NewGrab, PendingFailures, Scrape, Store, StoreError,
    Taking, dupes, history, job, metrics, pause, stats, target,
};
use crate::domain::stats::{Calendar, DayCount, Sums};
use crate::domain::{
    Completion, Failure, Fetched, Hold, HoldKind, JobRow, NzbFacts, NzoId, PauseState, PhaseKind,
    PostInput, Priority, Progress, Target, Timestamp, Verdict, judge,
};

impl Store {
    /// Adds an `addurl` job, which waits in the queue as grabbing until its NZB is fetched.
    pub async fn add_grab(&self, grab: NewGrab) -> Result<(), StoreError> {
        self.sql(move |conn| job::add_grab(conn, &grab)).await
    }

    /// A grabbing job fetched its NZB: the writer publishes the file, syncs `nzb/`, and turns the
    /// row into a waiting one with the NZB's name, sizes and target, and says the folder it got
    /// (see [`Store::retarget`]).
    ///
    /// The job is judged as an add is (HP14), by the name and the NZB it has now. A job that
    /// `no_dupes` would discard or fail ends as failed with `Duplicate NZB`: its id was given out
    /// before its NZB came, so the client finds it in history and not nowhere.
    pub async fn fetched(&self, id: &NzoId, fetch: Fetch) -> Result<Target, StoreError> {
        let id = id.clone();
        let Fetch {
            nzb,
            name,
            target,
            bytes_total,
            files_total,
            password,
            dupes: policy,
        } = fetch;
        let content = nzb.content();
        let facts = NzbFacts {
            name,
            bytes_total,
            files_total,
            password,
        };
        self.write(|reply| {
            Command::Sql(Sql::new(Some(nzb), reply, move |conn| {
                let target = target::free(conn, &target, Some(&id))?;
                let stored = Fetched {
                    content,
                    target: target.clone(),
                };
                let found = dupes::find(conn, policy, &facts.name, content, Some(&id))?;
                job::apply(conn, &id, |row| {
                    row.fetched(stored, facts)?;
                    match judge(policy, row.priority, found) {
                        Verdict::Fail | Verdict::Discard => {
                            row.fail(job::duplicate_failure(Timestamp::now()))
                        }
                        verdict => {
                            job::mark(row, verdict);
                            Ok(())
                        }
                    }
                })?;
                Ok(target)
            }))
        })
        .await
    }

    /// A try to fetch a grabbing job's NZB failed. Counts it and sets when the next is due.
    pub async fn fetch_again(&self, id: &NzoId, next_try: Timestamp) -> Result<(), StoreError> {
        let id = id.clone();
        self.sql(move |conn| job::apply(conn, &id, |row| row.fetch_again(next_try)))
            .await
    }

    /// Waiting to active, committed before the dispatcher calls the engine. The first submit is
    /// recorded once. A job that is paused, or no longer waiting, is not submitted.
    pub async fn submit(&self, id: &NzoId, now: Timestamp) -> Result<(), StoreError> {
        let id = id.clone();
        self.sql(move |conn| job::apply(conn, &id, |row| row.submit(now)))
            .await
    }

    /// A waiting, active or held job is held for a cause outside it, and keeps what it fetched
    /// and its strikes. Holding a held job again changes its cause's facts, such as the next
    /// probe.
    pub async fn hold(&self, id: &NzoId, hold: Hold, progress: Progress) -> Result<(), StoreError> {
        let id = id.clone();
        self.sql(move |conn| job::apply(conn, &id, |row| row.hold(hold, progress)))
            .await
    }

    /// Active to waiting, with what the job fetched, committed before the dispatcher suspends the
    /// engine's job. A job that is not active, or is in its server step, is `JobMoved`.
    pub async fn suspend(&self, id: &NzoId, bytes_done: u64) -> Result<(), StoreError> {
        let id = id.clone();
        self.sql(move |conn| job::apply(conn, &id, |row| row.suspend(bytes_done)))
            .await
    }

    /// Held to waiting, in the same position.
    pub async fn release(&self, id: &NzoId) -> Result<(), StoreError> {
        let id = id.clone();
        self.sql(move |conn| job::apply(conn, &id, JobRow::release))
            .await
    }

    /// Takes every job held for `cause` back to waiting in one transaction, and says which.
    pub async fn release_holds(&self, cause: HoldKind) -> Result<Vec<NzoId>, StoreError> {
        self.sql(move |conn| moves::release_holds(conn, cause))
            .await
    }

    /// Records how much a queued job fetched and how many strikes it has, with no change of stage.
    pub async fn record_progress(&self, id: &NzoId, progress: Progress) -> Result<(), StoreError> {
        let id = id.clone();
        self.sql(move |conn| job::apply(conn, &id, |row| row.record_progress(progress)))
            .await
    }

    /// The engine finished an active job: commits the server step and the input a restart needs
    /// to redo it. The engine is acknowledged after this returns.
    pub async fn begin_moving(&self, id: &NzoId, input: PostInput) -> Result<(), StoreError> {
        let id = id.clone();
        self.sql(move |conn| job::apply(conn, &id, |row| row.begin_moving(input)))
            .await
    }

    /// The `Moving` step to the job's script: committed before the script starts, so a restart
    /// that finds it knows the script may have run.
    pub async fn begin_running(&self, id: &NzoId, started: Timestamp) -> Result<(), StoreError> {
        let id = id.clone();
        self.sql(move |conn| job::apply(conn, &id, |row| row.begin_running(started)))
            .await
    }

    /// A job its script failed back to its server step under the same id, so that the
    /// dispatcher runs the script again on the folder: nothing is downloaded. A grab of a show
    /// that names the job is live again, in the same commit.
    pub async fn run_script_again(&self, id: &NzoId) -> Result<(), StoreError> {
        let id = id.clone();
        self.sql(move |conn| {
            job::apply(conn, &id, JobRow::run_script_again)?;
            library::follow_retry(conn, &id, &id)
        })
        .await
    }

    /// Active, in a server step, to completed, once the caller has put the files in place.
    pub async fn complete(&self, id: &NzoId, done: Completion) -> Result<(), StoreError> {
        let id = id.clone();
        self.sql(move |conn| job::apply(conn, &id, |row| row.complete(done)))
            .await
    }

    /// Ends a job that has not finished as failed. A fetching job keeps its URL for a retry, and a
    /// queued one its NZB and target.
    pub async fn fail(&self, id: &NzoId, failure: Failure) -> Result<(), StoreError> {
        self.fail_with_progress(id, failure, None).await
    }

    /// Save a stopped attempt and its failure together. A restart cannot rerun a job
    /// between writing the last progress counters and moving the row to history.
    pub(crate) async fn fail_with_progress(
        &self,
        id: &NzoId,
        failure: Failure,
        progress: Option<Progress>,
    ) -> Result<(), StoreError> {
        let id = id.clone();
        self.sql(move |conn| {
            job::apply(conn, &id, |row| {
                if let Some(progress) = progress {
                    row.record_progress(progress)?;
                }
                row.fail(failure)
            })
        })
        .await
    }

    /// Changes where a queued job's folder goes, and says the folder it got. The caller knows the
    /// engine has no work directory for the job's content yet: after that the target is frozen.
    ///
    /// The job gets the first free folder at or after the one it asks for ([HP4]): `name`, then
    /// `name.1`, `name.2` and so on. A folder is taken when it exists on disk or when another
    /// job, in any stage and archived history included, has the same `output_dir` and `folder`,
    /// without regard to case. The job's own folder does not count against it, so asking again for
    /// the folder a job has keeps it unless something else is there now, which is what the
    /// `OutputExists` re-pick of HP1 asks for. The base is cut so that the number fits
    /// `fusenet::MAX_FOLDER_BYTES`.
    ///
    /// [HP4]: ../../../../docs/web-server/plan.md#hp4-folder-layout-and-the-completed-download-handoff
    pub async fn retarget(&self, id: &NzoId, wanted: Target) -> Result<Target, StoreError> {
        let id = id.clone();
        self.sql(move |conn| {
            let target = target::free(conn, &wanted, Some(&id))?;
            job::apply(conn, &id, |row| row.retarget(target.clone()))?;
            Ok(target)
        })
        .await
    }

    /// Makes the failed job `old` into a new job `new`, last in the queue, in one transaction.
    /// The new job has the same NZB and target and waits, or fetches again if the old one failed
    /// to fetch. A `password` that is not empty goes first in its list. When the old job's
    /// journal is untrusted, discard its work directory before the new job is submitted. A taken
    /// `new` is [`StoreError::DuplicateNzoId`] and the old row stays.
    pub async fn retry(
        &self,
        old: &NzoId,
        new: NzoId,
        now: Timestamp,
        password: Option<&str>,
    ) -> Result<(), StoreError> {
        let old = old.clone();
        let password = password.map(str::to_owned);
        self.sql(move |conn| moves::retry(conn, &old, new, now, password.as_deref()))
            .await
    }

    /// [`Store::retry`] for each `(old, new)` of `jobs` in one write, in that order, and says the
    /// new ids. A job that is gone or is no failure is passed over; a taken `new` changes nothing
    /// at all. The jobs that fetch a link are due a second apart.
    pub async fn retry_each(
        &self,
        jobs: Vec<(NzoId, NzoId)>,
        now: Timestamp,
    ) -> Result<Vec<NzoId>, StoreError> {
        self.retry_batch(jobs, now, None).await
    }

    pub(crate) async fn retry_batch(
        &self,
        jobs: Vec<(NzoId, NzoId)>,
        now: Timestamp,
        reviewed: Option<history::ReviewedFailures>,
    ) -> Result<Vec<NzoId>, StoreError> {
        self.sql(move |conn| moves::retry_each(conn, &jobs, now, reviewed.as_ref()))
            .await
    }

    /// Pauses or resumes one job.
    pub async fn set_paused(&self, id: &NzoId, paused: bool) -> Result<(), StoreError> {
        let id = id.clone();
        self.sql(move |conn| job::apply(conn, &id, |row| row.set_paused(paused)))
            .await
    }

    /// Change all selected flags before the dispatcher chooses the next job.
    pub(crate) async fn pause_selected(
        &self,
        ids: Vec<NzoId>,
        paused: bool,
    ) -> Result<job::EditedJobs, StoreError> {
        self.sql(move |conn| job::apply_selected(conn, &ids, |row| row.set_paused(paused)))
            .await
    }

    /// Gives a job a priority, and says how many jobs now run before it. A job that changes
    /// priority goes first among the jobs of a `Force` priority and last among the others.
    pub async fn set_priority(&self, id: &NzoId, priority: Priority) -> Result<u64, StoreError> {
        let id = id.clone();
        self.sql(move |conn| moves::set_priority(conn, &id, priority))
            .await
    }

    /// Set the selected priorities in one transaction. Skip jobs that have finished or left.
    pub(crate) async fn set_priorities(
        &self,
        ids: Vec<NzoId>,
        priority: Priority,
    ) -> Result<job::EditedJobs, StoreError> {
        self.sql(move |conn| moves::set_priorities(conn, &ids, priority))
            .await
    }

    /// Puts a job first or last within its priority.
    pub async fn move_job(&self, id: &NzoId, place: Place) -> Result<(), StoreError> {
        let id = id.clone();
        self.sql(move |conn| moves::move_job(conn, &id, place))
            .await
    }

    /// Brings an archived job back to history's list. A job that is not archived, or is gone, is
    /// left as it is.
    pub async fn unarchive(&self, id: &NzoId) -> Result<(), StoreError> {
        let id = id.clone();
        self.sql(move |conn| moves::unarchive(conn, &id)).await
    }

    /// Deletes jobs that are not finished, and gives back what it deleted. An id with no such job
    /// is skipped. Removing the folders and the engine's work directories is the caller's.
    pub async fn delete_queued(&self, ids: &[NzoId]) -> Result<Vec<Removed>, StoreError> {
        let ids = ids.to_vec();
        self.sql(move |conn| moves::delete_queued(conn, &ids)).await
    }

    /// Deletes or archives finished jobs, and gives back what it removed from the list. An id
    /// with no finished job, one with a pending manual import, or one
    /// already archived by `Removal::Archive` is skipped.
    pub async fn delete_history(
        &self,
        ids: &[NzoId],
        how: Removal,
    ) -> Result<Vec<Removed>, StoreError> {
        let ids = ids.to_vec();
        self.sql(move |conn| moves::delete_history(conn, &ids, how))
            .await
    }

    /// The finished jobs among `ids`, archived or not, each as [`delete_history`](Self::delete_history)
    /// would give it back, with every row left as it is. What a caller that only removes files
    /// asks for.
    pub async fn finished(&self, ids: &[NzoId]) -> Result<Vec<Removed>, StoreError> {
        let ids = ids.to_vec();
        self.inner
            .readers
            .read(move |conn| moves::finished(conn, &ids))
            .await
    }

    /// Which of `contents` have partial files that nothing keeps: every failed job with the NZB
    /// failed at `before` or earlier, there is one, and no job that is not finished has the NZB.
    pub async fn old_partials(
        &self,
        contents: Vec<JobId>,
        before: Timestamp,
    ) -> Result<Vec<JobId>, StoreError> {
        self.inner
            .readers
            .read(move |conn| moves::old_partials(conn, contents, before))
            .await
    }

    /// Takes the partial files in the work directory `dir`, those of the NZB `content`, off every
    /// failed job that has it, if nothing keeps them (as [`old_partials`](Self::old_partials)
    /// says) at the moment of the write: the rows name them no more, and a retry starts at
    /// nothing. Says which rows named them, or `None` when they are kept. The engine's discard of
    /// `dir` is the caller's, before it submits the NZB again.
    pub async fn lose_partials(
        &self,
        content: JobId,
        dir: PathBuf,
        before: Timestamp,
    ) -> Result<Option<Vec<NzoId>>, StoreError> {
        self.sql(move |conn| moves::lose_partials(conn, content, &dir, before))
            .await
    }

    /// Undoes [`lose_partials`](Self::lose_partials) for the rows it gave back, when the engine
    /// did not discard `dir`. A job that was retried or deleted meanwhile is passed over.
    pub async fn keep_partials(&self, ids: Vec<NzoId>, dir: PathBuf) -> Result<(), StoreError> {
        self.sql(move |conn| moves::keep_partials(conn, &ids, &dir))
            .await
    }

    /// The power-loss rule: marks the journal of every failed job that has an NZB untrusted, so a
    /// retry discards its work directory first. Says how many it marked.
    pub async fn distrust_journals(&self) -> Result<u64, StoreError> {
        self.sql(moves::distrust_journals).await
    }

    /// The jobs in any of `phases`, in dispatch order.
    pub async fn jobs_in(&self, phases: &[PhaseKind]) -> Result<Vec<JobRow>, StoreError> {
        let phases = phases.to_vec();
        self.inner
            .readers
            .read(move |conn| job::in_phases(conn, &phases))
            .await
    }

    /// A page of history, newest first, how many rows match its filters, and the active jobs, all
    /// from one read.
    pub async fn history(&self, query: HistoryQuery) -> Result<HistoryPage, StoreError> {
        let kept = Arc::clone(&self.inner.kept);
        self.inner
            .readers
            .read(move |conn| history::page(conn, &query, &kept))
            .await
    }

    /// The page and archive tab holding a finished job, from one store read.
    pub(crate) async fn history_containing(
        &self,
        id: NzoId,
        size: u32,
    ) -> Result<Option<(u32, bool, HistoryPage)>, StoreError> {
        let kept = Arc::clone(&self.inner.kept);
        self.inner
            .readers
            .read(move |conn| history::containing(conn, &id, size, &kept))
            .await
    }

    /// What a bulk act of the History page would take of the jobs that match `query`, whatever
    /// its page.
    pub async fn count_history(
        &self,
        query: HistoryQuery,
        taking: Taking,
    ) -> Result<Counted, StoreError> {
        let kept = Arc::clone(&self.inner.kept);
        self.inner
            .readers
            .read(move |conn| history::count(conn, &query, taking, &kept))
            .await
    }

    /// The jobs [`Store::count_history`] counted as `counted`, newest first, or nothing when they
    /// are not the same jobs any more. What finished since is left out, and changes nothing.
    pub async fn counted_history(
        &self,
        query: HistoryQuery,
        taking: Taking,
        counted: Counted,
    ) -> Result<Option<Vec<NzoId>>, StoreError> {
        self.inner
            .readers
            .read(move |conn| history::counted(conn, &query, taking, counted))
            .await
    }

    /// How many jobs the archive holds.
    pub async fn archived_total(&self) -> Result<u64, StoreError> {
        self.inner.readers.read(history::archived).await
    }

    /// Read only unresolved failures. A size of zero asks for the badge count alone.
    pub async fn pending_failures(
        &self,
        page: usize,
        size: usize,
    ) -> Result<PendingFailures, StoreError> {
        self.inner
            .readers
            .read(move |conn| history::pending(conn, page, size))
            .await
    }

    /// Dismiss this occurrence only, preserving the job and its files.
    pub async fn dismiss_failure(&self, id: &NzoId, finished: i64) -> Result<bool, StoreError> {
        Ok(self.dismiss_failures(vec![(id.clone(), finished)]).await? == 1)
    }

    /// Return only the original dismissed failure to Needs attention.
    pub(crate) async fn restore_attention(
        &self,
        id: NzoId,
        finished: i64,
    ) -> Result<bool, StoreError> {
        self.sql(move |conn| {
            Ok(conn.execute(
                "UPDATE job SET dismissed_failure = NULL WHERE nzo_id = ?1 AND finished = ?2
                 AND phase = 'finished' AND outcome = 'failed' AND archived = 0
                 AND dismissed_failure = finished",
                (id.as_str(), finished),
            )? == 1)
        })
        .await
    }

    /// Acknowledge a page in one write, matching each job and its original finish time.
    pub(crate) async fn dismiss_failures(
        &self,
        shown: Vec<(NzoId, i64)>,
    ) -> Result<usize, StoreError> {
        self.sql(move |conn| history::dismiss(conn, &shown)).await
    }

    /// SABnzbd's `last_history_update`: how many times history changed.
    pub async fn history_counter(&self) -> Result<u64, StoreError> {
        self.inner.readers.read(history::counter).await
    }

    /// The global pause.
    pub async fn pause_state(&self) -> Result<PauseState, StoreError> {
        self.inner.readers.read(pause::read).await
    }

    /// The user pauses the queue, for good or until `until`, and says the new state.
    pub async fn pause_user(&self, until: Option<Timestamp>) -> Result<PauseState, StoreError> {
        self.sql(move |conn| pause::change(conn, |state| state.pause_user(until)))
            .await
    }

    /// The user resumes the queue, which ends a timed pause, and says the new state.
    pub async fn resume_user(&self) -> Result<PauseState, StoreError> {
        self.sql(|conn| pause::change(conn, PauseState::resume_user))
            .await
    }

    /// The disk watchdog pauses downloading or lifts its pause, and says the new state.
    pub async fn set_disk_pause(&self, on: bool) -> Result<PauseState, StoreError> {
        self.sql(move |conn| pause::change(conn, |state| state.set_disk(on)))
            .await
    }

    /// Adds what each server sent in one run to its row of `server_day`, for the day each count
    /// names. A run's share is added, never compared with what is there: the engine counts each
    /// run from zero.
    pub async fn add_server_days(&self, counts: Vec<DayCount>) -> Result<(), StoreError> {
        self.sql(move |conn| stats::add(conn, &counts)).await
    }

    /// Every row of `server_day`, oldest day first.
    pub async fn server_days(&self) -> Result<Vec<DayCount>, StoreError> {
        self.inner.readers.read(stats::days).await
    }

    pub(crate) async fn quota_days(
        &self,
        from: String,
        through: String,
    ) -> Result<Vec<DayCount>, StoreError> {
        self.inner
            .readers
            .read(move |conn| stats::quota_days(conn, &from, &through))
            .await
    }

    /// Deletes the finished jobs that `retention` lets go, archived or not, oldest first, and gives
    /// back what it deleted so the caller can clean what the engine left. `Days(n)` lets go of
    /// those that finished more than `n` days before `now`, and `Number(n)` of all but the `n` that
    /// finished last (ties go to the one added last). A job that is not finished is never touched.
    pub async fn retain_history(
        &self,
        retention: HistoryRetention,
        now: Timestamp,
    ) -> Result<Vec<Removed>, StoreError> {
        self.sql(move |conn| moves::retain(conn, retention, now))
            .await
    }

    /// What a scrape of `/metrics` reads, from one transaction.
    pub async fn scrape(&self) -> Result<Scrape, StoreError> {
        let kept = Arc::clone(&self.inner.kept);
        self.inner
            .readers
            .read(move |conn| metrics::scrape(conn, &kept))
            .await
    }

    /// The bytes all servers sent, for all time and for this month, week and day.
    pub async fn server_sums(&self, calendar: Calendar) -> Result<Sums, StoreError> {
        self.inner
            .readers
            .read(move |conn| stats::sums(conn, &calendar))
            .await
    }
}
