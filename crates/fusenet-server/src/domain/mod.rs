//! The server's domain types. Each one is parsed once at the edge (a client's number, a stored
//! column, a config name), so nothing past the edge re-checks it.

pub mod appsync;
mod category;
pub mod dispatch;
mod dupes;
mod fail_kind;
mod job;
mod lifecycle;
pub mod media;
mod nzo_id;
pub mod order;
mod pause;
mod phase;
mod row;
mod script;
pub mod stats;
pub mod watchdog;

pub use category::{CategoryName, CategoryNameError};
pub use dupes::{DUPLICATE_MESSAGE, Found, Label, Verdict, judge, series_key};
pub use fail_kind::FailKind;
pub use job::{GrabOrigin, PhaseKind, Pp, Priority, Source, SourceColumns, Target, Timestamp};
pub use lifecycle::{Completion, Failure, NzbFacts, Progress, WrongStage};
pub use media::{
    Episode, EpisodeFile, MonitorKind, NewEpisode, NewEpisodeFile, NewSeason, NewSeries, Quality,
    QualityItem, QualityProfile, RootFolder, Season, Series, SeriesDetail,
};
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
