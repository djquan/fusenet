//! The order and the horizon of the aggregate (HP10, steps 3 to 5).
//!
//! Each indexer is a [`Lane`]: the request it is sent, the page it gives next, and whether its
//! last page was full. A full page means older releases may follow, so nothing older than that
//! page's oldest date can be put in order yet. The **horizon** is the newest of those dates over
//! the lanes that may have more. A release is served only when it is at or above the horizon,
//! because then nothing that is still to be fetched is newer than it: the pages of the answer
//! never repeat and never skip, whatever the indexers' date ranges, and their dates never rise.
//!
//! What is served is final. [`Merged`] keeps it apart from what has been fetched and not yet
//! served, and a release that arrives later follows what was served and never replaces or
//! precedes it, so a page that was read once reads the same again. A later copy of something
//! that was served joins its [`Post`] and is not a release of its own, and the copy that was
//! served stays its best. A later release that has the very date of the horizon comes after the
//! ones already served, which may put it after a release that sorts later: the order of
//! releases that share a second is the order they were served in, and it can differ between two
//! searches.

use std::cmp::Ordering;

use fusenet_newznab::Request;

use super::{Entry, Post, group};
use crate::indexers::search::buffer;

/// The most pages one indexer gives one search, as Sonarr reads at most 30.
pub const MAX_PAGES: u32 = 30;

/// The most releases one search holds before it stops asking for more (HP16).
pub const MAX_FETCHED: usize = 3000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// No page yet: this indexer may have anything.
    Fresh,
    /// The last page was full.
    More,
    /// The last page was short, the indexer failed, or a cap ended it.
    Done,
}

/// One indexer in a search.
#[derive(Debug, Clone)]
pub struct Lane {
    indexer: u16,
    priority: u8,
    request: Request,
    page_size: u32,
    next_offset: u32,
    pages: u32,
    phase: Phase,
    oldest: Option<i64>,
    failed: bool,
}

impl Lane {
    /// A lane that sends `request` to `indexer` in pages of `page_size` releases.
    pub fn new(indexer: u16, priority: u8, request: Request, page_size: u32) -> Self {
        Self {
            indexer,
            priority,
            request,
            page_size: page_size.max(1),
            next_offset: 0,
            pages: 0,
            phase: Phase::Fresh,
            oldest: None,
            failed: false,
        }
    }

    /// The indexer's number.
    pub fn indexer(&self) -> u16 {
        self.indexer
    }

    /// The indexer's priority, 1 to 50.
    pub fn priority(&self) -> u8 {
        self.priority
    }

    /// Whether the indexer failed, so what it gave is all it will give.
    pub fn failed(&self) -> bool {
        self.failed
    }

    /// The request for the page this lane gives next.
    pub fn next_request(&self) -> Request {
        let mut request = self.request.clone();
        request.offset = Some(self.next_offset);
        request.limit = Some(self.page_size);
        request
    }

    /// About how many bytes it takes: itself and the text of its request.
    fn bytes(&self) -> usize {
        size_of::<Self>()
            + self
                .request
                .to_pairs()
                .iter()
                .map(|(_, value)| buffer(value.len()))
                .sum::<usize>()
    }

    fn take(&mut self, entries: &[Entry], in_document: usize) {
        self.pages += 1;
        self.next_offset = self
            .next_offset
            .saturating_add(u32::try_from(in_document).unwrap_or(u32::MAX));
        let here = entries.iter().filter_map(|entry| entry.item.posted).min();
        self.oldest = match (self.oldest, here) {
            (Some(known), Some(here)) => Some(known.min(here)),
            (known, here) => known.or(here),
        };
        let full = in_document >= usize::try_from(self.page_size).unwrap_or(usize::MAX);
        self.phase = if full && self.oldest.is_some() && self.pages < MAX_PAGES {
            Phase::More
        } else {
            Phase::Done
        };
    }
}

/// The releases of a search, in order, as far as the order is known.
#[derive(Debug, Clone)]
pub struct Merged {
    lanes: Vec<Lane>,
    /// Fetched and not yet served: each is at or below the horizon.
    pool: Vec<Entry>,
    /// Served, newest first. It only grows at its end, and a post in it only gains copies.
    committed: Vec<Post>,
    fetched: usize,
}

impl Merged {
    /// A search over `lanes`, which have given nothing yet.
    pub fn new(lanes: Vec<Lane>) -> Self {
        Self {
            lanes,
            pool: Vec::new(),
            committed: Vec::new(),
            fetched: 0,
        }
    }

    /// The lanes, in the order given.
    pub fn lanes(&self) -> &[Lane] {
        &self.lanes
    }

    /// Takes the page `indexer` gave: its usable releases, and how many items its document held,
    /// which is what says whether the page was full.
    pub fn add_page(&mut self, indexer: u16, entries: Vec<Entry>, in_document: usize) {
        let Some(lane) = self.lanes.iter_mut().find(|lane| lane.indexer == indexer) else {
            return;
        };
        lane.take(&entries, in_document);
        self.fetched += entries.len();
        self.pool.extend(entries);
        if self.fetched >= MAX_FETCHED {
            // First pages are fetched together. Keep their places until all of
            // them arrive, even when an earlier answer has filled the budget.
            for lane in &mut self.lanes {
                if lane.phase == Phase::More {
                    lane.phase = Phase::Done;
                }
            }
        }
        self.settle();
    }

    /// `indexer` gave no page: what it gave before stays, and it is not asked again.
    pub fn fail(&mut self, indexer: u16) {
        if let Some(lane) = self.lanes.iter_mut().find(|lane| lane.indexer == indexer) {
            lane.phase = Phase::Done;
            lane.failed = true;
        }
        self.settle();
    }

    /// The date that releases must reach to be served: `None` when no indexer may have
    /// anything older than what has been fetched.
    pub fn horizon(&self) -> Option<i64> {
        self.lanes
            .iter()
            .filter_map(|lane| match lane.phase {
                Phase::Fresh => Some(i64::MAX),
                Phase::More => lane.oldest,
                Phase::Done => None,
            })
            .max()
    }

    /// Whether no indexer may have anything more: every lane has given its last page or failed,
    /// so what can be served is every release found.
    pub fn complete(&self) -> bool {
        self.horizon().is_none()
    }

    /// The indexers to ask next so that `wanted` releases can be served: every one that has
    /// given nothing yet, or else the one whose page sets the horizon, because only a deeper
    /// page of that indexer lowers it. Empty when `wanted` can be served or nothing is left.
    pub fn next_fetch(&self, wanted: usize) -> Vec<u16> {
        let fresh: Vec<u16> = self
            .lanes
            .iter()
            .filter(|lane| lane.phase == Phase::Fresh)
            .map(Lane::indexer)
            .collect();
        if !fresh.is_empty() || self.committed.len() >= wanted {
            return fresh;
        }
        self.lanes
            .iter()
            .filter(|lane| lane.phase == Phase::More)
            .max_by(|a, b| {
                a.oldest
                    .cmp(&b.oldest)
                    .then_with(|| b.indexer.cmp(&a.indexer))
            })
            .map(|lane| vec![lane.indexer])
            .unwrap_or_default()
    }

    /// How many releases can be served.
    pub fn len(&self) -> usize {
        self.committed.len()
    }

    /// Whether none can.
    pub fn is_empty(&self) -> bool {
        self.committed.is_empty()
    }

    /// Up to `limit` releases that can be served, from the `offset`th.
    pub fn slice(&self, offset: usize, limit: usize) -> &[Post] {
        let rest = self.committed.get(offset..).unwrap_or(&[]);
        &rest[..rest.len().min(limit)]
    }

    /// About how many bytes it takes, for the cache's bound.
    pub fn bytes(&self) -> usize {
        let held: usize = self
            .committed
            .iter()
            .flat_map(Post::copies)
            .chain(&self.pool)
            .map(Entry::bytes)
            .sum();
        held + self.lanes.iter().map(Lane::bytes).sum::<usize>() + 64
    }

    /// Serves what the horizon allows: the fetched releases newer than it, grouped with what
    /// was served and each other, in order.
    fn settle(&mut self) {
        if self.lanes.iter().any(|lane| lane.phase == Phase::Fresh) {
            return;
        }
        let horizon = self.horizon();
        let (ready, waiting): (Vec<Entry>, Vec<Entry>) = std::mem::take(&mut self.pool)
            .into_iter()
            .partition(|entry| horizon.is_none_or(|horizon| entry.item.posted >= Some(horizon)));
        self.pool = waiting;
        let mut posts = group(&mut self.committed, ready);
        posts.sort_by(order);
        self.committed.extend(posts);
    }
}

/// Newest first by the best copy; one date, the better priority, then the lower indexer number
/// and guid, so a date that two indexers share is ordered the same on every page.
fn order(a: &Post, b: &Post) -> Ordering {
    let (a, b) = (a.best(), b.best());
    b.item
        .posted
        .cmp(&a.item.posted)
        .then_with(|| a.priority.cmp(&b.priority))
        .then_with(|| a.indexer.cmp(&b.indexer))
        .then_with(|| a.item.guid.cmp(&b.item.guid))
}
