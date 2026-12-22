//! What the indexers list, as a watcher chooses from it.

use std::collections::{HashMap, HashSet};

use fusenet_tv::choose::Offer;

use crate::domain::Timestamp;
use crate::indexers::aggregate::Post;
use crate::release::{GrabError, Refused};
use crate::settings::Snapshot;
use crate::store::ReleaseRow;

/// How long a release that was grabbed is taken: a release that the names of two shows, or of two
/// movies, both fit is never grabbed again for the other while the feeds still list it.
const TAKEN_FOR_SECS: i64 = 14 * 86_400;

/// Since when a release that was grabbed is taken at `now`.
pub fn taken_since(now: Timestamp) -> Timestamp {
    Timestamp::from_secs(now.secs() - TAKEN_FOR_SECS)
}

/// How long a release its indexer did not have is not asked for again. It costs one of the
/// indexer's grabs each time, and a feed may list it for days.
const GONE_FOR_SECS: i64 = 86_400;

/// How many releases one step of a search, or one read of the feeds, asks an indexer for in vain.
/// After that its releases are left out: one that is slow to say that it has nothing of what it lists
/// would hold up every search after. A search goes on in the next step ([`Misses::goes_on`]).
const MISSES: usize = 10;

/// How many releases the searches that go on ask an indexer for in vain in a day, all together.
const FURTHER_A_DAY: usize = 100;

/// What a watcher keeps from one step to the next of what it asked the indexers for in vain.
#[derive(Debug, Default)]
pub struct Gone {
    /// The releases that their indexers did not have, by row, each with when it was asked for.
    releases: HashMap<i64, Timestamp>,
    /// How many of its releases the searches that went on asked each indexer for in vain, and since
    /// when.
    further: HashMap<u16, (Timestamp, usize)>,
}

impl Gone {
    /// Forgets what is a day old.
    pub fn forget(&mut self, now: Timestamp) {
        let is_kept = |at: &Timestamp| at.secs() + GONE_FOR_SECS > now.secs();
        self.releases.retain(|_, asked| is_kept(asked));
        self.further.retain(|_, (since, _)| is_kept(since));
    }

    fn is_spent(&self, indexer: u16) -> bool {
        let further = self.further.get(&indexer);
        further.is_some_and(|(_, asked)| *asked >= FURTHER_A_DAY)
    }
}

/// What one search, or one read of the feeds, asked the indexers for in vain.
#[derive(Debug, Default)]
pub struct Misses {
    /// What it asked each indexer for in this step.
    asked: HashMap<u16, Asked>,
    /// The releases that it found gone, in the steps before too.
    gone: HashSet<i64>,
    /// Whether it goes on from an earlier step.
    is_further: bool,
}

#[derive(Debug, Default)]
struct Asked {
    in_vain: usize,
    /// Whether one of them is gone, and so is not asked for again when the search goes on.
    found_gone: bool,
    /// Whether a release was left out after [`MISSES`].
    left: bool,
}

impl Misses {
    fn is_gone(&self, gone: &Gone, release: i64) -> bool {
        self.gone.contains(&release) || gone.releases.contains_key(&release)
    }

    /// Whether no indexer has the release of `post` any more.
    pub fn lack(&self, gone: &Gone, post: &Post) -> bool {
        post.copies().all(|copy| self.is_gone(gone, copy.release))
    }

    /// Whether `indexer` is asked for `release` in this step.
    pub fn may_ask(&mut self, gone: &Gone, indexer: u16, release: i64) -> bool {
        if self.is_gone(gone, release) || (self.is_further && gone.is_spent(indexer)) {
            return false;
        }
        let asked = self.asked.entry(indexer).or_default();
        asked.left |= asked.in_vain >= MISSES;
        !asked.left
    }

    /// Notes that no job was made of `copies`, for `error`.
    pub fn note(
        &mut self,
        gone: &mut Gone,
        copies: &[ReleaseRow],
        error: &GrabError,
        now: Timestamp,
    ) {
        let sources = match error {
            GrabError::Failed(Refused::Sources(sources)) => sources.as_slice(),
            _ => &[],
        };
        for (at, copy) in copies.iter().enumerate() {
            let asked = self.asked.entry(copy.indexer_id).or_default();
            asked.in_vain += 1;
            if self.is_further {
                gone.further.entry(copy.indexer_id).or_insert((now, 0)).1 += 1;
            }
            let source = sources.get(at);
            if source.is_some_and(|source| source.failure.release_is_gone()) {
                asked.found_gone = true;
                self.gone.insert(copy.id);
                gone.releases.insert(copy.id, now);
            }
        }
    }

    /// Whether the search goes on in the next step: an indexer has more that this one left out, and
    /// the next gets further, since some of what it asked for is gone. An indexer that failed each
    /// time would be asked for the same again.
    pub fn goes_on(&self) -> bool {
        let mut asked = self.asked.values();
        asked.any(|asked| asked.left && asked.found_gone)
    }

    /// What the next step of the search begins with.
    pub fn next_step(&mut self) -> Self {
        Self {
            asked: HashMap::new(),
            is_further: self.is_further || self.goes_on(),
            gone: std::mem::take(&mut self.gone),
        }
    }
}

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

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: Timestamp = Timestamp::from_secs(1_000);

    /// Asks the indexer 3 for `releases`, each of which fails, and says how many it was asked for.
    fn ask(misses: &mut Misses, gone: &mut Gone, releases: std::ops::Range<i64>) -> usize {
        let asked = releases.filter(|&id| {
            let may = misses.may_ask(gone, 3, id);
            if may {
                let copy = ReleaseRow {
                    id,
                    indexer_id: 3,
                    guid: String::new(),
                    title: String::new(),
                    upstream_url: String::new(),
                    content: None,
                    content_at: None,
                    size: None,
                    posted: None,
                    category: None,
                    info_url: None,
                    indexer_url: None,
                };
                misses.note(gone, &[copy], &GrabError::Unknown, NOW);
            }
            may
        });
        asked.count()
    }

    /// It would be asked for the same ten again, in every step and for ever.
    #[test]
    fn a_search_does_not_go_on_at_an_indexer_that_fails_and_has_nothing_gone() {
        let (mut misses, mut gone) = (Misses::default(), Gone::default());
        assert_eq!(ask(&mut misses, &mut gone, 0..30), MISSES);
        assert!(!misses.goes_on());
        assert_eq!(ask(&mut misses.next_step(), &mut gone, 0..30), MISSES);
    }
}
