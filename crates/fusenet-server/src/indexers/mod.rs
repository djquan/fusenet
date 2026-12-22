//! The indexer client and what is built on it (the plan's "Indexers, presets and the Newznab
//! client"): the per-indexer Newznab feeds with the caps they re-serve, and the download proxy.
//!
//! ```text
//!   app ──► feed(id, request) ──► shape ──► cache ──► limits ──► outbound ──► classify
//!                │                                                               │
//!                │        releases upserted, key replaced by {{indexer_key}} ◄───┤
//!                ▼                                                               ▼
//!        RSS whose every link is /{id}/download?apikey=FEED&link=TOKEN     health, events
//!
//!   app ──► download(id, token) ──► MAC, key, release ──► nzb/ (24 h) or upstream ──► NZB
//! ```
//!
//! The pure rules are modules of their own (`token`, `scrub`, `classify`, `health`, `limits`,
//! `cache`, `upstream`, `ids`), and [`Indexers`] is the one value that holds the state they
//! work on: each indexer's health and counts, the response cache, the link secret and the two
//! outbound clients.

pub mod aggregate;
mod answer;
pub mod cache;
mod caps;
pub mod classify;
pub mod clock;
mod grab;
pub mod health;
pub mod ids;
pub mod limits;
mod overview;
pub mod presets;
mod run;
pub mod scrub;
mod search;
pub mod token;
pub mod upstream;

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub use answer::{Answer, Links, Who};
pub use caps::KeyTrial;
pub use clock::Clock;
pub use grab::DownloadCall;
pub use overview::{Overview, Standing, Stat};
pub use search::FeedCall;

use crate::add::Parses;
use crate::outbound::{BuildError, Outbound, Purpose};
use crate::settings::Live;
use crate::store::{MetaKey, Pruned, Store, StoreError};
use aggregate::Merged;
use cache::Cache;
use run::Runtime;
use search::Page;
use token::LinkSecret;

/// The shared response cache: 5 minutes and 8 MiB (HP11 and HP16).
const SEARCH_CACHE_BYTES: usize = 8 << 20;
const SEARCH_CACHE_SECS: i64 = 300;

/// The cache of merged searches: 10 minutes and 8 MiB (HP10 and HP16).
const AGGREGATE_CACHE_BYTES: usize = 8 << 20;
const AGGREGATE_CACHE_SECS: i64 = 600;

/// How often the upkeep task wakes: it prunes, and refreshes the caps that are a day old.
const UPKEEP_EVERY: Duration = Duration::from_secs(3600);

/// The first upkeep comes a minute after start, when the dispatcher has settled.
const UPKEEP_FIRST: Duration = Duration::from_secs(60);

/// Why the indexer client could not start.
#[derive(Debug, thiserror::Error)]
pub enum OpenError {
    /// The store would not give or take the link secret or the used ids.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// The system has no random numbers for a new link secret.
    #[error("cannot make a link secret: {0}")]
    Random(#[from] std::io::Error),
    /// The HTTP client could not be built.
    #[error(transparent)]
    Client(#[from] BuildError),
}

/// The indexer client. Cloning shares it.
#[derive(Clone)]
pub struct Indexers {
    inner: Arc<Inner>,
}

struct Inner {
    store: Store,
    live: Arc<Live>,
    clock: Clock,
    secret: LinkSecret,
    /// For an indexer with `allow_private = false`, and for one with it set. A `Purpose` is
    /// fixed when its client is built, so the two are built once.
    public: Outbound,
    private: Outbound,
    runtimes: Mutex<HashMap<u16, Runtime>>,
    pages: Mutex<Cache<Page>>,
    aggregates: Mutex<Cache<Merged>>,
    /// A slot for each release whose NZB is being obtained: a second grab of it waits for the
    /// first, so the indexer is asked once.
    obtaining: grab::Obtaining,
    parses: Parses,
    used: Mutex<BTreeSet<u16>>,
}

impl Indexers {
    /// Starts the client on the store and the live settings. The link secret is read from
    /// `meta.link_secret`, or made and stored the first time. The ids of the indexers the
    /// settings hold now are added to `meta.indexer_ids_used`.
    pub async fn open(store: Store, live: Arc<Live>, clock: Clock) -> Result<Self, OpenError> {
        let stored = store
            .meta(MetaKey::LinkSecret)
            .await?
            .and_then(|bytes| LinkSecret::from_bytes(&bytes));
        let secret = match stored {
            Some(secret) => secret,
            None => {
                let made = LinkSecret::generate()?;
                store
                    .set_meta(MetaKey::LinkSecret, made.as_bytes().to_vec())
                    .await?;
                made
            }
        };
        let redactor = live.redactor().clone();
        let this = Self {
            inner: Arc::new(Inner {
                public: Outbound::new(
                    Purpose::Indexer {
                        allow_private: false,
                    },
                    redactor.clone(),
                )?,
                private: Outbound::new(
                    Purpose::Indexer {
                        allow_private: true,
                    },
                    redactor,
                )?,
                store,
                live,
                clock,
                secret,
                runtimes: Mutex::default(),
                pages: Mutex::new(Cache::new(SEARCH_CACHE_BYTES, SEARCH_CACHE_SECS)),
                aggregates: Mutex::new(Cache::new(AGGREGATE_CACHE_BYTES, AGGREGATE_CACHE_SECS)),
                obtaining: Mutex::default(),
                parses: Parses::default(),
                used: Mutex::default(),
            }),
        };
        let used = this.inner.store.meta(MetaKey::IndexerIdsUsed).await?;
        *lock(&this.inner.used) = used.as_deref().map(ids::parse).unwrap_or_default();
        this.remember_ids().await;
        Ok(this)
    }

    /// The clock the client reads.
    pub fn clock(&self) -> &Clock {
        &self.inner.clock
    }

    /// Writes the ids of the indexers the settings hold to `meta.indexer_ids_used`, if any is
    /// new. Called at start and by the feeds, so an id is recorded the first time it is used at
    /// the latest.
    pub async fn remember_ids(&self) {
        let snapshot = self.inner.live.snapshot();
        let encoded = {
            let mut used = lock(&self.inner.used);
            let current = snapshot.settings.indexers.iter().map(|indexer| indexer.id);
            ids::remember(&mut used, current).then(|| ids::encode(&used))
        };
        if let Some(encoded) = encoded
            && let Err(error) = self
                .inner
                .store
                .set_meta(MetaKey::IndexerIdsUsed, encoded)
                .await
        {
            tracing::warn!(%error, "could not record the used indexer ids");
        }
    }

    /// How many bytes the response cache and the cache of merged searches hold now. Neither
    /// passes 8 MiB (HP16).
    pub fn cached_bytes(&self) -> CachedBytes {
        CachedBytes {
            responses: lock(&self.inner.pages).bytes(),
            searches: lock(&self.inner.aggregates).bytes(),
        }
    }

    /// The id a new indexer gets: the lowest one no indexer has ever had.
    pub fn next_free_id(&self) -> Option<fusenet_config::IndexerId> {
        ids::next_free(&lock(&self.inner.used))
    }

    /// The hourly prune of `nzb/`, releases, events, grabs and warnings, at the client's time. The
    /// caches forget what is too old to be served, which they do with each new answer too.
    pub async fn prune(&self) -> Result<Pruned, StoreError> {
        let now = self.inner.clock.now();
        lock(&self.inner.pages).expire(now.secs());
        lock(&self.inner.aggregates).expire(now.secs());
        self.inner.store.prune(now).await
    }

    /// The task that does what an hour at a time needs: the prune, and a fresh copy of every
    /// enabled indexer's caps once they are a day old. It runs until it is dropped.
    pub fn spawn_upkeep(&self) -> tokio::task::JoinHandle<()> {
        let this = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(UPKEEP_FIRST).await;
            loop {
                match this.prune().await {
                    Ok(pruned) if pruned != Pruned::default() => {
                        tracing::info!(
                            ?pruned,
                            "pruned old NZB files, releases, events, grabs and warnings"
                        );
                    }
                    Ok(_) => {}
                    Err(error) => tracing::warn!(%error, "the prune failed"),
                }
                this.remember_ids().await;
                this.refresh_caps().await;
                tokio::time::sleep(UPKEEP_EVERY).await;
            }
        })
    }
}

/// The bytes each cache of the client holds, as the caches count them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CachedBytes {
    /// The response cache: each indexer's pages, shared by every search.
    pub responses: usize,
    /// The cache of merged searches.
    pub searches: usize,
}

/// A std mutex, whose poisoning is not a reason to stop serving.
fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
