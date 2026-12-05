//! The time the indexer code reads. The server runs on the system clock; a test that must see a
//! day pass (the 24 hour NZB cache, the 30 day link, the hourly prune) holds a manual one and
//! moves it.

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use crate::domain::Timestamp;

/// Where "now" comes from. Cloning shares a manual clock, so every holder sees one time.
#[derive(Debug, Clone, Default)]
pub struct Clock {
    skew: Option<Arc<AtomicI64>>,
}

impl Clock {
    /// The system's time.
    pub fn system() -> Self {
        Self::default()
    }

    /// The system's time plus a skew that [`advance`](Self::advance) grows. Only a test needs it.
    pub fn manual() -> Self {
        Self {
            skew: Some(Arc::new(AtomicI64::new(0))),
        }
    }

    /// The time now.
    pub fn now(&self) -> Timestamp {
        let skew = self
            .skew
            .as_ref()
            .map_or(0, |skew| skew.load(Ordering::Relaxed));
        Timestamp::from_secs(Timestamp::now().secs().saturating_add(skew))
    }

    /// Moves a manual clock forward. A system clock does not move, so this does nothing to it.
    pub fn advance(&self, secs: i64) {
        if let Some(skew) = &self.skew {
            skew.fetch_add(secs, Ordering::Relaxed);
        }
    }
}
