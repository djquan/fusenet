//! A cache that holds at most so many bytes and forgets what is old (HP11 and HP16 of
//! `docs/web-server/plan.md`): the shared response cache of the indexer client. When it is full,
//! the entry used longest ago goes first.

use std::collections::HashMap;
use std::sync::Arc;

use super::search::buffer;

struct Entry<V> {
    value: Arc<V>,
    bytes: usize,
    stored: i64,
    used: u64,
}

/// A bounded cache with a lifetime for each entry.
pub struct Cache<V> {
    limit: usize,
    ttl: i64,
    bytes: usize,
    tick: u64,
    entries: HashMap<String, Entry<V>>,
}

impl<V> Cache<V> {
    /// A cache of at most `limit` bytes whose entries live `ttl` seconds.
    pub fn new(limit: usize, ttl: i64) -> Self {
        Self {
            limit,
            ttl,
            bytes: 0,
            tick: 0,
            entries: HashMap::new(),
        }
    }

    /// The entry under `key` if it is there and younger than the lifetime at `now`. One of a time
    /// after `now` was put there by a clock that was ahead, and is gone too.
    pub fn get(&mut self, key: &str, now: i64) -> Option<Arc<V>> {
        let entry = self.entries.get_mut(key)?;
        if !is_young(entry.stored, self.ttl, now) {
            let gone = self.entries.remove(key)?;
            self.bytes -= gone.bytes;
            return None;
        }
        self.tick += 1;
        entry.used = self.tick;
        Some(Arc::clone(&entry.value))
    }

    /// Keeps `value`, which takes `bytes`, under `key`. The key and the entry count as well. An
    /// entry bigger than the whole cache is not kept. What is too old goes, and then whatever was
    /// used longest ago until the new entry fits.
    pub fn put(&mut self, key: String, value: V, bytes: usize, now: i64) -> Arc<V> {
        let value = Arc::new(value);
        let bytes = bytes + buffer(key.capacity()) + size_of::<(String, Entry<V>)>();
        self.expire(now);
        if let Some(old) = self.entries.remove(&key) {
            self.bytes -= old.bytes;
        }
        if bytes > self.limit {
            return value;
        }
        while self.bytes + bytes > self.limit {
            let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.used)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            if let Some(gone) = self.entries.remove(&oldest) {
                self.bytes -= gone.bytes;
            }
        }
        self.tick += 1;
        self.bytes += bytes;
        self.entries.insert(
            key,
            Entry {
                value: Arc::clone(&value),
                bytes,
                stored: now,
                used: self.tick,
            },
        );
        value
    }

    /// Drops the entries that [`get`](Self::get) would not give at `now`.
    pub fn expire(&mut self, now: i64) {
        let (ttl, bytes) = (self.ttl, &mut self.bytes);
        self.entries.retain(|_, entry| {
            let keep = is_young(entry.stored, ttl, now);
            if !keep {
                *bytes -= entry.bytes;
            }
            keep
        });
        if self.entries.is_empty() {
            self.entries = HashMap::new();
        }
    }

    /// The bytes the entries take.
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// How many entries there are.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether there are none.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Whether an entry stored at `stored` may be given at `now`. One of a time after `now` was put there
/// by a clock that was ahead, and may not.
fn is_young(stored: i64, ttl: i64, now: i64) -> bool {
    (0..ttl).contains(&now.saturating_sub(stored))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_counts_toward_the_bound_as_its_value_does() {
        let mut cache = Cache::new(1 << 20, 600);
        for n in 0..100 {
            cache.put(format!("{n}{}", "k".repeat(102_400)), (), 64, 0);
        }
        assert!(
            cache.len() <= 10,
            "{} keys of 100 KiB in a cache of 1 MiB",
            cache.len()
        );
        assert!(
            cache.bytes() >= cache.len() * 102_400,
            "{} bytes counted for {} keys of 100 KiB",
            cache.bytes(),
            cache.len()
        );
    }
}
