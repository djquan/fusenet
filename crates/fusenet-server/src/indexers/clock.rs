//! The time the indexer code reads. The server runs on the system clock; a test that must see a
//! day pass (the 24 hour NZB cache, the 30 day link, the hourly prune) holds a manual one and
//! moves it.

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use crate::domain::Timestamp;

/// Where "now" comes from. Cloning shares a manual clock, so every holder sees one time.
#[derive(Debug, Clone, Default)]
pub struct Clock {
    manual: Option<Arc<AtomicI64>>,
}

impl Clock {
    /// The system's time.
    pub fn system() -> Self {
        Self::default()
    }

    /// A clock that starts at the system's time and moves only when [`advance`](Self::advance)
    /// moves it, so a test can stop a second short of a deadline. Only a test needs it.
    pub fn manual() -> Self {
        Self {
            manual: Some(Arc::new(AtomicI64::new(Timestamp::now().secs()))),
        }
    }

    /// The time now.
    pub fn now(&self) -> Timestamp {
        match &self.manual {
            Some(secs) => Timestamp::from_secs(secs.load(Ordering::Relaxed)),
            None => Timestamp::now(),
        }
    }

    /// Moves a manual clock forward. A system clock does not move, so this does nothing to it.
    pub fn advance(&self, secs: i64) {
        if let Some(manual) = &self.manual {
            manual.fetch_add(secs, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn a_manual_clock_stands_still_until_it_is_moved() {
        let clock = Clock::manual();
        let start = clock.now().secs();
        std::thread::sleep(Duration::from_millis(1_100));
        assert_eq!(
            clock.now().secs(),
            start,
            "a second of real time does not move it"
        );
        clock.clone().advance(86_399);
        assert_eq!(
            clock.now().secs(),
            start + 86_399,
            "a clone moves it for every holder"
        );
    }

    #[test]
    fn the_system_clock_ignores_advance() {
        let clock = Clock::system();
        clock.advance(86_400);
        assert!(clock.now().secs() <= Timestamp::now().secs());
    }
}
