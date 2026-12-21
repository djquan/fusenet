//! The server's domain types. Each one is parsed once at the edge (a client's number, a stored
//! column, a config name), so nothing past the edge re-checks it.

pub mod appsync;
mod category;
pub mod dispatch;
mod dupes;
mod fail_kind;
mod job;
mod lifecycle;
mod nzo_id;
pub mod order;
mod pause;
mod phase;
mod row;
mod script;
mod series;
pub mod stats;
pub mod watchdog;

pub use category::{CategoryName, CategoryNameError};
pub use dupes::{DUPLICATE_MESSAGE, Found, Label, Verdict, judge, series_key};
pub use fail_kind::FailKind;
pub use job::{GrabOrigin, PhaseKind, Pp, Priority, Source, SourceColumns, Target, Timestamp};
pub use lifecycle::{Completion, Failure, NzbFacts, Progress, WrongStage};
pub use nzo_id::NzoId;
pub use pause::{PauseError, PauseReason, PauseState};
pub use phase::{
    Credential, FetchUrl, Fetched, Hold, HoldKind, LiveStage, Outcome, Phase, PostInput, PostStep,
    QueueState, ReleaseLink, Rename, Report, StageEntry, Storage,
};
#[cfg(test)]
pub(crate) use row::shapes;
pub use row::{JobColumns, JobRow, RowError, Unrepresentable};
pub use script::{ScriptName, ScriptOutput, is_no_script};
pub use series::{
    AddHow, Asker, BlockReason, EpisodeId, EpisodeState, GrabOutcome, Monitor, SearchId,
    SearchNote, SeriesId, SeriesTarget, counts_as_aired, episode_state, has_aired,
};
