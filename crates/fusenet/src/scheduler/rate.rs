//! The job's speed: decoded bytes per second while its connections fetch.
//!
//! Bytes over time, each moment weighted by how long ago it was: every sample adds the bytes
//! written since the last one and the time that took, and both sums fade by `e^(-dt/TAU)`. The
//! speed is their ratio, so a reading 50 ms after the last weighs a fortieth of one 2 s after it,
//! and a steady stream reads its rate whatever the intervals. SABnzbd's `BPSMeter.update`
//! (`sabnzbd/bpsmeter.py`) does the same with a window it caps at 5 s:
//! `bps = (bps * dt_last + new_bytes) / dt_total`.
//!
//! Only fetching time counts: a pause, a wait for the slot, or a moment between connections
//! neither adds time nor forgets what was measured, so a resume reads the speed from before it.
//! A new meter reads nothing until it holds `WARM_UP` of fetching, so the time the connections
//! take to bring their first articles is not the whole of the measure.

use std::time::Duration;

use tokio::time::Instant;

/// How fast an old sample fades: after this long it weighs `1/e` of a new one.
const TAU: f64 = 5.0;
/// Fetching time a new meter holds before it reads anything.
const WARM_UP: Duration = Duration::from_secs(2);

pub(super) struct RateMeter {
    /// When the last sample was taken, and the bytes then.
    last: Option<(Instant, u64)>,
    /// Bytes written while fetching, faded.
    bytes: f64,
    /// Seconds spent fetching, faded the same way.
    seconds: f64,
    /// Fetching time measured, not faded.
    held: Duration,
}

impl RateMeter {
    pub(super) fn new() -> Self {
        Self {
            last: None,
            bytes: 0.0,
            seconds: 0.0,
            held: Duration::ZERO,
        }
    }

    /// The speed at `now`, when the job has written `bytes` and its connections fetch or not.
    /// Nothing while they do not, nor during the warm-up.
    pub(super) fn sample(&mut self, now: Instant, bytes: u64, fetching: bool) -> u64 {
        let last = self.last.replace((now, bytes));
        if !fetching {
            return 0;
        }
        if let Some((at, before)) = last {
            let elapsed = now.saturating_duration_since(at);
            let fade = (-elapsed.as_secs_f64() / TAU).exp();
            self.bytes = self.bytes * fade + bytes.saturating_sub(before) as f64;
            self.seconds = self.seconds * fade + elapsed.as_secs_f64();
            self.held += elapsed;
        }
        if self.held < WARM_UP {
            return 0;
        }
        (self.bytes / self.seconds) as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: u64 = 1_000_000;

    /// A meter read on a clock the test moves.
    struct Feed {
        meter: RateMeter,
        now: Instant,
        bytes: u64,
    }

    impl Feed {
        fn new() -> Self {
            Self {
                meter: RateMeter::new(),
                now: Instant::now(),
                bytes: 0,
            }
        }

        /// `millis` go by and `bytes` more are written; says what the meter reads then.
        fn step(&mut self, millis: u64, bytes: u64, fetching: bool) -> u64 {
            self.now += Duration::from_millis(millis);
            self.bytes += bytes;
            self.meter.sample(self.now, self.bytes, fetching)
        }
    }

    fn within(reading: u64, rate: u64, percent: u64) -> bool {
        reading.abs_diff(rate) * 100 <= rate * percent
    }

    #[test]
    fn a_steady_stream_read_at_uneven_intervals_stays_within_five_percent_after_warm_up() {
        // 1 MB/s that lands as one 100 kB article every 100 ms, read every 50 ms to 2 s.
        let intervals = [50, 2000, 130, 700, 50, 50, 1100, 400, 200, 200, 200];
        let mut feed = Feed::new();
        feed.step(0, 0, true);
        let (mut at, mut landed) = (0u64, 0u64);
        for millis in intervals.iter().cycle().take(200) {
            at += millis;
            let written = at / 100 * 100_000;
            let reading = feed.step(*millis, written - landed, true);
            landed = written;
            if at >= 2000 {
                assert!(
                    within(reading, MB, 5),
                    "{reading} B/s at {at} ms for 1 MB/s"
                );
            }
        }
    }

    #[test]
    fn it_reads_nothing_until_it_has_two_seconds_of_fetching_and_then_no_more_than_came() {
        let mut feed = Feed::new();
        feed.step(0, 0, false);
        // The connections take 300 ms to bring the first bytes, then 1 MB/s comes.
        assert_eq!(feed.step(300, 0, true), 0);
        let mut at = 300;
        while at < 1900 {
            at += 200;
            assert_eq!(feed.step(200, 200_000, true), 0, "at {at} ms");
        }
        let reading = feed.step(200, 200_000, true);
        assert!(
            reading > 0 && reading <= MB,
            "{reading} B/s after 2.1 s that brought 1.8 MB"
        );
    }

    #[test]
    fn a_pause_reads_nothing_and_a_resume_reads_the_speed_before_it_without_overshooting() {
        let mut feed = Feed::new();
        feed.step(0, 0, true);
        for _ in 0..50 {
            feed.step(200, 200_000, true);
        }
        let before = feed.step(200, 200_000, true);
        assert!(within(before, MB, 1), "{before} B/s");

        // Paused for 30 s: an article that was on its way still lands.
        assert_eq!(feed.step(200, 100_000, false), 0);
        for _ in 0..150 {
            assert_eq!(feed.step(200, 0, false), 0, "paused");
        }

        // Resumed: the connections take 200 ms to bring anything, then two articles land at once.
        let resumed = feed.step(200, 0, true);
        assert!(
            within(resumed, MB, 20),
            "{resumed} B/s right after a resume, 1 MB/s before the pause"
        );
        let burst = feed.step(50, 500_000, true);
        assert!(
            within(burst, MB, 20),
            "{burst} B/s after 500 kB landed in 50 ms"
        );
    }

    #[test]
    fn a_moment_without_connections_keeps_what_was_measured() {
        let mut feed = Feed::new();
        feed.step(0, 0, true);
        for _ in 0..25 {
            feed.step(200, 200_000, true);
        }
        assert_eq!(feed.step(200, 0, false), 0, "no connection, no speed");
        let back = feed.step(200, 0, true);
        assert!(
            within(back, MB, 10),
            "{back} B/s once they are back, before their first article"
        );
    }
}
