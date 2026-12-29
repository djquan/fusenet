//! What a running job tells its observers: a progress snapshot and a stream of events.

use std::sync::Arc;
use std::time::Duration;

use fusenet_nzb::FileKind;
use fusenet_yenc::DecodeError;

use crate::ids::{FileIndex, SegmentIndex, ServerId};
use crate::report::{ArchiveFormat, UncoveredMissing};
use crate::state::JobState;

/// A snapshot of a job, cheap to read at any time through
/// [`JobHandle::progress`](crate::JobHandle::progress).
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Progress {
    /// Where the job is.
    pub state: JobState,
    /// The size of the files in decoded bytes. An estimate built from the NZB until the first
    /// article of each file reports the real size.
    pub bytes_total: u64,
    /// Decoded bytes written to disk.
    pub bytes_done: u64,
    /// Decoded bytes per second while the job downloads: bytes over fetching time, the last few
    /// seconds weighing most. Zero whenever its connections do not fetch (it is paused, waits
    /// for the download slot, has yielded it, waits for the post gate or post-processes) and for
    /// its first two seconds of fetching. A pause does not reset it: a resume reads the speed
    /// from before.
    pub bytes_per_sec: u64,
    /// Segments the job fetches, plus the numbers the NZB lists as missing from the start.
    pub segments_total: u32,
    /// Segments written to disk.
    pub segments_done: u32,
    /// Segments that could not be fetched or were rejected.
    pub segments_missing: u32,
    /// Connections that are open right now.
    pub connections_active: u16,
    /// How far verification, repair or extraction has come, from 0 to 1. `None` outside those
    /// stages.
    pub stage_fraction: Option<f32>,
    /// True while the job is queued, downloading or paused in its first download, and false from
    /// the moment that download is over: through post-processing and any recovery volumes it
    /// fetches, which also show as [`Downloading`](JobState::Downloading).
    pub first_pass: bool,
    /// True while downloading PAR2 recovery volumes after the first pass.
    /// Watch readers can miss the verification step between the two downloads.
    pub fetching_recovery: bool,
    /// True while the job's download is over and it waits for the post gate, which another
    /// job holds: one job verifies, repairs and unpacks at a time.
    pub waiting_to_post: bool,
    /// How much of this attempt ran before a failure or cancellation. Successful jobs
    /// report individual stages in [`JobReport::timings`](crate::JobReport::timings).
    pub stopped_after: Option<RunTime>,
    /// Bytes read from each server in this run, by the position of the server in
    /// [`JobHandle::servers`](crate::JobHandle::servers): every answer to a `BODY` request after
    /// its status line, whether the article arrived, was rejected, or broke off. A resumed job
    /// starts again at zero, so a caller that keeps totals adds each run's counts.
    pub server_bytes: Arc<[u64]>,
    /// The articles each server answered in this run, by the position of the server in
    /// [`JobHandle::servers`](crate::JobHandle::servers), counted as [`server_bytes`] is.
    ///
    /// [`server_bytes`]: Self::server_bytes
    pub server_articles: Arc<[ServerArticles]>,
}

/// Time spent on a stopped job, excluding waits for a download or post-processing slot.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct RunTime {
    /// Time in the download, including any fetch of recovery volumes.
    pub download: Duration,
    /// Time in the post-processor, across all passes.
    pub processing: Duration,
}

/// How many articles one server answered in one run of a job.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ServerArticles {
    /// Articles that arrived intact.
    pub fetched: u32,
    /// Articles the server did not have or sent damaged. An article that broke off on the wire
    /// and one that is asked for again after a failure that may pass are in neither count.
    pub missing: u32,
}

impl Progress {
    pub(crate) fn new(
        state: JobState,
        bytes_total: u64,
        segments_total: u32,
        servers: usize,
    ) -> Self {
        Self {
            state,
            bytes_total,
            bytes_done: 0,
            bytes_per_sec: 0,
            segments_total,
            segments_done: 0,
            segments_missing: 0,
            connections_active: 0,
            stage_fraction: None,
            first_pass: true,
            fetching_recovery: false,
            waiting_to_post: false,
            stopped_after: None,
            server_bytes: vec![0; servers].into(),
            server_articles: vec![ServerArticles::default(); servers].into(),
        }
    }
}

/// One file of a job as it stands: what [`JobControl::files`](crate::JobControl::files) lists,
/// one entry for each file of the NZB, in its order.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct FileStatus {
    /// The file's place in the NZB.
    pub file: FileIndex,
    /// The name it has, or will have, in the job's directory: what its articles say, else what
    /// the NZB's subject suggests. PAR2 data may rename it once it is verified.
    pub name: String,
    /// What the NZB's name for it suggests it is.
    pub kind: FileKind,
    /// Its size in decoded bytes: what its articles declare, else the NZB's estimate.
    pub bytes: u64,
    /// Decoded bytes of it on disk.
    pub bytes_done: u64,
    /// Its segments: the ones the NZB lists and the numbers it leaves out.
    pub segments: u32,
    /// Segments of it on disk.
    pub segments_done: u32,
    /// Segments that will not be in it: not fetched, rejected, or left out of the NZB.
    pub segments_missing: u32,
    /// Where it is.
    pub stage: FileStage,
}

/// Where a file of a job is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum FileStage {
    /// The job does not fetch it: a PAR2 recovery volume no repair has asked for yet.
    Skipped,
    /// Nothing of it has been asked for.
    Queued,
    /// Its segments are being fetched and written.
    Downloading,
    /// Every segment of it is settled and the file is in the work directory, holes and all.
    Done,
    /// Every segment of it is settled and none arrived, so there is no file.
    Missing,
}

/// Something that happened to a job. The events of one job arrive in the order they happened.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum JobEvent {
    /// The job moved from one state to another.
    StateChanged {
        /// The state it left.
        from: JobState,
        /// The state it entered.
        to: JobState,
    },
    /// A server cannot be used any more.
    ServerUnavailable {
        /// The server.
        server: ServerId,
        /// Why.
        reason: ServerFailure,
    },
    /// A segment will not be in its file.
    SegmentMissing {
        /// The file the segment belongs to.
        file: FileIndex,
        /// The segment's position in the file.
        segment: SegmentIndex,
        /// Why it is missing.
        reason: MissingReason,
    },
    /// A finished file got the name the article headers gave it, which differs from the NZB's.
    FileRenamed {
        /// The file.
        file: FileIndex,
        /// The name the NZB subject suggested.
        from: String,
        /// The name the file has now.
        to: String,
    },
    /// The job continues an earlier run: its work directory holds segments that are already
    /// in their files, and they are not fetched again. Sent once, right after the job starts.
    Resumed {
        /// How many segments the earlier run left in their files.
        segments: u32,
        /// How many decoded bytes they are.
        bytes: u64,
    },
    /// Verification found damage that PAR2 recovery blocks can repair, or cannot.
    RepairPlanned {
        /// Slices to rebuild, each needing one recovery block.
        blocks_needed: u32,
        /// Recovery blocks the post offers, downloaded or not. A volume not yet read whose name
        /// does not say its count offers as many as its size in the NZB allows, a guess when the
        /// NZB guessed at that size.
        blocks_available: u32,
    },
    /// A RAR set is being unpacked while the download still runs. Sent once, when the first
    /// volume has been opened; the volumes after it are read as they arrive, and the job's state
    /// stays [`Downloading`](crate::JobState::Downloading) meanwhile.
    DirectUnpackStarted {
        /// The name of the first volume.
        archive: String,
    },
    /// What was unpacked while the download ran is not used. Post-processing unpacks the set
    /// again, after it has repaired what needs it, exactly as it does when nothing was unpacked
    /// early, so the job's result is the same either way. The sets of the post are judged in the
    /// order post-processing unpacks them, and every set after one that is unpacked after the
    /// download is unpacked after it too.
    DirectUnpackDiscarded {
        /// The set's first volume.
        archive: String,
        /// Why.
        reason: DirectUnpackDiscard,
    },
    /// Something the user may want to know that did not stop the job.
    Warning(JobWarning),
}

/// Why unpacking a set while it downloaded did not give the job's files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum DirectUnpackDiscard {
    /// A volume came with articles missing, or damaged, or PAR2 found it damaged, or it did not
    /// end as the unpacker read it while it downloaded: bytes written again, or another length.
    DamagedVolume,
    /// Unpacking the volumes as they came failed: a password that is missing or wrong, a feature
    /// that is not supported, or an archive that is damaged. Post-processing reports it if it
    /// still holds once the job has its files.
    Failed,
    /// What post-processing made of the post is not the set that was unpacked: other volumes, or
    /// a name that the unpacked files and a downloaded file or another set share.
    DifferentSet,
    /// The disk had too little room for the rest of the download beside the unpacked files.
    NoRoom,
    /// A set that post-processing unpacks before this one is unpacked after the download, and
    /// the paths it takes decide the paths this one's files get.
    EarlierSet,
    /// Another set is not unpacked with the first password, so every set is unpacked after the
    /// download with each password in turn.
    Password,
}

/// A [`JobEvent::Warning`], typed so callers need not read prose.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum JobWarning {
    /// The NZB parsed, but the parser had to drop items or estimate segment sizes.
    NzbRepaired {
        /// How many items it dropped or gave an estimated size.
        warnings: usize,
    },
    /// An article's file name cannot be one path component, so the file got a generated name.
    UnsafeFileName {
        /// The file.
        file: FileIndex,
    },
    /// The articles of one file disagreed about its size, and the minority was rejected.
    DisputedFileLayout {
        /// The file.
        file: FileIndex,
        /// How many segments the majority outvoted.
        rejected_segments: u32,
    },
    /// The articles of a complete file wrote some of the same bytes, or left bytes that no
    /// missing segment explains. The file is damaged and counts as an unlisted missing segment.
    InconsistentFileLayout {
        /// The file.
        file: FileIndex,
        /// Two articles wrote some of the same bytes.
        overlapping: bool,
        /// Bytes of the file were written by no article.
        uncovered: bool,
    },
    /// A connection failed, or could not be made. The engine reconnects after a wait that
    /// grows with every failure in a row. Reported once for each run of failures.
    ConnectionLost {
        /// The server.
        server: ServerId,
        /// Why.
        failure: ServerFailure,
    },
    /// A server failed to deliver anything for too long, so it gets no connections for a
    /// while. What only it can serve waits; what others can serve goes on.
    ServerPenalised {
        /// The server.
        server: ServerId,
        /// How long it is left alone.
        duration: Duration,
    },
    /// A server refused a connection because it has too many, so the engine uses fewer.
    ConnectionLimit {
        /// The server.
        server: ServerId,
        /// How many connections the engine now allows itself.
        connections: u16,
    },
    /// The resume journal could not be written. The download goes on, but a rerun cannot
    /// resume from the point the job has reached.
    JournalFailed {
        /// What the OS said.
        reason: String,
    },
    /// The post has PAR2 files but none holds a usable recovery set, so nothing could be
    /// verified. Per-article checksums are all that vouch for the files.
    NoUsableRecoveryData,
    /// Files whose names gave no clue never arrived, while every file the PAR2 set describes
    /// is complete. An obfuscated post names its PAR2 files that way, so the job still
    /// succeeds, but if they were payload the set does not cover, the output lacks them.
    UncoveredSegmentsMissing(UncoveredMissing),
    /// The post holds an archive in a format the engine leaves packed by default. It goes into the
    /// output as it was posted, and the job still succeeds.
    ArchiveLeftPacked {
        /// The archive's name in the output directory.
        name: String,
        /// Its format.
        format: ArchiveFormat,
    },
    /// An observer fell behind, so events were dropped. State is still correct in
    /// [`Progress`].
    EventsDropped {
        /// How many events it missed.
        count: u64,
    },
}

/// Why a server cannot be used.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ServerFailure {
    /// The server refused the login.
    #[error("authentication failed: {0}")]
    AuthFailed(String),
    /// The server has no room for another connection.
    #[error("connection limit reached: {0}")]
    ConnectionLimit(String),
    /// Connecting, the TLS handshake, or an established connection failed in a way that might
    /// pass: timeout, reset, a 400 reply.
    #[error("unreachable: {0}")]
    Unreachable(String),
    /// The server or the configuration is wrong in a way a retry cannot fix.
    #[error("protocol failure: {0}")]
    Protocol(String),
}

/// Why a segment is not in its file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum MissingReason {
    /// The server answered that it does not have the article.
    ArticleNotFound,
    /// The article arrived but is damaged or cannot be placed.
    Corrupt(CorruptReason),
    /// The article contradicted the size the other articles of its file agreed on.
    Outlier,
    /// Every server that was asked failed in ways that may pass (timeouts, resets, replies that
    /// are not answers) more often than the engine retries.
    ServerFailed,
}

/// What is wrong with an article that arrived.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum CorruptReason {
    /// The body is not yEnc.
    NoYencHeader,
    /// A `=ybegin`, `=ypart` or `=yend` line is malformed.
    BadHeader,
    /// The decoded size differs from the declared one.
    SizeMismatch,
    /// The CRC32 does not match.
    CrcMismatch,
    /// The body ended before the article did.
    Truncated,
    /// The data lines are malformed.
    BadData,
    /// The part is larger than the largest article the engine accepts.
    TooLarge,
    /// The part's byte range does not fit the file it claims to belong to.
    BadRange,
    /// A file made of several segments has an article without a `=ypart` line, so nothing says
    /// where its bytes go.
    Unplaceable,
}

impl From<&DecodeError> for CorruptReason {
    fn from(error: &DecodeError) -> Self {
        match error {
            DecodeError::NoHeader => Self::NoYencHeader,
            DecodeError::BadHeader { .. } => Self::BadHeader,
            DecodeError::OutputTooSmall { .. } => Self::TooLarge,
            DecodeError::SizeMismatch { .. } => Self::SizeMismatch,
            DecodeError::CrcMismatch { .. } => Self::CrcMismatch,
            DecodeError::Truncated => Self::Truncated,
            DecodeError::TrailingAfterTerminator | DecodeError::DanglingEscape => Self::BadData,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_decode_error_maps_to_a_reason() {
        let cases = [
            (DecodeError::NoHeader, CorruptReason::NoYencHeader),
            (
                DecodeError::BadHeader {
                    line: fusenet_yenc::HeaderLine::Part,
                },
                CorruptReason::BadHeader,
            ),
            (
                DecodeError::OutputTooSmall {
                    needed: 9,
                    capacity: 1,
                },
                CorruptReason::TooLarge,
            ),
            (
                DecodeError::SizeMismatch {
                    expected: 1,
                    actual: 2,
                },
                CorruptReason::SizeMismatch,
            ),
            (
                DecodeError::CrcMismatch {
                    expected: 1,
                    actual: 2,
                },
                CorruptReason::CrcMismatch,
            ),
            (DecodeError::Truncated, CorruptReason::Truncated),
            (DecodeError::TrailingAfterTerminator, CorruptReason::BadData),
            (DecodeError::DanglingEscape, CorruptReason::BadData),
        ];
        for (error, want) in cases {
            assert_eq!(CorruptReason::from(&error), want, "{error}");
        }
    }

    #[test]
    fn a_new_progress_has_done_nothing() {
        let progress = Progress::new(JobState::Queued, 10, 2, 3);
        assert_eq!((progress.bytes_total, progress.segments_total), (10, 2));
        assert_eq!(progress.bytes_done + u64::from(progress.segments_done), 0);
        assert_eq!(progress.stage_fraction, None);
        assert_eq!(*progress.server_bytes, [0, 0, 0]);
        assert_eq!(*progress.server_articles, [ServerArticles::default(); 3]);
        assert!(progress.first_pass);
        assert!(!progress.waiting_to_post);
        assert!(!progress.fetching_recovery);
    }
}
