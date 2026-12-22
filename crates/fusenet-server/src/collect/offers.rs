//! What the indexers list, as a watcher chooses from it.

use std::collections::HashMap;

use fusenet_tv::choose::Offer;

use crate::domain::Timestamp;
use crate::indexers::aggregate::Post;
use crate::settings::Snapshot;

/// How long a release that was grabbed is taken: a release that the names of two shows, or of two
/// movies, both fit is never grabbed again for the other while the feeds still list it.
const TAKEN_FOR_SECS: i64 = 14 * 86_400;

/// Since when a release that was grabbed is taken at `now`.
pub fn taken_since(now: Timestamp) -> Timestamp {
    Timestamp::from_secs(now.secs() - TAKEN_FOR_SECS)
}

/// How long a release its indexer did not have is not asked for again. It costs one of the
/// indexer's grabs each time, and a feed may list it for days.
pub const GONE_FOR_SECS: i64 = 86_400;

/// The releases that their indexers did not have, by row, each with when it was asked for.
pub type Gone = HashMap<i64, Timestamp>;

/// Whether any indexer is on, to be asked.
pub fn has_indexer(snapshot: &Snapshot) -> bool {
    let mut indexers = snapshot.settings.indexers.iter();
    indexers.any(|indexer| indexer.enabled)
}

/// The posts as `choose` reads them, one offer for each, in the same order. A post is blocked
/// when `is_blocked` says so of the title of any of its copies.
pub fn offers<'a>(
    posts: impl IntoIterator<Item = &'a Post>,
    is_blocked: impl Fn(&str) -> bool,
) -> Vec<Offer> {
    posts
        .into_iter()
        .map(|post| {
            let best = post.best();
            Offer {
                indexer: best.indexer,
                priority: best.priority,
                guid: best.item.guid.clone(),
                title: best.item.title.clone(),
                size: best.item.size.unwrap_or(0),
                posted: best.item.posted,
                tvdb: best.item.ids.tvdb,
                tvmaze: best.item.ids.tvmaze,
                tmdb: best.item.ids.tmdb,
                imdb: best.item.ids.imdb,
                blocked: post.copies().any(|copy| is_blocked(&copy.item.title)),
            }
        })
        .collect()
}
