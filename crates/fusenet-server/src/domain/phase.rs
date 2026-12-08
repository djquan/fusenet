//! The stages of a job's life, as a tree. Each stage holds exactly the facts that belong to it, so
//! a finished job with no outcome, a grabbing job with a content hash, or a server step on a job
//! that is not active cannot be written down.

use std::fmt;
use std::path::{Path, PathBuf};

use fusenet::JobId;
use serde::{Deserialize, Serialize};

use super::{FailKind, ScriptOutput, Source, Target, Timestamp};

/// What a job has once its NZB is stored: the id of the NZB, which names its file in `nzb/` and
/// its work directory, and where the job's folder goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fetched {
    /// The SHA-256 of the decompressed NZB.
    pub content: JobId,
    /// Where the job's folder goes.
    pub target: Target,
}

/// Which key an `addurl` came with, which decides how far its fetch may reach (HP12).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Credential {
    /// The full key: a private address is fine.
    Full,
    /// The NZB key: a private address only for a host `addurl_allowed_hosts` lists. It is also
    /// what a feed key's add gets, and what a row from before the credential was kept gets.
    Nzb,
}

impl Credential {
    /// The text the `fetch_credential` column holds.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Nzb => "nzb",
        }
    }

    /// The credential a stored text names.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "full" => Some(Self::Full),
            "nzb" => Some(Self::Nzb),
            _ => None,
        }
    }
}

/// The real URL of an `addurl` job, key values and all, with the key it came with.
/// [`Source::Url`](super::Source) holds the copy with them blanked, which is the only one a log,
/// a page or an API answer may show. This one lives on the row only while the job is fetching,
/// or after the fetch failed and a retry needs it, and its `Debug` prints nothing of it.
#[derive(Clone, PartialEq, Eq)]
pub struct FetchUrl {
    url: String,
    credential: Credential,
}

impl FetchUrl {
    /// The URL as the client gave it, added with `credential`.
    pub fn new(url: impl Into<String>, credential: Credential) -> Self {
        Self {
            url: url.into(),
            credential,
        }
    }

    /// The URL, secrets included.
    pub fn expose(&self) -> &str {
        &self.url
    }

    /// The key it was added with.
    pub fn credential(&self) -> Credential {
        self.credential
    }
}

impl fmt::Debug for FetchUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "FetchUrl(.., {:?})", self.credential)
    }
}

/// The release a job was grabbed as. The indexer's name and the title are copies, so history
/// never shows a wrong release after the `release` row is pruned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseLink {
    /// The `release` row, while it lives.
    pub id: Option<i64>,
    /// The indexer's name when the job was linked.
    pub indexer: String,
    /// The release's title when the job was linked.
    pub title: String,
}

/// Where a job is in its life. The stored `phase` column is [`PhaseKind`](super::PhaseKind).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Phase {
    /// An `addurl` job whose NZB is not fetched yet, so it has no content and no target.
    Grabbing {
        /// Where to fetch the NZB from.
        url: FetchUrl,
        /// The fetches tried so far.
        attempts: u32,
        /// When to try next.
        next_try: Timestamp,
    },
    /// A job with its NZB stored, in the queue.
    Queued {
        /// The NZB and the target.
        nzb: Fetched,
        /// Whether it waits, is held, or is with the engine.
        state: QueueState,
    },
    /// A job in history.
    Finished(Outcome),
}

/// What a queued job is doing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QueueState {
    /// Queued, not submitted.
    Waiting,
    /// Waiting for a cause outside the job to clear.
    Held(Hold),
    /// Submitted to the engine. The live stage is in memory, never stored.
    Active {
        /// The step the server does after the engine finished, once it has begun.
        post: Option<PostStep>,
    },
}

/// Why a job is held, with what the cause needs to be released.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Hold {
    /// No server delivers an article.
    Servers {
        /// When the hold began.
        since: Timestamp,
        /// When to probe the servers again.
        next_probe: Timestamp,
    },
    /// This job does not fit on the disk of `path`.
    Disk {
        /// The bytes the job itself needs free, beside what the engine's running jobs are
        /// promised on that disk when the hold is looked at again.
        needed: u64,
        /// A directory on the short disk.
        path: PathBuf,
        /// When the hold began.
        since: Timestamp,
    },
    /// The work directory is in use elsewhere, or an I/O error stopped the job.
    Busy {
        /// When the hold began.
        since: Timestamp,
        /// When to try again.
        next_try: Timestamp,
    },
}

/// The cause of a hold, without its facts: the `hold` column.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HoldKind {
    /// No server delivers an article.
    Servers,
    /// A job does not fit on its disk.
    Disk,
    /// The work directory is in use, or an I/O error.
    Busy,
}

impl HoldKind {
    /// The text the `hold` column holds.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Servers => "servers",
            Self::Disk => "disk",
            Self::Busy => "busy",
        }
    }

    /// The cause the column text names.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "servers" => Some(Self::Servers),
            "disk" => Some(Self::Disk),
            "busy" => Some(Self::Busy),
            _ => None,
        }
    }
}

impl Hold {
    /// Which cause this is.
    pub const fn kind(&self) -> HoldKind {
        match self {
            Self::Servers { .. } => HoldKind::Servers,
            Self::Disk { .. } => HoldKind::Disk,
            Self::Busy { .. } => HoldKind::Busy,
        }
    }

    /// When the hold began.
    pub const fn since(&self) -> Timestamp {
        match self {
            Self::Servers { since, .. } | Self::Disk { since, .. } | Self::Busy { since, .. } => {
                *since
            }
        }
    }
}

/// A rename the server plans in the `Moving` step.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rename {
    /// The file's path now.
    pub from: PathBuf,
    /// The path it gets.
    pub to: PathBuf,
}

/// What the server stores before the first step it does after the engine finished, so a restart
/// can redo the step: the published files and the planned renames. A rename is skipped when its
/// `from` is gone and its `to` exists.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PostInput {
    /// The files the engine published.
    pub files: Vec<PathBuf>,
    /// The renames to make.
    pub renames: Vec<Rename>,
    /// For a step run again for its script, what history had of the job's download, which the
    /// step keeps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub earlier: Option<Earlier>,
}

/// What history had of a job whose script runs again: the download's time and bytes, the time its
/// steps took, and the stages before `Moving`. The rerun writes its own `Moving` and `Script`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Earlier {
    /// [`Report::download_secs`].
    pub download_secs: u64,
    /// [`Report::postproc_secs`].
    pub postproc_secs: u64,
    /// [`Report::bytes_fetched`].
    pub bytes_fetched: u64,
    /// [`Report::stage_log`] without its `Moving` and `Script`.
    pub stage_log: Vec<StageEntry>,
}

impl Earlier {
    fn of(report: &Report) -> Self {
        Self {
            download_secs: report.download_secs,
            postproc_secs: report.postproc_secs,
            bytes_fetched: report.bytes_fetched,
            stage_log: report
                .stage_log
                .iter()
                .filter(|entry| !matches!(entry.name.as_str(), "Moving" | "Script"))
                .cloned()
                .collect(),
        }
    }
}

impl PostInput {
    /// The input of the step a job runs again because its script failed, with what history had
    /// of it: its files are in their folder already, so there is nothing to look for or rename.
    /// The step the engine's end stores always lists the files the engine published, so it is
    /// never this.
    pub fn script_again(report: Option<&Report>) -> Self {
        Self {
            earlier: report.map(Earlier::of),
            ..Self::default()
        }
    }

    /// Whether this is the input of a step run again for its script.
    pub fn is_script_again(&self) -> bool {
        self.files.is_empty() && self.renames.is_empty()
    }
}

/// A step the server does after the engine finished a job, with the input it stored first. The
/// row is `active` until the step is done and the outcome is written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PostStep {
    /// Renames and permissions.
    Moving(PostInput),
    /// The job's script, after the `Moving` step put the folder in place. It is stored before the
    /// script starts, so a restart that finds it knows the script may have run, and does not run
    /// it twice.
    Running {
        /// What the `Moving` step stored.
        input: PostInput,
        /// When the script was started: the `script_started` column.
        started: Timestamp,
    },
}

impl PostStep {
    /// The input the step stored.
    pub const fn input(&self) -> &PostInput {
        match self {
            Self::Moving(input) | Self::Running { input, .. } => input,
        }
    }

    /// The text the `post_step` column holds.
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Moving(_) => "moving",
            Self::Running { .. } => "running",
        }
    }
}

/// How one stage went, for the history's stage log.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageEntry {
    /// The stage: `Source`, `Download`, `Servers`, `Repair`, and so on.
    pub name: String,
    /// What happened in it, one line each.
    pub actions: Vec<String>,
}

/// What a job that ran reports to history.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// Seconds from the first submit to the engine's end.
    pub download_secs: u64,
    /// Seconds the server's steps and the engine's after-download stages took.
    pub postproc_secs: u64,
    /// The bytes fetched from the servers, repeats included.
    pub bytes_fetched: u64,
    /// The stages, in order.
    pub stage_log: Vec<StageEntry>,
    /// What the job's script left, for a job that had one when its server step ran.
    pub script: Option<ScriptOutput>,
}

impl Report {
    /// What history shows of a job that ended in an error: where it came from, and why it ended.
    /// SABnzbd writes the same two entries for a download that failed.
    pub fn failed(source: &Source, message: &str, bytes_fetched: u64) -> Self {
        Self {
            download_secs: 0,
            postproc_secs: 0,
            bytes_fetched,
            stage_log: vec![
                StageEntry {
                    name: "Source".into(),
                    actions: vec![source.line()],
                },
                StageEntry {
                    name: "Download".into(),
                    actions: vec![message.to_owned()],
                },
            ],
            script: None,
        }
    }
}

/// How a finished job ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Every file is in `storage`.
    Completed {
        /// The NZB and the target.
        nzb: Fetched,
        /// The finished folder.
        storage: PathBuf,
        /// When the outcome was committed.
        finished: Timestamp,
        /// How it went.
        report: Report,
    },
    /// The job ended in an error.
    Failed {
        /// The NZB and the target. `None` only for a failed fetch.
        nzb: Option<Fetched>,
        /// The URL a retry fetches again. Set exactly when `nzb` is `None`.
        fetch_url: Option<FetchUrl>,
        /// What kind of failure.
        kind: FailKind,
        /// What history shows as the fail message.
        message: String,
        /// Where the files are. `None` for a failed fetch, and for a job that never ran.
        storage: Option<Storage>,
        /// Set by the power-loss rule: the engine's journal may trust data pages that never
        /// reached the disk, so a retry discards the work directory first.
        journal_untrusted: bool,
        /// When the outcome was committed.
        finished: Timestamp,
        /// How it went, if the job ran.
        report: Option<Report>,
    },
}

/// Where a failed job's files are, which says who may delete them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Storage {
    /// The engine's work directory for the job's NZB. Only the engine's discard removes it, and
    /// not while another job has the same NZB.
    Work(PathBuf),
    /// The folder the job's server step published to before it failed: the user's, as a
    /// completed job's folder is.
    Published(PathBuf),
}

impl Storage {
    /// The folder.
    pub fn path(&self) -> &Path {
        match self {
            Self::Work(path) | Self::Published(path) => path,
        }
    }
}

/// What the live snapshot says about an active job. Never stored, so none outlives a restart.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LiveStage {
    /// Handed to the engine, with nothing fetched yet.
    Submitted,
    /// Fetching the first pass.
    Downloading,
    /// Fetching recovery volumes after a verify.
    Fetching,
    /// Paused in place, keeping the engine's slot.
    PausedInPlace,
    /// Downloaded, and waiting for the job the engine post-processes before its own turn.
    Waiting,
    /// Verifying.
    Verifying,
    /// Repairing.
    Repairing,
    /// Extracting, the engine's publish included.
    Extracting,
    /// The server's step after the engine, renames and permissions.
    Moving,
    /// The job's script.
    Running,
}
