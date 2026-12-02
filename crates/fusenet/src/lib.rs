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
mod journal;
mod layout;
mod limiter;
mod messages;
mod names;
mod options;
mod plan;
mod report;
mod resume;
mod scheduler;
mod segments;
mod servers;
mod sink;
mod state;
mod tally;
mod tuning;
mod workdir;
mod writer;

pub use config::{ByteRate, Config, ConfigError, Credentials, ServerConfig, TlsMode, TlsRoots};
pub use engine::Engine;
pub use error::{JobError, SubmitError};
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
pub use tuning::Tuning;
