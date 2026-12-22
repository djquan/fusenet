//! Progress of one stage, reported from whichever thread does the work.

use std::io::{self, Read, Seek, SeekFrom, Write};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

use fusenet_par2::ReadAt;

use super::{Observe, Update};

/// Counts the bytes a stage has handled and tells the observer when the fraction moves by a
/// tenth of a percent. Threads add bytes at once, but the observer hears the fractions in
/// order, each larger than the last. When the observer says to stop, every later `add` fails.
pub(super) struct Meter<'a> {
    observe: &'a Observe<'a>,
    total: u64,
    done: AtomicU64,
    reported: AtomicU32,
    stopped: AtomicBool,
    /// Held while a fraction is reported, so a slow thread cannot report one after a later one.
    gate: Mutex<()>,
}

/// What a stage's read or write fails with once the observer has said to stop.
///
/// Not `Interrupted`, which `read_exact` and `io::copy` take for a signal and retry for ever.
fn stopped() -> io::Error {
    io::Error::other("post-processing was stopped")
}

impl<'a> Meter<'a> {
    pub(super) fn new(observe: &'a Observe<'a>, total: u64) -> Self {
        let go_on = observe(Update::Fraction(0.0));
        Self {
            observe,
            total,
            done: AtomicU64::new(0),
            reported: AtomicU32::new(0),
            stopped: AtomicBool::new(!go_on),
            gate: Mutex::new(()),
        }
    }

    /// Counts `bytes` more, and fails if the observer has said to stop.
    pub(super) fn add(&self, bytes: u64) -> io::Result<()> {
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
        self.report(permille);
        if self.stopped.load(Ordering::Relaxed) {
            Err(stopped())
        } else {
            Ok(())
        }
    }

    /// The stage is over, whatever the estimate said.
    pub(super) fn finish(&self) {
        self.report(1000);
    }

    fn report(&self, permille: u32) {
        if permille <= self.reported.load(Ordering::Relaxed) {
            return;
        }
        let _turn = self.gate.lock().unwrap_or_else(PoisonError::into_inner);
        if permille > self.reported.load(Ordering::Relaxed) {
            self.reported.store(permille, Ordering::Relaxed);
            if !(self.observe)(Update::Fraction(permille as f32 / 1000.0)) {
                self.stopped.store(true, Ordering::Relaxed);
            }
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
        self.meter.add(read as u64)?;
        Ok(read)
    }
}

impl<T: ReadAt> ReadAt for Counted<'_, T> {
    fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()> {
        self.inner.read_exact_at(buf, offset)?;
        self.meter.add(buf.len() as u64)
    }

    fn will_read(&self, offset: u64, len: u64) {
        self.inner.will_read(offset, len);
    }

    fn has_read(&self, offset: u64, len: u64) {
        self.inner.has_read(offset, len);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn threads_adding_at_once_are_heard_in_order_and_the_last_word_is_one() {
        let heard = Mutex::new(Vec::new());
        let observe = |update: Update| {
            if let Update::Fraction(fraction) = update {
                heard.lock().unwrap().push(fraction);
            }
            true
        };
        let meter = Meter::new(&observe, 8 * 5_000);
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    for _ in 0..5_000 {
                        meter.add(1).unwrap();
                    }
                });
            }
        });
        meter.finish();
        meter.finish();
        let heard = heard.into_inner().unwrap();
        assert_eq!(heard.first(), Some(&0.0));
        assert_eq!(heard.last(), Some(&1.0));
        assert!(heard.windows(2).all(|pair| pair[0] < pair[1]), "{heard:?}");
    }

    #[test]
    fn a_stage_with_nothing_to_measure_reports_nothing_until_it_finishes() {
        let heard = Mutex::new(Vec::new());
        let observe = |update: Update| {
            heard.lock().unwrap().push(update);
            true
        };
        let meter = Meter::new(&observe, 0);
        meter.add(10).unwrap();
        meter.finish();
        assert_eq!(
            heard.into_inner().unwrap(),
            [Update::Fraction(0.0), Update::Fraction(1.0)]
        );
    }
}
