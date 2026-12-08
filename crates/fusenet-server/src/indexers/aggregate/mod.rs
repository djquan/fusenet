//! The aggregate feed (HP10 of `docs/web-server/plan.md`): one search over every enabled
//! indexer, for `/newznab/api`, `/api?t=` and `GET /api/v1/search`.
//!
//! ```text
//!   request ──► route ──► one request per indexer that can answer it (RSS reaches them all)
//!                              │
//!             each indexer is a Lane: its next page, and whether the last one was full
//!                              ▼
//!   Merged: pool ──► group the same post on several indexers ──► committed, newest first
//!                          │                                           │
//!                          └── horizon: only what no unfetched         └──► slice(offset, limit)
//!                              page can precede is committed
//! ```
//!
//! The rules are modules of their own and need no socket: [`route`] says what an indexer is
//! asked, [`group()`] groups the copies of a post that several indexers list into a [`Post`],
//! [`Merged`] keeps the order and the horizon, and [`union_caps`] writes the caps. `find.rs` is
//! the part that fetches, and `feed.rs` writes what an app reads: the best copy of each post.

mod caps;
mod feed;
mod find;
mod group;
mod merge;
mod route;

use std::sync::Arc;

use fusenet_newznab::Item;

pub use caps::union_caps;
pub use feed::AggregateCall;
pub(super) use find::PAGE;
pub use find::{Found, Scope, Search, Searched};
pub use group::{Post, group, normalized, same_post};
pub use merge::{Lane, MAX_FETCHED, MAX_PAGES, Merged};
pub use route::route;

/// A release as the aggregate holds it: the scrubbed item, the indexer that listed it and the id
/// of its `release` row, which a link's token names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The indexer that listed it.
    pub indexer: u16,
    /// That indexer's priority, 1 to 50. A lower number is better.
    pub priority: u8,
    /// The `release` row.
    pub release: i64,
    /// The release, with the indexer's key out of every field and no download URL. It is the
    /// one the indexer's page in the response cache holds, not a copy.
    pub item: Arc<Item>,
    title: String,
}

impl Entry {
    /// An entry for `item`.
    pub fn new(indexer: u16, priority: u8, release: i64, item: impl Into<Arc<Item>>) -> Self {
        let item = item.into();
        let title = normalized(&item.title);
        Self {
            indexer,
            priority,
            release,
            item,
            title,
        }
    }

    /// When it was posted, 0 for a release that has no date, which puts it last.
    pub fn date(&self) -> i64 {
        self.item.posted.unwrap_or(0)
    }

    /// About how many bytes it takes, for the cache's bound. The release is counted whole,
    /// though the response cache may hold it too: a merged search keeps it after the page goes.
    pub fn bytes(&self) -> usize {
        size_of::<Self>()
            + super::search::item_bytes(&self.item)
            + super::search::buffer(self.title.capacity())
    }
}
