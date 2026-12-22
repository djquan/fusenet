//! Entry points for the fuzz targets, which cannot reach crate-private items. Not a supported
//! API: it exists only with the `fuzzing` feature. Its checks panic by design: a panic is what
//! a fuzzer reports.

#![allow(clippy::expect_used, clippy::panic)]

pub use crate::hold::{Hold, Point};
use crate::ids::JobId;
use crate::journal::{
    self, Done, Entry, FileReplay, Finalized, Identity, Record, Replay, encode, encode_header,
};
use crate::messages::FileFacts;

/// The engine's own moves and copies of files, for `share-probe`, which tries them on a filesystem.
pub mod files {
    use std::ffi::OsStr;
    use std::io;
    use std::os::fd::{AsFd, OwnedFd};
    use std::path::Path;

    use rustix::fs::Mode;

    use crate::fsutil;

    /// Moves a file to a name nobody has, as a file whose articles have all arrived is.
    pub fn move_file(from: &Path, to: &Path) -> io::Result<()> {
        fsutil::move_file(from, to, &|| {})
    }

    /// Puts the bytes of a file under a name nobody has, as a result is published.
    pub fn link_or_copy(from: &Path, to: &Path) -> io::Result<()> {
        let (dir, name) = parent_of(to)?;
        fsutil::link_or_copy_unless(from, dir.as_fd(), name, &|| false)
    }

    /// Copies a file to a name nobody has, as a result is published where no hard link reaches. It asks
    /// `cancelled` before each chunk.
    pub fn copy(from: &Path, to: &Path, cancelled: &dyn Fn() -> bool) -> io::Result<()> {
        let (dir, name) = parent_of(to)?;
        fsutil::copy_into_place(from, dir.as_fd(), name, cancelled)
    }

    fn parent_of(path: &Path) -> io::Result<(OwnedFd, &OsStr)> {
        let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        let dir = rustix::fs::open(parent, fsutil::PASSAGE, Mode::empty())?;
        Ok((dir, name))
    }

    /// Whether the filesystem of `dir` takes hard links, as a job's room is measured by.
    pub fn hard_links_work(dir: &Path) -> bool {
        fsutil::hard_links_work(dir)
    }
}

/// Longest name the journal stores; a longer one is written as no name.
const NAME_LIMIT: usize = 512;

/// Replays `input` as resume journals and panics if the replay breaks one of its promises.
///
/// The first byte picks how many NZB files there are (0 to 4), and two bytes per file give its
/// segment count (below 2048). The rest is read three ways:
///
/// - as records after a valid header, as given, and again with the CRC of every record that is
///   framed well enough to find recomputed, so mutated payloads reach the record parsers;
/// - as a script of records, which are encoded, replayed and compared with a model of what
///   replay means, whole, cut at one point and with one bit flipped.
///
/// The promises: replay never panics; it reads only whole records with a good CRC that make
/// sense for the NZB, stopping at the first that is not; cutting the journal anywhere gives the
/// replay of the whole records before the cut; what follows the valid prefix is discarded, so
/// records appended after it are read; and nothing it holds grows past what the input and the
/// segment counts allow.
pub fn journal_replay(input: &[u8]) {
    let Some((counts, body)) = counts(input) else {
        return;
    };
    let identity = Identity {
        job: JobId::from_nzb_bytes(b"fuzz"),
        layout: [0x5a; 32],
    };
    let mut raw = header(&identity);
    raw.extend_from_slice(body);
    check_raw(&raw, &identity, &counts);
    fix_crcs(&mut raw);
    check_raw(&raw, &identity, &counts);
    check_script(body, &identity, &counts);
}

fn counts(input: &[u8]) -> Option<(Vec<u32>, &[u8])> {
    let (&first, mut rest) = input.split_first()?;
    let mut counts = Vec::new();
    for _ in 0..first % 5 {
        let (pair, tail) = rest.split_first_chunk::<2>()?;
        counts.push(u32::from(u16::from_le_bytes(*pair) % 2048));
        rest = tail;
    }
    Some((counts, rest))
}

fn header(identity: &Identity) -> Vec<u8> {
    let mut bytes = Vec::new();
    encode_header(&mut bytes, identity);
    bytes
}

fn fresh(counts: &[u32]) -> Replay {
    Replay {
        files: vec![FileReplay::default(); counts.len()],
        valid_len: 0,
    }
}

fn length_at(bytes: &[u8], at: usize) -> Option<usize> {
    let field = bytes.get(at..at.checked_add(4)?)?;
    usize::try_from(u32::from_le_bytes(field.try_into().ok()?)).ok()
}

/// Rewrites the CRC of each record from the start for as long as the lengths frame whole records.
fn fix_crcs(bytes: &mut [u8]) {
    let mut at = 0;
    while let Some(length) = length_at(bytes, at).filter(|&length| length > 0) {
        let Some(end) = at
            .checked_add(8)
            .and_then(|start| start.checked_add(length))
            .filter(|&end| end <= bytes.len())
        else {
            return;
        };
        let crc = crc32fast::hash(&bytes[at + 8..end]);
        bytes[at + 4..at + 8].copy_from_slice(&crc.to_le_bytes());
        at = end;
    }
}

/// Where each whole record of the valid prefix ends, the header first.
fn boundaries(bytes: &[u8], valid_len: usize) -> Vec<usize> {
    let mut ends = Vec::new();
    let mut at = 0;
    while at < valid_len {
        let length = length_at(bytes, at).unwrap_or_else(|| panic!("no record at {at}"));
        at += 8 + length;
        assert!(
            at <= valid_len,
            "a record crosses the end of the valid prefix"
        );
        ends.push(at);
    }
    ends
}

fn assert_bounded(replay: &Replay, counts: &[u32], records: usize) {
    assert_eq!(replay.files.len(), counts.len());
    let mut facts = 0;
    for (file, &count) in replay.files.iter().zip(counts) {
        let len = file.done.len();
        assert!(
            len == 0 || len == count as usize,
            "done has {len} slots for {count} segments"
        );
        facts += file.facts.len();
    }
    assert!(facts <= records, "{facts} facts from {records} records");
}

fn check_raw(bytes: &[u8], identity: &Identity, counts: &[u32]) {
    let whole = journal::decode(bytes, identity, counts).expect("the header is this job's");
    let valid = usize::try_from(whole.valid_len).expect("fits");
    let ends = boundaries(bytes, valid);
    assert!(valid <= bytes.len());
    assert_eq!(
        ends.first(),
        Some(&header(identity).len()),
        "the header is whole"
    );
    assert_bounded(&whole, counts, ends.len() - 1);

    let mut previous = fresh(counts);
    let mut start = 0;
    for &end in &ends {
        let here = journal::decode(&bytes[..end], identity, counts).expect("same header");
        assert_eq!(
            here.valid_len, end as u64,
            "a whole record before the cut is read"
        );
        let torn = start + (end - start) / 2;
        if torn > start {
            let cut = journal::decode(&bytes[..torn], identity, counts).expect("same header");
            assert_eq!(cut, previous, "a record torn at {torn} is discarded");
        }
        previous = here;
        start = end;
    }
    assert_eq!(
        previous, whole,
        "the valid prefix replays to the whole journal"
    );

    for cut in [bytes.len(), valid + (bytes.len() - valid) / 2, valid + 1] {
        if cut > valid && cut <= bytes.len() {
            let replay = journal::decode(&bytes[..cut], identity, counts).expect("same header");
            assert_eq!(
                replay, whole,
                "the tail after {valid} changes nothing when cut at {cut}"
            );
        }
    }

    if !counts.is_empty() {
        let mut appended = bytes[..valid].to_vec();
        encode(&mut appended, &Record::Reset { file: 0 });
        let replay = journal::decode(&appended, identity, counts).expect("same header");
        let mut want = whole;
        want.files[0].done = Vec::new();
        want.files[0].finalized = None;
        want.valid_len = appended.len() as u64;
        assert_eq!(
            replay, want,
            "a record appended after the valid prefix is read"
        );
    }
}

/// Reads bytes off the front of the script.
struct Script<'a>(&'a [u8]);

impl Script<'_> {
    fn bytes<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (head, rest) = self.0.split_first_chunk::<N>()?;
        self.0 = rest;
        Some(*head)
    }

    fn u8(&mut self) -> Option<u8> {
        self.bytes::<1>().map(|[b]| b)
    }

    fn u16(&mut self) -> Option<u16> {
        self.bytes().map(u16::from_le_bytes)
    }

    fn u32(&mut self) -> Option<u32> {
        self.bytes().map(u32::from_le_bytes)
    }

    fn u64(&mut self) -> Option<u64> {
        self.bytes().map(u64::from_le_bytes)
    }

    /// A file number: usually one of the NZB's, sometimes one past the end.
    fn file(&mut self, files: usize) -> Option<u32> {
        Some(u32::from(self.u8()?) % (u32::try_from(files).ok()? + 1))
    }

    /// A name of up to 765 bytes before lossy UTF-8 conversion, so some are too long to store.
    fn name(&mut self) -> Option<String> {
        let length = usize::from(self.u8()?) * 3;
        let take = length.min(self.0.len());
        let (head, rest) = self.0.split_at(take);
        self.0 = rest;
        Some(String::from_utf8_lossy(head).into_owned())
    }
}

/// Turns script bytes into records, some of which make no sense for the NZB on purpose.
fn records(script: &[u8], counts: &[u32]) -> Vec<Record> {
    let mut script = Script(script);
    let mut facts = vec![0u16; counts.len()];
    let mut records = Vec::new();
    while let Some(op) = script.u8() {
        let record = match op % 5 {
            0 => {
                let Some(file) = script.file(counts.len()) else {
                    break;
                };
                let known = facts.get(file as usize).copied().unwrap_or(0);
                let id = if op & 0x80 == 0 {
                    known
                } else {
                    let Some(id) = script.u8() else { break };
                    u16::from(id)
                };
                let Some(size) = script.u64() else { break };
                let name = if op & 0x40 == 0 {
                    let Some(name) = script.name() else { break };
                    Some(name)
                } else {
                    None
                };
                if let Some(slot) = facts.get_mut(file as usize)
                    && id == *slot
                {
                    *slot += 1;
                }
                Record::Facts {
                    file,
                    id,
                    facts: FileFacts { name, size },
                }
            }
            1 => {
                let Some(file) = script.file(counts.len()) else {
                    break;
                };
                let segments = counts.get(file as usize).copied().unwrap_or(0);
                let Some(segment) = script.u16() else { break };
                let Some(id) = script.u8() else { break };
                let known = facts.get(file as usize).copied().unwrap_or(0);
                let (Some(offset), Some(len)) = (script.u64(), script.u32()) else {
                    break;
                };
                Record::Done(Done {
                    file,
                    segment: u32::from(segment) % (segments + 1),
                    facts: u16::from(id) % (known + 1),
                    offset,
                    len,
                })
            }
            2 => {
                let Some(file) = script.file(counts.len()) else {
                    break;
                };
                let Some(size) = script.u64() else { break };
                let Some(name) = script.name() else { break };
                Record::Finalized { file, name, size }
            }
            3 => {
                let Some(file) = script.file(counts.len()) else {
                    break;
                };
                Record::Reset { file }
            }
            _ => {
                let Some(file) = script.file(counts.len()) else {
                    break;
                };
                Record::Scheduled { file }
            }
        };
        records.push(record);
    }
    records
}

/// What replaying `record` should do, written from the format's rules rather than the decoder.
/// False when the record makes no sense for the NZB, which ends the replay.
fn model_apply(replay: &mut Replay, record: &Record, counts: &[u32]) -> bool {
    match record {
        Record::Facts { file, id, facts } => {
            let Some(state) = replay.files.get_mut(*file as usize) else {
                return false;
            };
            if usize::from(*id) != state.facts.len() {
                return false;
            }
            state.facts.push(FileFacts {
                name: facts.name.clone().filter(|name| name.len() < NAME_LIMIT),
                size: facts.size,
            });
        }
        Record::Done(done) => {
            let Some(state) = replay.files.get_mut(done.file as usize) else {
                return false;
            };
            let segments = counts[done.file as usize] as usize;
            if done.segment as usize >= segments || usize::from(done.facts) >= state.facts.len() {
                return false;
            }
            if state.done.is_empty() {
                state.done = vec![None; segments];
            }
            state.done[done.segment as usize] = Some(Entry {
                facts: done.facts,
                offset: done.offset,
                len: done.len,
            });
        }
        Record::Finalized { file, name, size } => {
            let Some(state) = replay.files.get_mut(*file as usize) else {
                return false;
            };
            if name.len() >= NAME_LIMIT {
                return false;
            }
            state.finalized = Some(Finalized {
                name: name.clone(),
                size: *size,
            });
        }
        Record::Reset { file } => {
            let Some(state) = replay.files.get_mut(*file as usize) else {
                return false;
            };
            state.done = Vec::new();
            state.finalized = None;
        }
        Record::Scheduled { file } => {
            let Some(state) = replay.files.get_mut(*file as usize) else {
                return false;
            };
            state.scheduled = true;
        }
    }
    true
}

fn check_script(body: &[u8], identity: &Identity, counts: &[u32]) {
    let Some((control, script)) = body.split_first_chunk::<4>() else {
        return;
    };
    let records = records(script, counts);
    let mut bytes = header(identity);
    let mut ends = vec![bytes.len()];
    for record in &records {
        encode(&mut bytes, record);
        ends.push(bytes.len());
    }

    // models[k] is the replay of the first k records, up to the first that makes no sense.
    let mut models = vec![Replay {
        valid_len: ends[0] as u64,
        ..fresh(counts)
    }];
    for (record, &end) in records.iter().zip(&ends[1..]) {
        let mut next = models.last().cloned().unwrap_or_else(|| fresh(counts));
        if !model_apply(&mut next, record, counts) {
            break;
        }
        next.valid_len = end as u64;
        models.push(next);
    }
    let model_at = |cut: usize| -> Replay {
        let whole = ends.iter().take_while(|&&end| end <= cut).count();
        match whole.checked_sub(1) {
            Some(k) => models[k.min(models.len() - 1)].clone(),
            None => fresh(counts),
        }
    };

    let whole = journal::decode(&bytes, identity, counts).expect("our own header");
    assert_eq!(whole, model_at(bytes.len()), "replay of {records:?}");

    let [a, b, c, d] = *control;
    let cut = usize::from(u16::from_le_bytes([a, b])) % (bytes.len() + 1);
    let replay = journal::decode(&bytes[..cut], identity, counts).expect("our own header");
    assert_eq!(replay, model_at(cut), "cut at {cut} of {}", bytes.len());

    let at = usize::from(u16::from_le_bytes([c, d]) >> 3) % bytes.len();
    let mut flipped = bytes.clone();
    flipped[at] ^= 1 << (d & 7);
    let replay = journal::decode(&flipped, identity, counts).expect("a damaged header is fresh");
    let record = ends.iter().take_while(|&&end| end <= at).count();
    let want = match record.checked_sub(1) {
        Some(_) => model_at(ends[record - 1]),
        None => fresh(counts),
    };
    assert_eq!(replay, want, "bit {} of byte {at} flipped", d & 7);
}
