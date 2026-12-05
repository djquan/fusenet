//! What the queue and history answers read of the jobs the engine has right now. The dispatcher
//! owns the truth, and builds this from its live snapshot for each request; the mapping only
//! reads it, so it stays pure and a test can write any state.

use std::collections::HashMap;

use crate::domain::{LiveStage, NzoId};

/// The engine's side of the queue, at the moment of a request.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LiveProgress {
    /// Whether there is an engine, which is whether a news server is configured. Without one a
    /// waiting job says it is held for want of a server.
    pub engine: bool,
    /// Bytes a second, over every connection.
    pub speed: u64,
    /// The jobs the engine has, by id. A job that is not here is not running.
    pub jobs: HashMap<NzoId, JobProgress>,
}

/// What the engine reports of one job it has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JobProgress {
    /// What the job is doing.
    pub stage: LiveStage,
    /// The bytes it has fetched, which are more than the row's `bytes_done` while it runs.
    pub bytes_done: u64,
}
