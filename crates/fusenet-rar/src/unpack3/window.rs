//! The sliding window of already decoded bytes that matches copy from, and the bookkeeping that
//! keeps unwritten bytes from being overwritten.

use crate::error::{CorruptReason, RarError};

pub(super) struct Window {
    buf: Vec<u8>,
    mask: usize,
    /// Bytes decoded since the last reset. Position `p` lives at `buf[p & mask]`.
    pub(super) pos: u64,
    /// No byte at or after this position may be produced; a match is cut to fit.
    pub(super) limit: u64,
}

impl Window {
    pub(super) fn new() -> Self {
        Self {
            buf: Vec::new(),
            mask: 0,
            pos: 0,
            limit: 0,
        }
    }

    /// Makes the window `size` bytes (a power of two) and forgets all history.
    pub(super) fn reset(&mut self, size: usize) {
        debug_assert!(size.is_power_of_two());
        if self.buf.len() != size {
            self.buf = vec![0u8; size];
            self.mask = size - 1;
        }
        self.pos = 0;
        self.limit = 0;
    }

    pub(super) fn size(&self) -> usize {
        self.buf.len()
    }

    #[inline]
    pub(super) fn literal(&mut self, byte: u8) {
        self.buf[(self.pos as usize) & self.mask] = byte;
        self.pos += 1;
    }

    /// Appends `length` bytes copied from `distance` bytes back, cut at `limit`. The source may
    /// overlap the destination, which repeats a short pattern.
    #[inline]
    pub(super) fn copy(&mut self, distance: usize, length: usize) -> Result<(), RarError> {
        if distance == 0 || distance > self.buf.len() || distance as u64 > self.pos {
            return Err(RarError::Corrupt {
                volume: 0,
                reason: CorruptReason::Rar4Distance,
            });
        }
        let room = self.limit.saturating_sub(self.pos);
        let length = length.min(usize::try_from(room).unwrap_or(usize::MAX));
        let size = self.buf.len();
        let dst = (self.pos as usize) & self.mask;
        let src = dst.wrapping_sub(distance) & self.mask;
        if dst + length <= size && src + length <= size && distance >= length {
            self.buf.copy_within(src..src + length, dst);
        } else {
            let (mut d, mut s) = (dst, src);
            for _ in 0..length {
                self.buf[d] = self.buf[s];
                d = (d + 1) & self.mask;
                s = (s + 1) & self.mask;
            }
        }
        self.pos += length as u64;
        Ok(())
    }

    /// The decoded bytes in `[from, to)` as up to two slices, in order.
    pub(super) fn range(&self, from: u64, to: u64) -> (&[u8], &[u8]) {
        debug_assert!(from <= to && to - from <= self.buf.len() as u64);
        let len = (to - from) as usize;
        let start = (from as usize) & self.mask;
        if start + len <= self.buf.len() {
            (&self.buf[start..start + len], &[])
        } else {
            let first = self.buf.len() - start;
            (&self.buf[start..], &self.buf[..len - first])
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(size: usize) -> Window {
        let mut w = Window::new();
        w.reset(size);
        w.limit = u64::MAX;
        w
    }

    #[test]
    fn overlapping_copy_repeats_the_pattern() {
        let mut w = window(16);
        w.literal(1);
        w.literal(2);
        w.copy(2, 5).unwrap();
        let (a, b) = w.range(0, 7);
        assert_eq!([a, b].concat(), [1, 2, 1, 2, 1, 2, 1]);
    }

    #[test]
    fn copy_wraps_around_the_ring() {
        let mut w = window(8);
        for b in 0..6u8 {
            w.literal(b);
        }
        w.copy(6, 4).unwrap();
        w.copy(3, 3).unwrap();
        let (a, b) = w.range(6, 13);
        assert_eq!([a, b].concat(), [0, 1, 2, 3, 1, 2, 3]);
    }

    #[test]
    fn distance_beyond_history_or_window_is_rejected() {
        let mut w = window(8);
        w.literal(9);
        assert!(w.copy(2, 1).is_err());
        assert!(w.copy(0, 1).is_err());
        for _ in 0..10 {
            w.literal(0);
        }
        assert!(w.copy(9, 1).is_err());
        assert!(w.copy(8, 1).is_ok());
    }

    #[test]
    fn copy_is_cut_at_the_limit() {
        let mut w = window(16);
        w.literal(7);
        w.limit = 4;
        w.copy(1, 100).unwrap();
        assert_eq!(w.pos, 4);
    }
}
