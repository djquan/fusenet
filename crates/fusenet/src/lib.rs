//! The engine. Public facade crate that applications depend on.

#![deny(missing_docs)]

mod buffers;
mod config;
mod connection;
mod engine;
mod error;
mod events;
mod finish;
mod fsutil;
mod ids;
mod job;
mod layout;
mod messages;
mod names;
mod options;
mod plan;
mod postprocess;
mod report;
mod scheduler;
mod segments;
mod sink;
mod state;
mod tally;
mod workdir;
mod writer;

pub use config::{ByteRate, Config, ConfigError, Credentials, ServerConfig, TlsMode, TlsRoots};
pub use engine::Engine;
pub use error::{
    ExtractFailure, JobError, RarCorruption, RarUnsupported, RepairFailure, SubmitError,
    UnsupportedReason,
};
pub use events::{CorruptReason, JobEvent, JobWarning, MissingReason, Progress, ServerFailure};
pub use fusenet_nzb as nzb;
pub use fusenet_nzb::FileKind;
pub use ids::{FileIndex, JobId, SegmentIndex, ServerId};
pub use job::{EventReceiver, JobHandle};
pub use options::{JobOptions, PostProcess};
pub use report::{
    BufferStats, JobReport, MissingSegment, OutputFile, ServerReport, SkippedFile, StageTimings,
};
pub use state::{IllegalTransition, JobState};
