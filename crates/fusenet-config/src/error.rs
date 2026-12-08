//! What can go wrong reading, checking and writing the settings file.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

/// Which of the two files a message is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    /// `config.toml`, the settings file.
    Config,
    /// `<data_dir>/secrets.toml`, where generated keys go when `config.toml` cannot hold them.
    Secrets,
}

impl FileKind {
    fn noun(self) -> &'static str {
        match self {
            Self::Config => "config file",
            Self::Secrets => "secrets file",
        }
    }
}

/// A file the message names, and what kind it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Located {
    /// Which file it is.
    pub kind: FileKind,
    /// Where it is.
    pub path: PathBuf,
}

/// Text that is not a usable settings file, and where in it the fault is.
///
/// It reads `invalid config file PATH, line 4: MESSAGE` for a fault TOML itself found, and
/// `invalid config file PATH: in [[server]] number 2: MESSAGE` for one the settings refuse. The
/// file part is missing until the error passes through a function that knows the path.
#[derive(Debug)]
pub struct Invalid {
    /// The file the text came from, once known.
    pub file: Option<Located>,
    /// The line TOML points at, from 1.
    pub line: Option<usize>,
    /// The table or key the settings refuse, like `[[server]] number 2` or `rate_limit`.
    pub at: Option<String>,
    /// What is wrong, naming the key.
    pub message: String,
}

impl fmt::Display for Invalid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.file {
            Some(file) => write!(f, "invalid {} {}", file.kind.noun(), file.path.display())?,
            None => f.write_str("invalid config")?,
        }
        if let Some(line) = self.line {
            write!(f, ", line {line}")?;
        }
        f.write_str(": ")?;
        if let Some(at) = &self.at {
            write!(f, "in {at}: ")?;
        }
        f.write_str(&self.message)
    }
}

/// A value the file writes in a form that is not the one its key takes, like a rate that is
/// not `50MB/s` or an address that is not an address. The text says what is wrong with it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct ValueError(String);

impl ValueError {
    pub(crate) fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

/// A settings file that cannot be read, or whose content is refused.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// The file could not be read.
    #[error("cannot read the {} {}: {source}", .kind.noun(), .path.display())]
    Read {
        /// Which file.
        kind: FileKind,
        /// Where it is.
        path: PathBuf,
        /// What the OS said.
        source: io::Error,
    },
    /// The text is not valid TOML, holds a key the settings do not know, or holds a value a
    /// setting refuses.
    #[error("{0}")]
    Invalid(Invalid),
    /// Neither `--config`, `FUSENET_CONFIG`, `XDG_CONFIG_HOME` nor `HOME` says where the file is.
    #[error("cannot find the config file: neither HOME nor XDG_CONFIG_HOME is set")]
    NoConfigHome,
    /// `work_dir` is not set and there is no home directory to put a default under.
    #[error("cannot choose a work directory: set work_dir in the config")]
    NoWorkDir,
}

impl ConfigError {
    /// A refused value at `at` (a table or a key), with `message` naming the key.
    pub(crate) fn invalid(at: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Invalid(Invalid {
            file: None,
            line: None,
            at: Some(at.into()),
            message: message.into(),
        })
    }

    /// The same error, saying it came from the file `kind` at `path`.
    #[must_use]
    pub(crate) fn in_file(mut self, kind: FileKind, path: &Path) -> Self {
        if let Self::Invalid(invalid) = &mut self {
            invalid.file = Some(Located {
                kind,
                path: path.to_owned(),
            });
        }
        self
    }
}

/// Why an edit of the settings file was refused or failed. A refused edit changes nothing.
#[derive(Debug, thiserror::Error)]
pub enum WriteError {
    /// The edited file would not pass `Settings::parse`.
    #[error("the change would make the config invalid: {0}")]
    Invalid(#[source] ConfigError),
    /// The file is not what fusenet last read, so an edit built on that read would undo someone
    /// else's.
    #[error("{} changed on disk after fusenet read it; reload the config, then make the change again", .path.display())]
    Changed {
        /// The file that changed.
        path: PathBuf,
    },
    /// The directory of the file does not let this process create the temp file.
    #[error("cannot replace {}: this process cannot create files in {} ({reason}); give it write access to that directory, or edit the file by hand", .path.display(), .dir.display())]
    DirNotWritable {
        /// The file to replace.
        path: PathBuf,
        /// The directory the temp file would go in.
        dir: PathBuf,
        /// What the OS said.
        reason: io::Error,
    },
    /// The file is a mount point, so it cannot be replaced by a rename.
    #[error("cannot replace {}: it is a mount point (a single file mounted into a container); mount its directory instead, or edit the file by hand", .path.display())]
    MountPoint {
        /// The file to replace.
        path: PathBuf,
    },
    /// The value is set through an environment variable.
    #[error("`{key}` comes from the environment variable {variable}; change it there")]
    FromEnv {
        /// The key.
        key: &'static str,
        /// The variable its `_env` key names.
        variable: String,
    },
    /// The value is set through a file.
    #[error("`{key}` comes from the file {}; change it there", .path.display())]
    FromFile {
        /// The key.
        key: &'static str,
        /// The file its `_file` key names.
        path: PathBuf,
    },
    /// The value sits in `config.toml`, which cannot be replaced, and a value kept anywhere else
    /// would be hidden by the one in it.
    #[error("`{key}` is set in {}, which cannot be replaced, so it cannot be changed: {source}", .path.display())]
    HeldByConfig {
        /// The key.
        key: &'static str,
        /// The settings file.
        path: PathBuf,
        /// Why the file cannot be replaced.
        source: Box<WriteError>,
    },
    /// The new original owner could not be kept on the replacement.
    #[error("cannot give the new {} the owner of the old one ({reason}); run fusenet as that user, or edit the file by hand", .path.display())]
    Owner {
        /// The file to replace.
        path: PathBuf,
        /// What the OS said.
        reason: io::Error,
    },
    /// The system has no random bytes to give.
    #[error("cannot get random bytes from the system: {0}")]
    Random(String),
    /// Reading or writing failed in a way no rule above covers.
    #[error("cannot {action} {}: {source}", .path.display())]
    Io {
        /// What was being done, like `write` or `sync`.
        action: &'static str,
        /// The file or directory.
        path: PathBuf,
        /// What the OS said.
        source: io::Error,
    },
    /// The existing file cannot be read back, so its state is unknown.
    #[error(transparent)]
    Read(ConfigError),
    /// A reload found a secret whose source gives nothing, and nothing else that holds it, so
    /// the settings that were read before stay.
    #[error("Not reloaded: {0}")]
    NotReloaded(Unresolved),
}

/// The source of a secret that gives nothing: what a reload names when it refuses.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Unresolved {
    /// An `_env` key names this variable, which is not set.
    #[error(
        "the environment variable {0} is not set. Set it and restart fusenet, or put the value back in config.toml."
    )]
    Env(String),
    /// A `_file` key names this file, which is missing or empty.
    #[error(
        "{} is missing or empty. Put the value in it, or put the value back in config.toml.",
        .0.display()
    )]
    File(PathBuf),
}
