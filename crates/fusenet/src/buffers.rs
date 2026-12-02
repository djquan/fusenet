//! Fixed-size buffers for decoded articles, recycled so a download allocates a few and no more.
//!
//! The scheduler task owns the [`BufferPool`]. A buffer leaves it with an assignment, travels
//! to a connection, then to a writer, and comes back in the writer's report. The pool hands out
//! at most `limit` buffers at a time, which is how memory stays flat: when the disk is slower
//! than the network the pool runs dry and the scheduler stops giving connections work.

use crate::report::BufferStats;

/// The smallest buffer. Smaller articles share a class so the pool has few of them.
pub(crate) const MIN_BUFFER: usize = 64 * 1024;

/// The largest decoded article the engine accepts (PLAN 7.4).
pub(crate) const MAX_BUFFER: usize = 16 * 1024 * 1024;

const CLASSES: usize = (MAX_BUFFER / MIN_BUFFER).trailing_zeros() as usize + 1;

/// The buffer size an article of up to `len` decoded bytes needs: the next power of two, within
/// [`MIN_BUFFER`] and [`MAX_BUFFER`].
pub(crate) fn class_size(len: usize) -> usize {
    len.clamp(MIN_BUFFER, MAX_BUFFER).next_power_of_two()
}

fn class_index(size: usize) -> usize {
    (size / MIN_BUFFER).trailing_zeros() as usize
}

/// A zero-initialised buffer whose length is a class size.
#[derive(Debug)]
pub(crate) struct Buffer(Box<[u8]>);

impl Buffer {
    /// Allocates a buffer for articles of up to `len` bytes. The zeroing is lazy, so pages
    /// nothing writes to cost no memory.
    pub(crate) fn allocate(len: usize) -> Self {
        Self(vec![0; class_size(len)].into_boxed_slice())
    }

    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }

    pub(crate) fn as_mut_slice(&mut self) -> &mut [u8] {
        &mut self.0
    }

    pub(crate) fn as_slice(&self) -> &[u8] {
        &self.0
    }
}

#[derive(Debug)]
pub(crate) struct BufferPool {
    free: [Vec<Buffer>; CLASSES],
    limit: usize,
    /// The largest buffer `take` has lent. A bigger one coming back was made by a connection
    /// for an article that outgrew its buffer; keeping it would only fill the free lists with
    /// buffers nobody asks for.
    largest_lent: usize,
    in_use: usize,
    peak_in_use: usize,
    allocated: u32,
    allocated_bytes: u64,
}

impl BufferPool {
    /// A pool that lends at most `limit` buffers at once.
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            free: std::array::from_fn(|_| Vec::new()),
            limit,
            largest_lent: 0,
            in_use: 0,
            peak_in_use: 0,
            allocated: 0,
            allocated_bytes: 0,
        }
    }

    /// A buffer for articles of up to `len` bytes, or `None` while `limit` are out.
    pub(crate) fn take(&mut self, len: usize) -> Option<Buffer> {
        if self.in_use >= self.limit {
            return None;
        }
        let size = class_size(len);
        self.largest_lent = self.largest_lent.max(size);
        let recycled = self.free.get_mut(class_index(size)).and_then(Vec::pop);
        let buffer = recycled.unwrap_or_else(|| {
            self.allocated += 1;
            self.allocated_bytes += size as u64;
            Buffer::allocate(size)
        });
        self.in_use += 1;
        self.peak_in_use = self.peak_in_use.max(self.in_use);
        Some(buffer)
    }

    /// Takes a buffer back. It may be larger than any lent: a connection swaps in a bigger one
    /// for an article that outgrew its NZB size, and that one is freed instead of kept.
    pub(crate) fn put(&mut self, buffer: Buffer) {
        self.in_use = self.in_use.saturating_sub(1);
        if buffer.len() > self.largest_lent {
            return;
        }
        if let Some(list) = self.free.get_mut(class_index(buffer.len())) {
            list.push(buffer);
        }
    }

    /// Whether [`take`](Self::take) can lend another buffer.
    pub(crate) fn has_room(&self) -> bool {
        self.in_use < self.limit
    }

    /// Buffers lent and not yet returned.
    #[cfg(test)]
    pub(crate) fn in_use(&self) -> usize {
        self.in_use
    }

    pub(crate) fn stats(&self) -> BufferStats {
        BufferStats {
            allocated: self.allocated,
            allocated_bytes: self.allocated_bytes,
            peak_in_use: u32::try_from(self.peak_in_use).unwrap_or(u32::MAX),
            limit: u32::try_from(self.limit).unwrap_or(u32::MAX),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_round_up_to_a_power_of_two_within_the_bounds() {
        assert_eq!(class_size(0), MIN_BUFFER);
        assert_eq!(class_size(1), MIN_BUFFER);
        assert_eq!(class_size(MIN_BUFFER), MIN_BUFFER);
        assert_eq!(class_size(MIN_BUFFER + 1), 2 * MIN_BUFFER);
        assert_eq!(class_size(716_800), 1024 * 1024);
        assert_eq!(class_size(1024 * 1024 + 1), 2 * 1024 * 1024);
        assert_eq!(class_size(MAX_BUFFER), MAX_BUFFER);
        assert_eq!(class_size(MAX_BUFFER + 1), MAX_BUFFER);
        assert_eq!(class_size(usize::MAX), MAX_BUFFER);
    }

    #[test]
    fn there_is_one_class_per_power_of_two() {
        assert_eq!(CLASSES, 9);
        assert_eq!(class_index(MIN_BUFFER), 0);
        assert_eq!(class_index(MAX_BUFFER), CLASSES - 1);
    }

    #[test]
    fn a_returned_buffer_is_lent_again_instead_of_allocating() {
        let mut pool = BufferPool::new(4);
        let first = pool.take(700_000).unwrap();
        assert_eq!(first.len(), 1024 * 1024);
        pool.put(first);
        for _ in 0..100 {
            let again = pool.take(600_000).unwrap();
            pool.put(again);
        }
        assert_eq!(pool.stats().allocated, 1);
        assert_eq!(pool.stats().allocated_bytes, 1024 * 1024);
    }

    #[test]
    fn classes_do_not_share_buffers() {
        let mut pool = BufferPool::new(4);
        let small = pool.take(100).unwrap();
        pool.put(small);
        let big = pool.take(2_000_000).unwrap();
        assert_eq!(big.len(), 2 * 1024 * 1024);
        assert_eq!(pool.stats().allocated, 2);
    }

    #[test]
    fn the_pool_lends_nothing_past_its_limit_until_one_comes_back() {
        let mut pool = BufferPool::new(2);
        let a = pool.take(1).unwrap();
        let b = pool.take(1).unwrap();
        assert!(pool.take(1).is_none());
        assert_eq!(pool.in_use(), 2);
        pool.put(a);
        let c = pool.take(1).unwrap();
        assert!(pool.take(1).is_none());
        pool.put(b);
        pool.put(c);
        assert_eq!(pool.in_use(), 0);
        let stats = pool.stats();
        assert_eq!((stats.peak_in_use, stats.limit, stats.allocated), (2, 2, 2));
    }

    #[test]
    fn a_larger_buffer_may_replace_the_one_lent_and_is_freed_not_kept() {
        let mut pool = BufferPool::new(1);
        let lent = pool.take(10).unwrap();
        drop(lent);
        pool.put(Buffer::allocate(4 * 1024 * 1024));
        assert_eq!(pool.in_use(), 0);
        let next = pool.take(10).unwrap();
        assert_eq!(
            next.len(),
            MIN_BUFFER,
            "the big buffer was not kept to be lent for a small article"
        );
        assert_eq!(pool.stats().allocated, 2);
        pool.put(next);
        let again = pool.take(10).unwrap();
        assert_eq!(pool.stats().allocated, 2, "the small one is reused");
        pool.put(again);
    }

    #[test]
    fn a_buffer_of_a_class_that_was_lent_is_kept_even_if_a_smaller_one_was_lent_later() {
        let mut pool = BufferPool::new(2);
        let big = pool.take(2_000_000).unwrap();
        let small = pool.take(10).unwrap();
        pool.put(big);
        pool.put(small);
        let big_again = pool.take(2_000_000).unwrap();
        assert_eq!(big_again.len(), 2 * 1024 * 1024);
        assert_eq!(pool.stats().allocated, 2);
    }

    #[test]
    fn new_buffers_are_zeroed() {
        let mut pool = BufferPool::new(1);
        let buffer = pool.take(10).unwrap();
        assert!(buffer.as_slice().iter().all(|&b| b == 0));
    }
}
