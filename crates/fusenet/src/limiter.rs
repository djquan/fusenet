//! The download speed limit: a token bucket the scheduler owns.
//!
//! The scheduler asks it before it hands a connection an article, and the article is charged
//! at the size the NZB lists. When the article is done, the bucket is corrected by what it
//! really cost on the wire, so an NZB that lists sizes wrongly cannot make the average drift.
//! Gating assignments rather than reads keeps the limit in one place with no lock, and
//! leaves the NNTP crate alone. The cost is that a limit is held to the nearest article: one
//! article may be in flight beyond what the average allows.

use std::collections::HashMap;

use tokio::time::{Duration, Instant};

use crate::config::ByteRate;
use crate::segments::SegRef;

#[derive(Debug)]
pub(crate) struct TokenBucket {
    rate: f64,
    capacity: f64,
    /// Bytes that may be spent now. Negative after an article that cost more than there was.
    level: f64,
    at: Instant,
    /// Estimates charged to this bucket, at most one per in-flight article.
    charged: HashMap<SegRef, u64>,
}

impl TokenBucket {
    /// An empty bucket that holds up to a second of the rate once idle.
    pub(crate) fn new(rate: ByteRate, now: Instant) -> Self {
        let rate = rate.bytes_per_second() as f64;
        Self {
            rate,
            capacity: rate,
            level: 0.0,
            at: now,
            charged: HashMap::new(),
        }
    }

    fn refill(&mut self, now: Instant) {
        let seconds = now.saturating_duration_since(self.at).as_secs_f64();
        self.level = (self.level + self.rate * seconds).min(self.capacity);
        self.at = self.at.max(now);
    }

    /// How long until an article may start, or `None` if one may start now.
    pub(crate) fn wait(&mut self, now: Instant) -> Option<Duration> {
        self.refill(now);
        (self.level < 0.0).then(|| Duration::from_secs_f64(-self.level / self.rate))
    }

    /// An article is assigned at the size its NZB lists.
    pub(crate) fn start(&mut self, segment: SegRef, bytes: u64) {
        self.charged.insert(segment, bytes);
        self.take(bytes);
    }

    /// An article assigned before this limit was in force has no charge to correct.
    pub(crate) fn finish(&mut self, segment: SegRef, actual: u64) {
        if let Some(charged) = self.charged.remove(&segment) {
            self.settle(charged, actual);
        }
    }

    fn take(&mut self, bytes: u64) {
        self.level -= bytes as f64;
    }

    /// The limit becomes `rate` at `now`. What was spent beyond the old rate is still owed and is
    /// paid back at the new one; what was saved is kept up to a second of the new rate.
    pub(crate) fn retune(&mut self, rate: ByteRate, now: Instant) {
        self.refill(now);
        self.rate = rate.bytes_per_second() as f64;
        self.capacity = self.rate;
        self.level = self.level.min(self.capacity);
    }

    /// An article that was charged `charged` bytes cost `actual` on the wire.
    fn settle(&mut self, charged: u64, actual: u64) {
        self.level += charged as f64 - actual as f64;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rate(bytes: u64) -> ByteRate {
        ByteRate::new(bytes).unwrap()
    }

    fn after(start: Instant, millis: u64) -> Instant {
        start + Duration::from_millis(millis)
    }

    #[test]
    fn the_first_article_starts_at_once_and_the_next_waits_for_its_cost() {
        let start = Instant::now();
        let mut bucket = TokenBucket::new(rate(1_000_000), start);
        assert_eq!(bucket.wait(start), None);
        bucket.take(500_000);
        assert_eq!(bucket.wait(start), Some(Duration::from_millis(500)));
        assert_eq!(
            bucket.wait(after(start, 200)),
            Some(Duration::from_millis(300))
        );
        assert_eq!(bucket.wait(after(start, 500)), None);
    }

    #[test]
    fn a_long_idle_stretch_saves_at_most_a_second_of_the_rate() {
        let start = Instant::now();
        let mut bucket = TokenBucket::new(rate(1_000_000), start);
        let later = after(start, 60_000);
        assert_eq!(bucket.wait(later), None);
        bucket.take(1_000_000);
        assert_eq!(bucket.wait(later), None, "a second's worth was saved");
        bucket.take(1);
        assert_eq!(bucket.wait(later).map(|d| d.as_micros()), Some(1));
    }

    #[test]
    fn an_article_that_cost_more_than_listed_delays_the_next_and_one_that_cost_less_hastens_it() {
        let start = Instant::now();
        let mut bucket = TokenBucket::new(rate(1_000_000), start);
        bucket.take(100_000);
        bucket.settle(100_000, 400_000);
        assert_eq!(bucket.wait(start), Some(Duration::from_millis(400)));
        bucket.settle(100_000, 0);
        assert_eq!(bucket.wait(start), Some(Duration::from_millis(300)));
        bucket.settle(1_000_000, 0);
        assert_eq!(bucket.wait(start), None);
    }

    #[test]
    fn the_average_over_many_articles_is_the_rate_plus_at_most_one_article() {
        let start = Instant::now();
        let mut bucket = TokenBucket::new(rate(2_000_000), start);
        let mut now = start;
        let (articles, size) = (20u64, 500_000u64);
        for _ in 0..articles {
            if let Some(wait) = bucket.wait(now) {
                now += wait;
            }
            assert_eq!(bucket.wait(now), None);
            bucket.take(size);
        }
        let seconds = now.duration_since(start).as_secs_f64();
        let average = (articles * size) as f64 / seconds;
        assert!(
            (2_000_000.0..=2_000_000.0 * 20.0 / 19.0 + 1.0).contains(&average),
            "{average}"
        );
    }

    #[test]
    fn a_new_rate_keeps_what_was_spent_and_pays_it_back_at_the_new_rate() {
        let start = Instant::now();
        let mut bucket = TokenBucket::new(rate(1_000_000), start);
        bucket.take(500_000);
        assert_eq!(bucket.wait(start), Some(Duration::from_millis(500)));
        bucket.retune(rate(2_000_000), after(start, 100));
        assert_eq!(
            bucket.wait(after(start, 100)),
            Some(Duration::from_millis(200)),
            "the 400 KB still owed at the old rate are paid at the new one"
        );
        bucket.retune(rate(100_000), after(start, 300));
        assert_eq!(bucket.wait(after(start, 300)), None);
        bucket.take(50_000);
        assert_eq!(
            bucket.wait(after(start, 300)),
            Some(Duration::from_millis(500)),
            "nothing was saved up to spend"
        );
    }

    #[test]
    fn a_lower_rate_caps_what_an_idle_bucket_saved_at_a_second_of_it() {
        let start = Instant::now();
        let mut bucket = TokenBucket::new(rate(1_000_000), start);
        let later = after(start, 5_000);
        bucket.retune(rate(10_000), later);
        bucket.take(10_000);
        assert_eq!(
            bucket.wait(later),
            None,
            "a second of the new rate was kept"
        );
        bucket.take(1_000);
        assert_eq!(bucket.wait(later), Some(Duration::from_millis(100)));
    }

    #[test]
    fn time_that_goes_backwards_changes_nothing() {
        let start = Instant::now();
        let mut bucket = TokenBucket::new(rate(1_000), after(start, 100));
        bucket.take(10);
        assert_eq!(bucket.wait(start), Some(Duration::from_millis(10)));
    }
}
