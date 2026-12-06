//! The machinery under every call to an indexer: the state each one keeps (health, counts, caps),
//! the checks before a request, the request itself, and what the answer does to the state.

use std::sync::Arc;
use std::time::{Duration, Instant};

use fusenet_config::Indexer;
use fusenet_newznab::{ApiError, ApiLimits, Caps, ReadError};
use sha2::{Digest, Sha256};

use super::classify::{Failure, Verdict, classify};
use super::health::{Blocked, Health, UNTIL_EDITED};
use super::limits::Counter;
use super::{Indexers, lock};
use crate::domain::Timestamp;
use crate::outbound::{BodyCap, Error, Reply};
use crate::store::EventKind;

/// An indexer's caps, as parsed, and when they were fetched.
#[derive(Debug)]
pub(super) struct CapsEntry {
    pub caps: Caps,
    pub fetched: i64,
}

/// What is kept in memory of one indexer.
#[derive(Default)]
pub(super) struct Runtime {
    /// What the indexer's settings were when this was filled: an edit changes it.
    fingerprint: [u8; 32],
    loaded: bool,
    pub health: Health,
    pub queries: Counter,
    pub grabs: Counter,
    pub caps: Option<Arc<CapsEntry>>,
    /// Held while a page is asked of the indexer, read and cached: one at a time (HP16).
    /// tokio's mutex is fair, so the searches waiting for it are served in turn.
    pub page_slot: Arc<tokio::sync::Mutex<()>>,
}

/// An indexer's settings and its key.
#[derive(Clone, Copy)]
pub(super) struct View<'a> {
    pub cfg: &'a Indexer,
    pub key: Option<&'a str>,
}

impl View<'_> {
    pub fn id(&self) -> u16 {
        self.cfg.id.get()
    }

    /// A digest of what a request to the indexer is made of. Not the key itself.
    fn fingerprint(&self) -> [u8; 32] {
        let mut digest = Sha256::new();
        for part in [
            self.cfg.url.as_str(),
            &self.cfg.api_path,
            self.key.unwrap_or(""),
            &self.cfg.additional_parameters,
            if self.cfg.allow_private {
                "private"
            } else {
                "public"
            },
        ] {
            digest.update(part.len().to_le_bytes());
            digest.update(part.as_bytes());
        }
        digest.finalize().into()
    }
}

/// Which of an indexer's limits a request counts against.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Counted {
    Nothing,
    Query,
    Grab,
}

/// Why a request has no answer.
pub(super) enum Fault {
    /// The address is one this indexer may not reach (HP12).
    Refused(String),
    /// A transport error, a timeout, or a body over its cap.
    Failed(String),
}

/// What a request got back, and how long it took.
pub(super) struct Fetched {
    pub reply: Result<Reply, Fault>,
    pub millis: u64,
}

/// An answer that is no good, as the app is told and as the events say.
pub(super) struct Judged {
    pub verdict: Verdict,
    pub failure: Failure,
    pub text: String,
}

impl Indexers {
    pub(super) fn now(&self) -> Timestamp {
        self.inner.clock.now()
    }

    /// Runs `f` on the indexer's memory, which is made empty the first time.
    pub(super) fn with<R>(&self, id: u16, f: impl FnOnce(&mut Runtime) -> R) -> R {
        f(lock(&self.inner.runtimes).entry(id).or_default())
    }

    /// Fills the indexer's memory from the store the first time, and empties what an edit of its
    /// address or key makes stale. A restart lifts a hold for a refused key, because it cannot
    /// tell whether the key was changed while the server was stopped; the next refusal sets it
    /// again.
    pub(super) async fn ready(&self, view: &View<'_>) {
        let print = view.fingerprint();
        let first = self.with(view.id(), |runtime| {
            if !runtime.loaded {
                runtime.fingerprint = print;
                return true;
            }
            if runtime.fingerprint != print {
                runtime.fingerprint = print;
                runtime.health.reset();
                runtime.caps = None;
            }
            false
        });
        if !first {
            return;
        }
        let now = self.now().secs();
        let since = now - 86_400;
        let state = self.inner.store.indexer_state(view.id()).await;
        let queries = self
            .inner
            .store
            .event_times(view.id(), &[EventKind::Query, EventKind::Rss], since)
            .await;
        let grabs = self
            .inner
            .store
            .event_times(view.id(), &[EventKind::Grab], since)
            .await;
        let state = state.unwrap_or_else(|error| {
            tracing::warn!(%error, "could not read an indexer's stored state");
            None
        });
        self.with(view.id(), |runtime| {
            if runtime.loaded {
                return;
            }
            runtime.loaded = true;
            runtime.queries = Counter::load(queries.unwrap_or_default());
            runtime.grabs = Counter::load(grabs.unwrap_or_default());
            if let Some(state) = state {
                runtime.health = Health {
                    failures: state.failures,
                    disabled_until: state.disabled_until.filter(|until| *until != UNTIL_EDITED),
                    last_error: state.last_error,
                };
                runtime.caps = state
                    .caps
                    .zip(state.caps_fetched)
                    .and_then(|(raw, fetched)| {
                        let caps = fusenet_newznab::read_caps(&raw).ok()?;
                        Some(Arc::new(CapsEntry { caps, fetched }))
                    });
            }
        });
    }

    /// Whether the indexer may be asked at all now: not while a backoff, a limit it reported or
    /// a refused key holds it.
    pub(super) fn blocked(&self, view: &View<'_>) -> Result<(), Failure> {
        let now = self.now().secs();
        match self.with(view.id(), |runtime| runtime.health.blocked(now)) {
            None => Ok(()),
            Some(Blocked::Auth) => Err(Failure::of(Verdict::Auth, None)),
            Some(Blocked::Until(until)) => Err(Failure::of(
                Verdict::Limit {
                    retry_after: Some(u64::try_from(until - now).unwrap_or(1).max(1)),
                },
                None,
            )),
        }
    }

    /// Takes one request out of the indexer's limit, or says how long until there is room. The
    /// request is counted now, so a burst cannot all pass the check before any is counted.
    pub(super) fn reserve(&self, view: &View<'_>, counted: Counted) -> Result<(), Failure> {
        let now = self.now().secs();
        let unit = view.cfg.limits_unit;
        self.with(view.id(), |runtime| {
            let (counter, limit) = match counted {
                Counted::Nothing => return Ok(()),
                Counted::Query => (&mut runtime.queries, view.cfg.query_limit),
                Counted::Grab => (&mut runtime.grabs, view.cfg.grab_limit),
            };
            counter.check(limit, now, unit).map_err(|wait| {
                Failure::of(
                    Verdict::Limit {
                        retry_after: Some(wait),
                    },
                    None,
                )
            })?;
            counter.record(now);
            Ok(())
        })
    }

    /// Makes the request through the client that matches the indexer's `allow_private`, with
    /// `timeout` for the whole of it.
    pub(super) async fn fetch(
        &self,
        view: &View<'_>,
        url: &str,
        cap: BodyCap,
        timeout: Duration,
    ) -> Fetched {
        let client = if view.cfg.allow_private {
            &self.inner.private
        } else {
            &self.inner.public
        };
        let started = Instant::now();
        let reply = match tokio::time::timeout(timeout, client.get(url, cap)).await {
            Ok(Ok(reply)) => Ok(reply),
            Ok(Err(error @ Error::Refused(_))) => Err(Fault::Refused(error.to_string())),
            Ok(Err(error)) => Err(Fault::Failed(error.to_string())),
            Err(_) => Err(Fault::Failed("no answer in time".to_owned())),
        };
        Fetched {
            reply,
            millis: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        }
    }

    /// Reads what came back: `read` makes a value of the body, and the status, `Retry-After`
    /// and any error document say whether it is one.
    pub(super) fn judge<T>(
        &self,
        fetched: &Fetched,
        read: impl FnOnce(&[u8]) -> Result<T, ReadError>,
    ) -> Result<T, Judged> {
        let reply = match &fetched.reply {
            Ok(reply) => reply,
            Err(Fault::Refused(text)) => {
                let text = self.shown(text);
                return Err(Judged {
                    verdict: Verdict::Rejected,
                    failure: Failure {
                        status: 502,
                        error: ApiError::new(fusenet_newznab::code::UNKNOWN, text.clone()),
                        retry_after: None,
                    },
                    text,
                });
            }
            Err(Fault::Failed(text)) => {
                return Err(Judged {
                    verdict: Verdict::Unavailable,
                    failure: Failure::of(Verdict::Unavailable, None),
                    text: self.shown(text),
                });
            }
        };
        let parsed = read(&reply.body);
        let status = reply.status.as_u16();
        let wait = reply
            .headers
            .get("retry-after")
            .and_then(|value| value.to_str().ok());
        let verdict = classify(status, wait, self.now().secs(), parsed.as_ref().map(|_| ()));
        match (verdict, parsed) {
            (Verdict::Ok, Ok(value)) => Ok(value),
            (verdict, parsed) => {
                // What the indexer says goes on to the app, so its key comes out of it first.
                let upstream = match parsed {
                    Err(ReadError::Api(error)) => {
                        Some(ApiError::new(error.code, self.shown(&error.description)))
                    }
                    _ => None,
                };
                let text = match &upstream {
                    Some(error) => format!("error {}: {}", error.code, error.description),
                    None => format!("HTTP {status}"),
                };
                Err(Judged {
                    verdict,
                    failure: Failure::of(verdict, upstream.as_ref()),
                    text: self.shown(&text),
                })
            }
        }
    }

    /// Text that may reach a row or an app: no key in it, and no longer than 200 characters.
    pub(super) fn shown(&self, text: &str) -> String {
        self.inner
            .live
            .redactor()
            .redact(text)
            .chars()
            .take(200)
            .collect()
    }

    /// What an answer does to the indexer's health, and what `apilimits` it sent does to its
    /// counts. A change of health is kept in the store.
    pub(super) async fn settle(
        &self,
        view: &View<'_>,
        verdict: Verdict,
        error: &str,
        limits: Option<&ApiLimits>,
    ) {
        let now = self.now().secs();
        let (changed, health) = self.with(view.id(), |runtime| {
            let changed = match verdict {
                Verdict::Ok => runtime.health.success(),
                other => runtime.health.failure(other, now, error),
            };
            if let Some(limits) = limits {
                if let (Some(current), Some(max)) = (limits.api_current, limits.api_max) {
                    runtime.queries.report(current, max, limits.api_oldest, now);
                }
                if let (Some(current), Some(max)) = (limits.grab_current, limits.grab_max) {
                    runtime.grabs.report(current, max, limits.grab_oldest, now);
                }
            }
            (changed, runtime.health.clone())
        });
        if !changed && limits.is_none() {
            return;
        }
        let apilimits = limits.map(|limits| {
            serde_json::json!({
                "apicurrent": limits.api_current,
                "apimax": limits.api_max,
                "grabcurrent": limits.grab_current,
                "grabmax": limits.grab_max,
            })
            .to_string()
        });
        if let Err(error) = self
            .inner
            .store
            .save_health(
                view.id(),
                health.failures,
                health.disabled_until,
                health.last_error,
                apilimits,
            )
            .await
        {
            tracing::warn!(%error, "could not keep an indexer's health");
        }
    }
}
