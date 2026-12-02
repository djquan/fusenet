//! The engine. Public facade crate that applications depend on.

#![deny(missing_docs)]
#![allow(dead_code)]

mod buffers;
mod config;
mod error;
mod events;
mod ids;
mod names;
mod options;
mod plan;
mod report;
mod segments;
mod sink;
mod state;

pub use config::{ByteRate, Config, ConfigError, Credentials, ServerConfig, TlsMode, TlsRoots};
pub use error::{JobError, SubmitError};
pub use events::{CorruptReason, JobEvent, JobWarning, MissingReason, Progress, ServerFailure};
pub use fusenet_nzb as nzb;
pub use ids::{FileIndex, JobId, SegmentIndex, ServerId};
pub use options::{JobOptions, PostProcess};
pub use report::{
    BufferStats, JobReport, MissingSegment, OutputFile, ServerReport, SkippedFile, StageTimings,
};
pub use state::{IllegalTransition, JobState};
