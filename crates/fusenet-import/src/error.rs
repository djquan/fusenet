//! Why an import could not be made.

use fusenet_config::{ConfigError, WriteError};

/// An import that could not be planned or written. A thing in the source that cannot be taken is
/// not an error: it is a line of the report.
#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    /// The settings file cannot be read, or is not valid.
    #[error(transparent)]
    Config(#[from] ConfigError),
    /// The settings file cannot be written.
    #[error(transparent)]
    Write(#[from] WriteError),
    /// The source is not what it should be: a file that is not a `sabnzbd.ini`, or a folder that
    /// is no Prowlarr backup.
    #[error("{0}")]
    Source(String),
    /// The source cannot be read.
    #[error("cannot read {path}: {source}")]
    Io {
        /// What was read.
        path: String,
        /// Why it failed.
        source: std::io::Error,
    },
}
