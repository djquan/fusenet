//! The messages the tasks of one job exchange. The scheduler task owns the segment table, each
//! connection task owns its socket, each writer thread owns its file handles, and these types
//! are all that cross between them. The one thing the writers share is the PAR2 layout, whose
//! files they claim to hash (see [`crate::hashing`]).

use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use fusenet_nntp::ArticleId;
use tokio::sync::oneshot;

use crate::buffers::Chunk;
use crate::events::{MissingReason, ServerFailure};
use crate::growth::Growth;
use crate::hashing::{Layout, WrittenHashes};
use crate::ids::FileIndex;
use crate::segments::SegRef;

/// Which connection task. Dense, so the scheduler indexes a vector with it.
pub(crate) type ConnId = usize;

/// What an article's `=ybegin` line says about its file. Segments of one file vote on the size,
/// and the majority decides; the name is theirs if they agree on it, else the NZB's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FileFacts {
    /// `None` when the name is not one safe path component.
    pub(crate) name: Option<String>,
    pub(crate) size: u64,
}

/// A segment for a connection to fetch.
#[derive(Debug)]
pub(crate) struct Assignment {
    pub(crate) segment: SegRef,
    pub(crate) article: ArticleId,
    pub(crate) group: Option<Arc<str>>,
    /// The articles the NZB says the file is in, which bound where an article can place its
    /// bytes.
    pub(crate) articles: u32,
    /// How long the article's answer may take in all, from the moment the connection starts
    /// reading it, whatever the server sends meanwhile. Time the connection spends waiting for
    /// the file's writer does not count.
    pub(crate) deadline: Duration,
    /// How many failures of the connection the scheduler had heard of when it sent this. A
    /// connection that has reported more takes it for one meant for its earlier life and
    /// returns it unasked: the scheduler had not yet seen the failure, nor started the backoff.
    pub(crate) generation: u32,
}

/// How a connection finished the segment it had.
#[derive(Debug)]
pub(crate) enum Finished {
    /// Decoded, and every byte handed to the file's writer, which reports when they are
    /// written.
    Decoded {
        segment: SegRef,
        facts: FileFacts,
        /// Where in the file the bytes go.
        offset: u64,
        /// Decoded bytes.
        len: usize,
        /// Bytes read from the socket.
        wire_bytes: u64,
    },
    /// No bytes for the file.
    Missing {
        segment: SegRef,
        reason: MissingReason,
        wire_bytes: u64,
    },
}

/// How far a connection got before it failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Phase {
    /// It was opening a connection: nothing was asked of the server.
    Connecting,
    /// Nothing at the server's address answered: the connection was refused or timed out.
    Unanswered,
    /// It had asked for the article.
    Fetching,
}

/// A connection that could not bring an article back. The task lives on and waits for its next
/// assignment; the scheduler decides when that comes.
#[derive(Debug)]
pub(crate) struct Failed {
    pub(crate) failure: ServerFailure,
    pub(crate) phase: Phase,
    pub(crate) segment: SegRef,
    /// Bytes of the reply that were read before it failed.
    pub(crate) wire_bytes: u64,
}

/// A request to a job's scheduler from the caller.
#[derive(Debug)]
pub(crate) enum Control {
    Pause(oneshot::Sender<()>),
    Resume(oneshot::Sender<()>),
    Cancel(oneshot::Sender<()>),
    /// Stop as a shutdown does and keep the work directory. Nobody is answered here: the job's
    /// task tells every [`JobControl`](crate::JobControl) how the job ended once it has.
    Suspend,
    /// A snapshot of every file.
    Files(oneshot::Sender<Vec<crate::events::FileStatus>>),
}

/// Everything the scheduler hears.
#[derive(Debug)]
pub(crate) enum Inbound {
    /// A connection opened.
    Connected {
        conn: ConnId,
    },
    /// A connection closed but its task lives on.
    Disconnected {
        conn: ConnId,
    },
    /// A connection task has nothing to do, and says how it finished its last segment.
    Ready {
        conn: ConnId,
        finished: Finished,
    },
    /// A connection task could not finish its segment.
    Failed {
        conn: ConnId,
        failed: Failed,
    },
    /// A connection task gives a segment back without an answer for it: its connection failed
    /// while the segment waited behind another in the pipeline, or the assignment was meant for
    /// its life before a failure. The server was not at fault for it.
    Returned {
        conn: ConnId,
        segment: SegRef,
    },
    Written(WriteReport),
    Finalized(FinalizeReport),
    /// The journal thread could not write, so the job can no longer be resumed from the point
    /// it has reached.
    JournalFailed(String),
    /// The recovery set a PAR2 file of the post describes.
    RecoveryIndex(Box<fusenet_par2::RecoverySet>),
    Control(Control),
}

/// A write that failed, with the file it was for.
#[derive(Debug)]
pub(crate) struct WriteFailure {
    pub(crate) path: PathBuf,
    pub(crate) source: io::Error,
}

/// A piece of an article for a writer to put in a file. An article's pieces reach its file's
/// writer in order, and the last one commits the article.
#[derive(Debug)]
pub(crate) struct WriteJob {
    pub(crate) segment: SegRef,
    /// The file size the article declared, used to size the file when it is created.
    pub(crate) file_size: u64,
    /// Where in the file the bytes go.
    pub(crate) offset: u64,
    /// How many bytes of the chunk to write.
    pub(crate) len: usize,
    pub(crate) chunk: Chunk,
    /// Set on the article's last piece, which may hold no bytes: the offset of the article's
    /// first byte. Its bytes then count as written, and the writer reports the article.
    pub(crate) commits_from: Option<u64>,
}

#[derive(Debug)]
pub(crate) enum WriterCommand {
    Write(WriteJob),
    /// An article whose pieces went to the file failed before its last: none of its bytes are
    /// the file's.
    Abort {
        segment: SegRef,
    },
    /// The scheduler rejected an article that committed, the `len` bytes at `offset`: the
    /// bytes it put in the file are no longer the file's, and the next article to claim them
    /// may write them.
    Disown {
        segment: SegRef,
        offset: u64,
        len: u64,
    },
    /// All segments of the file are in: set its final size and give it its final name.
    Finalize {
        file: FileIndex,
        name: String,
        size: u64,
    },
    /// What the PAR2 index says: hash the slices of the files as they are written.
    Index(Arc<Layout>),
    /// Someone reads `file` as it is written: tell `growth` how far it may.
    Follow {
        file: FileIndex,
        growth: Arc<Growth>,
    },
}

#[derive(Debug)]
pub(crate) struct WriteReport {
    pub(crate) segment: SegRef,
    /// Where in the file the article's bytes went.
    pub(crate) offset: u64,
    /// The article's bytes.
    pub(crate) len: usize,
    pub(crate) result: Result<Landed, WriteFailure>,
}

/// How much of a committed article is in its file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Landed {
    /// Every byte.
    Whole,
    /// Some of its bytes were another article's when it committed, and they still are: bytes
    /// an article committed are never written again unless the scheduler disowns it.
    Crowded,
}

#[derive(Debug)]
pub(crate) struct FinalizeReport {
    pub(crate) file: FileIndex,
    pub(crate) result: Result<FinalFile, WriteFailure>,
}

/// Where a finished file is.
#[derive(Debug)]
pub(crate) struct FinalFile {
    pub(crate) path: PathBuf,
    pub(crate) size: u64,
    /// Its PAR2 slice hashes, if they were made as it was written.
    pub(crate) hashes: Option<Arc<WrittenHashes>>,
}
