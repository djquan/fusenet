//! Indexer ids are 1 to 999 and never reused (HP7 and the URL dispatch of
//! `docs/web-server/plan.md`): Sonarr keeps an indexer's caps for 7 days under its URL, and a
//! link in a pending release names its indexer, so a new indexer must never answer to an old
//! one's number. `meta.indexer_ids_used` is the set of every id the data directory has ever seen.

use std::collections::BTreeSet;

use fusenet_config::IndexerId;

/// The ids a stored value holds: a JSON list of numbers. Anything else is the empty set, and the
/// next write puts the ids in the settings back.
pub fn parse(stored: &[u8]) -> BTreeSet<u16> {
    serde_json::from_slice::<Vec<u16>>(stored)
        .unwrap_or_default()
        .into_iter()
        .filter(|id| IndexerId::new(*id).is_some())
        .collect()
}

/// The set as it is stored.
pub fn encode(used: &BTreeSet<u16>) -> Vec<u8> {
    serde_json::to_vec(&used.iter().collect::<Vec<_>>()).unwrap_or_default()
}

/// Adds `current` to `used`, and says whether that changed it.
pub fn remember(used: &mut BTreeSet<u16>, current: impl IntoIterator<Item = IndexerId>) -> bool {
    let before = used.len();
    used.extend(current.into_iter().map(IndexerId::get));
    used.len() != before
}

/// The lowest id that was never used by any indexer, or `None` when all 999 were.
pub fn next_free(used: &BTreeSet<u16>) -> Option<IndexerId> {
    (1..=IndexerId::MAX)
        .find(|id| !used.contains(id))
        .and_then(IndexerId::new)
}
