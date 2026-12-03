//! The sliding dictionary: a ring of already decoded bytes that matches copy from.

use std::collections::TryReserveError;
use std::io::{self, Write};

/// Room beyond the dictionary. Data waiting for a filter must stay in the ring until the
/// filter's range is complete, and the decoder only notices that between symbols, so up to one
/// more match arrives first. A match is at most 4100 bytes.
const SLACK: usize = 8 * 1024;

/// Matches and literal runs of up to this many bytes are copied as one block of this size.
pub(super) const SMALL_COPY: usize = 16;
/// Matches of up to this many bytes, at least [`SMALL_COPY`] back, are copied in blocks of
/// that size.
const MEDIUM_COPY: usize = 64;

/// The decoded history of one archive, or of one solid chain of entries.
///
/// Matches reach back at most `dictionary` bytes. The ring is [`SLACK`] bytes longer, and its
/// buffer only grows as far as the data needs: an entry of 100 KB in an archive with a 1 GiB
/// dictionary allocates 100 KB. Until the buffer reaches full size nothing wraps, so growing it
/// never moves history.
pub(super) struct Window {
    buf: Vec<u8>,
    dictionary: usize,
    /// Ring index where the next byte goes.
    pos: usize,
    /// Bytes decoded since the last reset, including entries before this one in a solid chain.
    total: u64,
}

impl Window {
    pub(super) fn new(dictionary: usize) -> Self {
        Self {
            buf: Vec::new(),
            dictionary,
            pos: 0,
            total: 0,
        }
    }

    /// Forgets all history and frees the ring.
    pub(super) fn reset(&mut self) {
        self.buf = Vec::new();
        self.pos = 0;
        self.total = 0;
    }

    /// Bytes decoded so far.
    pub(super) fn total(&self) -> u64 {
        self.total
    }

    /// Bytes of ring allocated, which is what the memory bound is about.
    #[cfg(test)]
    pub(super) fn allocated(&self) -> usize {
        self.buf.len()
    }

    /// Makes room for `extra` more bytes. The room comes zeroed from the allocator, which hands
    /// out a large buffer as pages nothing has touched, so room the data never reaches holds
    /// no memory: an entry that declares far more than it carries costs what it decodes. The
    /// ring at least doubles when it grows, so a solid chain of many small entries copies its
    /// history a few times rather than once per entry.
    pub(super) fn reserve(&mut self, extra: u64) -> Result<(), TryReserveError> {
        let full = self.dictionary.saturating_add(SLACK);
        let needed =
            usize::try_from(self.total.saturating_add(extra)).map_or(full, |n| n.min(full));
        let len = self.buf.len();
        // Once the history has wrapped the buffer is already full size.
        if needed > len && self.total <= len as u64 {
            let wanted = needed.max(len.saturating_mul(2)).min(full);
            // `vec!` aborts when the allocation fails; asking fallibly first makes that an error.
            Vec::<u8>::new().try_reserve_exact(wanted)?;
            let mut grown = vec![0u8; wanted];
            grown[..len].copy_from_slice(&self.buf);
            self.buf = grown;
            self.pos = self.total as usize;
        }
        Ok(())
    }

    /// The farthest back a match may reach.
    #[inline]
    pub(super) fn max_distance(&self) -> usize {
        usize::try_from(self.total).map_or(self.dictionary, |t| t.min(self.dictionary))
    }

    /// Appends the first `len` bytes of `data`, which may be up to [`SMALL_COPY`] bytes
    /// longer: a short run is copied as one block of that size when `data` holds it. The caller
    /// checks that `len` fits the room reserved.
    #[inline]
    pub(super) fn put(&mut self, data: &[u8], len: usize) {
        let n = self.buf.len();
        let dst = self.pos;
        if len <= SMALL_COPY
            && dst + SMALL_COPY <= n
            && let Some(block) = data.first_chunk::<SMALL_COPY>()
        {
            // As in `copy_match`, what lands past the run is not yet history.
            self.buf[dst..dst + SMALL_COPY].copy_from_slice(block);
            self.advance(len);
            return;
        }
        let mut data = &data[..len];
        while !data.is_empty() && n > 0 {
            let (now, later) = data.split_at(data.len().min(n - self.pos));
            self.buf[self.pos..self.pos + now.len()].copy_from_slice(now);
            self.advance(now.len());
            data = later;
        }
    }

    /// Appends `len` bytes copied from `dist` bytes back. `dist` may be smaller than `len`,
    /// which repeats the pattern. The caller checks `1 <= dist <= max_distance()` and that
    /// `len` fits the room reserved.
    pub(super) fn copy_match(&mut self, dist: usize, len: usize) {
        let n = self.buf.len();
        let dst = self.pos;
        if dist <= dst && dst + len <= n {
            let src = dst - dist;
            if len <= MEDIUM_COPY && dist >= SMALL_COPY && dst + len + SMALL_COPY <= n {
                // Most matches are short. Copying fixed blocks, which can run past the match,
                // is cheaper than a call to `memmove`; what they write beyond the match is not
                // yet history, or is older than any distance the dictionary allows. Each block
                // is read whole before it is written, so a distance of a block or more never
                // reads what this copy writes.
                let mut done = 0;
                while done < len {
                    let mut block = [0u8; SMALL_COPY];
                    block.copy_from_slice(&self.buf[src + done..src + done + SMALL_COPY]);
                    self.buf[dst + done..dst + done + SMALL_COPY].copy_from_slice(&block);
                    done += SMALL_COPY;
                }
            } else if dist >= len {
                self.buf.copy_within(src..src + len, dst);
            } else {
                // Each pass copies everything produced so far, so the pattern doubles.
                let mut copied = 0;
                while copied < len {
                    let chunk = (dist + copied).min(len - copied);
                    self.buf.copy_within(src..src + chunk, dst + copied);
                    copied += chunk;
                }
            }
        } else {
            // The source or the destination wraps. Copy in pieces that do not, and that end
            // before the destination starts, so none reads what it writes.
            let mut from = if dst >= dist {
                dst - dist
            } else {
                dst + n - dist
            };
            let mut to = dst;
            let mut left = len;
            while left > 0 {
                let chunk = left.min(n - from).min(n - to).min(dist);
                self.buf.copy_within(from..from + chunk, to);
                from = if from + chunk == n { 0 } else { from + chunk };
                to = if to + chunk == n { 0 } else { to + chunk };
                left -= chunk;
            }
        }
        self.advance(len);
    }

    /// Moves past `len` bytes just written. A write is far shorter than the ring, so it wraps
    /// at most once.
    #[inline]
    fn advance(&mut self, len: usize) {
        self.pos += len;
        if self.pos >= self.buf.len() {
            self.pos -= self.buf.len();
        }
        self.total += len as u64;
    }

    /// The two slices that hold the `len` bytes starting at absolute position `start`. They
    /// must still be in the ring.
    fn slices(&self, start: u64, len: usize) -> (&[u8], &[u8]) {
        let n = self.buf.len();
        if n == 0 {
            return (&[], &[]);
        }
        let from = (start % n as u64) as usize;
        let first = len.min(n - from);
        (&self.buf[from..from + first], &self.buf[..len - first])
    }

    pub(super) fn write_to(&self, start: u64, len: usize, out: &mut dyn Write) -> io::Result<()> {
        let (a, b) = self.slices(start, len);
        out.write_all(a)?;
        out.write_all(b)
    }

    pub(super) fn read_into(&self, start: u64, len: usize, dst: &mut Vec<u8>) {
        let (a, b) = self.slices(start, len);
        dst.extend_from_slice(a);
        dst.extend_from_slice(b);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A trivially correct window: every byte ever written, copies one byte at a time.
    struct Model(Vec<u8>);

    impl Model {
        fn put(&mut self, b: u8) {
            self.0.push(b);
        }
        fn copy(&mut self, dist: usize, len: usize) {
            for _ in 0..len {
                let b = self.0[self.0.len() - dist];
                self.0.push(b);
            }
        }
    }

    fn xorshift(state: &mut u64) -> u64 {
        *state ^= *state << 13;
        *state ^= *state >> 7;
        *state ^= *state << 17;
        *state
    }

    /// Runs random puts and copies through both, across several ring wraps, and compares
    /// every flushed range with the model.
    fn run(limit: usize, seed: u64) {
        let mut rng = seed;
        let total = limit * 5 + 123;
        let mut w = Window::new(limit);
        w.reserve(total as u64).unwrap();
        let mut m = Model(Vec::new());
        let mut flushed = 0usize;
        while m.0.len() < total {
            let room = total - m.0.len();
            let roll = xorshift(&mut rng) % 10;
            if roll < 4 || w.max_distance() == 0 {
                let b = xorshift(&mut rng) as u8;
                w.put(&[b], 1);
                m.put(b);
            } else {
                let dist_cap = w.max_distance();
                let dist = 1
                    + (xorshift(&mut rng) as usize)
                        % dist_cap.min(if roll < 7 { 8 } else { limit });
                let len = (1 + (xorshift(&mut rng) as usize) % 300).min(room);
                w.copy_match(dist, len);
                m.copy(dist, len);
            }
            if m.0.len() - flushed > limit / 2 {
                let mut got = Vec::new();
                w.read_into(flushed as u64, m.0.len() - flushed, &mut got);
                assert_eq!(got, m.0[flushed..], "limit {limit} seed {seed}");
                flushed = m.0.len();
            }
        }
        assert_eq!(w.total(), total as u64);
    }

    #[test]
    fn matches_the_model_across_wraps() {
        for seed in 1..40 {
            run(1000, seed);
            run(4096, seed);
            run(777, seed);
        }
    }

    #[test]
    fn single_byte_pattern_repeats() {
        let mut w = Window::new(16);
        w.reserve(100).unwrap();
        w.put(&[7], 1);
        w.copy_match(1, 9);
        let mut out = Vec::new();
        w.read_into(0, 10, &mut out);
        assert_eq!(out, [7; 10]);
    }

    #[test]
    fn the_farthest_legal_distance_is_the_whole_ring() {
        let mut w = Window::new(16);
        w.reserve(100_000).unwrap();
        for i in 0..16u8 {
            w.put(&[i], 1);
        }
        assert_eq!(w.max_distance(), 16);
        w.copy_match(16, 4);
        let mut out = Vec::new();
        w.read_into(16, 4, &mut out);
        assert_eq!(out, [0, 1, 2, 3]);
        // The dictionary, not the longer ring, bounds the distance.
        for _ in 0..100 {
            w.put(&[9], 1);
        }
        assert_eq!(w.max_distance(), 16);
    }

    #[test]
    fn grows_without_losing_history_until_it_reaches_the_limit() {
        let mut w = Window::new(1 << 20);
        w.reserve(10).unwrap();
        for i in 0..10u8 {
            w.put(&[i], 1);
        }
        w.reserve(1000).unwrap();
        w.copy_match(10, 30);
        let mut out = Vec::new();
        w.read_into(0, 40, &mut out);
        let want: Vec<u8> = (0..40).map(|i| (i % 10) as u8).collect();
        assert_eq!(out, want);
        assert_eq!(w.max_distance(), 40);
    }

    #[test]
    fn a_solid_chain_of_small_entries_regrows_the_ring_a_few_times_not_once_per_entry() {
        let mut w = Window::new(64 << 20);
        let entry = [7u8; 4096];
        let mut sizes = Vec::new();
        for _ in 0..16_384 {
            w.reserve(entry.len() as u64).unwrap();
            for chunk in entry.chunks(SMALL_COPY) {
                w.put(chunk, chunk.len());
            }
            if sizes.last() != Some(&w.allocated()) {
                sizes.push(w.allocated());
            }
        }
        assert!(
            sizes.len() <= 16,
            "the ring was regrown {} times",
            sizes.len()
        );
        assert!(w.allocated() <= 2 * (64 << 20), "{}", w.allocated());
    }

    #[test]
    fn reset_forgets_history() {
        let mut w = Window::new(64);
        w.reserve(64).unwrap();
        w.put(&[1], 1);
        w.reset();
        assert_eq!(w.total(), 0);
        assert_eq!(w.max_distance(), 0);
    }

    #[test]
    fn write_to_joins_a_wrapped_range() {
        let mut w = Window::new(8);
        w.reserve(100_000).unwrap();
        let ring = 8 + SLACK;
        for i in 0..ring as u64 + 4 {
            w.put(&[i as u8], 1);
        }
        let mut out = Vec::new();
        w.write_to(ring as u64 - 2, 6, &mut out).unwrap();
        let want: Vec<u8> = (ring as u64 - 2..ring as u64 + 4)
            .map(|i| i as u8)
            .collect();
        assert_eq!(out, want);
    }
}
