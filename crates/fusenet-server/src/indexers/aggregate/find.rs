//! The part of the aggregate that asks the indexers: a lane for each indexer that can answer,
//! the first page of every lane at once, and then, for as long as the answer needs more, the
//! next page of the lane that holds the horizon back (HP10, steps 1, 5 and 6). Each page goes
//! through the same checks as a per-indexer feed: its backoff, its query limit, the response
//! cache, the key kept out of what is stored.

use std::sync::Arc;

use fusenet_config::Indexer;
use fusenet_newznab::{ApiError, Request, code};
use futures_util::future::join_all;

use super::{Entry, Lane, Merged, Post, route};
use crate::indexers::answer::Who;
use crate::indexers::classify::{Failure, Why};
use crate::indexers::run::View;
use crate::indexers::{Indexers, lock, upstream};
use crate::settings::Snapshot;

/// How many releases an answer holds at most, and so how many an indexer is asked for at once
/// (HP16: one upstream page of 100 per indexer at a time).
pub(in crate::indexers) const PAGE: u32 = 100;

/// Which indexers a search may ask.
#[derive(Debug, Clone, Copy)]
pub enum Scope<'a> {
    /// Every enabled indexer.
    All,
    /// These indexers, if they are enabled.
    Only(&'a [u16]),
}

impl Scope<'_> {
    fn allows(self, id: u16) -> bool {
        match self {
            Self::All => true,
            Self::Only(ids) => ids.contains(&id),
        }
    }
}

/// What a search is made of.
pub struct Search<'a> {
    /// The settings the request is judged by.
    pub snap: &'a Snapshot,
    /// What the app asked, with its `offset` and `limit`, which are over the merged releases.
    pub request: &'a Request,
    /// The indexers it may reach.
    pub scope: Scope<'a>,
    /// Who asked.
    pub who: &'a Who,
}

/// What a search found: one page of the merged releases.
#[derive(Debug)]
pub struct Found {
    /// The releases of the page, newest first: each with every copy the indexers listed.
    pub posts: Vec<Post>,
    /// How many releases come before it.
    pub offset: u32,
    /// How many releases can be served in all, as far as the indexers have been read.
    pub total: u32,
    /// Whether the indexers have been read to their end, so that `total` is every release they
    /// list for the search (as far as the bounds on a search allow).
    pub complete: bool,
}

impl Found {
    /// Whether the next slice can have releases. Even when the search is complete,
    /// the cache may already hold pages beyond this one.
    pub(crate) fn has_more(&self) -> bool {
        let shown = u32::try_from(self.posts.len()).unwrap_or(u32::MAX);
        shown > 0 && (!self.complete || self.offset.saturating_add(shown) < self.total)
    }

    /// The copy of each release that is served as the release: what the feeds and
    /// `/api/v1/search` list.
    pub fn bests(&self) -> impl Iterator<Item = &Entry> {
        self.posts.iter().map(Post::best)
    }
}

/// What a search made of each indexer it asked: the page, and the failures of the indexers that
/// gave nothing, which the UI names one by one.
#[derive(Debug)]
pub struct Searched {
    /// The page, or the first failure when no indexer gave anything.
    pub found: Result<Found, Failure>,
    /// The indexers that failed, by number, in the order they failed. Empty for an answer that came
    /// from the cache, which holds only searches that no indexer failed.
    pub failed: Vec<(u16, Failure)>,
}

/// The page of `merged` that starts at `offset`.
fn found(merged: &Merged, offset: usize, limit: usize) -> Found {
    Found {
        posts: merged.slice(offset, limit).to_vec(),
        offset: u32::try_from(offset).unwrap_or(u32::MAX),
        total: u32::try_from(merged.len()).unwrap_or(u32::MAX),
        complete: merged.complete(),
    }
}

/// The pairs that make two searches the same search: not their page. Each indexer asked is in it
/// with its priority and where its requests go, so a search after an indexer moved asks it again.
fn request_key(search: &Search<'_>, indexers: &[(&Indexer, Option<&str>)]) -> String {
    let mut pairs = search.request.to_pairs();
    pairs.retain(|(name, _)| !matches!(*name, "offset" | "limit"));
    let which: Vec<String> = indexers
        .iter()
        .map(|(cfg, _)| format!("{}.{}@{}", cfg.id.get(), cfg.priority, upstream::place(cfg)))
        .collect();
    upstream::keyed("aggregate", &pairs, &which.join(","))
}

impl Indexers {
    /// The enabled indexers of `scope`, best priority first.
    pub(super) fn candidates<'s>(
        snap: &'s Snapshot,
        scope: Scope<'_>,
    ) -> Vec<(&'s Indexer, Option<&'s str>)> {
        let mut candidates: Vec<_> = snap
            .settings
            .indexers
            .iter()
            .filter(|cfg| cfg.enabled && scope.allows(cfg.id.get()))
            .filter_map(|cfg| snap.indexer(cfg.id.get()))
            .collect();
        candidates.sort_by_key(|(cfg, _)| (cfg.priority, cfg.id.get()));
        candidates
    }

    /// Searches every indexer of the scope that can answer, and gives one page of what they have
    /// merged. An indexer that fails is left out of the answer; the search fails only when no
    /// indexer that was asked gave anything, with the first failure.
    pub async fn find(&self, search: Search<'_>) -> Result<Found, Failure> {
        self.search(search).await.found
    }

    /// [`find`](Self::find), and which indexer failed with what.
    pub async fn search(&self, search: Search<'_>) -> Searched {
        let request = search.request;
        let offset = usize::try_from(request.offset.unwrap_or(0)).unwrap_or(usize::MAX);
        let limit = usize::try_from(
            request
                .limit
                .filter(|limit| *limit > 0)
                .map_or(PAGE, |limit| limit.min(PAGE)),
        )
        .unwrap_or(100);
        self.search_slice(search, offset, limit).await
    }

    /// The newest `count` releases of the search, in one answer and not in pages of
    /// [`PAGE`]: what a page that sorts its own way sorts. The request's `offset` and `limit`
    /// are not read. The merged order is final (see [`Merged`]), so the first `count` releases
    /// are the same ones whatever else was read before or is read after, which makes the set a
    /// sort covers the same on every page of it. A search with fewer releases gives them all,
    /// and [`Found::complete`] says so.
    pub async fn search_newest(&self, search: Search<'_>, count: usize) -> Searched {
        self.search_slice(search, 0, count).await
    }

    async fn search_slice(&self, search: Search<'_>, offset: usize, limit: usize) -> Searched {
        self.remember_ids().await;
        let wanted = offset.saturating_add(limit);
        let candidates = Self::candidates(search.snap, search.scope);
        let key = request_key(&search, &candidates);
        let now = self.now().secs();
        let cached = lock(&self.inner.aggregates).get(&key, now);
        let mut failures: Vec<(u16, Failure)> = Vec::new();
        let mut merged = match cached {
            Some(merged) if merged.next_fetch(wanted).is_empty() => {
                return Searched {
                    found: Ok(found(&merged, offset, limit)),
                    failed: Vec::new(),
                };
            }
            Some(merged) => (*merged).clone(),
            None => {
                let (lanes, failed) = self.lanes(&search, &candidates).await;
                failures = failed;
                Merged::new(lanes)
            }
        };
        loop {
            let next = merged.next_fetch(wanted);
            if next.is_empty() {
                break;
            }
            let asks: Vec<(u16, Request)> = next
                .iter()
                .filter_map(|id| merged.lanes().iter().find(|lane| lane.indexer() == *id))
                .map(|lane| (lane.indexer(), lane.next_request()))
                .collect();
            let pages = join_all(
                asks.iter()
                    .map(|(id, request)| self.lane_page(search.snap, *id, request, search.who)),
            )
            .await;
            for ((id, _), page) in asks.iter().zip(pages) {
                match page {
                    Ok((entries, in_document)) => merged.add_page(*id, entries, in_document),
                    Err(failure) => {
                        failures.push((*id, failure));
                        merged.fail(*id);
                    }
                }
            }
        }
        // A later request can fail after the indexer supplied part of this page.
        if merged.len() <= offset && merged.lanes().iter().all(Lane::failed) && !failures.is_empty()
        {
            let first = failures[0].1.clone();
            return Searched {
                found: Err(first),
                failed: failures,
            };
        }
        let found = found(&merged, offset, limit);
        if failures.is_empty() {
            let bytes = merged.bytes();
            lock(&self.inner.aggregates).put(key, merged, bytes, now);
        }
        Searched {
            found: Ok(found),
            failed: failures,
        }
    }

    /// A lane for each indexer that has caps and can answer the request, and the failure of each
    /// that could not give caps.
    async fn lanes(
        &self,
        search: &Search<'_>,
        candidates: &[(&Indexer, Option<&str>)],
    ) -> (Vec<Lane>, Vec<(u16, Failure)>) {
        let looked = join_all(candidates.iter().map(|&(cfg, key)| async move {
            let view = View { cfg, key };
            self.ready(&view).await;
            (cfg, self.caps(&view, search.who).await)
        }))
        .await;
        let mut lanes = Vec::new();
        let mut failures = Vec::new();
        for (cfg, caps) in looked {
            match caps {
                Ok(entry) => {
                    if let Some(routed) = route(search.request, &entry.caps) {
                        let size = entry.caps.limits.max.clamp(1, PAGE);
                        lanes.push(Lane::new(cfg.id.get(), cfg.priority, routed, size));
                    }
                }
                Err(failure) => failures.push((cfg.id.get(), failure)),
            }
        }
        (lanes, failures)
    }

    /// One page of one indexer: its releases as entries, and how many items its document held.
    async fn lane_page(
        &self,
        snap: &Snapshot,
        id: u16,
        request: &Request,
        who: &Who,
    ) -> Result<(Vec<Entry>, usize), Failure> {
        let Some((cfg, key)) = snap.indexer(id).filter(|(cfg, _)| cfg.enabled) else {
            return Err(Failure {
                status: 503,
                error: ApiError::new(code::API_DISABLED, "The indexer is disabled"),
                retry_after: None,
                why: Why::Off,
            });
        };
        let view = View { cfg, key };
        self.ready(&view).await;
        let page = self.page(&view, request, who).await?;
        let entries = page
            .items
            .iter()
            .map(|(item, release)| Entry::new(id, cfg.priority, *release, Arc::clone(item)))
            .collect();
        Ok((entries, page.in_document))
    }
}
