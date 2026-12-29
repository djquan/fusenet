//! The engine. Public facade crate that applications depend on.

#![deny(missing_docs)]

#[macro_use]
mod crash;

mod buffers;
mod config;
mod connection;
mod engine;
mod error;
mod events;
mod finish;
mod fsutil;
#[cfg(feature = "fuzzing")]
#[doc(hidden)]
pub mod fuzzing;
mod gate;
mod growth;
mod hashing;
mod hold;
mod ids;
mod job;
mod journal;
mod layout;
mod limiter;
mod messages;
mod names;
mod options;
mod plan;
mod postprocess;
mod readahead;
mod report;
mod resume;
mod scheduler;
mod segments;
mod servers;
mod sink;
mod space;
mod state;
mod tally;
mod text;
mod tuning;
mod workdir;
mod writer;

pub use config::{
    ByteRate, Config, ConfigError, Credentials, MAX_PIPELINE_DEPTH, ServerConfig, TlsMode, TlsRoots,
};
pub use engine::{Engine, check_server};
pub use error::{
    DiscardError, ExtractFailure, FailureKind, JobError, RarCorruption, RarUnsupported,
    RepairFailure, SubmitError, SubmitKind,
};
pub use events::{
    CorruptReason, DirectUnpackDiscard, FileStage, FileStatus, JobEvent, JobWarning, MissingReason,
    Progress, RunTime, ServerArticles, ServerFailure,
};
pub use fusenet_nzb as nzb;
pub use fusenet_nzb::FileKind;
pub use ids::{FileIndex, JobId, SegmentIndex, ServerId};
pub use job::{EventReceiver, JobControl, JobHandle, Suspension};
pub use names::{MAX_FOLDER_BYTES, NamePattern, folder_name};
pub use options::{JobOptions, OutputPolicy, PostProcess};
pub use report::{
    ArchiveFormat, ArticleCheck, ArticleSample, BufferStats, JobReport, MissingSegment, OutputFile,
    PackedArchive, RepairReport, ServerCheck, ServerReport, SkippedFile, StageTimings,
    UncoveredMissing,
};
pub use state::{IllegalTransition, JobState};
pub use text::human_size;
pub use tuning::Tuning;

/// The README's examples, compiled and run as doctests.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
