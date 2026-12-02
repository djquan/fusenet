use std::collections::HashSet;
use std::io::{self, Read, Seek};

use md5::{Digest, Md5};

use crate::error::Par2Error;
use crate::ids::{FileId, SetId};
use crate::set::SliceChecksum;
use crate::source::Source;

pub(crate) const MAGIC: [u8; 8] = *b"PAR2\0PKT";
const HEADER_LEN: u64 = 64;
/// Largest whole packet kept in memory (Main, File Description, IFSC, Creator).
const MAX_PACKET_LEN: u64 = 64 * 1024 * 1024;
const CREATOR_CAP: usize = 1024;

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
/// Packets that repeat byte for byte inside the file are kept once.
#[derive(Debug, Clone, Default)]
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

    fn absorb(&mut self, hash: [u8; 16], parsed: Option<Parsed>, seen: &mut HashSet<[u8; 16]>) {
        let Some(parsed) = parsed else {
            self.corrupt_packets = self.corrupt_packets.saturating_add(1);
            return;
        };
        if !seen.insert(hash) {
            return;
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

/// Parses every packet in one PAR2 file.
///
/// A packet is accepted only when its MD5 checks out. After a packet that does not, the scanner
/// resynchronises on the next packet magic, counts the failure in [`Scan::corrupt_packets`] and
/// carries on. Unknown packet types are checked and skipped. Recovery slice data is hashed in
/// bounded chunks and never held in memory.
///
/// Work on candidates that fail their checksum is capped at a small multiple of the input size,
/// so a file stuffed with false packet headers costs time proportional to its length.
///
/// # Errors
///
/// Only when reading the input fails. Damaged content is reported through the result, not as an
/// error.
pub fn scan<R: Read + Seek>(reader: &mut R) -> Result<Scan, Par2Error> {
    let mut src = Source::new(reader)?;
    let len = src.len();
    let mut out = Scan::default();
    let mut seen = HashSet::new();
    let mut budget = len.saturating_mul(4).saturating_add(1 << 20);
    let mut pos = 0;
    while pos < len {
        match read_packet(&mut src, pos, &mut budget)? {
            Outcome::Packet { end, hash, parsed } => {
                out.absorb(hash, parsed, &mut seen);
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
    let Some(header) = parse_header(&raw) else {
        return Ok(Outcome::Bad);
    };
    let length = header.length;
    if length < HEADER_LEN
        || !length.is_multiple_of(4)
        || length > remaining
        || (header.kind.is_bounded() && length > MAX_PACKET_LEN)
    {
        return Ok(Outcome::Bad);
    }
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
