//! The grouping of one post that several indexers list (HP10, step 2), by NZBHydra2's rule: the
//! same title, the same poster and group where both are known, posted within two hours and
//! sized within one percent. Only copies on different indexers are the same post: an indexer's
//! own listings are its releases.
//!
//! The copies of a post are kept, not discarded: a [`Post`] is the copy that is served, from the
//! indexer with the best priority and then the newest, and the other copies in the same order.
//! The Newznab feed serves each post's best copy and the Search page shows the others.

use std::collections::{HashMap, HashSet};

use super::Entry;

/// How far apart two copies of one post may be dated, in seconds.
const SAME_POST_SECS: i64 = 2 * 3600;

/// A title as the grouping compares it: its letters and digits, in lower case. `Show.S01E01-GRP`
/// and `show s01e01 grp` are one title.
pub fn normalized(title: &str) -> String {
    title
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Whether `a` and `b` are the same post listed by two indexers. A date or a size that one side
/// does not give proves nothing, so it is no match; a poster or a group that one side does not
/// give does not count against it.
pub fn same_post(a: &Entry, b: &Entry) -> bool {
    a.indexer != b.indexer
        && !a.title.is_empty()
        && a.title == b.title
        && within_two_hours(a.item.posted, b.item.posted)
        && within_one_percent(a.item.size, b.item.size)
        && agree(a.item.poster.as_deref(), b.item.poster.as_deref())
        && agree(a.item.group.as_deref(), b.item.group.as_deref())
}

fn within_two_hours(a: Option<i64>, b: Option<i64>) -> bool {
    matches!((a, b), (Some(a), Some(b)) if a.abs_diff(b) <= SAME_POST_SECS.unsigned_abs())
}

fn within_one_percent(a: Option<u64>, b: Option<u64>) -> bool {
    let (Some(a), Some(b)) = (a, b) else {
        return false;
    };
    let (small, large) = (a.min(b), a.max(b));
    large > 0 && u128::from(large - small) * 100 <= u128::from(large)
}

fn agree(a: Option<&str>, b: Option<&str>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a.trim().to_lowercase() == b.trim().to_lowercase(),
        _ => true,
    }
}

/// The order copies are preferred in: the best priority, then the newest, then the lower
/// indexer number and guid, so that the same releases always group the same way.
fn preference(a: &Entry, b: &Entry) -> std::cmp::Ordering {
    a.priority
        .cmp(&b.priority)
        .then_with(|| b.date().cmp(&a.date()))
        .then_with(|| a.indexer.cmp(&b.indexer))
        .then_with(|| a.item.guid.cmp(&b.item.guid))
}

/// One post and every copy of it that the indexers listed: the copy that is served, and the
/// others, which are the same post as that copy by [`same_post`] and follow it in order of
/// preference. A post may hold two copies from one indexer, when that indexer listed it twice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Post {
    best: Entry,
    others: Vec<Entry>,
}

impl Post {
    /// A post that only `best` is known of.
    pub fn new(best: Entry) -> Self {
        Self {
            best,
            others: Vec::new(),
        }
    }

    /// The copy that is served: the best of the copies there were when the post was first
    /// served. It never changes after, though a better copy may come later.
    pub fn best(&self) -> &Entry {
        &self.best
    }

    /// The other copies, in order of preference.
    pub fn others(&self) -> &[Entry] {
        &self.others
    }

    /// Every copy: the best, then the others.
    pub fn copies(&self) -> impl Iterator<Item = &Entry> {
        std::iter::once(&self.best).chain(&self.others)
    }

    /// The title two posts are compared by: letters and digits, in lower case.
    pub fn title(&self) -> &str {
        &self.best.title
    }

    /// A copy that came after the post was served, kept among the others in order of
    /// preference, after any that ties with it.
    fn join(&mut self, entry: Entry) {
        let at = self
            .others
            .partition_point(|other| preference(other, &entry).is_le());
        self.others.insert(at, entry);
    }
}

/// Groups `ready` into posts. Each entry is taken in order of preference and is dropped if it
/// repeats a guid its indexer listed before, in `ready` or among the copies of `served`. It
/// joins the first post of `served` whose best copy it is the same post as, else the first post
/// of `ready` made before it whose best copy it is the same post as, else it starts a post of
/// its own.
///
/// What was served stays as it was: an entry that joins a served post is added to its others,
/// and the post's best copy is not replaced by a better one. The posts that are new are
/// returned, in order of their best copies' preference.
pub fn group(served: &mut [Post], mut ready: Vec<Entry>) -> Vec<Post> {
    ready.sort_by(preference);
    let (joins, fresh) = place(served, ready);
    for (at, entry) in joins {
        served[at].join(entry);
    }
    fresh
}

/// Where each entry of `ready`, which is in order of preference, goes: the entries that join a
/// served post, with that post's place in `served`, and the posts that are new.
fn place(served: &[Post], ready: Vec<Entry>) -> (Vec<(usize, Entry)>, Vec<Post>) {
    let listed: HashSet<(u16, &str)> = served
        .iter()
        .flat_map(Post::copies)
        .map(|entry| (entry.indexer, entry.item.guid.as_str()))
        .collect();
    let mut served_by_title: HashMap<&str, Vec<usize>> = HashMap::new();
    for (at, post) in served.iter().enumerate() {
        served_by_title.entry(post.title()).or_default().push(at);
    }
    let mut joins: Vec<(usize, Entry)> = Vec::new();
    let mut fresh: Vec<Post> = Vec::new();
    let mut fresh_by_title: HashMap<String, Vec<usize>> = HashMap::new();
    let mut seen: HashSet<(u16, String)> = HashSet::new();
    for entry in ready {
        if listed.contains(&(entry.indexer, entry.item.guid.as_str()))
            || !seen.insert((entry.indexer, entry.item.guid.clone()))
        {
            continue;
        }
        let of_served = served_by_title
            .get(entry.title.as_str())
            .and_then(|at| at.iter().find(|&&at| same_post(&entry, &served[at].best)));
        if let Some(&at) = of_served {
            joins.push((at, entry));
            continue;
        }
        let of_fresh = fresh_by_title
            .get(&entry.title)
            .and_then(|at| at.iter().find(|&&at| same_post(&entry, &fresh[at].best)));
        if let Some(&at) = of_fresh {
            fresh[at].others.push(entry);
            continue;
        }
        fresh_by_title
            .entry(entry.title.clone())
            .or_default()
            .push(fresh.len());
        fresh.push(Post::new(entry));
    }
    (joins, fresh)
}
