//! The fold of one post that two indexers list (HP10, step 2), by NZBHydra2's rule: the same
//! title, the same poster and group where both are known, posted within two hours and sized
//! within one percent. Only copies on different indexers fold: an indexer's own listings are its
//! releases. The copy kept is the one from the indexer with the best priority, then the newest.

use std::collections::{HashMap, HashSet};

use super::Entry;

/// How far apart two copies of one post may be dated, in seconds.
const SAME_POST_SECS: i64 = 2 * 3600;

/// A title as the fold compares it: its letters and digits, in lower case. `Show.S01E01-GRP` and
/// `show s01e01 grp` are one title.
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

/// The order a copy is kept in: the best priority, then the newest, then the lower indexer
/// number and guid, so that the same releases always fold the same way.
fn preference(a: &Entry, b: &Entry) -> std::cmp::Ordering {
    a.priority
        .cmp(&b.priority)
        .then_with(|| b.date().cmp(&a.date()))
        .then_with(|| a.indexer.cmp(&b.indexer))
        .then_with(|| a.item.guid.cmp(&b.item.guid))
}

/// The entries of `ready` that stay. Each is taken in order of preference and kept unless it
/// repeats a guid its indexer listed before, or is the same post as something `committed` (what
/// has been served and so cannot change) or something kept before it. A better copy that comes
/// after a worse one was served is folded into the one served.
pub fn fold(committed: &[Entry], mut ready: Vec<Entry>) -> Vec<Entry> {
    ready.sort_by(preference);
    let guids: HashSet<(u16, &str)> = committed
        .iter()
        .map(|entry| (entry.indexer, entry.item.guid.as_str()))
        .collect();
    let mut served: HashMap<&str, Vec<&Entry>> = HashMap::new();
    for entry in committed {
        served.entry(entry.title.as_str()).or_default().push(entry);
    }
    let mut kept: Vec<Entry> = Vec::new();
    let mut titles: HashMap<String, Vec<usize>> = HashMap::new();
    let mut seen: HashSet<(u16, String)> = HashSet::new();
    for entry in ready {
        if guids.contains(&(entry.indexer, entry.item.guid.as_str()))
            || !seen.insert((entry.indexer, entry.item.guid.clone()))
        {
            continue;
        }
        let same_as_served = served
            .get(entry.title.as_str())
            .is_some_and(|others| others.iter().any(|other| same_post(&entry, other)));
        let same_as_kept = titles
            .get(&entry.title)
            .is_some_and(|at| at.iter().any(|&index| same_post(&entry, &kept[index])));
        if same_as_served || same_as_kept {
            continue;
        }
        titles
            .entry(entry.title.clone())
            .or_default()
            .push(kept.len());
        kept.push(entry);
    }
    kept
}
