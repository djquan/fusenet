//! What a finished job reports.

use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

use fusenet_nzb::FileKind;

use crate::events::{MissingReason, ServerFailure};
use crate::ids::{FileIndex, JobId, SegmentIndex, ServerId};

/// The outcome of a job that did not fail.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct JobReport {
    /// The job.
    pub id: JobId,
    /// The job's name, the last component of [`output_dir`](Self::output_dir).
    pub name: String,
    /// The directory the files are in.
    pub output_dir: PathBuf,
    /// The files in the output directory: the downloaded and repaired files in NZB order, then
    /// what was unpacked from archives. A file with no usable segment is not here unless repair
    /// rebuilt it.
    pub files: Vec<OutputFile>,
    /// Files the job chose not to fetch.
    pub skipped: Vec<SkippedFile>,
    /// Segments that are not in their files.
    pub missing: Vec<MissingSegment>,
    /// Segments that are missing though no listed segment says so, in the files the job
    /// fetched: numbers the NZB leaves out between the ones it lists; numbers past the last one
    /// it lists that the subject's `(1/N)` total promises, unless an article of the file reached
    /// the end its yEnc `size` gives; and one for each file whose articles overlapped or left
    /// bytes unwritten with nothing missing to explain it.
    pub unlisted_segments: u32,
    /// Files that never arrived, whose names gave no clue, while every file the PAR2 set
    /// describes is complete. They did not fail the job. Their segments are counted in
    /// [`missing`](Self::missing), and the numbers the NZB leaves out of them in
    /// [`unlisted_segments`](Self::unlisted_segments). See
    /// [`JobWarning::UncoveredSegmentsMissing`](crate::JobWarning::UncoveredSegmentsMissing).
    pub uncovered_missing: Option<UncoveredMissing>,
    /// Segments an earlier run had left in their files, which this run did not fetch.
    pub resumed_segments: u32,
    /// An earlier run of the job had put every file in the output directory, and its caller
    /// had not acknowledged it with [`Engine::acknowledge`](crate::Engine::acknowledge). This
    /// run fetched and processed nothing, and the counts and timings below are zero.
    pub finished_earlier: bool,
    /// Files of the PAR2 recovery set that did not verify after the download.
    pub damaged_files: u32,
    /// What repair rebuilt, if it had to.
    pub repair: Option<RepairReport>,
    /// Files unpacked from archives.
    pub extracted_files: u32,
    /// Their size in bytes.
    pub extracted_bytes: u64,
    /// The files of at least one set came from unpacking it while the download ran, and were
    /// not unpacked again.
    pub direct_unpack: bool,
    /// Archives the engine leaves packed by default, which are in the output as they were posted.
    pub left_packed: Vec<PackedArchive>,
    /// The intermediate files, PAR2 data and unpacked archive volumes, that are not in the
    /// output, by name.
    pub removed: Vec<String>,
    /// What each server delivered.
    pub servers: Vec<ServerReport>,
    /// How long each stage took.
    pub timings: StageTimings,
    /// What the buffers the articles passed through cost.
    pub buffers: BufferStats,
}

impl JobReport {
    /// Segments that are not in their files, listed or not.
    pub fn missing_segments(&self) -> u32 {
        u32::try_from(self.missing.len())
            .unwrap_or(u32::MAX)
            .saturating_add(self.unlisted_segments)
    }
}

/// A file in the output directory.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct OutputFile {
    /// The file's position in the NZB. `None` for a file unpacked from an archive, or one that
    /// repair made because the post never delivered it.
    pub file: Option<FileIndex>,
    /// Where it is.
    pub path: PathBuf,
    /// Its size in bytes, as the articles declared it.
    pub size: u64,
    /// What the NZB's subject suggests it is. A guess. Unpacked and rebuilt files are
    /// [`FileKind::Payload`].
    pub kind: FileKind,
}

/// An archive format the engine leaves packed by default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ArchiveFormat {
    /// A 7z archive.
    SevenZip,
    /// A zip archive.
    Zip,
}

impl fmt::Display for ArchiveFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::SevenZip => "7z",
            Self::Zip => "zip",
        })
    }
}

/// An archive that is in the output as it was posted, because the engine does not unpack its
/// format.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PackedArchive {
    /// The archive's name in the output directory.
    pub name: String,
    /// Its format.
    pub format: ArchiveFormat,
}

/// What PAR2 repair did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct RepairReport {
    /// Slices rebuilt, one recovery block each.
    pub slices_rebuilt: u32,
    /// Bytes written into repaired files.
    pub bytes_written: u64,
    /// Files repair opened for writing.
    pub files_touched: u32,
}

/// A file the job did not fetch.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SkippedFile {
    /// The file's position in the NZB.
    pub file: FileIndex,
    /// The name the NZB's subject suggests.
    pub name_guess: Option<String>,
    /// PAR2 recovery blocks the file would have added, or `None` when its name does not say.
    /// Post-processing fetches such a file when verification finds damage it can repair.
    pub recovery_blocks: Option<u32>,
    /// Its size as the NZB lists it, in encoded bytes.
    pub estimated_bytes: u64,
    /// The NZB left out the size of at least one of its articles, so `estimated_bytes` is in
    /// part a guess and no bound on the file's size.
    pub size_guessed: bool,
}

/// Files of a post that never arrived and whose names gave no clue, while every file its PAR2
/// set describes is complete. An obfuscated post names its PAR2 files that way, so they were
/// likely PAR2 files, but they may be payload the set does not cover.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UncoveredMissing {
    /// How many files.
    pub files: u32,
    /// Their segments: those the NZB lists, and the numbers it leaves out.
    pub segments: u32,
    /// One file is lost, no PAR2 index arrived, and the NZB gives the file's size, at no more
    /// bytes than the smallest PAR2 file that did: it was likely the index.
    pub likely_index: bool,
}

/// A segment that is not in its file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct MissingSegment {
    /// The file it belongs to.
    pub file: FileIndex,
    /// Its position in the file.
    pub segment: SegmentIndex,
    /// Why it is missing.
    pub reason: MissingReason,
}

/// What one server delivered.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ServerReport {
    /// The server.
    pub server: ServerId,
    /// Articles that arrived intact.
    pub articles_fetched: u32,
    /// Articles that were missing or damaged.
    pub articles_missing: u32,
    /// Distinct segments left in the download by this server during this run.
    /// Resumed segments and articles discarded as outliers are not counted.
    pub segments_supplied: u32,
    /// Of those segments, how many another server tried and failed to supply.
    /// A server unavailable before it was asked is not a miss.
    pub segments_rescued: u32,
    /// Another server was configured for this job with a better priority.
    pub is_backup: bool,
    /// Bytes read from the socket for article bodies, before decoding.
    pub bytes_fetched: u64,
    /// Times an article was asked for again after a failure that may pass.
    pub retries: u32,
    /// Why the job stopped using the server, if it did.
    pub unavailable: Option<ServerFailure>,
}

/// How long each stage took.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct StageTimings {
    /// From the first connection to the last article written, including recovery volumes the
    /// job fetched on demand.
    pub download: Duration,
    /// Matching files to PAR2 data, renaming them and checking them.
    pub verify: Duration,
    /// Rebuilding damaged files.
    pub repair: Duration,
    /// Unpacking archives.
    pub extract: Duration,
}

/// What connecting to one server found, from [`Engine::check_servers`](crate::Engine::check_servers).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ServerCheck {
    /// The server.
    pub server: ServerId,
    /// `Ok` if it accepted the connection and the login, or wants no login when none is
    /// configured, else why not.
    pub outcome: Result<(), ServerFailure>,
    /// How long connecting and logging in took, or took to fail.
    pub elapsed: Duration,
}

/// What asking one server for one article found, from
/// [`Engine::check_article`](crate::Engine::check_article).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ArticleCheck {
    /// The server.
    pub server: ServerId,
    /// `Ok(true)`: the body arrived whole. `Ok(false)`: the server answered that it does not
    /// have the article. `Err`: connecting, logging in or reading the body failed.
    pub outcome: Result<bool, ServerFailure>,
    /// How long connecting, logging in and fetching the body took, or took to fail.
    pub elapsed: Duration,
}

/// Replies to a bounded set of NNTP STAT requests, in the order asked.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ArticleSample {
    /// One entry per reply. A server may report an article present and still fail to serve it.
    /// A missing reply means no verdict, never an absent article.
    pub answers: Vec<bool>,
    /// What stopped the check early, if it reached the network.
    pub failure: Option<ServerFailure>,
}

/// What the buffers articles pass through on their way to disk cost, to show that the download
/// reuses its memory: each connection has a few small ones, whatever the size of its articles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct BufferStats {
    /// Buffers allocated over the whole job.
    pub allocated: u32,
    /// Their total size in bytes.
    pub allocated_bytes: u64,
    /// The most the job's connections may allocate.
    pub limit: u32,
}
