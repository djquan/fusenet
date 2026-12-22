use std::collections::{HashSet, VecDeque};
use std::io::{self, Read, Seek};
use std::sync::{Mutex, PoisonError};

use md5::{Digest, Md5};

use crate::error::Par2Error;
use crate::ids::{FileId, SetId};
use crate::md5_lanes::{self, Md5Lanes};
use crate::set::SliceChecksum;
use crate::source::Source;

pub(crate) const MAGIC: [u8; 8] = *b"PAR2\0PKT";
const HEADER_LEN: u64 = 64;
/// Largest whole packet kept in memory (Main, File Description, IFSC, Creator).
const MAX_PACKET_LEN: u64 = 64 * 1024 * 1024;
const CREATOR_CAP: usize = 1024;
/// Most bytes the scans of one [`Kept`] keep of what their packets say, the recovery slices'
/// data left out. A set the format allows, at most 32768 slices and 65535 recovery blocks, needs
/// several MiB; the packets past this are dropped, so files stuffed with packets hold no more
/// memory than this however many and however long they are.
const MAX_KEPT: usize = 64 * 1024 * 1024;

/// What the scans of one post's PAR2 files keep between them: at most 64 MiB, and each packet
/// that describes the set once, in the scan that came to it first. Every volume of a set repeats
/// those packets, half a MiB of them for a large set.
#[derive(Debug, Default)]
pub struct Kept(Mutex<Inside>);

#[derive(Debug, Default)]
struct Inside {
    bytes: usize,
    described: HashSet<[u8; 16]>,
}

impl Kept {
    /// Whether to keep a packet of `size` bytes whose checksum is `hash`. A recovery packet is
    /// kept in every file that has it, since the file is where its data is.
    fn take(&self, size: usize, hash: [u8; 16], recovery: bool) -> bool {
        let mut inside = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if MAX_KEPT - inside.bytes < size || !(recovery || inside.described.insert(hash)) {
            return false;
        }
        inside.bytes += size;
        true
    }
}

const TYPE_MAIN: [u8; 16] = *b"PAR 2.0\0Main\0\0\0\0";
const TYPE_FILE_DESC: [u8; 16] = *b"PAR 2.0\0FileDesc";
const TYPE_IFSC: [u8; 16] = *b"PAR 2.0\0IFSC\0\0\0\0";
const TYPE_RECOVERY: [u8; 16] = *b"PAR 2.0\0RecvSlic";
const TYPE_CREATOR: [u8; 16] = *b"PAR 2.0\0Creator\0";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Main {
    pub(crate) set: SetId,
    pub(crate) slice_size: u64,
    pub(crate) recoverable: Vec<FileId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Description {
    pub(crate) set: SetId,
    pub(crate) id: FileId,
    pub(crate) hash: [u8; 16],
    pub(crate) hash_16k: [u8; 16],
    pub(crate) length: u64,
    pub(crate) name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Checksums {
    pub(crate) set: SetId,
    pub(crate) id: FileId,
    pub(crate) slices: Vec<SliceChecksum>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RecoveryRef {
    pub(crate) set: SetId,
    pub(crate) exponent: u32,
    pub(crate) data_len: u64,
    pub(crate) offset: u64,
}

/// Everything one PAR2 file (an index or a recovery volume) holds.
///
/// Recovery slice data is not kept: only the exponent and where the data sits in the file.
/// Packets that repeat byte for byte inside the file are kept once, and of what the others say
/// only as much as [`Kept`] allows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Scan {
    pub(crate) mains: Vec<Main>,
    pub(crate) descriptions: Vec<Description>,
    pub(crate) checksums: Vec<Checksums>,
    pub(crate) recovery: Vec<RecoveryRef>,
    pub(crate) creators: Vec<(SetId, String)>,
    /// Places where the scanner had to skip bytes: a packet whose checksum, length or body did
    /// not hold up, or a run of bytes that do not start a packet. A clean file has none.
    pub corrupt_packets: u32,
    /// Valid packets of a type this crate does not interpret (the optional types of the spec
    /// appendix, application-specific types).
    pub unknown_packets: u32,
}

impl Scan {
    /// The ids of the recovery sets whose Main packet this file holds, sorted.
    #[must_use]
    pub fn set_ids(&self) -> Vec<SetId> {
        let mut ids: Vec<SetId> = self.mains.iter().map(|m| m.set).collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    }

    /// Keeps a parsed packet unless the file had it already, or `kept` says not to.
    fn absorb(
        &mut self,
        hash: [u8; 16],
        parsed: Option<Parsed>,
        recovery: &mut HashSet<[u8; 16]>,
        kept: &Kept,
    ) {
        let Some(parsed) = parsed else {
            self.corrupt_packets = self.corrupt_packets.saturating_add(1);
            return;
        };
        let is_recovery = matches!(parsed, Parsed::Recovery(_));
        if (is_recovery && recovery.contains(&hash))
            || !kept.take(parsed.held_bytes(), hash, is_recovery)
        {
            return;
        }
        if is_recovery {
            recovery.insert(hash);
        }
        match parsed {
            Parsed::Main(m) => self.mains.push(m),
            Parsed::Description(d) => self.descriptions.push(d),
            Parsed::Checksums(c) => self.checksums.push(c),
            Parsed::Recovery(r) => self.recovery.push(r),
            Parsed::Creator(set, text) => self.creators.push((set, text)),
            Parsed::Unknown => self.unknown_packets = self.unknown_packets.saturating_add(1),
        }
    }
}

/// Whether `prefix` (the first bytes of a file) starts with the PAR2 packet magic.
#[must_use]
pub fn looks_like_par2(prefix: &[u8]) -> bool {
    prefix.starts_with(&MAGIC)
}

/// Parses every packet in one PAR2 file, as [`scan_keeping`] does with a [`Kept`] of its own.
///
/// # Errors
///
/// Only when reading the input fails.
pub fn scan<R: Read + Seek>(reader: &mut R) -> Result<Scan, Par2Error> {
    scan_keeping(reader, &Kept::default())
}

/// Parses every packet in one PAR2 file of a post. `kept` is shared by the scans of all of them,
/// which may run side by side: a packet that describes the set is in the scan that came to it
/// first, and [`RecoverySet::from_scans`](crate::RecoverySet::from_scans) is given them all.
///
/// A packet is accepted only when its MD5 checks out. After a packet that does not, the scanner
/// resynchronises on the next packet magic, counts the failure in [`Scan::corrupt_packets`] and
/// carries on. Unknown packet types are checked and skipped. Recovery slice data is hashed in
/// bounded chunks and never held in memory. The scanner looks ahead along the packet lengths for
/// recovery packets of one size and hashes them side by side (see `Ahead`); a packet's result
/// is the same whichever way it was hashed.
///
/// Work on candidates that fail their checksum is capped at a small multiple of the input size,
/// so a file stuffed with false packet headers costs time proportional to its length.
///
/// # Errors
///
/// Only when reading the input fails. Damaged content is reported through the result, not as an
/// error.
pub fn scan_keeping<R: Read + Seek>(reader: &mut R, kept: &Kept) -> Result<Scan, Par2Error> {
    scan_from(reader, Ahead::default(), kept)
}

fn scan_from<R: Read + Seek>(
    reader: &mut R,
    mut ahead: Ahead,
    kept: &Kept,
) -> Result<Scan, Par2Error> {
    let mut src = Source::new(reader)?;
    let len = src.len();
    let mut out = Scan::default();
    let mut recovery = HashSet::new();
    let mut budget = len.saturating_mul(4).saturating_add(1 << 20);
    let mut pos = 0;
    while pos < len {
        if ahead.spent(pos) {
            ahead.look(&mut src, pos, &mut budget)?;
        }
        let outcome = match ahead.take(pos) {
            Some(hashed) => hashed.outcome(pos, &mut budget),
            None => read_packet(&mut src, pos, &mut budget)?,
        };
        match outcome {
            Outcome::Packet { end, hash, parsed } => {
                out.absorb(hash, parsed, &mut recovery, kept);
                pos = end;
            }
            Outcome::Bad => {
                out.corrupt_packets = out.corrupt_packets.saturating_add(1);
                match find_magic(&mut src, pos + 1)? {
                    Some(next) => pos = next,
                    None => break,
                }
            }
        }
    }
    Ok(out)
}

enum Outcome {
    /// A packet with a valid checksum. `parsed` is `None` when its body is malformed for its
    /// type; the extent is still trustworthy, so scanning continues at `end`.
    Packet {
        end: u64,
        hash: [u8; 16],
        parsed: Option<Parsed>,
    },
    Bad,
}

enum Parsed {
    Main(Main),
    Description(Description),
    Checksums(Checksums),
    Recovery(RecoveryRef),
    Creator(SetId, String),
    Unknown,
}

impl Parsed {
    /// The bytes that keeping the packet holds, as [`MAX_KEPT`] counts them: what it says, and
    /// the hash that tells its copies.
    fn held_bytes(&self) -> usize {
        let heap = match self {
            Self::Main(main) => size_of_val(main.recoverable.as_slice()),
            Self::Description(description) => description.name.len(),
            Self::Checksums(checksums) => size_of_val(checksums.slices.as_slice()),
            Self::Creator(_, text) => text.len(),
            Self::Recovery(_) | Self::Unknown => 0,
        };
        size_of::<Self>() + size_of::<[u8; 16]>() + heap
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Main,
    FileDesc,
    Ifsc,
    Recovery,
    Creator,
    Unknown,
}

impl Kind {
    fn of(ty: &[u8; 16]) -> Self {
        match *ty {
            TYPE_MAIN => Self::Main,
            TYPE_FILE_DESC => Self::FileDesc,
            TYPE_IFSC => Self::Ifsc,
            TYPE_RECOVERY => Self::Recovery,
            TYPE_CREATOR => Self::Creator,
            _ => Self::Unknown,
        }
    }

    /// How many leading body bytes the parser needs.
    fn keep(self, body_len: u64) -> u64 {
        match self {
            Self::Recovery => body_len.min(4),
            Self::Unknown => 0,
            _ => body_len,
        }
    }

    fn is_bounded(self) -> bool {
        !matches!(self, Self::Recovery | Self::Unknown)
    }
}

struct Header {
    length: u64,
    hash: [u8; 16],
    set: SetId,
    kind: Kind,
}

fn parse_header(bytes: &[u8; 64]) -> Option<Header> {
    let mut cur = Cur(bytes);
    if cur.array::<8>()? != MAGIC {
        return None;
    }
    let length = cur.u64()?;
    let hash = cur.array::<16>()?;
    let set = SetId::new(cur.array::<16>()?);
    let ty = cur.array::<16>()?;
    Some(Header {
        length,
        hash,
        set,
        kind: Kind::of(&ty),
    })
}

impl Header {
    /// Whether a packet with this header can be `remaining` bytes or fewer from where it starts.
    fn fits(&self, remaining: u64) -> bool {
        self.length >= HEADER_LEN
            && self.length.is_multiple_of(4)
            && self.length <= remaining
            && !(self.kind.is_bounded() && self.length > MAX_PACKET_LEN)
    }
}

/// Headers one look ahead reads at most, so a file of tiny packets costs a bounded walk per look.
const LOOK_HEADERS: usize = 1024;
/// Bytes a batch of recovery packets reads at a time, shared by its packets: under glibc's
/// 128 KiB mmap threshold, as every buffer on the pool is.
const BATCH_READ: usize = 120 * 1024;

/// Recovery packets hashed ahead of the scan, side by side.
///
/// A recovery volume interleaves its recovery packets, all of one size, with small copies of the
/// index's packets. One MD5 runs at a fraction of a core's width, so walking ahead along the
/// packet lengths, finding the next recovery packets of one size and hashing [`md5_lanes::lanes`]
/// of them at once is several times faster than hashing each in turn. The scan takes a result
/// only when it reaches the very offset the packet was found at, so a walk that a damaged packet
/// led astray costs work, never a different scan. Every batch is charged to the scan's budget
/// before it is hashed, and a packet taken refunds what the scan would have refunded, so a file
/// stuffed with false headers still costs work in proportion to its length.
#[derive(Default)]
struct Ahead {
    packets: VecDeque<Hashed>,
    /// Where the next look may start: no look starts inside a stretch the last one walked.
    resume: u64,
}

/// A recovery packet found ahead, and whether its MD5 holds.
struct Hashed {
    pos: u64,
    header: Header,
    exponent: [u8; 4],
    holds: bool,
}

impl Ahead {
    /// Whether the scan at `pos` has nothing hashed ahead and may look again.
    fn spent(&mut self, pos: u64) -> bool {
        while self.packets.front().is_some_and(|hashed| hashed.pos < pos) {
            self.packets.pop_front();
        }
        self.packets.is_empty() && pos >= self.resume
    }

    /// The packet hashed ahead that starts at `pos`, if any.
    fn take(&mut self, pos: u64) -> Option<Hashed> {
        if self.packets.front()?.pos == pos {
            self.packets.pop_front()
        } else {
            None
        }
    }

    /// Walks the packet lengths from `pos` and hashes the recovery packets of one size it finds,
    /// when there are enough of them to be worth hashing side by side and the budget covers them.
    fn look<R: Read + Seek>(
        &mut self,
        src: &mut Source<R>,
        pos: u64,
        budget: &mut u64,
    ) -> io::Result<()> {
        let lanes = md5_lanes::lanes();
        let len = src.len();
        let mut found: Vec<(u64, Header, [u8; 4])> = Vec::new();
        let mut at = pos;
        for _ in 0..LOOK_HEADERS {
            if found.len() == lanes || len - at < HEADER_LEN {
                break;
            }
            let mut raw = [0u8; HEADER_LEN as usize];
            if !src.read_direct(at, &mut raw)? {
                break;
            }
            let Some(header) = parse_header(&raw).filter(|header| header.fits(len - at)) else {
                break;
            };
            let length = header.length;
            let same = found
                .first()
                .is_none_or(|(_, first, _)| first.length == length);
            if header.kind == Kind::Recovery && length >= HEADER_LEN + 4 && same {
                let mut exponent = [0u8; 4];
                if !src.read_direct(at + HEADER_LEN, &mut exponent)? {
                    break;
                }
                found.push((at, header, exponent));
            }
            at += length;
        }
        self.resume = at.max(pos + 1);
        let (Some((last, _, _)), Some((_, first, _))) = (found.last(), found.first()) else {
            return Ok(());
        };
        let (last, length) = (*last, first.length);
        let charge = (length - HEADER_LEN).saturating_mul(found.len() as u64);
        if found.len() < (lanes / 2).max(2) || *budget < charge {
            return Ok(());
        }
        *budget -= charge;
        let Some(digests) = digests(src, &found, length)? else {
            *budget += charge;
            return Ok(());
        };
        self.resume = last + 1;
        self.packets = found
            .into_iter()
            .zip(digests)
            .map(|((pos, header, exponent), digest)| Hashed {
                holds: digest == header.hash,
                pos,
                header,
                exponent,
            })
            .collect();
        Ok(())
    }
}

/// The MD5 of each packet of `length` bytes at the offsets `found` gives, from its 33rd byte to
/// its end as the spec defines it, or `None` if the input ends before one of them.
fn digests<R: Read + Seek>(
    src: &mut Source<R>,
    found: &[(u64, Header, [u8; 4])],
    length: u64,
) -> io::Result<Option<Vec<[u8; 16]>>> {
    let message = length - 32;
    let share = (BATCH_READ / found.len() / 64 * 64).max(64);
    let width = usize::try_from(message).map_or(share, |message| message.min(share));
    let mut buffer = vec![0u8; found.len() * width];
    let mut lanes = Md5Lanes::new(found.len());
    let mut done = 0;
    while done < message {
        let n = usize::try_from(message - done).map_or(width, |left| left.min(width));
        let chunks = &mut buffer[..found.len() * n];
        for (chunk, (pos, _, _)) in chunks.chunks_exact_mut(n).zip(found) {
            if !src.read_direct(pos + 32 + done, chunk)? {
                return Ok(None);
            }
        }
        lanes.update(&chunks.chunks_exact(n).collect::<Vec<_>>());
        done += n as u64;
    }
    Ok(Some(lanes.finish()))
}

impl Hashed {
    /// What reading the packet one chunk at a time would have found, with the budget as it
    /// would have left it: refunded for a packet that holds, charged for one that does not.
    fn outcome(self, pos: u64, budget: &mut u64) -> Outcome {
        if !self.holds {
            return Outcome::Bad;
        }
        *budget += self.header.length - HEADER_LEN;
        Outcome::Packet {
            end: pos + self.header.length,
            hash: self.header.hash,
            parsed: parse_body(&self.header, pos, &self.exponent),
        }
    }
}

fn read_packet<R: Read + Seek>(
    src: &mut Source<R>,
    pos: u64,
    budget: &mut u64,
) -> io::Result<Outcome> {
    let remaining = src.len() - pos;
    let mut raw = [0u8; HEADER_LEN as usize];
    if remaining < HEADER_LEN || !src.read_exact_at(pos, &mut raw)? {
        return Ok(Outcome::Bad);
    }
    let Some(header) = parse_header(&raw).filter(|header| header.fits(remaining)) else {
        return Ok(Outcome::Bad);
    };
    let length = header.length;
    let body_len = length - HEADER_LEN;
    let keep = usize::try_from(header.kind.keep(body_len)).unwrap_or(usize::MAX);

    let mut md5 = Md5::new();
    md5.update(&raw[32..]);
    let mut kept = Vec::new();
    let end = pos + length;
    let mut off = pos + HEADER_LEN;
    while off < end {
        let chunk = src.at(off, 1)?;
        if chunk.is_empty() {
            return Ok(Outcome::Bad);
        }
        let take = chunk
            .len()
            .min(usize::try_from(end - off).unwrap_or(usize::MAX));
        if *budget < take as u64 {
            return Ok(Outcome::Bad);
        }
        *budget -= take as u64;
        md5.update(&chunk[..take]);
        let room = keep - kept.len();
        kept.extend_from_slice(&chunk[..take.min(room)]);
        off += take as u64;
    }
    if md5.finalize().as_slice() != header.hash {
        return Ok(Outcome::Bad);
    }
    *budget += body_len;
    Ok(Outcome::Packet {
        end,
        hash: header.hash,
        parsed: parse_body(&header, pos, &kept),
    })
}

fn parse_body(header: &Header, pos: u64, body: &[u8]) -> Option<Parsed> {
    let set = header.set;
    let mut cur = Cur(body);
    match header.kind {
        Kind::Main => {
            let slice_size = cur.u64()?;
            let count = u64::from(cur.u32()?);
            let ids = cur.0;
            if !ids.len().is_multiple_of(16) || count > (ids.len() / 16) as u64 {
                return None;
            }
            let recoverable = ids
                .as_chunks::<16>()
                .0
                .iter()
                .take(usize::try_from(count).ok()?)
                .map(|c| FileId::new(*c))
                .collect();
            Some(Parsed::Main(Main {
                set,
                slice_size,
                recoverable,
            }))
        }
        Kind::FileDesc => {
            let id = FileId::new(cur.array::<16>()?);
            let hash = cur.array::<16>()?;
            let hash_16k = cur.array::<16>()?;
            let length = cur.u64()?;
            Some(Parsed::Description(Description {
                set,
                id,
                hash,
                hash_16k,
                length,
                name: decode_text(cur.0, usize::MAX),
            }))
        }
        Kind::Ifsc => {
            let id = FileId::new(cur.array::<16>()?);
            let entries = cur.0;
            if !entries.len().is_multiple_of(20) {
                return None;
            }
            let slices = entries
                .as_chunks::<20>()
                .0
                .iter()
                .map(|e| {
                    let mut c = Cur(e);
                    Some(SliceChecksum {
                        md5: c.array::<16>()?,
                        crc32: c.u32()?,
                    })
                })
                .collect::<Option<Vec<_>>>()?;
            Some(Parsed::Checksums(Checksums { set, id, slices }))
        }
        Kind::Recovery => {
            let exponent = cur.u32()?;
            Some(Parsed::Recovery(RecoveryRef {
                set,
                exponent,
                data_len: header.length - HEADER_LEN - 4,
                offset: pos + HEADER_LEN + 4,
            }))
        }
        Kind::Creator => Some(Parsed::Creator(set, decode_text(body, CREATOR_CAP))),
        Kind::Unknown => Some(Parsed::Unknown),
    }
}

/// Names and comments are data from the network: UTF-8 when valid, otherwise Latin-1, with the
/// zero padding the spec adds to reach 4-byte alignment removed.
fn decode_text(bytes: &[u8], cap: usize) -> String {
    let end = bytes.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
    let bytes = &bytes[..end];
    match std::str::from_utf8(bytes) {
        Ok(s) => {
            let mut cut = s.len().min(cap);
            while !s.is_char_boundary(cut) {
                cut -= 1;
            }
            s[..cut].to_owned()
        }
        Err(_) => bytes.iter().take(cap).map(|&b| char::from(b)).collect(),
    }
}

/// The next packet magic at or after `from`.
fn find_magic<R: Read + Seek>(src: &mut Source<R>, from: u64) -> io::Result<Option<u64>> {
    let mut off = from;
    loop {
        let chunk = src.at(off, MAGIC.len())?;
        if chunk.len() < MAGIC.len() {
            return Ok(None);
        }
        let mut i = 0;
        while let Some(p) = chunk[i..].iter().position(|&b| b == MAGIC[0]) {
            let at = i + p;
            if chunk[at..].starts_with(&MAGIC) {
                return Ok(Some(off + at as u64));
            }
            i = at + 1;
        }
        off += (chunk.len() - (MAGIC.len() - 1)) as u64;
    }
}

struct Cur<'a>(&'a [u8]);

impl Cur<'_> {
    fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (head, rest) = self.0.split_first_chunk::<N>()?;
        self.0 = rest;
        Some(*head)
    }

    fn u32(&mut self) -> Option<u32> {
        self.array().map(u32::from_le_bytes)
    }

    fn u64(&mut self) -> Option<u64> {
        self.array().map(u64::from_le_bytes)
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use proptest::prelude::*;

    use super::*;

    const SET: [u8; 16] = [7; 16];

    fn packet(ty: &[u8; 16], body: &[u8]) -> Vec<u8> {
        let mut tail = SET.to_vec();
        tail.extend_from_slice(ty);
        tail.extend_from_slice(body);
        let mut out = MAGIC.to_vec();
        out.extend_from_slice(&(32 + tail.len() as u64).to_le_bytes());
        out.extend_from_slice(&Md5::digest(&tail));
        out.extend_from_slice(&tail);
        out
    }

    #[test]
    fn a_file_of_checksum_packets_of_a_set_with_no_main_packet_keeps_at_most_64_mib_of_them() {
        let entries = 64 * 1024 / 20;
        let mut data = Vec::new();
        for file in 0..1100u32 {
            let mut body = file.to_le_bytes().to_vec();
            body.resize(16 + entries * 20, 0);
            data.extend(packet(&TYPE_IFSC, &body));
        }
        let s = scan(&mut Cursor::new(&data)).unwrap();
        assert_eq!(s.corrupt_packets, 0);
        let kept: usize = s.checksums.iter().map(|c| 16 + 20 * c.slices.len()).sum();
        assert!(kept <= 64 << 20, "{kept} bytes of checksums kept");
    }

    #[test]
    fn a_file_of_tiny_packets_keeps_at_most_64_mib_of_what_they_say() {
        let mut data = Vec::new();
        for exponent in 0..1_300_000u32 {
            data.extend(packet(&TYPE_RECOVERY, &exponent.to_le_bytes()));
        }
        let s = scan(&mut Cursor::new(&data)).unwrap();
        assert_eq!(s.corrupt_packets, 0);
        let kept = s.recovery.len() * (size_of::<RecoveryRef>() + size_of::<[u8; 16]>());
        assert!(
            kept <= 64 << 20,
            "{kept} bytes of recovery packets and their hashes kept"
        );
    }

    #[test]
    fn the_files_of_one_post_keep_at_most_64_mib_between_them() {
        let kept = Kept::default();
        let mut bytes = 0;
        for file in 0..3u32 {
            let mut data = Vec::new();
            for exponent in 0..500_000u32 {
                let said = exponent.wrapping_add(file << 24).to_le_bytes();
                data.extend(packet(&TYPE_RECOVERY, &said));
            }
            let s = scan_keeping(&mut Cursor::new(&data), &kept).unwrap();
            assert_eq!(s.corrupt_packets, 0);
            bytes += s.recovery.len() * (size_of::<RecoveryRef>() + size_of::<[u8; 16]>());
        }
        assert!(
            bytes <= 64 << 20,
            "{bytes} bytes of recovery packets and their hashes kept"
        );
    }

    #[test]
    fn what_every_volume_repeats_is_kept_once_and_each_volume_keeps_its_own_recovery_packets() {
        let kept = Kept::default();
        let first = scan_keeping(&mut Cursor::new(volume()), &kept).unwrap();
        let second = scan_keeping(&mut Cursor::new(volume()), &kept).unwrap();
        assert_eq!((first.mains.len(), first.creators.len()), (1, 1));
        assert_eq!((second.mains.len(), second.creators.len()), (0, 0));
        assert_eq!(second.recovery, first.recovery);
    }

    fn recovery(exponent: u32, size: usize) -> Vec<u8> {
        let mut body = exponent.to_le_bytes().to_vec();
        body.extend((0..size).map(|i| (i as u32 ^ exponent.wrapping_mul(2_654_435_761)) as u8));
        packet(&TYPE_RECOVERY, &body)
    }

    /// A recovery volume laid out the way par2cmdline lays one out: recovery packets of one size
    /// with copies of small packets between them, here enough of them for several batches, plus
    /// a repeated packet and one of another size.
    fn volume() -> Vec<u8> {
        let mut main = 1000u64.to_le_bytes().to_vec();
        main.extend_from_slice(&0u32.to_le_bytes());
        let main = packet(&TYPE_MAIN, &main);
        let creator = packet(&TYPE_CREATOR, b"test");
        let mut out = main.clone();
        let count = 3 * md5_lanes::lanes() as u32 + 5;
        for exponent in 0..count {
            out.extend(recovery(exponent, 1000));
            if exponent % 3 == 0 {
                out.extend_from_slice(&creator);
            }
            if exponent % 7 == 0 {
                out.extend_from_slice(&main);
            }
            if exponent == 40 {
                out.extend(recovery(5, 1000));
                out.extend(recovery(1000, 996));
            }
        }
        out
    }

    /// The scan with no look ahead: every packet read and hashed in turn.
    fn one_at_a_time(data: &[u8]) -> Scan {
        let off = Ahead {
            packets: VecDeque::new(),
            resume: u64::MAX,
        };
        scan_from(&mut Cursor::new(data), off, &Kept::default()).unwrap()
    }

    fn agrees(data: &[u8], case: &str) {
        let batched = scan(&mut Cursor::new(data)).unwrap();
        assert_eq!(batched, one_at_a_time(data), "{case}");
    }

    #[test]
    fn a_volume_scanned_with_its_recovery_packets_hashed_side_by_side_scans_as_one_at_a_time() {
        let clean = volume();
        let scanned = scan(&mut Cursor::new(&clean)).unwrap();
        let lanes = md5_lanes::lanes() as u32;
        assert_eq!(scanned.corrupt_packets, 0);
        assert_eq!(scanned.recovery.len() as u32, 3 * lanes + 5 + 1);
        agrees(&clean, "clean");

        let packet_len = 64 + 4 + 1000;
        let starts: Vec<usize> = scanned
            .recovery
            .iter()
            .map(|r| r.offset as usize - 68)
            .collect();
        let damage: Vec<(String, Vec<u8>)> = {
            let mut cases = Vec::new();
            for &k in &[0, 1, lanes - 1, lanes, 2 * lanes + 3, 3 * lanes + 4] {
                let at = starts[k as usize];
                for (part, offset) in [("body", 500), ("hash", 20), ("length", 9), ("magic", 0)] {
                    let mut data = clean.clone();
                    data[at + offset] ^= 0x40;
                    cases.push((format!("{part} of recovery packet {k}"), data));
                }
            }
            let mut data = clean.clone();
            data[starts[3] + packet_len + 70] ^= 1;
            cases.push(("a small packet between batched ones".into(), data));
            for &at in &[
                starts[2] + 30,
                starts[lanes as usize] - 10,
                starts[50] + 1000,
            ] {
                let mut data = clean.clone();
                data[at..at + 3000].fill(0);
                cases.push((format!("zeros at {at}"), data));
                cases.push((format!("cut at {at}"), clean[..at].to_vec()));
                let mut data = clean.clone();
                data.splice(at..at, [0xAB; 13]);
                cases.push((format!("junk at {at}"), data));
            }
            cases
        };
        for (case, data) in &damage {
            agrees(data, case);
            assert!(
                one_at_a_time(data).corrupt_packets > 0,
                "{case} damages something"
            );
        }
    }

    #[test]
    fn a_false_header_that_claims_a_run_of_recovery_packets_is_found_out() {
        // A packet whose length field was hit points the walk into the middle of the next
        // packet; the scan then resyncs elsewhere and never takes what the walk hashed.
        let clean = volume();
        let scanned = scan(&mut Cursor::new(&clean)).unwrap();
        let first = scanned.recovery[0].offset as usize - 68;
        let mut data = clean.clone();
        let length = u64::from_le_bytes(data[first + 8..first + 16].try_into().unwrap());
        data[first + 8..first + 16].copy_from_slice(&(length + 64).to_le_bytes());
        agrees(&data, "a length one header longer");
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]
        #[test]
        fn any_damage_scans_the_same_with_and_without_the_look_ahead(
            flips in proptest::collection::vec((any::<prop::sample::Index>(), 1u8..), 0..6),
            zeroed in proptest::option::of((any::<prop::sample::Index>(), 1usize..4000)),
            cut in proptest::option::of(any::<prop::sample::Index>()),
        ) {
            let mut data = volume();
            for (at, bits) in flips {
                let at = at.index(data.len());
                data[at] ^= bits;
            }
            if let Some((at, len)) = zeroed {
                let at = at.index(data.len());
                let end = (at + len).min(data.len());
                data[at..end].fill(0);
            }
            if let Some(at) = cut {
                let at = at.index(data.len());
                data.truncate(at);
            }
            let batched = scan(&mut Cursor::new(&data)).unwrap();
            prop_assert_eq!(batched, one_at_a_time(&data));
        }
    }
}
