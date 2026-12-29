//! The engine: one value that owns the servers and runs jobs.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::os::fd::AsFd;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use fusenet_nntp::{
    ArticleId, BodyError, Connection, Connector, DiscardBody, ErrorKind, NntpStream,
};
use fusenet_nzb::Nzb;
use tokio::sync::{Semaphore, broadcast, mpsc, oneshot, watch};
use tokio::task::JoinSet;

use crate::config::{ByteRate, Config, ConfigError, ServerConfig, validate_servers};
use crate::connection::failure_from;
use crate::error::{DiscardError, SubmitError};
use crate::events::{JobEvent, JobWarning, Progress, ServerFailure};
use crate::fsutil::{FOLDER, is_empty};
use crate::gate::DownloadGate;
use crate::ids::{JobId, ServerId};
use crate::job::{JobControl, JobHandle, Suspension};
use crate::journal::{FlushPolicy, Identity, Journal, OpenError};
use crate::messages::Inbound;
use crate::names::{candidate_passwords, job_name};
use crate::options::JobOptions;
use crate::plan::Plan;
use crate::report::{
    ArticleCheck, ArticleSample, JobReport, OutputFile, ServerCheck, StageTimings,
};
use crate::resume::{Resume, reconcile};
use crate::scheduler::{Job, Resources, Scheduler, Wiring};
use crate::servers::{ServerList, connector};
use crate::space::{Demand, SpaceReservations};
use crate::state::JobState;
use crate::tuning::Tuning;
use crate::workdir::{Published, WorkDir};

/// Events buffered for a receiver that has not read them yet.
const EVENT_BACKLOG: usize = 4096;

/// Messages buffered for a job's scheduler. Far more than can be outstanding: each connection
/// has a bounded number of articles in flight, and each article sends a few messages.
const INBOX_BACKLOG: usize = 4096;

/// The download engine. It is cheap to clone and every clone is the same engine. Engines share
/// nothing, so any number can run in one process.
///
/// The engine downloads one job at a time and post-processes one at a time, so it downloads the
/// next job while it verifies, repairs and unpacks the last, and the connections it opens never
/// exceed a server's limit. A job whose post-processing needs recovery volumes borrows the
/// download from the job that holds it.
///
/// Dropping the last clone aborts the jobs that are still running and leaves their work
/// directories as they are. [`shutdown`](Self::shutdown) stops them in an orderly way.
#[derive(Clone)]
pub struct Engine {
    inner: Arc<Inner>,
}

struct Inner {
    work_dir: std::path::PathBuf,
    /// The list a job submitted now runs with. A job keeps its list when this one is replaced.
    servers: Mutex<Arc<ServerList>>,
    tuning: Tuning,
    /// Every job follows it, the running one included.
    rate_limit: watch::Sender<Option<ByteRate>>,
    dictionary_cap: u64,
    /// Verifying, repairing and unpacking run here, so they never take an async worker.
    pool: Arc<rayon::ThreadPool>,
    gate: Arc<DownloadGate>,
    /// One permit: one job post-processes at a time.
    post: Arc<Semaphore>,
    /// The room each job that has not ended was measured against.
    reservations: Arc<SpaceReservations>,
    shutdown: watch::Sender<bool>,
    /// Whoever asked for the shutdown stopped waiting for it before the jobs had ended.
    given_up: Arc<AtomicBool>,
    tasks: Mutex<JoinSet<()>>,
    /// Shared with each job's guard, which must not keep the whole engine alive.
    running: Arc<Mutex<HashSet<JobId>>>,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Frees a job id when the job's task ends.
struct RunningGuard {
    running: Arc<Mutex<HashSet<JobId>>>,
    id: JobId,
}

impl Drop for RunningGuard {
    fn drop(&mut self) {
        locked(&self.running).remove(&self.id);
    }
}

impl std::fmt::Debug for Engine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Engine")
            .field("work_dir", &self.inner.work_dir)
            .field("servers", &self.servers().runtimes.len())
            .finish_non_exhaustive()
    }
}

impl Engine {
    /// Checks the configuration and prepares the servers. Nothing connects yet.
    pub fn new(config: Config) -> Result<Engine, ConfigError> {
        let tuning = crate::crash::tuned(config.tuning);
        let servers = ServerList::new(config.servers, &tuning)?;
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(post_threads())
            .thread_name(|number| format!("fusenet-post-{number}"))
            .build()
            .map_err(|error| ConfigError::Threads {
                reason: error.to_string(),
            })?;
        let (shutdown, _) = watch::channel(false);
        Ok(Engine {
            inner: Arc::new(Inner {
                work_dir: config.work_dir,
                servers: Mutex::new(Arc::new(servers)),
                tuning,
                rate_limit: watch::Sender::new(config.rate_limit),
                dictionary_cap: config.dictionary_cap,
                pool: Arc::new(pool),
                gate: Arc::default(),
                post: Arc::new(Semaphore::new(1)),
                reservations: Arc::default(),
                shutdown,
                given_up: Arc::default(),
                tasks: Mutex::new(JoinSet::new()),
                running: Arc::new(Mutex::new(HashSet::new())),
            }),
        })
    }

    /// The server list in force.
    fn servers(&self) -> Arc<ServerList> {
        Arc::clone(&locked(&self.inner.servers))
    }

    /// Replaces the servers that [`submit`](Self::submit) gives every job after the call, checked
    /// as [`Engine::new`] checks them; a job given its own by [`submit_to`](Self::submit_to) does
    /// not read them, so for a caller that submits only that way this is the check alone. A job
    /// submitted before keeps the list it was submitted with, which [`JobHandle::servers`]
    /// returns; jobs still download one at a time, so no server ever has more connections than its
    /// limit. A list that is refused leaves the old one in force.
    pub fn set_servers(&self, servers: Vec<ServerConfig>) -> Result<(), ConfigError> {
        let list = ServerList::new(servers, &self.inner.tuning)?;
        *locked(&self.inner.servers) = Arc::new(list);
        Ok(())
    }

    /// Parses an NZB and starts a job for it.
    ///
    /// The job's id is the SHA-256 of `nzb_bytes`, and the bytes are copied into the job's work
    /// directory. Everything that can be refused is refused here, before any article is
    /// fetched: an invalid NZB, an output directory that already holds something, a work
    /// directory that belongs to another NZB or that another run is using, and a job the free
    /// space of the work and output disks cannot hold ([`SubmitError::DiskFull`]). What a
    /// resumed job already has on disk is not counted again, and what the engine's other jobs
    /// still have to write is: each job that has not ended keeps the room it was measured
    /// against, less what it has written.
    ///
    /// Jobs download in the order they were submitted. A job with nothing left to fetch, such as
    /// one an earlier run downloaded and did not finish, does not wait for the job that
    /// downloads: it post-processes at once, or as soon as the job that post-processes is done.
    ///
    /// A work directory that an earlier run of the same NZB left behind is continued: the
    /// segments its journal records, and whose bytes are still in its files, are not fetched
    /// again ([`JobEvent::Resumed`] says how many). The journal is written after the bytes it
    /// vouches for, so a run that dies, even by `kill -9`, loses at most the last second or
    /// 256 segments. It is not synced to the disk: a power loss can lose more, and a
    /// resumed job then fetches what it cannot find. Articles that were missing are asked for
    /// again, because the servers may have changed.
    ///
    /// A job that put every file in the output directory leaves a record of them in the work
    /// directory, until [`acknowledge`](Self::acknowledge) drops it. The same NZB with the same
    /// output directory then completes at once, with [`JobReport::finished_earlier`] set, and
    /// fetches nothing: a caller that died after the job ended, and before it saved the result,
    /// finds the job as it left it. This holds only while every file it recorded is still there
    /// with its size, and never for a download that was missing segments.
    pub async fn submit(
        &self,
        nzb_bytes: Vec<u8>,
        options: JobOptions,
    ) -> Result<JobHandle, SubmitError> {
        self.submit_with(self.servers(), nzb_bytes, options).await
    }

    /// [`submit`](Self::submit), with `servers` for the job in place of the engine's list. A
    /// caller that decides which servers a job may log in to, and holds the job when there is
    /// none, reads the list once and gives it here, so no change of the engine's list between
    /// its decision and the submit reaches the job. A list [`Engine::new`] would refuse is
    /// [`SubmitError::Servers`]. The job's connections are its own, as every job's are.
    pub async fn submit_to(
        &self,
        servers: Vec<ServerConfig>,
        nzb_bytes: Vec<u8>,
        options: JobOptions,
    ) -> Result<JobHandle, SubmitError> {
        let servers = ServerList::new(servers, &self.inner.tuning).map_err(SubmitError::Servers)?;
        self.submit_with(Arc::new(servers), nzb_bytes, options)
            .await
    }

    async fn submit_with(
        &self,
        servers: Arc<ServerList>,
        nzb_bytes: Vec<u8>,
        options: JobOptions,
    ) -> Result<JobHandle, SubmitError> {
        if *self.inner.shutdown.borrow() {
            return Err(SubmitError::EngineShutDown);
        }
        let id = JobId::from_nzb_bytes(&nzb_bytes);
        let post_process = options.post_process;
        let (nzb, mut plan, nzb_bytes) = blocking(move || {
            let nzb = Arc::new(fusenet_nzb::parse(&nzb_bytes)?);
            let plan = Plan::build(Arc::clone(&nzb), post_process)?;
            Ok::<_, SubmitError>((nzb, plan, nzb_bytes))
        })
        .await??;
        let name = job_name(
            options.name.as_deref(),
            nzb.meta.title.as_deref(),
            options.source_name.as_deref(),
            id,
        );
        let target = options.output_dir.join(&name);
        let passwords = candidate_passwords(
            &options.passwords,
            &nzb.meta.passwords,
            options.source_name.as_deref(),
        );
        let guard = self.claim(id)?;
        let (inbox_tx, inbox) = mpsc::channel(INBOX_BACKLOG);
        let preparing = Preparing {
            work_dir: self.inner.work_dir.clone(),
            target: target.clone(),
            id,
            layout: plan.layout,
            segment_counts: plan.segment_counts.clone(),
            scheduled: plan.files.iter().map(|file| file.scheduled).collect(),
            policy: FlushPolicy {
                interval: self.inner.tuning.journal_flush_interval,
                records: self.inner.tuning.journal_flush_records,
            },
            reports: inbox_tx.clone(),
        };
        let (work, journal, resume) =
            match blocking(move || prepare(&preparing, &nzb_bytes)).await?? {
                Prepared::Resumable(work, journal, resume) => (work, journal, resume),
                Prepared::Finished(files) => {
                    return Ok(finished_earlier(
                        id,
                        name,
                        target,
                        &plan,
                        files,
                        Arc::clone(&servers.configs),
                    ));
                }
            };
        for &file in &resume.scheduled {
            plan.activate(file);
        }
        let demand = Demand::of(&plan, &resume, post_process);
        let (reservations, work_dir, output_dir, scratch) = (
            Arc::clone(&self.inner.reservations),
            self.inner.work_dir.clone(),
            options.output_dir.clone(),
            work.root.clone(),
        );
        let reservation = match blocking(move || {
            reservations.reserve(id, demand, &work_dir, &output_dir, &scratch)
        })
        .await?
        {
            Ok(reservation) => reservation,
            Err(refused) => {
                drop(journal);
                if work.fresh {
                    let _ = work.remove();
                }
                return Err(refused);
            }
        };
        self.start(
            guard,
            &servers,
            Job {
                id,
                name,
                target,
                post_process,
                passwords,
                keep_intermediates: options.keep_intermediates,
                output_policy: options.output_policy,
                direct_unpack: options.direct_unpack,
                plan,
                work,
                resume,
                reservation,
            },
            journal,
            &nzb,
            (inbox_tx, inbox),
        )
    }

    fn claim(&self, id: JobId) -> Result<RunningGuard, SubmitError> {
        if !locked(&self.inner.running).insert(id) {
            return Err(SubmitError::AlreadyRunning { job: id });
        }
        Ok(RunningGuard {
            running: Arc::clone(&self.inner.running),
            id,
        })
    }

    fn start(
        &self,
        guard: RunningGuard,
        servers: &ServerList,
        job: Job,
        journal: Journal,
        nzb: &Nzb,
        (inbox_tx, inbox): (mpsc::Sender<Inbound>, mpsc::Receiver<Inbound>),
    ) -> Result<JobHandle, SubmitError> {
        let (events, first_events) = broadcast::channel(EVENT_BACKLOG);
        let initial = Progress::new(
            JobState::Queued,
            job.plan.bytes_estimate,
            job.plan.segments_total,
            servers.runtimes.len(),
        );
        let (progress, progress_rx) = watch::channel(initial);
        if !nzb.warnings.is_empty() {
            let _ = events.send(JobEvent::Warning(JobWarning::NzbRepaired {
                warnings: nzb.warnings.len(),
            }));
        }
        let work = job.work.clone();
        let (outcome_tx, outcome) = oneshot::channel();
        let (ended_tx, ended) = watch::channel(None);
        let handle = JobHandle {
            id: job.id,
            name: job.name.clone(),
            progress: progress_rx,
            first_events: Mutex::new(Some(first_events)),
            events: events.downgrade(),
            control: JobControl::new(inbox_tx.clone(), ended),
            servers: Arc::clone(&servers.configs),
            outcome,
        };
        let resources = Resources {
            servers: servers.runtimes.clone(),
            gate: Arc::clone(&self.inner.gate),
            post: Arc::clone(&self.inner.post),
            shutdown: self.inner.shutdown.subscribe(),
            given_up: Arc::clone(&self.inner.given_up),
            tuning: self.inner.tuning.clone(),
            rate_limit: self.inner.rate_limit.subscribe(),
            pool: Arc::clone(&self.inner.pool),
            dictionary_cap: self.inner.dictionary_cap,
        };
        let scheduler = Scheduler::new(
            job,
            resources,
            Wiring {
                inbox,
                inbox_tx,
                progress,
                events,
            },
            journal,
        );
        let mut tasks = locked(&self.inner.tasks);
        // `shutdown` raises the flag before it takes the tasks, so a job spawned while the lock
        // is held either sees the flag here or is among the tasks `shutdown` waits for.
        if *self.inner.shutdown.borrow() {
            drop(tasks);
            if work.fresh {
                let _ = work.remove();
            }
            return Err(SubmitError::EngineShutDown);
        }
        while tasks.try_join_next().is_some() {}
        tasks.spawn(async move {
            // The scheduler is gone when `run` returns, and with it the slot, the journal's lock,
            // the connections and the threads.
            let result = scheduler.run().await;
            // The id goes before anyone hears the job ended, so whoever `wait` or `suspend`
            // returns to can submit the job again at once.
            drop(guard);
            let answer = Suspension::of(&result);
            let _ = outcome_tx.send(result);
            ended_tx.send_replace(Some(answer));
        });
        Ok(handle)
    }

    /// The directory the jobs' work directories are in, as the configuration gave it.
    pub fn work_dir(&self) -> &Path {
        &self.inner.work_dir
    }

    /// The bytes this engine's jobs that have not ended are still promised on the filesystem
    /// that holds `path` (or the nearest directory above it that exists): the room each was
    /// measured against at submit, less what it has downloaded and unpacked since. A job is
    /// refused when its own need and this are more than the filesystem has free
    /// ([`SubmitError::DiskFull`]), so a caller that holds a refused job back asks this again to
    /// know when it would fit. Reads the filesystem's id, so it blocks briefly.
    pub fn promised_at(&self, path: &Path) -> u64 {
        self.inner.reservations.promised_at(path)
    }

    /// Drops the record that a job which completed leaves in the work directory. Until it is
    /// dropped, submitting the same job again returns [`JobReport::finished_earlier`] with its
    /// file list instead of [`SubmitError::OutputExists`], so call it once the result of the
    /// job is safe. A job with no record is success, so calling it again is harmless.
    pub async fn acknowledge(&self, job: JobId) -> Result<(), io::Error> {
        let work_dir = self.inner.work_dir.clone();
        tokio::task::spawn_blocking(move || WorkDir::clear_finished(&work_dir, job))
            .await
            .map_err(io::Error::other)?
    }

    /// The jobs whose directories are in the work directory and that this engine is not
    /// running, in the order of their ids: what a run that failed or was interrupted left, and
    /// what an engine that died left. A job that is queued counts as running. A job another
    /// process is running is listed too, and [`discard`](Self::discard) refuses it. The list is
    /// a snapshot, and the directory is read off the async workers.
    pub async fn leftovers(&self) -> Vec<JobId> {
        let work_dir = self.inner.work_dir.clone();
        let found = tokio::task::spawn_blocking(move || WorkDir::job_dirs(&work_dir))
            .await
            .map_err(io::Error::other)
            .and_then(|found| found);
        let found = match found {
            Ok(found) => found,
            Err(error) => {
                tracing::warn!(%error, "could not read the work directory");
                return Vec::new();
            }
        };
        let running = locked(&self.inner.running);
        found
            .into_iter()
            .filter(|job| !running.contains(job))
            .collect()
    }

    /// When the journal in the job's work directory was last written, by this engine or another
    /// program: how old what the last run left there is. An error when there is no journal, or it
    /// cannot be read.
    pub async fn last_written(&self, job: JobId) -> Result<SystemTime, io::Error> {
        let work_dir = self.inner.work_dir.clone();
        tokio::task::spawn_blocking(move || WorkDir::last_written(&work_dir, job))
            .await
            .map_err(io::Error::other)?
    }

    /// Whether a submit of the job would be refused now because it runs: in this engine
    /// ([`SubmitError::AlreadyRunning`]), or in another, which holds its work directory
    /// ([`SubmitError::WorkDirInUse`]). Reads the work directory, so it blocks briefly.
    pub fn is_in_use(&self, job: JobId) -> bool {
        locked(&self.inner.running).contains(&job) || WorkDir::is_held(&self.inner.work_dir, job)
    }

    /// Deletes the job's work directory, and the record of a finished job that
    /// [`acknowledge`](Self::acknowledge) drops, so the next submit of the same NZB starts over.
    /// The directory is renamed before it is deleted, so a crash in the middle leaves nothing a
    /// run could take for a job to resume, and the cleanup a [`submit`](Self::submit) starts
    /// can delete the same files at the same time without either failing. A job that is not
    /// there is success.
    ///
    /// The job is refused untouched while this engine runs it ([`DiscardError::Running`]) and
    /// while another process or engine holds its journal ([`DiscardError::InUse`]). A
    /// [`submit`](Self::submit) of the same NZB while this runs is refused with
    /// [`SubmitError::AlreadyRunning`].
    pub async fn discard(&self, job: JobId) -> Result<(), DiscardError> {
        let _guard = self.claim(job).map_err(|_| DiscardError::Running(job))?;
        let work_dir = self.inner.work_dir.clone();
        let root = work_dir.join(job.to_string());
        tokio::task::spawn_blocking(move || WorkDir::discard(&work_dir, job))
            .await
            .map_err(|error| DiscardError::Io {
                path: root,
                source: io::Error::other(error),
            })?
    }

    /// Sets the speed limit, counted in bytes read from the servers, over all of them. It holds
    /// for the running job within a moment and for every job after it. `None` lifts it.
    pub fn set_rate_limit(&self, limit: Option<ByteRate>) {
        self.inner.rate_limit.send_replace(limit);
    }

    /// The speed limit in force.
    pub fn rate_limit(&self) -> Option<ByteRate> {
        *self.inner.rate_limit.borrow()
    }

    /// Connects to every configured server at once and logs in, as a job's connections do, and
    /// says what each answered. A server with no login configured is asked whether it wants one.
    /// Nothing is downloaded, and no job is started or disturbed.
    ///
    /// The results are in the order of the configuration.
    pub async fn check_servers(&self) -> Vec<ServerCheck> {
        let servers = self.servers();
        let mut checks = JoinSet::new();
        for server in &servers.runtimes {
            let (id, connector) = (server.id, Arc::clone(&server.connector));
            checks.spawn(async move { log_in(id, &connector).await });
        }
        let mut found = Vec::with_capacity(servers.runtimes.len());
        while let Some(done) = checks.join_next().await {
            if let Ok(check) = done {
                found.push(check);
            }
        }
        found.sort_by_key(|check| check.server);
        found
    }

    /// Connects to each of `servers` at once, logs in, and fetches one article's body, which it
    /// throws away. A server that lets a client in and then cannot deliver, which
    /// [`check_servers`](Self::check_servers) does not see, fails here. The servers need not be
    /// the engine's own: a caller names the ones it wants asked, and leaves out one that refused
    /// the login, since some providers lock an account after repeated bad logins. Nothing is
    /// stored, and no job is started or disturbed: the check opens connections of its own, with
    /// the engine's timeouts. Connecting and logging in have what a job's connection has for
    /// them, and a body that takes longer than [`Tuning::article_deadline_floor`] is a failure.
    /// A list [`Engine::new`] would refuse is refused here the same way.
    ///
    /// `message_id` is the id as the NZB gives it, without the angle brackets. An id that
    /// cannot be sent to a server, because it is empty, longer than 248 bytes, or holds a
    /// space, a control character, a non-ASCII character or a bracket, is asked of no server,
    /// and the result is empty.
    ///
    /// The results are in the order of `servers`, and each one's [`ServerId`] is its place there.
    pub async fn check_article(
        &self,
        servers: Vec<ServerConfig>,
        message_id: &str,
    ) -> Result<Vec<ArticleCheck>, ConfigError> {
        let Some(article) = ArticleId::parse(message_id) else {
            return Ok(Vec::new());
        };
        let deadline = self.inner.tuning.article_deadline_floor;
        let servers = ServerList::new(servers, &self.inner.tuning)?;
        let mut checks = JoinSet::new();
        for server in &servers.runtimes {
            let (id, connector, article) =
                (server.id, Arc::clone(&server.connector), article.clone());
            checks.spawn(async move {
                let started = Instant::now();
                let outcome = fetch_body(&connector, &article, deadline).await;
                ArticleCheck {
                    server: id,
                    outcome,
                    elapsed: started.elapsed(),
                }
            });
        }
        let mut found = Vec::with_capacity(servers.runtimes.len());
        while let Some(done) = checks.join_next().await {
            if let Ok(check) = done {
                found.push(check);
            }
        }
        found.sort_by_key(|check| check.server);
        Ok(found)
    }

    /// Maximum article count for [an availability check](Self::check_availability).
    pub const SAMPLE_LIMIT: usize = 12;

    /// Ask one server about articles by message-id, without retrieving their bodies.
    /// STAT replies do not prove the articles are complete or repairable. An empty list, one
    /// over [the limit](Self::SAMPLE_LIMIT) or any invalid id yields no answers and makes no
    /// connection. As for [check_article](Self::check_article), exclude servers that refused
    /// a previous login.
    pub async fn check_availability(
        &self,
        server: &ServerConfig,
        ids: &[String],
    ) -> Result<ArticleSample, ConfigError> {
        let mut sample = ArticleSample::default();
        if ids.is_empty() || ids.len() > Self::SAMPLE_LIMIT {
            return Ok(sample);
        }
        let Some(articles) = ids
            .iter()
            .map(|id| ArticleId::parse(id))
            .collect::<Option<Vec<_>>>()
        else {
            return Ok(sample);
        };
        validate_servers(std::slice::from_ref(server))?;
        let connector = connector(ServerId::new(0), server, &self.inner.tuning)?;
        let ask = async {
            let mut connection = connector.connect().await?;
            for id in articles {
                sample.answers.push(connection.stat(&id, None).await?);
            }
            let _ = connection.quit().await;
            Ok::<_, fusenet_nntp::NntpError>(())
        };
        // One budget for the entire sample. Keep any replies received before a disconnect.
        match tokio::time::timeout(Duration::from_secs(12), ask).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => sample.failure = Some(failure_from(&error)),
            Err(_) if sample.answers.len() < ids.len() => {
                sample.failure = Some(ServerFailure::Unreachable("article check timed out".into()));
            }
            Err(_) => {}
        }
        Ok(sample)
    }

    /// Stops every job, keeping their work directories, and waits until they have stopped. Jobs
    /// end with [`JobError::Interrupted`](crate::JobError::Interrupted), and later submits
    /// fail with [`SubmitError::EngineShutDown`].
    ///
    /// Connections are closed at once, without waiting for the articles in flight, so a rerun
    /// fetches those again and nothing else that was written.
    ///
    /// The move of a finished job to its output is not cut short while the caller waits, and on
    /// another disk it is a copy that can take minutes. A caller that stops waiting ends such a copy
    /// at its next block, and that job is interrupted like the others: the files already in the
    /// output stay, and a rerun fetches nothing and puts the rest beside them.
    pub async fn shutdown(self) {
        self.inner.shutdown.send_replace(true);
        let mut stopping = Stopping {
            tasks: std::mem::take(&mut *locked(&self.inner.tasks)),
            given_up: Arc::clone(&self.inner.given_up),
        };
        while stopping.tasks.join_next().await.is_some() {}
    }
}

/// The jobs a shutdown waits for. A `JoinSet` aborts its tasks when it is dropped, and a job that is
/// aborted has no result, which reads as a failure of the job. So the tasks left when the caller
/// stops waiting go on, and are told to cut short what they would otherwise finish.
struct Stopping {
    tasks: JoinSet<()>,
    given_up: Arc<AtomicBool>,
}

impl Drop for Stopping {
    fn drop(&mut self) {
        if !self.tasks.is_empty() {
            self.given_up.store(true, Ordering::Relaxed);
        }
        self.tasks.detach_all();
    }
}

/// Connects and logs in to one server that need not be configured yet, as a job's connections
/// do with the timeouts of `tuning`, and says what it answered. A server given no login is asked
/// whether it wants one, and one that does is [`ServerFailure::AuthFailed`]. Nothing is
/// downloaded. The check's server id is 0. A server [`Engine::new`] would refuse is refused here the same way.
pub async fn check_server(
    server: &ServerConfig,
    tuning: &Tuning,
) -> Result<ServerCheck, ConfigError> {
    validate_servers(std::slice::from_ref(server))?;
    let id = ServerId::new(0);
    let connector = connector(id, server, &crate::crash::tuned(tuning.clone()))?;
    Ok(log_in(id, &connector).await)
}

/// The article a check with no login asks for. Nobody posts under `invalid` (RFC 2606).
const NO_ARTICLE: &str = "check@fusenet.invalid";

/// Connects to the server and logs in on a connection of its own, then says goodbye. With no
/// login to send, it asks whether the server wants one ([`serves_anyone`]).
async fn log_in(server: ServerId, connector: &Connector) -> ServerCheck {
    let started = Instant::now();
    let outcome = match connector.connect().await {
        Ok(mut connection) => {
            let served = if connector.logs_in() {
                Ok(())
            } else {
                serves_anyone(&mut connection).await
            };
            let _ = connection.quit().await;
            served
        }
        Err(error) => Err(failure_from(&error)),
    };
    ServerCheck {
        server,
        outcome,
        elapsed: started.elapsed(),
    }
}

/// Whether the server answers a client that did not log in. A server says that it wants a login
/// with `480`, and only to a command that needs one: the greeting says nothing of it, and `DATE`
/// and `CAPABILITIES` are answered to anyone (INN's `nnrpd` does). `STAT` needs a login wherever
/// `BODY` does, and its answer is one line even if the article is there. Any answer about the
/// article, the group or the command itself comes from a server that let the client ask.
async fn serves_anyone(connection: &mut Connection<NntpStream>) -> Result<(), ServerFailure> {
    let Some(article) = ArticleId::parse(NO_ARTICLE) else {
        return Ok(());
    };
    match connection.stat(&article, None).await {
        Ok(_) => Ok(()),
        Err(error)
            if error.kind == ErrorKind::ArticleMissing
                || matches!(error.code, Some(412 | 500 | 501 | 503)) =>
        {
            Ok(())
        }
        Err(error) => Err(failure_from(&error)),
    }
}

/// Asks the server for the article's body on a connection of its own and throws it away.
/// `Ok(true)` if it arrived whole within `deadline`, and `Ok(false)` if the server does not have
/// it. The connect, TLS and login are bounded by the connector's own timeouts, and a failure
/// says which step ran out.
async fn fetch_body(
    connector: &Connector,
    article: &ArticleId,
    deadline: Duration,
) -> Result<bool, ServerFailure> {
    let mut connection = connector
        .connect()
        .await
        .map_err(|error| failure_from(&error))?;
    let fetched = tokio::time::timeout(
        deadline,
        connection.body(article, None, &mut DiscardBody::new()),
    )
    .await;
    let outcome = match fetched {
        Ok(Ok(())) => Ok(true),
        Ok(Err(BodyError::Nntp(error))) if error.kind == ErrorKind::ArticleMissing => Ok(false),
        Ok(Err(BodyError::Nntp(error))) => Err(failure_from(&error)),
        Ok(Err(BodyError::Sink(never))) => match never {},
        Err(_) => Err(ServerFailure::Unreachable(format!(
            "the article's body took longer than {deadline:?}"
        ))),
    };
    if outcome.is_ok() {
        let _ = connection.quit().await;
    }
    outcome
}

/// What opening a job's work directory needs, gathered so the blocking part owns it.
struct Preparing {
    work_dir: std::path::PathBuf,
    target: std::path::PathBuf,
    id: JobId,
    layout: [u8; 32],
    segment_counts: Vec<u32>,
    scheduled: Vec<bool>,
    policy: FlushPolicy,
    reports: mpsc::Sender<Inbound>,
}

/// What a submitted job finds in its work directory.
enum Prepared {
    /// A job to run: its directory, its journal, and what an earlier run left.
    Resumable(WorkDir, Journal, Resume),
    /// An earlier run put these files in the output directory, and its caller has not
    /// acknowledged the job.
    Finished(Vec<Published>),
}

/// The handle of a job that an earlier run finished: it is complete from the start, and its
/// report lists the files that are in the output directory.
fn finished_earlier(
    id: JobId,
    name: String,
    target: std::path::PathBuf,
    plan: &Plan,
    files: Vec<Published>,
    servers: Arc<[ServerConfig]>,
) -> JobHandle {
    let files: Vec<OutputFile> = files
        .into_iter()
        .map(|published| OutputFile {
            file: published.file,
            path: target.join(&published.relative),
            size: published.size,
            kind: published
                .file
                .and_then(|file| plan.nzb.files.get(file.index()))
                .map_or(fusenet_nzb::FileKind::Payload, |file| file.kind),
        })
        .collect();
    let bytes = files.iter().map(|file| file.size).sum();
    let mut progress = Progress::new(JobState::Completed, bytes, 0, servers.len());
    progress.bytes_done = bytes;
    progress.first_pass = false;
    let (_, progress) = watch::channel(progress);
    let (events, first_events) = broadcast::channel(1);
    let _ = events.send(JobEvent::StateChanged {
        from: JobState::Queued,
        to: JobState::Completed,
    });
    let (control, _) = mpsc::channel(1);
    let (_, ended) = watch::channel(Some(Suspension::Ended));
    let control = JobControl::new(control, ended);
    let (outcome_tx, outcome) = oneshot::channel();
    let _ = outcome_tx.send(Ok(JobReport {
        id,
        name: name.clone(),
        output_dir: target,
        files,
        skipped: Vec::new(),
        missing: Vec::new(),
        unlisted_segments: 0,
        uncovered_missing: None,
        resumed_segments: 0,
        finished_earlier: true,
        damaged_files: 0,
        repair: None,
        direct_unpack: false,
        left_packed: Vec::new(),
        extracted_files: 0,
        extracted_bytes: 0,
        removed: Vec::new(),
        servers: Vec::new(),
        timings: StageTimings {
            download: std::time::Duration::ZERO,
            verify: std::time::Duration::ZERO,
            repair: std::time::Duration::ZERO,
            extract: std::time::Duration::ZERO,
        },
        buffers: crate::report::BufferStats::default(),
    }));
    JobHandle {
        id,
        name,
        progress,
        first_events: Mutex::new(Some(first_events)),
        events: events.downgrade(),
        control,
        servers,
        outcome,
    }
}

/// Recognises a job an earlier run finished, else refuses an occupied output directory, clears
/// a finished run's record that no longer holds, opens the work directory, takes the journal's
/// lock, and works out what an earlier run left that is still good.
fn prepare(preparing: &Preparing, nzb_bytes: &[u8]) -> Result<Prepared, SubmitError> {
    if let Some(files) = WorkDir::finished(&preparing.work_dir, preparing.id, &preparing.target) {
        return Ok(Prepared::Finished(files));
    }
    WorkDir::sweep(&preparing.work_dir);
    let root = preparing.work_dir.join(preparing.id.to_string());
    if !WorkDir::was_publishing(&root, &preparing.target) {
        refuse_occupied(&preparing.target)?;
    }
    // A run begins, so a record of an earlier finish that no longer holds, because its output
    // was deleted or is elsewhere, goes: the new run leaves a record of its own in its place.
    if let Err(error) = WorkDir::clear_finished(&preparing.work_dir, preparing.id) {
        tracing::warn!(%error, "could not remove what an earlier finished run left");
    }
    let work = WorkDir::open(&preparing.work_dir, preparing.id, nzb_bytes)?;
    let identity = Identity {
        job: preparing.id,
        layout: preparing.layout,
    };
    let (journal, replay) = Journal::open(
        &work.journal,
        &identity,
        &preparing.segment_counts,
        preparing.policy,
        preparing.reports.clone(),
    )
    .map_err(|error| match error {
        OpenError::Locked => SubmitError::WorkDirInUse {
            path: work.root.clone(),
        },
        OpenError::Mismatch(mismatch) => SubmitError::WorkDirMismatch {
            path: work.root.clone(),
            reason: mismatch.to_string(),
        },
        OpenError::Io(source) => SubmitError::Io {
            path: work.journal.clone(),
            source,
        },
    })?;
    let resume =
        reconcile(&work, &preparing.scheduled, replay).map_err(|source| SubmitError::Io {
            path: work.root.clone(),
            source,
        })?;
    Ok(Prepared::Resumable(work, journal, resume))
}

/// Runs file and CPU work off the async workers.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, SubmitError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| SubmitError::Io {
            path: std::path::PathBuf::new(),
            source: std::io::Error::other(error),
        })
}

/// `OutputExists` for anything there but an empty directory: a file, a link (to a directory
/// too, whose target the job's files would land in), or a directory with something in it. The
/// directory is listed through a descriptor opened without following a link, so one swapped for
/// a link after it was looked at is not listed in its place.
fn refuse_occupied(target: &Path) -> Result<(), SubmitError> {
    let failed = |source| SubmitError::Io {
        path: target.to_owned(),
        source,
    };
    let occupied = match fs::symlink_metadata(target) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(source) => return Err(failed(source)),
        Ok(meta) if !meta.is_dir() => true,
        Ok(_) => match rustix::fs::open(target, FOLDER, rustix::fs::Mode::empty()) {
            Ok(folder) => !is_empty(folder.as_fd()).map_err(failed)?,
            Err(rustix::io::Errno::LOOP | rustix::io::Errno::MLINK | rustix::io::Errno::NOTDIR) => {
                true
            }
            Err(error) => return Err(failed(error.into())),
        },
    };
    if occupied {
        return Err(SubmitError::OutputExists {
            path: target.to_owned(),
        });
    }
    Ok(())
}

/// Threads of the post-processing pool: one per physical core this process may run on. PAR2
/// repair keeps a core's vector unit busy from one thread, so a core's second hardware thread
/// only adds CPU time; on a 12-core, 24-thread laptop it took repair from 263 to 360 CPU
/// seconds for the same wall time. `RAYON_NUM_THREADS`, when set, wins.
fn post_threads() -> usize {
    if let Some(threads) = std::env::var("RAYON_NUM_THREADS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|&n| n > 0)
    {
        return threads;
    }
    let logical = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
    physical_cores().map_or(logical, |cores| cores.min(logical))
}

/// The number of physical cores, from Linux's CPU topology: logical CPUs that list the same
/// siblings share a core. `None` where the system does not say.
fn physical_cores() -> Option<usize> {
    let mut cores = HashSet::new();
    for entry in fs::read_dir("/sys/devices/system/cpu").ok()? {
        let name = entry.ok()?.file_name();
        let is_cpu = name
            .to_str()
            .and_then(|n| n.strip_prefix("cpu"))
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        if !is_cpu {
            continue;
        }
        let siblings = Path::new("/sys/devices/system/cpu")
            .join(&name)
            .join("topology/core_cpus_list");
        if let Ok(list) = fs::read_to_string(siblings) {
            cores.insert(list.trim().to_owned());
        }
    }
    (!cores.is_empty()).then_some(cores.len())
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::pin::Pin;
    use std::task::{Context, Wake, Waker};

    use fusenet_testserver::{ArticleSource, Faults, ServerConfig as ServerSetup, TestServer};

    use crate::config::{ServerConfig, TlsMode};
    use crate::options::PostProcess;

    use super::*;

    /// What the job's id was doing the moment its outcome woke whoever waited for it.
    struct IdWhenWoken {
        running: Arc<Mutex<HashSet<JobId>>>,
        id: JobId,
        woken: AtomicBool,
        still_claimed: AtomicBool,
    }

    impl Wake for IdWhenWoken {
        fn wake(self: Arc<Self>) {
            let claimed = locked(&self.running).contains(&self.id);
            self.still_claimed.store(claimed, Ordering::SeqCst);
            self.woken.store(true, Ordering::SeqCst);
        }
    }

    /// `wait` returning must mean the job's id is free, which a retry that resubmits at once
    /// relies on. A submit parses its NZB on the blocking pool before it claims the id, which
    /// hides an outcome sent while the id is still held; this test wakes the outcome's
    /// receiver on the thread that sends it, so the order shows.
    #[tokio::test]
    async fn the_job_id_is_free_before_the_outcome_wakes_its_waiter() {
        let source = ArticleSource::Files {
            files: vec![("a.bin".into(), vec![7; 500_000])],
            part_size: 100_000,
        };
        let server = TestServer::start(ServerSetup {
            faults: Faults {
                slow_bytes_per_sec: Some(1_000_000),
                ..Faults::default()
            },
            ..ServerSetup::new(source.clone())
        })
        .await
        .unwrap();
        let root =
            std::env::temp_dir().join(format!("fusenet-engine-id-free-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let mut setup = ServerConfig::new("127.0.0.1", server.addr().port());
        setup.tls = TlsMode::None;
        setup.max_connections = 1;
        let engine = Engine::new(Config::new(vec![setup], root.join("work"))).unwrap();
        let options = JobOptions {
            name: Some("job".into()),
            post_process: PostProcess::DownloadOnly,
            ..JobOptions::new(root.join("out"))
        };
        let handle = engine
            .submit(source.nzb("news.test").into_bytes(), options)
            .await
            .unwrap();

        let probe = Arc::new(IdWhenWoken {
            running: Arc::clone(&engine.inner.running),
            id: handle.id,
            woken: AtomicBool::new(false),
            still_claimed: AtomicBool::new(true),
        });
        let waker = Waker::from(Arc::clone(&probe));
        let mut context = Context::from_waker(&waker);
        let mut outcome = handle.outcome;
        assert!(
            Pin::new(&mut outcome).poll(&mut context).is_pending(),
            "the job ended before the test could wait for it"
        );
        tokio::time::timeout(std::time::Duration::from_secs(60), async {
            while !probe.woken.load(Ordering::SeqCst) {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the outcome never arrived");
        assert!(
            !probe.still_claimed.load(Ordering::SeqCst),
            "the outcome was sent while the job's id was still claimed"
        );
        assert!(matches!(
            Pin::new(&mut outcome).poll(&mut context),
            std::task::Poll::Ready(Ok(Ok(_)))
        ));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn the_post_pool_has_a_thread_per_core_and_no_more_than_the_logical_cpus() {
        let logical = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
        if std::env::var_os("RAYON_NUM_THREADS").is_none() {
            let threads = post_threads();
            assert!((1..=logical).contains(&threads), "{threads} of {logical}");
        }
        #[cfg(target_os = "linux")]
        assert!(physical_cores().is_some_and(|cores| cores >= 1));
    }

    /// Another job holds the post gate. A job whose download is over waits for it, and its
    /// progress says so: past its first pass, every byte written, no connection and no speed.
    /// The dispatcher reads `first_pass` to submit the next job, and the board to show it
    /// waiting.
    #[tokio::test]
    async fn a_job_that_waits_for_the_post_gate_says_its_download_is_over() {
        let source = ArticleSource::Files {
            files: vec![("a.bin".into(), vec![7u8; 600_000])],
            part_size: 100_000,
        };
        let root = std::env::temp_dir().join(format!("fusenet-post-wait-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let server = TestServer::start(ServerSetup {
            faults: Faults {
                slow_bytes_per_sec: Some(1_000_000),
                ..Faults::default()
            },
            ..ServerSetup::new(source.clone())
        })
        .await
        .unwrap();
        let mut setup = ServerConfig::new("127.0.0.1", server.addr().port());
        setup.tls = TlsMode::None;
        let engine = Engine::new(Config::new(vec![setup], root.join("work"))).unwrap();
        let other_post = Arc::clone(&engine.inner.post)
            .acquire_owned()
            .await
            .unwrap();
        let handle = engine
            .submit(
                source.nzb("news.test").into_bytes(),
                JobOptions {
                    name: Some("job".into()),
                    post_process: PostProcess::Verify,
                    ..JobOptions::new(root.join("out"))
                },
            )
            .await
            .unwrap();
        let mut progress = handle.progress();
        let waiting = tokio::time::timeout(std::time::Duration::from_secs(30), async {
            loop {
                let seen = progress.borrow_and_update().clone();
                if !seen.first_pass {
                    return seen;
                }
                progress.changed().await.unwrap();
            }
        })
        .await
        .expect("the job never said its download was over");
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        let still = progress.borrow().clone();
        drop(other_post);
        handle.wait().await.unwrap();
        let _ = fs::remove_dir_all(&root);
        for seen in [&waiting, &still] {
            assert_eq!(seen.state, JobState::Downloading);
            assert!(seen.waiting_to_post, "{seen:?}");
            assert!(!seen.fetching_recovery, "{seen:?}");
            assert_eq!(seen.bytes_done, seen.bytes_total, "{seen:?}");
            assert_eq!(seen.connections_active, 0, "{seen:?}");
            assert_eq!(seen.bytes_per_sec, 0, "{seen:?}");
        }
    }
}
