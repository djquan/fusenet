//! The resume journal: an append-only record of what a job has put in its files.
//!
//! ```text
//! record  = length u32 | crc32 u32 | payload        little endian, the CRC covers the payload
//! payload = tag u8 | fields
//! ```
//!
//! The first record names the job and the NZB layout it was written for. After it come
//! `Facts` (a file's name and size as its articles claimed them, numbered per file), `Done` (a
//! segment's bytes are at an offset of a partial file), `Finalized` (a partial file is in
//! `files/` under a name), `Reset` (everything recorded for a file is void) and `Scheduled`
//! (the job fetches a file it had planned to skip, a PAR2 recovery volume that repair needs;
//! a `Reset` leaves this standing). Replay stops
//! at the first record that is short or fails its CRC, and the file is cut there before
//! anything is appended: a record torn by `kill -9` costs only itself.
//!
//! A `Done` record is appended only after the positional write of its bytes returned, so a
//! process that dies leaves either both or only the bytes. A `Finalized` record goes the other
//! way: it is written, with every record before it, while the file still has its partial name,
//! because the move takes away the file those records point at. No record is fsynced: the
//! guarantee is against process death, where the page cache survives, and not against power
//! loss. Segments that ended up missing are not recorded; a rerun asks for them again, because
//! the servers may have changed.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use tokio::task::JoinHandle;

use crate::ids::JobId;
use crate::messages::{FileFacts, Inbound};

const VERSION: u16 = 1;

/// A payload longer than this is not a record. Names are at most 255 bytes.
const MAX_PAYLOAD: usize = 1024;

const FRAME: usize = 8;

const NO_NAME: u16 = u16::MAX;

const MAX_NAME: u16 = 512;

mod tag {
    pub(super) const HEADER: u8 = 0;
    pub(super) const FACTS: u8 = 1;
    pub(super) const DONE: u8 = 2;
    pub(super) const FINALIZED: u8 = 3;
    pub(super) const RESET: u8 = 4;
    pub(super) const SCHEDULED: u8 = 5;
}

/// What a journal was written for. A journal that names another job, or another reading of
/// the same NZB, is not this job's and is never replayed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Identity {
    pub(crate) job: JobId,
    /// A digest of the segment layout the NZB parsed to, so a parser that numbers segments
    /// differently cannot make old records point at the wrong bytes.
    pub(crate) layout: [u8; 32],
}

/// Why a journal cannot be used for this job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(crate) enum Mismatch {
    #[error("its journal has format version {0}, which this version does not read")]
    Version(u16),
    #[error("its journal belongs to another job")]
    Job,
    #[error("its journal numbers the segments differently from this version of fusenet")]
    Layout,
}

/// Where a segment's bytes are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Entry {
    /// Index into the file's `facts`.
    pub(crate) facts: u16,
    pub(crate) offset: u64,
    pub(crate) len: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Finalized {
    /// The name the file has in `files/`.
    pub(crate) name: String,
    pub(crate) size: u64,
}

/// What the journal says about one file.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct FileReplay {
    pub(crate) facts: Vec<FileFacts>,
    /// Indexed by segment; empty until the file has a record.
    pub(crate) done: Vec<Option<Entry>>,
    pub(crate) finalized: Option<Finalized>,
    /// The job fetches the file though its plan skipped it.
    pub(crate) scheduled: bool,
}

impl FileReplay {
    pub(crate) fn done_count(&self) -> usize {
        self.done.iter().flatten().count()
    }
}

/// Everything a journal's valid prefix says.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Replay {
    /// One per NZB file.
    pub(crate) files: Vec<FileReplay>,
    /// Bytes of the journal that are whole records. A shorter or empty journal is fresh.
    pub(crate) valid_len: u64,
}

impl Replay {
    fn empty(files: usize) -> Self {
        Self {
            files: vec![FileReplay::default(); files],
            valid_len: 0,
        }
    }

    #[cfg(test)]
    pub(crate) fn done_total(&self) -> usize {
        self.files.iter().map(FileReplay::done_count).sum()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Done {
    pub(crate) file: u32,
    pub(crate) segment: u32,
    pub(crate) facts: u16,
    pub(crate) offset: u64,
    pub(crate) len: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Record {
    Facts {
        file: u32,
        id: u16,
        facts: FileFacts,
    },
    Done(Done),
    Finalized {
        file: u32,
        name: String,
        size: u64,
    },
    Reset {
        file: u32,
    },
    Scheduled {
        file: u32,
    },
}

impl Record {
    /// Records the thread writes at once.
    fn is_commit(&self) -> bool {
        matches!(self, Self::Reset { .. })
    }
}

fn frame(buf: &mut Vec<u8>, fill: impl FnOnce(&mut Vec<u8>)) {
    let start = buf.len();
    buf.extend_from_slice(&[0; FRAME]);
    fill(buf);
    let payload = &buf[start + FRAME..];
    let length = u32::try_from(payload.len()).unwrap_or(u32::MAX);
    let crc = crc32fast::hash(payload);
    buf[start..start + 4].copy_from_slice(&length.to_le_bytes());
    buf[start + 4..start + FRAME].copy_from_slice(&crc.to_le_bytes());
}

/// A name is at most 255 bytes where it comes from; a longer one is written as no name, which
/// no reader accepts for a file that moved.
fn put_name(buf: &mut Vec<u8>, name: Option<&str>) {
    match name.and_then(|name| Some((name, u16::try_from(name.len()).ok()?))) {
        Some((name, length)) if length < MAX_NAME => {
            buf.extend_from_slice(&length.to_le_bytes());
            buf.extend_from_slice(name.as_bytes());
        }
        _ => buf.extend_from_slice(&NO_NAME.to_le_bytes()),
    }
}

pub(crate) fn encode_header(buf: &mut Vec<u8>, identity: &Identity) {
    frame(buf, |out| {
        out.push(tag::HEADER);
        out.extend_from_slice(&VERSION.to_le_bytes());
        out.extend_from_slice(identity.job.as_bytes());
        out.extend_from_slice(&identity.layout);
    });
}

pub(crate) fn encode(buf: &mut Vec<u8>, record: &Record) {
    frame(buf, |out| match record {
        Record::Facts { file, id, facts } => {
            out.push(tag::FACTS);
            out.extend_from_slice(&file.to_le_bytes());
            out.extend_from_slice(&id.to_le_bytes());
            out.extend_from_slice(&facts.size.to_le_bytes());
            put_name(out, facts.name.as_deref());
        }
        Record::Done(done) => {
            out.push(tag::DONE);
            out.extend_from_slice(&done.file.to_le_bytes());
            out.extend_from_slice(&done.segment.to_le_bytes());
            out.extend_from_slice(&done.facts.to_le_bytes());
            out.extend_from_slice(&done.offset.to_le_bytes());
            out.extend_from_slice(&done.len.to_le_bytes());
        }
        Record::Finalized { file, name, size } => {
            out.push(tag::FINALIZED);
            out.extend_from_slice(&file.to_le_bytes());
            out.extend_from_slice(&size.to_le_bytes());
            put_name(out, Some(name));
        }
        Record::Reset { file } => {
            out.push(tag::RESET);
            out.extend_from_slice(&file.to_le_bytes());
        }
        Record::Scheduled { file } => {
            out.push(tag::SCHEDULED);
            out.extend_from_slice(&file.to_le_bytes());
        }
    });
}

/// Reads the fields of a payload, and fails if one is cut short.
struct Fields<'a>(&'a [u8]);

impl<'a> Fields<'a> {
    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(count)?;
        self.0 = rest;
        Some(head)
    }

    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|bytes| bytes[0])
    }

    fn u16(&mut self) -> Option<u16> {
        self.take(2)
            .and_then(|bytes| bytes.try_into().ok())
            .map(u16::from_le_bytes)
    }

    fn u32(&mut self) -> Option<u32> {
        self.take(4)
            .and_then(|bytes| bytes.try_into().ok())
            .map(u32::from_le_bytes)
    }

    fn u64(&mut self) -> Option<u64> {
        self.take(8)
            .and_then(|bytes| bytes.try_into().ok())
            .map(u64::from_le_bytes)
    }

    fn name(&mut self) -> Option<Option<String>> {
        let length = self.u16()?;
        if length == NO_NAME {
            return Some(None);
        }
        let bytes = self.take(usize::from(length))?;
        String::from_utf8(bytes.to_vec()).ok().map(Some)
    }

    fn finished(&self) -> bool {
        self.0.is_empty()
    }
}

/// The payload of the record at the start of `bytes` and the bytes it takes, if it is whole.
fn next_payload(bytes: &[u8]) -> Option<(&[u8], usize)> {
    let header = bytes.get(..FRAME)?;
    let length = u32::from_le_bytes(header[..4].try_into().ok()?) as usize;
    let crc = u32::from_le_bytes(header[4..].try_into().ok()?);
    if length == 0 || length > MAX_PAYLOAD {
        return None;
    }
    let payload = bytes.get(FRAME..FRAME + length)?;
    (crc32fast::hash(payload) == crc).then_some((payload, FRAME + length))
}

fn read_header(payload: &[u8], identity: &Identity) -> Result<(), Mismatch> {
    let mut fields = Fields(payload);
    let version = match (fields.u8(), fields.u16()) {
        (Some(tag::HEADER), Some(version)) => version,
        _ => return Err(Mismatch::Version(0)),
    };
    if version != VERSION {
        return Err(Mismatch::Version(version));
    }
    let job = fields.take(32);
    let layout = fields.take(32);
    if !fields.finished() || job != Some(identity.job.as_bytes().as_slice()) {
        return Err(Mismatch::Job);
    }
    if layout != Some(identity.layout.as_slice()) {
        return Err(Mismatch::Layout);
    }
    Ok(())
}

/// Applies one record to the replay. `None` means the record makes no sense for this NZB, which
/// ends the replay as a bad CRC does.
fn apply(replay: &mut Replay, payload: &[u8], counts: &[u32]) -> Option<()> {
    let mut fields = Fields(payload);
    match fields.u8()? {
        tag::FACTS => {
            let file = fields.u32()? as usize;
            let id = fields.u16()?;
            let size = fields.u64()?;
            let name = fields.name()?;
            let state = replay.files.get_mut(file)?;
            if !fields.finished() || usize::from(id) != state.facts.len() {
                return None;
            }
            state.facts.push(FileFacts { name, size });
        }
        tag::DONE => {
            let file = fields.u32()? as usize;
            let segment = fields.u32()? as usize;
            let facts = fields.u16()?;
            let offset = fields.u64()?;
            let len = fields.u32()?;
            let state = replay.files.get_mut(file)?;
            let segments = *counts.get(file)? as usize;
            if !fields.finished() || segment >= segments || usize::from(facts) >= state.facts.len()
            {
                return None;
            }
            if state.done.is_empty() {
                state.done = vec![None; segments];
            }
            state.done[segment] = Some(Entry { facts, offset, len });
        }
        tag::FINALIZED => {
            let file = fields.u32()? as usize;
            let size = fields.u64()?;
            let name = fields.name()??;
            let state = replay.files.get_mut(file)?;
            if !fields.finished() {
                return None;
            }
            state.finalized = Some(Finalized { name, size });
        }
        tag::RESET => {
            let file = fields.u32()? as usize;
            let state = replay.files.get_mut(file)?;
            if !fields.finished() {
                return None;
            }
            state.done = Vec::new();
            state.finalized = None;
        }
        tag::SCHEDULED => {
            let file = fields.u32()? as usize;
            let state = replay.files.get_mut(file)?;
            if !fields.finished() {
                return None;
            }
            state.scheduled = true;
        }
        _ => return None,
    }
    Some(())
}

/// Reads a journal. `counts[file]` is the number of segments of each NZB file.
///
/// An empty journal, or one whose first record is not whole, is fresh. A journal with a whole
/// first record for another job, layout or version is a [`Mismatch`] and is left alone.
pub(crate) fn decode(
    bytes: &[u8],
    identity: &Identity,
    counts: &[u32],
) -> Result<Replay, Mismatch> {
    let mut replay = Replay::empty(counts.len());
    let Some((header, mut at)) = next_payload(bytes) else {
        return Ok(replay);
    };
    read_header(header, identity)?;
    while let Some((payload, used)) = next_payload(&bytes[at..]) {
        if apply(&mut replay, payload, counts).is_none() {
            break;
        }
        at += used;
    }
    replay.valid_len = at as u64;
    Ok(replay)
}

/// When the journal's records reach the file.
#[derive(Debug, Clone, Copy)]
pub(crate) struct FlushPolicy {
    pub(crate) interval: Duration,
    pub(crate) records: usize,
}

/// Why a journal could not be opened.
#[derive(Debug)]
pub(crate) enum OpenError {
    Io(io::Error),
    /// Another process, or another engine, holds the journal.
    Locked,
    Mismatch(Mismatch),
}

enum Command {
    Record(Record),
    Flush,
    /// Write the record and everything before it, then answer.
    Commit(Record, mpsc::Sender<()>),
}

/// The writers' side of the journal: they record where a finished file goes before it loses
/// its partial name. Every `Done` record of the file is already queued then, since the scheduler
/// queues them before it asks for the move, so the move is written after them.
#[derive(Clone)]
pub(crate) struct Moves {
    commands: Option<mpsc::Sender<Command>>,
}

impl Moves {
    /// Moves recorded nowhere, for writers run without a job.
    #[cfg(test)]
    pub(crate) fn unrecorded() -> Self {
        Self { commands: None }
    }

    /// The file is in `files/` under `name`. Returns once the journal has written that, or
    /// cannot.
    pub(crate) fn moved(&self, file: u32, name: String, size: u64) {
        let Some(commands) = &self.commands else {
            return;
        };
        let (written, answer) = mpsc::channel();
        let record = Record::Finalized { file, name, size };
        if commands.send(Command::Commit(record, written)).is_ok() {
            let _ = answer.recv();
        }
    }
}

/// The scheduler's side of the journal: it numbers file facts, hands records to the thread
/// that owns the file, and never touches the disk itself.
pub(crate) struct Journal {
    commands: Option<mpsc::Sender<Command>>,
    thread: Option<JoinHandle<()>>,
    /// The facts logged so far for each file, so a record names them by number.
    facts: Vec<Vec<FileFacts>>,
}

impl Journal {
    /// Opens or creates the journal at `path`, locks it, replays it, cuts a torn tail and
    /// starts the thread that appends. The lock lasts until the journal is closed or dropped.
    ///
    /// Blocking: call it from a blocking context, inside a Tokio runtime.
    pub(crate) fn open(
        path: &Path,
        identity: &Identity,
        counts: &[u32],
        policy: FlushPolicy,
        reports: tokio::sync::mpsc::Sender<Inbound>,
    ) -> Result<(Self, Replay), OpenError> {
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)
            .map_err(OpenError::Io)?;
        match file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Err(OpenError::Locked),
            Err(TryLockError::Error(error)) => return Err(OpenError::Io(error)),
        }
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).map_err(OpenError::Io)?;
        let replay = decode(&bytes, identity, counts).map_err(OpenError::Mismatch)?;
        drop(bytes);
        file.set_len(replay.valid_len).map_err(OpenError::Io)?;
        file.seek(SeekFrom::Start(replay.valid_len))
            .map_err(OpenError::Io)?;
        if replay.valid_len == 0 {
            let mut header = Vec::new();
            encode_header(&mut header, identity);
            file.write_all(&header).map_err(OpenError::Io)?;
        }
        let facts = replay.files.iter().map(|file| file.facts.clone()).collect();
        let journal = Self::start(file, policy, reports, facts);
        Ok((journal, replay))
    }

    fn start(
        file: File,
        policy: FlushPolicy,
        reports: tokio::sync::mpsc::Sender<Inbound>,
        facts: Vec<Vec<FileFacts>>,
    ) -> Self {
        let (commands, receiver) = mpsc::channel();
        let thread = tokio::task::spawn_blocking(move || append(file, &receiver, policy, &reports));
        Self {
            commands: Some(commands),
            thread: Some(thread),
            facts,
        }
    }

    /// The segment's bytes are in the file.
    pub(crate) fn done(
        &mut self,
        file: u32,
        segment: u32,
        facts: &FileFacts,
        offset: u64,
        len: u32,
    ) {
        let Some(id) = self.intern(file, facts) else {
            return;
        };
        self.send(Command::Record(Record::Done(Done {
            file,
            segment,
            facts: id,
            offset,
            len,
        })));
    }

    /// What the writers record moves with.
    pub(crate) fn moves(&self) -> Moves {
        Moves {
            commands: self.commands.clone(),
        }
    }

    /// Everything recorded for the file is void.
    pub(crate) fn reset(&self, file: u32) {
        self.send(Command::Record(Record::Reset { file }));
    }

    /// The job fetches the file, which its plan skipped.
    pub(crate) fn scheduled(&self, file: u32) {
        self.send(Command::Record(Record::Scheduled { file }));
    }

    /// Asks the thread to write what it holds. Does not wait.
    pub(crate) fn flush(&self) {
        self.send(Command::Flush);
    }

    fn send(&self, command: Command) {
        if let Some(commands) = &self.commands {
            let _ = commands.send(command);
        }
    }

    fn intern(&mut self, file: u32, facts: &FileFacts) -> Option<u16> {
        let known = self.facts.get_mut(file as usize)?;
        if let Some(position) = known.iter().position(|logged| logged == facts) {
            return u16::try_from(position).ok();
        }
        let id = u16::try_from(known.len()).ok()?;
        known.push(facts.clone());
        self.send(Command::Record(Record::Facts {
            file,
            id,
            facts: facts.clone(),
        }));
        Some(id)
    }

    /// Writes what is pending, stops the thread and waits for it, which releases the lock. The
    /// thread stops once the writers' [`Moves`] are gone as well.
    pub(crate) async fn close(&mut self) {
        drop(self.commands.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.await;
        }
    }
}

/// The journal thread: it owns the file, batches records, and writes the batch when the
/// interval runs out, the record count is reached, a file moves, or it is told to.
fn append(
    mut file: File,
    commands: &mpsc::Receiver<Command>,
    policy: FlushPolicy,
    reports: &tokio::sync::mpsc::Sender<Inbound>,
) {
    let mut buffer = Vec::with_capacity(16 * 1024);
    let mut pending = 0usize;
    let mut due: Option<Instant> = None;
    let mut broken = false;
    loop {
        let received = match due {
            Some(due) => commands.recv_timeout(due.saturating_duration_since(Instant::now())),
            None => commands.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        let (write_now, written) = match received {
            Ok(Command::Record(record)) => {
                encode(&mut buffer, &record);
                pending += 1;
                due.get_or_insert_with(|| Instant::now() + policy.interval);
                (record.is_commit() || pending >= policy.records, None)
            }
            Ok(Command::Commit(record, written)) => {
                encode(&mut buffer, &record);
                (true, Some(written))
            }
            Ok(Command::Flush) | Err(RecvTimeoutError::Timeout) => (true, None),
            Err(RecvTimeoutError::Disconnected) => {
                write_out(&mut file, &mut buffer, &mut broken, reports);
                return;
            }
        };
        if write_now {
            write_out(&mut file, &mut buffer, &mut broken, reports);
            pending = 0;
            due = None;
        }
        if let Some(written) = written {
            let _ = written.send(());
        }
    }
}

fn write_out(
    file: &mut File,
    buffer: &mut Vec<u8>,
    broken: &mut bool,
    reports: &tokio::sync::mpsc::Sender<Inbound>,
) {
    if buffer.is_empty() {
        return;
    }
    if !*broken && let Err(error) = file.write_all(buffer) {
        *broken = true;
        let _ = reports.blocking_send(Inbound::JournalFailed(error.to_string()));
    }
    buffer.clear();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity() -> Identity {
        Identity {
            job: JobId::from_nzb_bytes(b"job"),
            layout: [7; 32],
        }
    }

    fn facts(name: &str, size: u64) -> FileFacts {
        FileFacts {
            name: Some(name.into()),
            size,
        }
    }

    fn done(file: u32, segment: u32, facts: u16, offset: u64, len: u32) -> Record {
        Record::Done(Done {
            file,
            segment,
            facts,
            offset,
            len,
        })
    }

    fn journal_of(records: &[Record]) -> Vec<u8> {
        let mut bytes = Vec::new();
        encode_header(&mut bytes, &identity());
        for record in records {
            encode(&mut bytes, record);
        }
        bytes
    }

    fn sample() -> Vec<Record> {
        vec![
            Record::Facts {
                file: 0,
                id: 0,
                facts: facts("a.bin", 300),
            },
            done(0, 0, 0, 0, 100),
            done(0, 2, 0, 200, 100),
            Record::Facts {
                file: 1,
                id: 0,
                facts: FileFacts {
                    name: None,
                    size: 5,
                },
            },
            done(1, 0, 0, 0, 5),
            Record::Finalized {
                file: 1,
                name: "b.bin".into(),
                size: 5,
            },
        ]
    }

    const COUNTS: [u32; 2] = [3, 1];

    #[test]
    fn a_journal_replays_to_what_was_recorded() {
        let bytes = journal_of(&sample());
        let replay = decode(&bytes, &identity(), &COUNTS).unwrap();
        assert_eq!(replay.valid_len, bytes.len() as u64);
        let first = &replay.files[0];
        assert_eq!(first.facts, [facts("a.bin", 300)]);
        assert_eq!(
            first.done,
            [
                Some(Entry {
                    facts: 0,
                    offset: 0,
                    len: 100
                }),
                None,
                Some(Entry {
                    facts: 0,
                    offset: 200,
                    len: 100
                })
            ]
        );
        assert_eq!(first.finalized, None);
        let second = &replay.files[1];
        assert_eq!(second.facts[0].name, None);
        assert_eq!(
            second.finalized,
            Some(Finalized {
                name: "b.bin".into(),
                size: 5
            })
        );
        assert_eq!(replay.done_total(), 3);
    }

    #[test]
    fn a_later_record_for_a_segment_replaces_an_earlier_one() {
        let mut records = sample();
        records.push(Record::Facts {
            file: 0,
            id: 1,
            facts: facts("a.bin", 999),
        });
        records.push(done(0, 0, 1, 0, 90));
        let replay = decode(&journal_of(&records), &identity(), &COUNTS).unwrap();
        assert_eq!(
            replay.files[0].done[0],
            Some(Entry {
                facts: 1,
                offset: 0,
                len: 90
            })
        );
    }

    #[test]
    fn a_reset_voids_the_files_segments_and_move_but_keeps_its_facts() {
        let mut records = sample();
        records.push(Record::Reset { file: 1 });
        records.push(Record::Reset { file: 0 });
        let replay = decode(&journal_of(&records), &identity(), &COUNTS).unwrap();
        assert_eq!(replay.done_total(), 0);
        assert_eq!(replay.files[1].finalized, None);
        assert_eq!(replay.files[0].facts.len(), 1);
    }

    #[test]
    fn a_scheduled_file_stays_scheduled_through_a_reset_and_others_are_not() {
        let mut records = sample();
        records.push(Record::Scheduled { file: 1 });
        records.push(Record::Reset { file: 1 });
        let replay = decode(&journal_of(&records), &identity(), &COUNTS).unwrap();
        assert!(replay.files[1].scheduled);
        assert!(!replay.files[0].scheduled);
        assert_eq!(replay.files[1].done_count(), 0);
        let plain = decode(&journal_of(&sample()), &identity(), &COUNTS).unwrap();
        assert!(plain.files.iter().all(|file| !file.scheduled));
    }

    #[test]
    fn a_torn_scheduled_record_is_cut_off_at_every_byte() {
        let mut records = sample();
        let before = journal_of(&records);
        let want = decode(&before, &identity(), &COUNTS).unwrap();
        records.push(Record::Scheduled { file: 0 });
        let whole = journal_of(&records);
        for cut in before.len()..whole.len() {
            assert_eq!(
                decode(&whole[..cut], &identity(), &COUNTS).unwrap(),
                want,
                "{cut}"
            );
        }
        assert!(decode(&whole, &identity(), &COUNTS).unwrap().files[0].scheduled);
    }

    #[test]
    fn a_torn_tail_at_every_byte_of_the_last_record_is_cut_off_and_nothing_else_is_lost() {
        let records = sample();
        let whole = journal_of(&records);
        let before_last = journal_of(&records[..records.len() - 1]);
        let want = decode(&before_last, &identity(), &COUNTS).unwrap();
        assert_eq!(want.valid_len, before_last.len() as u64);
        for cut in before_last.len()..whole.len() {
            let replay = decode(&whole[..cut], &identity(), &COUNTS).unwrap();
            assert_eq!(replay, want, "cut at {cut} of {}", whole.len());
        }
        assert_eq!(
            decode(&whole, &identity(), &COUNTS).unwrap().valid_len,
            whole.len() as u64
        );
    }

    #[test]
    fn a_flipped_bit_anywhere_in_the_last_record_discards_it_and_keeps_the_rest() {
        let records = sample();
        let whole = journal_of(&records);
        let before_last = journal_of(&records[..records.len() - 1]);
        let want = decode(&before_last, &identity(), &COUNTS).unwrap();
        for at in before_last.len()..whole.len() {
            for bit in 0..8 {
                let mut bytes = whole.clone();
                bytes[at] ^= 1 << bit;
                let replay = decode(&bytes, &identity(), &COUNTS).unwrap();
                assert_eq!(replay, want, "byte {at} bit {bit}");
            }
        }
    }

    #[test]
    fn replay_stops_at_a_bad_record_in_the_middle_and_ignores_what_follows_it() {
        let records = sample();
        let mut bytes = journal_of(&records[..2]);
        let middle = bytes.len();
        bytes[middle - 1] ^= 0xff;
        let tail = journal_of(&records[2..]);
        bytes.extend_from_slice(&tail[tail.len() - 20..]);
        let replay = decode(&bytes, &identity(), &COUNTS).unwrap();
        assert_eq!(replay.done_total(), 0);
        assert_eq!(replay.files[0].facts.len(), 1);
        assert!(replay.valid_len < middle as u64);
    }

    #[test]
    fn a_record_that_makes_no_sense_for_the_nzb_ends_the_replay_like_a_bad_crc() {
        let nonsense = [
            done(0, 3, 0, 0, 1),
            done(0, 0, 5, 0, 1),
            done(9, 0, 0, 0, 1),
            Record::Reset { file: 9 },
            Record::Scheduled { file: 9 },
            Record::Finalized {
                file: 9,
                name: "x".into(),
                size: 0,
            },
            Record::Facts {
                file: 0,
                id: 4,
                facts: facts("x", 1),
            },
        ];
        for bad in nonsense {
            let mut records = sample();
            let good = records.len();
            records.push(bad.clone());
            records.push(done(0, 1, 0, 100, 100));
            let replay = decode(&journal_of(&records), &identity(), &COUNTS).unwrap();
            let want = decode(&journal_of(&records[..good]), &identity(), &COUNTS).unwrap();
            assert_eq!(replay, want, "{bad:?}");
        }
    }

    #[test]
    fn an_empty_or_headerless_journal_is_fresh() {
        for bytes in [Vec::new(), vec![1, 2, 3], journal_of(&[])[..5].to_vec()] {
            let replay = decode(&bytes, &identity(), &COUNTS).unwrap();
            assert_eq!(replay.valid_len, 0);
            assert_eq!(replay.done_total(), 0);
            assert_eq!(replay.files.len(), 2);
        }
    }

    #[test]
    fn a_journal_for_another_job_layout_or_version_is_refused() {
        let bytes = journal_of(&sample());
        let other_job = Identity {
            job: JobId::from_nzb_bytes(b"other"),
            ..identity()
        };
        assert_eq!(
            decode(&bytes, &other_job, &COUNTS).unwrap_err(),
            Mismatch::Job
        );
        let other_layout = Identity {
            layout: [8; 32],
            ..identity()
        };
        assert_eq!(
            decode(&bytes, &other_layout, &COUNTS).unwrap_err(),
            Mismatch::Layout
        );
        let mut future = Vec::new();
        frame(&mut future, |out| {
            out.push(tag::HEADER);
            out.extend_from_slice(&9u16.to_le_bytes());
            out.extend_from_slice(identity().job.as_bytes());
            out.extend_from_slice(&identity().layout);
        });
        assert_eq!(
            decode(&future, &identity(), &COUNTS).unwrap_err(),
            Mismatch::Version(9)
        );
    }

    #[test]
    fn a_record_longer_than_any_record_can_be_is_not_read() {
        let mut bytes = journal_of(&[]);
        let payload = vec![tag::DONE; MAX_PAYLOAD + 1];
        let mut long = Vec::new();
        frame(&mut long, |out| out.extend_from_slice(&payload));
        bytes.extend_from_slice(&long);
        let replay = decode(&bytes, &identity(), &COUNTS).unwrap();
        assert_eq!(replay.valid_len, journal_of(&[]).len() as u64);
    }

    #[test]
    fn names_of_any_length_a_filesystem_allows_round_trip() {
        let long = "é".repeat(127);
        let records = [
            Record::Facts {
                file: 0,
                id: 0,
                facts: facts(&long, 1),
            },
            Record::Finalized {
                file: 0,
                name: long.clone(),
                size: 1,
            },
        ];
        let replay = decode(&journal_of(&records), &identity(), &COUNTS).unwrap();
        assert_eq!(
            replay.files[0].facts[0].name.as_deref(),
            Some(long.as_str())
        );
        assert_eq!(replay.files[0].finalized.as_ref().unwrap().name, long);
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("fusenet-journal-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    const SLOW: FlushPolicy = FlushPolicy {
        interval: Duration::from_secs(3600),
        records: usize::MAX,
    };

    async fn until(what: &str, mut condition: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !condition() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    fn open(
        path: &Path,
        policy: FlushPolicy,
    ) -> (
        Result<(Journal, Replay), OpenError>,
        tokio::sync::mpsc::Receiver<Inbound>,
    ) {
        let (reports, inbox) = tokio::sync::mpsc::channel(8);
        (
            Journal::open(path, &identity(), &COUNTS, policy, reports),
            inbox,
        )
    }

    #[tokio::test]
    async fn a_new_journal_has_a_header_and_what_is_appended_comes_back_on_the_next_open() {
        let dir = scratch("roundtrip");
        let path = dir.join("journal");
        let (opened, _inbox) = open(&path, SLOW);
        let (mut journal, replay) = opened.unwrap();
        assert_eq!(replay.valid_len, 0);
        journal.done(0, 1, &facts("a.bin", 300), 100, 100);
        journal.done(0, 0, &facts("a.bin", 300), 0, 100);
        journal.moves().moved(1, "b.bin".into(), 5);
        journal.close().await;
        let (reopened, _inbox) = open(&path, SLOW);
        let (mut journal, replay) = reopened.unwrap();
        assert_eq!(replay.done_total(), 2);
        assert_eq!(replay.files[0].facts, [facts("a.bin", 300)]);
        assert_eq!(replay.files[1].finalized.as_ref().unwrap().name, "b.bin");
        journal.done(0, 2, &facts("a.bin", 300), 200, 100);
        journal.close().await;
        let (third, _inbox) = open(&path, SLOW);
        let (mut journal, replay) = third.unwrap();
        assert_eq!(replay.done_total(), 3);
        assert_eq!(
            replay.files[0].facts.len(),
            1,
            "known facts are not logged twice"
        );
        journal.close().await;
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn a_torn_tail_on_disk_is_cut_before_appending_and_the_rest_survives() {
        let dir = scratch("torn");
        let path = dir.join("journal");
        let (opened, _inbox) = open(&path, SLOW);
        let (mut journal, _) = opened.unwrap();
        journal.done(0, 0, &facts("a.bin", 300), 0, 100);
        journal.done(0, 1, &facts("a.bin", 300), 100, 100);
        journal.close().await;
        let whole = std::fs::read(&path).unwrap();
        std::fs::write(&path, &whole[..whole.len() - 3]).unwrap();
        let (opened, _inbox) = open(&path, SLOW);
        let (mut journal, replay) = opened.unwrap();
        assert_eq!(replay.done_total(), 1);
        journal.done(0, 2, &facts("a.bin", 300), 200, 100);
        journal.close().await;
        let (opened, _inbox) = open(&path, SLOW);
        let (mut journal, replay) = opened.unwrap();
        let segments: Vec<usize> = replay.files[0]
            .done
            .iter()
            .enumerate()
            .filter_map(|(at, entry)| entry.map(|_| at))
            .collect();
        assert_eq!(segments, [0, 2]);
        journal.close().await;
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn a_second_open_of_a_held_journal_is_locked_until_the_first_closes() {
        let dir = scratch("lock");
        let path = dir.join("journal");
        let (first, _inbox) = open(&path, SLOW);
        let (mut journal, _) = first.unwrap();
        let (second, _inbox) = open(&path, SLOW);
        assert!(matches!(second, Err(OpenError::Locked)));
        journal.close().await;
        let (third, _inbox) = open(&path, SLOW);
        let (mut journal, _) = third.unwrap();
        journal.close().await;
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn a_journal_of_another_job_is_refused_and_left_untouched() {
        let dir = scratch("foreign");
        let path = dir.join("journal");
        let (opened, _inbox) = open(&path, SLOW);
        let (mut journal, _) = opened.unwrap();
        journal.close().await;
        let before = std::fs::read(&path).unwrap();
        let (reports, _inbox) = tokio::sync::mpsc::channel(8);
        let other = Identity {
            job: JobId::from_nzb_bytes(b"other"),
            ..identity()
        };
        let refused = Journal::open(&path, &other, &COUNTS, SLOW, reports);
        assert!(matches!(refused, Err(OpenError::Mismatch(Mismatch::Job))));
        assert_eq!(std::fs::read(&path).unwrap(), before);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn records_reach_the_file_when_the_count_is_reached_without_a_flush_or_a_close() {
        let dir = scratch("count");
        let path = dir.join("journal");
        let policy = FlushPolicy {
            interval: Duration::from_secs(3600),
            records: 3,
        };
        let (opened, _inbox) = open(&path, policy);
        let (mut journal, _) = opened.unwrap();
        let header = journal_of(&[]).len() as u64;
        let size = || std::fs::metadata(&path).unwrap().len();
        assert_eq!(size(), header);
        let known = facts("a.bin", 300);
        journal.done(0, 0, &known, 0, 100);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(size(), header, "the facts and one segment are two records");
        journal.done(0, 1, &known, 100, 100);
        until("the third record", || size() > header).await;
        journal.close().await;
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn records_reach_the_file_when_the_interval_runs_out() {
        let dir = scratch("interval");
        let path = dir.join("journal");
        let policy = FlushPolicy {
            interval: Duration::from_millis(60),
            records: usize::MAX,
        };
        let (opened, _inbox) = open(&path, policy);
        let (mut journal, _) = opened.unwrap();
        let header = journal_of(&[]).len() as u64;
        journal.done(0, 0, &facts("a.bin", 300), 0, 100);
        until("the interval", || {
            std::fs::metadata(&path).unwrap().len() > header
        })
        .await;
        journal.close().await;
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn a_flush_writes_at_once_and_a_move_is_written_with_what_came_before_it_when_it_returns()
    {
        let dir = scratch("now");
        let path = dir.join("journal");
        let (opened, _inbox) = open(&path, SLOW);
        let (mut journal, _) = opened.unwrap();
        let header = journal_of(&[]).len() as u64;
        let size = || std::fs::metadata(&path).unwrap().len();
        journal.done(0, 0, &facts("a.bin", 300), 0, 100);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(size(), header);
        journal.flush();
        until("the flush", || size() > header).await;
        let flushed = size();
        journal.done(0, 1, &facts("a.bin", 300), 100, 100);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(size(), flushed);
        journal.moves().moved(0, "a.bin".into(), 300);
        let replay = decode(&std::fs::read(&path).unwrap(), &identity(), &COUNTS).unwrap();
        assert_eq!(replay.files[0].finalized.as_ref().unwrap().name, "a.bin");
        assert_eq!(replay.done_total(), 2);
        journal.close().await;
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn a_journal_that_cannot_write_says_so_once_and_the_job_goes_on() {
        let dir = scratch("broken");
        let path = dir.join("journal");
        std::fs::write(&path, b"").unwrap();
        let read_only = File::open(&path).unwrap();
        let (reports, mut inbox) = tokio::sync::mpsc::channel(8);
        let mut journal = Journal::start(read_only, SLOW, reports, vec![Vec::new(); 2]);
        journal.done(0, 0, &facts("a.bin", 300), 0, 100);
        journal.flush();
        journal.done(0, 1, &facts("a.bin", 300), 100, 100);
        journal.close().await;
        let first = inbox.recv().await.unwrap();
        assert!(matches!(first, Inbound::JournalFailed(_)), "{first:?}");
        assert!(inbox.try_recv().is_err(), "it is reported once");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn dropping_a_journal_without_closing_it_still_writes_what_it_holds() {
        let dir = scratch("drop");
        let path = dir.join("journal");
        let (opened, _inbox) = open(&path, SLOW);
        let (mut journal, _) = opened.unwrap();
        journal.done(0, 0, &facts("a.bin", 300), 0, 100);
        drop(journal);
        let header = journal_of(&[]).len() as u64;
        until("the drop flush", || {
            std::fs::metadata(&path).unwrap().len() > header
        })
        .await;
        let (reopened, _inbox) = open(&path, SLOW);
        assert!(reopened.is_ok(), "the lock went with the thread");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
