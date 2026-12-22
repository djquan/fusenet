//! The task behind an `addurl` job: fetch the link, and turn the row into a waiting job, or end
//! it as failed when no try can work.
//!
//! ```text
//!   Grabbing ──► wait for next_try ──► Outbound::get ──┬─ 2xx, an NZB ──► Store::fetched ──► Waiting
//!      ▲                                                ├─ refused address, 4xx, not an NZB ──► Store::fail
//!      └──────────── Store::fetch_again ◄───────────────┴─ no answer, 5xx, 408, 429 ──► (after the last try) fail
//! ```

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use fusenet::JobId;
use fusenet_config::HostPattern;
use reqwest::header::{CONTENT_DISPOSITION, RETRY_AFTER};

use super::choice::output_dir_of;
use super::intake::{Intake, IntakeError};
use super::name::{
    blank_url_keys, disposition_filename, folder_of, grab_placeholder, name_in_url, name_job,
    without_nzb_extension,
};
use super::{Parses, Wake};
use crate::domain::{
    Credential, FailKind, Failure, JobRow, NzoId, Phase, PhaseKind, Report, Target, Timestamp,
};
use crate::http::key::KeyLevel;
use crate::outbound::{BodyCap, BuildError, Error, Outbound, Purpose, Reply, StatusCode};
use crate::redact::Redactor;
use crate::settings::{Live, Snapshot};
use crate::store::{Fetch, Store, StoreError};

impl Credential {
    /// The credential of a key level. The feed key cannot add, so it is the narrow one.
    pub fn of(level: KeyLevel) -> Self {
        match level {
            KeyLevel::Full => Self::Full,
            KeyLevel::Nzb | KeyLevel::Feed => Self::Nzb,
        }
    }
}

/// How long to wait after each failed try, in seconds, and so how many tries there are: one more
/// than there are waits. SABnzbd keeps trying a link that does not answer, and this stops at the
/// end of the list, with the job failed and its link kept for a retry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RetryPolicy {
    /// The wait after the first failed try, the second, and so on.
    pub waits: Vec<u32>,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            waits: vec![10, 30, 60, 300, 900],
        }
    }
}

/// More than any try waits, those of many links retried at once included, in seconds: a day.
const LONGEST_WAIT: u64 = 86_400;

/// The longest a `Retry-After` may make a try wait.
const LONGEST_RETRY_AFTER: u64 = 3_600;

/// Fetches `addurl` jobs. Clones share the clients and the policy.
#[derive(Clone)]
pub struct Grabber {
    inner: Arc<Inner>,
}

struct Inner {
    store: Store,
    live: Arc<Live>,
    wake: Wake,
    parses: Parses,
    policy: RetryPolicy,
    clients: Clients,
    running: AtomicUsize,
}

/// One running grab task, counted in [`Inner::running`] until it ends.
struct Running(Arc<Inner>);

impl Running {
    fn start(inner: &Arc<Inner>) -> Self {
        inner.running.fetch_add(1, Ordering::SeqCst);
        Self(Arc::clone(inner))
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.0.running.fetch_sub(1, Ordering::SeqCst);
    }
}

/// The two clients, built once: the opt-in of a private address is in a client's resolver, so
/// the NZB key's client is built again when `addurl_allowed_hosts` changes.
#[derive(Debug)]
struct Clients {
    redactor: Redactor,
    full: Mutex<Option<Outbound>>,
    nzb: Mutex<Option<(Vec<HostPattern>, Outbound)>>,
}

impl Clients {
    fn get(&self, credential: Credential, snap: &Snapshot) -> Result<Outbound, BuildError> {
        match credential {
            Credential::Full => {
                let mut slot = self.full.lock().unwrap_or_else(PoisonError::into_inner);
                if let Some(client) = &*slot {
                    return Ok(client.clone());
                }
                let client = Outbound::new(Purpose::AddUrlFullKey, self.redactor.clone())?;
                *slot = Some(client.clone());
                Ok(client)
            }
            Credential::Nzb => {
                let allowed = &snap.settings.downloads.addurl_allowed_hosts;
                let mut slot = self.nzb.lock().unwrap_or_else(PoisonError::into_inner);
                if let Some((built_for, client)) = &*slot
                    && built_for == allowed
                {
                    return Ok(client.clone());
                }
                let client = Outbound::new(
                    Purpose::AddUrlNzbKey {
                        allowed_hosts: allowed.clone(),
                    },
                    self.redactor.clone(),
                )?;
                *slot = Some((allowed.clone(), client.clone()));
                Ok(client)
            }
        }
    }
}

/// What one try came to.
enum Try {
    /// The link gave an NZB.
    Got(Reply),
    /// The job ends here, and the link is kept for a retry.
    Fail(FailKind, String),
    /// Try again later. `after` is what the server asked for.
    Again(String, Option<Duration>),
}

impl Grabber {
    /// A grabber over `store`, reading the settings of `live` at each try.
    pub(super) fn with_policy(
        store: Store,
        live: Arc<Live>,
        wake: Wake,
        parses: Parses,
        policy: RetryPolicy,
    ) -> Self {
        let redactor = live.redactor().clone();
        Self {
            inner: Arc::new(Inner {
                store,
                live,
                wake,
                parses,
                policy,
                clients: Clients {
                    redactor,
                    full: Mutex::default(),
                    nzb: Mutex::default(),
                },
                running: AtomicUsize::new(0),
            }),
        }
    }

    /// Starts the task that fetches the grabbing job `id`, with the key its row says it was
    /// added with.
    pub fn spawn(&self, id: NzoId) {
        let grabber = self.clone();
        let running = Running::start(&self.inner);
        tokio::spawn(async move {
            grabber.run(&id).await;
            drop(running);
        });
    }

    /// How many grab tasks have been started and have not ended.
    pub fn running(&self) -> usize {
        self.inner.running.load(Ordering::SeqCst)
    }

    /// Starts a task for every grabbing job in the store, for the restart that left them. Each
    /// is fetched with the key it was added with. Says how many it started.
    pub async fn resume_grabs(&self) -> Result<usize, StoreError> {
        let rows = self.inner.store.jobs_in(&[PhaseKind::Grabbing]).await?;
        for row in &rows {
            self.spawn(row.nzo_id.clone());
        }
        Ok(rows.len())
    }

    /// Whether what the store refused with `error` is to be asked of it again, which it is once
    /// this returns. A data directory that is full or away for a while must not leave the job
    /// grabbing with no task behind it; a job that is gone or moved, and a store that has stopped,
    /// end the task.
    async fn again(&self, id: &NzoId, error: StoreError) -> bool {
        match error {
            StoreError::Sqlite(_) | StoreError::Io(_) | StoreError::NotCommitted(_) => {
                tracing::warn!(%error, job = %id, "what came of an addurl job could not be kept; fusenet tries again");
                let wait = self.inner.policy.waits.first().copied().unwrap_or(1);
                tokio::time::sleep(Duration::from_secs(u64::from(wait.max(1)))).await;
                true
            }
            StoreError::JobMoved { .. } | StoreError::NoSuchJob(_) | StoreError::Closed => false,
            error => {
                tracing::warn!(%error, job = %id, "an addurl job could not be kept");
                false
            }
        }
    }

    /// Tries until the job is a waiting one or a failed one, or is gone.
    async fn run(&self, id: &NzoId) {
        let store = &self.inner.store;
        loop {
            let row = match store.job(id).await {
                Ok(Some(row)) => row,
                Ok(None) => return,
                Err(error) => {
                    if !self.again(id, error).await {
                        return;
                    }
                    continue;
                }
            };
            let Phase::Grabbing {
                url,
                attempts,
                next_try,
            } = &row.phase
            else {
                return;
            };
            let wait = next_try.secs().saturating_sub(Timestamp::now().secs());
            // One that is longer than any was written by a clock that was ahead.
            if let Ok(wait) = u64::try_from(wait)
                && (1..=LONGEST_WAIT).contains(&wait)
            {
                tokio::time::sleep(Duration::from_secs(wait)).await;
                continue;
            }
            let snap = self.inner.live.snapshot();
            match self.attempt(url.expose(), url.credential(), &snap).await {
                Try::Got(reply) => {
                    self.inner.live.note_grab(id, None);
                    return self.take(&row, &snap, reply).await;
                }
                Try::Fail(kind, message) => {
                    self.inner.live.note_grab(id, None);
                    return self.fail(&row, kind, message).await;
                }
                Try::Again(message, after) => {
                    self.inner
                        .live
                        .note_grab(id, Some(trouble(url.expose(), &message)));
                    let Some(&wait) = self.inner.policy.waits.get(*attempts as usize) else {
                        let message = format!("gave up after {} tries: {message}", attempts + 1);
                        return self.fail(&row, FailKind::FetchFailed, message).await;
                    };
                    let wait = after.map_or(u64::from(wait), |after| {
                        u64::from(wait).max(after.as_secs().min(LONGEST_RETRY_AFTER))
                    });
                    let due = Timestamp::now()
                        .secs()
                        .saturating_add(i64::try_from(wait).unwrap_or(i64::MAX));
                    while let Err(error) = store.fetch_again(id, Timestamp::from_secs(due)).await {
                        if !self.again(id, error).await {
                            return;
                        }
                    }
                }
            }
        }
    }

    /// One fetch of `url`, sorted into what the job does next.
    async fn attempt(&self, url: &str, credential: Credential, snap: &Snapshot) -> Try {
        let client = match self.inner.clients.get(credential, snap) {
            Ok(client) => client,
            Err(error) => return Try::Again(error.to_string(), None),
        };
        match client.get(url, BodyCap::Nzb).await {
            Ok(reply) if reply.status.is_success() => Try::Got(reply),
            Ok(reply) => {
                let message = format!("the server answered {}", reply.status);
                if retryable(reply.status) {
                    Try::Again(message, retry_after(&reply))
                } else {
                    Try::Fail(FailKind::FetchFailed, message)
                }
            }
            Err(Error::Refused(refusal)) => {
                Try::Fail(FailKind::AddressRefused, refusal.to_string())
            }
            Err(error @ (Error::BadUrl(_) | Error::TooLarge { .. } | Error::Decompress(_))) => {
                Try::Fail(FailKind::FetchFailed, error.to_string())
            }
            Err(error) => Try::Again(error.to_string(), None),
        }
    }

    /// The link answered: parse what it sent, and make the job a waiting one, or a failed one if
    /// the answer is no NZB.
    async fn take(&self, row: &JobRow, snap: &Snapshot, reply: Reply) {
        let Reply { headers, body, .. } = reply;
        let Some(parsed) = self.inner.parses.run(move || Intake::from_vec(body)).await else {
            return;
        };
        let intake = match parsed {
            Ok(intake) => intake,
            Err(error) => {
                let kind = match error {
                    IntakeError::Read(_) => FailKind::FetchFailed,
                    _ => FailKind::InvalidNzb,
                };
                return self.fail(row, kind, error.to_string()).await;
            }
        };
        let Phase::Grabbing { url, .. } = &row.phase else {
            return;
        };
        let content = JobId::from_nzb_bytes(&intake.bytes);
        let facts = intake.facts;
        let placeholder = grab_placeholder(&blank_url_keys(url.expose()));
        let from_header = headers
            .get(CONTENT_DISPOSITION)
            .and_then(|value| value.to_str().ok())
            .and_then(disposition_filename);
        let stem = from_header.as_deref().map(without_nzb_extension);
        let in_url = name_in_url(url.expose());
        let from_nzb = if row.name == placeholder {
            name_job(
                [stem, in_url.as_deref(), facts.title.as_deref()]
                    .into_iter()
                    .flatten(),
            )
        } else {
            None
        };
        let password = from_nzb.as_ref().and_then(|named| named.password.clone());
        let named = from_nzb.map_or_else(|| row.name.clone(), |named| named.name);
        let target = Target {
            output_dir: output_dir_of(&snap.settings, &snap.dirs.complete, &row.category),
            folder: folder_of(
                &named,
                facts.title.as_deref(),
                stem.or(in_url.as_deref()),
                content,
            ),
        };
        let (store, bytes) = (&self.inner.store, Arc::<[u8]>::from(intake.bytes));
        loop {
            let kept = match store.stage(Arc::clone(&bytes)).await {
                Ok(staged) => {
                    let fetch = Fetch {
                        nzb: staged,
                        name: named.clone(),
                        target: target.clone(),
                        bytes_total: facts.bytes_total,
                        files_total: facts.files_total,
                        password: password.clone(),
                        dupes: snap.settings.downloads.no_dupes,
                    };
                    store.fetched(&row.nzo_id, fetch).await
                }
                Err(error) => Err(error),
            };
            match kept {
                Ok(_) => return self.inner.wake.wake(),
                Err(error) => {
                    if !self.again(&row.nzo_id, error).await {
                        return;
                    }
                }
            }
        }
    }

    /// Ends the job as failed, its link kept for a retry. A job that was deleted or moved in the
    /// meantime is left as it is.
    async fn fail(&self, row: &JobRow, kind: FailKind, message: String) {
        let failure = Failure {
            kind,
            storage: None,
            finished: Timestamp::now(),
            report: Some(Report::failed(&row.source, &message, 0)),
            message,
        };
        while let Err(error) = self.inner.store.fail(&row.nzo_id, failure.clone()).await {
            if !self.again(&row.nzo_id, error).await {
                return;
            }
        }
    }
}

/// What a try that did not work comes to, as a sentence about the link's host: `message` is what
/// the outbound client said, which stays in the log.
fn trouble(url: &str, message: &str) -> String {
    let location = url
        .split_once("://")
        .map_or(url, |(_, rest)| rest)
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default();
    let host = location.rsplit_once('@').map_or(location, |(_, host)| host);
    let lower = message.to_ascii_lowercase();
    if lower.contains("connection refused") {
        format!("Could not reach {host} (nothing answers)")
    } else if lower.contains("dns") || lower.contains("lookup") || lower.contains("resolve") {
        format!("Could not reach {host} (the name does not resolve)")
    } else if lower.contains("timed out") {
        format!("Could not reach {host} (no answer in time)")
    } else if let Some(status) = lower.strip_prefix("the server answered ") {
        format!("{host} answered {status}")
    } else {
        format!("Could not reach {host}")
    }
}

/// Whether a status may be gone by the next try: a server that is down or slow, or that asks for
/// time. A 404 or 403 is the link's answer.
fn retryable(status: StatusCode) -> bool {
    status.is_server_error()
        || status == StatusCode::REQUEST_TIMEOUT
        || status == StatusCode::TOO_MANY_REQUESTS
}

/// The seconds a `Retry-After` header asks for. A date is not read.
fn retry_after(reply: &Reply) -> Option<Duration> {
    reply
        .headers
        .get(RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim()
        .parse()
        .ok()
        .map(Duration::from_secs)
}
