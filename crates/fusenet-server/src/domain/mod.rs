//! The server's domain types. Each one is parsed once at the edge (a client's number, a stored
//! column, a config name), so nothing past the edge re-checks it.

/// Defines the number a row of the store is known by.
macro_rules! row_id {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(i64);

        impl $name {
            /// The row `id` names. Nothing says a row has it.
            pub const fn new(id: i64) -> Self {
                Self(id)
            }

            /// The number.
            pub const fn get(self) -> i64 {
                self.0
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                std::fmt::Display::fmt(&self.0, f)
            }
        }

        impl std::str::FromStr for $name {
            type Err = std::num::ParseIntError;

            fn from_str(text: &str) -> Result<Self, std::num::ParseIntError> {
                text.parse().map(Self)
            }
        }
    };
}

pub mod appsync;
mod category;
pub mod dispatch;
mod dupes;
mod fail_kind;
mod job;
mod lifecycle;
mod movie;
pub mod notice;
mod nzo_id;
pub mod order;
mod pause;
mod phase;
mod row;
mod said;
mod script;
mod series;
pub mod stats;
pub mod watchdog;

pub use category::{CategoryName, CategoryNameError};
pub use dupes::{DUPLICATE_MESSAGE, Found, Label, Verdict, judge, series_key};
pub use fail_kind::FailKind;
pub use job::{GrabOrigin, PhaseKind, Pp, Priority, Source, SourceColumns, Target, Timestamp};
pub use lifecycle::{Completion, Failure, NzbFacts, Progress, WrongStage};
pub use movie::{
    Availability, HOME_AFTER_CINEMAS_SECS, MovieId, MovieState, ReleaseDates, is_day_ahead,
    movie_state,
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
pub use said::Said;
pub use script::{ScriptName, ScriptOutput, is_no_script};
pub use series::{
    AddHow, Asker, BlockReason, EpisodeId, EpisodeState, GrabOutcome, Monitor, SearchId,
    SearchNote, SeasonsAsked, SeriesId, SeriesTarget, TitleId, TitleSource, counts_as_aired,
    episode_state, has_aired,
};
