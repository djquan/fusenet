//! What a scrape of `/metrics` reads of the database, in one transaction.

use crate::domain::stats::DayCount;
use crate::domain::{JobRow, PauseState};

/// The rows of one scrape.
#[derive(Debug, Clone, Default)]
pub struct Scrape {
    /// The jobs that are not finished.
    pub queue: Vec<JobRow>,
    /// The global pause.
    pub pause: PauseState,
    /// The jobs in history that completed, archived ones included.
    pub completed: u64,
    /// The jobs in history that failed, archived ones included.
    pub failed: u64,
    /// Every row of `server_day`.
    pub days: Vec<DayCount>,
    /// The grabs each indexer served an app, by the indexer's id.
    pub grabs: Vec<(u16, u64)>,
}
