//! The caller's side of a running job.

use std::sync::{Arc, Mutex, PoisonError};

use tokio::sync::{broadcast, mpsc, oneshot, watch};

use crate::config::ServerConfig;
use crate::error::JobError;
use crate::events::{FileStatus, JobEvent, JobWarning, Progress};
use crate::ids::JobId;
use crate::messages::{Control, Inbound};
use crate::report::JobReport;

/// A handle to a job the engine runs. Dropping it does not stop the job.
pub struct JobHandle {
    pub(crate) id: JobId,
    pub(crate) name: String,
    pub(crate) progress: watch::Receiver<Progress>,
    pub(crate) first_events: Mutex<Option<broadcast::Receiver<JobEvent>>>,
    pub(crate) events: broadcast::WeakSender<JobEvent>,
    pub(crate) control: JobControl,
    /// The servers the job runs with: the engine's list when it was submitted, or the caller's for
    /// [`Engine::submit_to`](crate::Engine::submit_to).
    pub(crate) servers: Arc<[ServerConfig]>,
    pub(crate) copies: bool,
    pub(crate) outcome: oneshot::Receiver<Result<JobReport, JobError>>,
}

impl std::fmt::Debug for JobHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JobHandle")
            .field("id", &self.id)
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl JobHandle {
    /// The job's id, the SHA-256 of its NZB.
    pub fn id(&self) -> JobId {
        self.id
    }

    /// The job's name: the directory its files land in under the output directory.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The servers the job runs with, in the order of their ids: the engine's list when the job
    /// was submitted, or the list given to [`Engine::submit_to`](crate::Engine::submit_to),
    /// whatever [`Engine::set_servers`](crate::Engine::set_servers) did since.
    /// [`Progress::server_bytes`] and the job's report count by these positions.
    pub fn servers(&self) -> &[ServerConfig] {
        &self.servers
    }

    /// Whether the job's results are copied into its output directory, which then needs room for all
    /// of them. Otherwise they reach it as hard links, which need room for next to nothing.
    pub fn copies_results(&self) -> bool {
        self.copies
    }

    /// The latest progress snapshot. The receiver always holds a value, so reading is cheap
    /// and never waits.
    pub fn progress(&self) -> watch::Receiver<Progress> {
        self.progress.clone()
    }

    /// The job's events. The first call returns a receiver that starts at the job's first
    /// event, however early it ran; later calls return receivers that start at the event
    /// being sent when they are made.
    pub fn events(&self) -> EventReceiver {
        let first = self
            .first_events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let receiver = first.or_else(|| self.events.upgrade().map(|sender| sender.subscribe()));
        EventReceiver { receiver }
    }

    /// A remote for this job's controls, which [`wait`](Self::wait) does not consume. One task
    /// can await the job while others hold clones of the remote and pause, resume or cancel it.
    /// [`pause`](Self::pause), [`resume`](Self::resume) and [`cancel`](Self::cancel) on the
    /// handle are the remote's own.
    pub fn controller(&self) -> JobControl {
        self.control.clone()
    }

    /// Stops handing out articles. See [`JobControl::pause`].
    pub async fn pause(&self) {
        self.control.pause().await;
    }

    /// Continues a paused job. See [`JobControl::resume`].
    pub async fn resume(&self) {
        self.control.resume().await;
    }

    /// Stops the job and deletes its work directory. See [`JobControl::cancel`].
    pub async fn cancel(&self) {
        self.control.cancel().await;
    }

    /// Stops the job and keeps its work directory. See [`JobControl::suspend`].
    pub async fn suspend(&self) -> Suspension {
        self.control.suspend().await
    }

    /// Every file of the job as it stands. See [`JobControl::files`].
    pub async fn files(&self) -> Option<Vec<FileStatus>> {
        self.control.files().await
    }

    /// Waits for the job to end.
    pub async fn wait(self) -> Result<JobReport, JobError> {
        self.outcome.await.unwrap_or_else(|_| {
            Err(JobError::Internal(
                "the job's task ended without a result".into(),
            ))
        })
    }
}

/// A job's controls, apart from its outcome: what [`JobHandle::controller`] returns. It is
/// cheap to clone and can outlive the job, and a control sent to a job that is over returns at
/// once.
#[derive(Debug, Clone)]
pub struct JobControl {
    inbox: mpsc::Sender<Inbound>,
    /// How the job's task ended, once it has: `None` while it runs.
    ended: watch::Receiver<Option<Suspension>>,
}

/// What [`JobControl::suspend`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Suspension {
    /// The job stopped, and [`JobHandle::wait`] returns [`JobError::Suspended`].
    Suspended,
    /// The job ended another way before the suspend took hold: it completed (a suspend that
    /// reaches a job while it publishes waits for the publish), failed, or was cancelled or
    /// interrupted. [`JobHandle::wait`] says how.
    Ended,
}

impl Suspension {
    /// The answer a suspend gets from a job that ended with `outcome`.
    pub(crate) fn of<T>(outcome: &Result<T, JobError>) -> Self {
        if matches!(outcome, Err(JobError::Suspended { .. })) {
            Self::Suspended
        } else {
            Self::Ended
        }
    }
}

impl JobControl {
    pub(crate) fn new(
        inbox: mpsc::Sender<Inbound>,
        ended: watch::Receiver<Option<Suspension>>,
    ) -> Self {
        Self { inbox, ended }
    }

    /// Stops handing out articles. The fetches under way finish, and a connection that is
    /// waiting out a backoff or a penalty stays unused until [`resume`](Self::resume). A job
    /// that waits for the download slot starts paused when it gets it. A job past its first
    /// download takes no pause: verifying, repairing, unpacking and the recovery volumes they
    /// fetch go on. Returns when the job has paused, or at once if the job is over.
    pub async fn pause(&self) {
        self.send(Control::Pause).await;
    }

    /// Continues a paused job.
    pub async fn resume(&self) {
        self.send(Control::Resume).await;
    }

    /// Stops the job and deletes its work directory. [`JobHandle::wait`] then returns
    /// [`JobError::Cancelled`]. A cancel that arrives while the finished files are being
    /// moved into the output directory stops the move at the next file, or the next chunk of
    /// a copy between filesystems, and deletes the files already moved; one that arrives after
    /// the last file is in place changes nothing, and the job completes.
    pub async fn cancel(&self) {
        self.send(Control::Cancel).await;
    }

    /// Stops the job as [`Engine::shutdown`](crate::Engine::shutdown) does and keeps its work
    /// directory, so submitting the same NZB and options again continues it, unpaused. A queued,
    /// paused or downloading job stops at once and its connections are closed without waiting
    /// for the articles in flight, which the next run fetches again. Verifying, repairing and
    /// unpacking stop at their next checkpoint, and what they did is done again by the next run.
    /// A job that is moving its files into the output directory finishes the move.
    ///
    /// Returns once the job's task has ended: the engine's slot, the job id, the work
    /// directory's lock, the connections and the threads are all free, so the next job, or the
    /// same one, can be submitted at once. Every suspend of one job gets the same answer, and it
    /// agrees with [`JobHandle::wait`]: [`Suspension::Suspended`] exactly when `wait` returns
    /// [`JobError::Suspended`].
    pub async fn suspend(&self) -> Suspension {
        // A job that is over no longer reads its inbox; the answer comes from its task either way.
        let _ = self.inbox.send(Inbound::Control(Control::Suspend)).await;
        let mut ended = self.ended.clone();
        match ended.wait_for(Option::is_some).await {
            Ok(answer) => (*answer).unwrap_or(Suspension::Ended),
            Err(_) => Suspension::Ended,
        }
    }

    /// A snapshot of every file of the job, in the NZB's order, or `None` once the job has
    /// ended. A job answers in every phase: queued, paused, downloading, post-processing and
    /// moving its files into the output directory.
    pub async fn files(&self) -> Option<Vec<FileStatus>> {
        let (ask, answer) = oneshot::channel();
        self.inbox
            .send(Inbound::Control(Control::Files(ask)))
            .await
            .ok()?;
        answer.await.ok()
    }

    async fn send(&self, make: fn(oneshot::Sender<()>) -> Control) {
        let (ack, acknowledged) = oneshot::channel();
        if self.inbox.send(Inbound::Control(make(ack))).await.is_ok() {
            let _ = acknowledged.await;
        }
    }
}

/// A job's events, in the order they happened.
#[derive(Debug)]
pub struct EventReceiver {
    receiver: Option<broadcast::Receiver<JobEvent>>,
}

impl EventReceiver {
    /// The next event, or `None` once the job is over and every event has been read. A
    /// receiver that falls too far behind gets [`JobWarning::EventsDropped`] in place of what
    /// it missed.
    pub async fn recv(&mut self) -> Option<JobEvent> {
        match self.receiver.as_mut()?.recv().await {
            Ok(event) => Some(event),
            Err(broadcast::error::RecvError::Lagged(count)) => {
                Some(JobEvent::Warning(JobWarning::EventsDropped { count }))
            }
            Err(broadcast::error::RecvError::Closed) => None,
        }
    }
}
