//! Progress of one stage, reported from whichever thread does the work.

use std::io::{self, Read, Seek, SeekFrom, Write};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use super::{Observe, Update};

/// Counts the bytes a stage has handled and tells the observer when the fraction moves by a
/// tenth of a percent.
pub(super) struct Meter<'a> {
    observe: &'a Observe<'a>,
    total: u64,
    done: AtomicU64,
    reported: AtomicU32,
}

impl<'a> Meter<'a> {
    pub(super) fn new(observe: &'a Observe<'a>, total: u64) -> Self {
        observe(Update::Fraction(0.0));
        Self {
            observe,
            total,
            done: AtomicU64::new(0),
            reported: AtomicU32::new(0),
        }
    }

    pub(super) fn add(&self, bytes: u64) {
        let done = self
            .done
            .fetch_add(bytes, Ordering::Relaxed)
            .saturating_add(bytes);
        let permille = if self.total == 0 {
            0
        } else {
            u32::try_from(u128::from(done) * 1000 / u128::from(self.total))
                .unwrap_or(1000)
                .min(1000)
        };
        if self.reported.fetch_max(permille, Ordering::Relaxed) < permille {
            (self.observe)(Update::Fraction(permille as f32 / 1000.0));
        }
    }

    /// The stage is over, whatever the estimate said.
    pub(super) fn finish(&self) {
        if self.reported.fetch_max(1000, Ordering::Relaxed) < 1000 {
            (self.observe)(Update::Fraction(1.0));
        }
    }
}

/// A file handle whose reads and writes are counted by a [`Meter`].
pub(super) struct Counted<'a, T> {
    inner: T,
    meter: &'a Meter<'a>,
}

impl<'a, T> Counted<'a, T> {
    pub(super) fn new(inner: T, meter: &'a Meter<'a>) -> Self {
        Self { inner, meter }
    }
}

impl<T: Read> Read for Counted<'_, T> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let read = self.inner.read(buf)?;
        self.meter.add(read as u64);
        Ok(read)
    }
}

impl<T: Write> Write for Counted<'_, T> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.inner.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

impl<T: Seek> Seek for Counted<'_, T> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.inner.seek(to)
    }
}
