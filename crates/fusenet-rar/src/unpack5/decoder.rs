//! The RAR 5.0 block decoder: block headers, Huffman tables, LZ symbols and filter scheduling.

use std::collections::VecDeque;
use std::io::{self, Read, Write};

use super::bits::{BitReader, PAD};
use super::filters::{self, Filter, Kind};
use super::huffman::Table;
use super::window::Window;
use crate::error::{CorruptReason, RarError};

/// Symbols of the literal/length alphabet.
const SYMBOL_FILTER: u16 = 256;
const SYMBOL_REPEAT_LAST: u16 = 257;
const SYMBOL_REPEAT_CACHED: std::ops::RangeInclusive<u16> = 258..=261;
const SYMBOL_MATCH: u16 = 262;

/// Alphabet sizes: code lengths, literals and lengths, distance slots, low distance bits, and
/// lengths of repeated distances.
const BC: usize = 20;
const NC: usize = 306;
const LDC: usize = 16;
const RC: usize = 44;
/// Distance slots. A distance needs at most 32 bits, which 64 slots cover; entries of algorithm
/// version 1 (RAR 7.0 and newer, which writes it for dictionaries above 4 GiB) have 16 more
/// for the distances beyond that.
const DC: usize = 64;
const DC_EXTENDED: usize = 80;
const MAX_TABLE_LEN: usize = NC + DC_EXTENDED + LDC + RC;

/// The smallest window RAR decodes with, whatever dictionary the header declares: `unrar`
/// reaches back and accepts filter ranges up to 256 KiB even in a 128 KiB archive.
const MIN_WINDOW: usize = 256 * 1024;
const MAX_FILTER_LEN: usize = 0x40_0000;
const MAX_PENDING_FILTERS: usize = 8192;
/// Decoded bytes are written out in pieces of at most this size, so the window never holds
/// more than that much unwritten data.
const MAX_FLUSH: u64 = 1 << 20;

fn corrupt(reason: CorruptReason) -> RarError {
    RarError::Corrupt { volume: 0, reason }
}

/// How many filters of each kind, and how many blocks without tables, a decoder has met.
/// Corpus tests use it to prove that the fixtures exercise what their names promise.
#[cfg(test)]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Coverage {
    pub(crate) delta: u64,
    pub(crate) x86: u64,
    pub(crate) x86_with_jumps: u64,
    pub(crate) arm: u64,
    pub(crate) blocks_without_tables: u64,
}

#[cfg(test)]
impl Coverage {
    pub(crate) fn add(&mut self, other: Self) {
        self.delta += other.delta;
        self.x86 += other.x86;
        self.x86_with_jumps += other.x86_with_jumps;
        self.arm += other.arm;
        self.blocks_without_tables += other.blocks_without_tables;
    }
}

struct Tables {
    code_lengths: Table,
    literals: Table,
    distances: Table,
    low_distances: Table,
    repeats: Table,
}

/// A RAR 5.0 decompressor for one archive, or one solid chain of entries.
pub(crate) struct Unpack5 {
    limit: usize,
    /// Number of distance slots.
    distance_slots: usize,
    window: Window,
    tables: Box<Tables>,
    have_tables: bool,
    dist_cache: [u64; 4],
    last_len: usize,
    filters: VecDeque<Filter>,
    block: Vec<u8>,
    filter_data: Vec<u8>,
    filter_scratch: Vec<u8>,
    #[cfg(test)]
    pub(crate) coverage: Coverage,
}

/// Progress through the entry being decoded. Positions are offsets from the entry's start.
struct Run {
    size: u64,
    /// Bytes decoded into the window.
    produced: u64,
    /// Bytes written out.
    flushed: u64,
    /// The window position of the entry's first byte.
    base: u64,
    /// The position at which a filter may be complete or enough data is waiting to be written.
    next_event: u64,
    flush_at: u64,
    last_filter_end: u64,
}

struct BlockHeader {
    size: usize,
    bit_size: u8,
    tables: bool,
    last: bool,
}

impl Unpack5 {
    /// A decoder for entries whose dictionary is `dictionary_size` bytes and whose algorithm
    /// version is `version` (0 or 1). Nothing is allocated until an entry is unpacked, and
    /// then only as much as the entry needs.
    pub(crate) fn new(dictionary_size: u64, version: u8) -> Self {
        let limit = usize::try_from(dictionary_size)
            .unwrap_or(usize::MAX)
            .max(MIN_WINDOW);
        Self {
            limit,
            distance_slots: if version >= 1 { DC_EXTENDED } else { DC },
            window: Window::new(limit),
            tables: Box::new(Tables {
                code_lengths: Table::new(),
                literals: Table::new(),
                distances: Table::new(),
                low_distances: Table::new(),
                repeats: Table::new(),
            }),
            have_tables: false,
            dist_cache: [0; 4],
            last_len: 0,
            filters: VecDeque::new(),
            block: Vec::new(),
            filter_data: Vec::new(),
            filter_scratch: Vec::new(),
            #[cfg(test)]
            coverage: Coverage::default(),
        }
    }

    #[cfg(test)]
    pub(crate) fn window_allocated(&self) -> usize {
        self.window.allocated()
    }

    /// What the decoder has met since the last call.
    #[cfg(test)]
    pub(crate) fn take_coverage(&mut self) -> Coverage {
        std::mem::take(&mut self.coverage)
    }

    /// Decodes one entry, writing exactly `unpacked_size` bytes to `out`.
    ///
    /// `packed` yields the entry's packed bytes, which are read up to the block marked last;
    /// anything after it is ignored.
    /// With `solid` false the window, tables and repeat state are reset first; with it true
    /// they continue from the previous entry. A failed call leaves the decoder unusable for
    /// further solid entries.
    ///
    /// Corruption is reported as [`RarError::Corrupt`] with volume 0: the decoder reads a
    /// byte stream and cannot tell which volume the bad bytes came from.
    pub(crate) fn unpack(
        &mut self,
        packed: &mut dyn Read,
        unpacked_size: u64,
        solid: bool,
        out: &mut dyn Write,
    ) -> Result<(), RarError> {
        if !solid {
            self.reset();
        }
        self.filters.clear();
        if unpacked_size == 0 {
            return Ok(());
        }
        self.window
            .reserve(unpacked_size)
            .map_err(|_| RarError::Io(io::ErrorKind::OutOfMemory.into()))?;
        let mut run = Run {
            size: unpacked_size,
            produced: 0,
            flushed: 0,
            base: self.window.total(),
            next_event: 0,
            flush_at: (self.limit as u64 / 2).min(MAX_FLUSH),
            last_filter_end: 0,
        };
        self.schedule(&mut run);
        // The blocks run to the one marked last, even when the data is complete before it:
        // rar ends a file with a block that only carries the tables the next solid entry's
        // first block, which has none of its own, will use.
        while let Some(header) = read_header(packed, run.produced == run.size)? {
            let mut bits = self.read_block(packed, &header)?;
            let result = self.decode_block(&mut bits, &header, &mut run, out);
            self.block = bits.into_data();
            result?;
            if header.last {
                break;
            }
        }
        if run.produced != run.size {
            return Err(corrupt(CorruptReason::OutputShort));
        }
        self.service(&mut run, out)?;
        if !self.filters.is_empty() || run.flushed != run.size {
            return Err(corrupt(CorruptReason::BadFilter));
        }
        Ok(())
    }

    fn reset(&mut self) {
        self.window.reset();
        self.have_tables = false;
        self.dist_cache = [0; 4];
        self.last_len = 0;
    }

    fn read_block(
        &mut self,
        packed: &mut dyn Read,
        header: &BlockHeader,
    ) -> Result<BitReader, RarError> {
        let mut data = std::mem::take(&mut self.block);
        data.clear();
        let got = (&mut *packed)
            .take(header.size as u64)
            .read_to_end(&mut data)?;
        if got != header.size {
            return Err(corrupt(CorruptReason::BlockTruncated));
        }
        data.extend_from_slice(&[0; PAD]);
        // The last byte holds `bit_size` valid bits.
        let end = header
            .size
            .checked_sub(1)
            .map_or(0, |whole| whole * 8 + usize::from(header.bit_size));
        Ok(BitReader::new(data, end))
    }

    fn decode_block(
        &mut self,
        bits: &mut BitReader,
        header: &BlockHeader,
        run: &mut Run,
        out: &mut dyn Write,
    ) -> Result<(), RarError> {
        if header.tables {
            self.read_tables(bits)?;
        } else if !self.have_tables {
            return Err(corrupt(CorruptReason::MissingTables));
        } else {
            #[cfg(test)]
            {
                self.coverage.blocks_without_tables += 1;
            }
        }
        while !bits.at_end() {
            if run.produced >= run.next_event {
                self.service(run, out)?;
            }
            let symbol = self
                .tables
                .literals
                .decode(bits)
                .ok_or_else(|| corrupt(CorruptReason::HuffmanCode))?;
            if symbol < SYMBOL_FILTER {
                if run.produced >= run.size {
                    return Err(corrupt(CorruptReason::OutputOverrun));
                }
                self.window.put(symbol as u8);
                run.produced += 1;
            } else {
                self.command(symbol, bits, run)?;
            }
        }
        if bits.overran() {
            return Err(corrupt(CorruptReason::BlockTruncated));
        }
        Ok(())
    }

    /// Everything but a literal: a filter, a repeat or a new match.
    fn command(
        &mut self,
        symbol: u16,
        bits: &mut BitReader,
        run: &mut Run,
    ) -> Result<(), RarError> {
        match symbol {
            SYMBOL_FILTER => self.read_filter(bits, run),
            SYMBOL_REPEAT_LAST => {
                if self.last_len != 0 {
                    self.copy(self.last_len, self.dist_cache[0], run)?;
                }
                Ok(())
            }
            s if SYMBOL_REPEAT_CACHED.contains(&s) => {
                let index = usize::from(s - SYMBOL_REPEAT_CACHED.start());
                let dist = self.dist_cache[index];
                self.dist_cache.copy_within(0..index, 1);
                self.dist_cache[0] = dist;
                let slot = self
                    .tables
                    .repeats
                    .decode(bits)
                    .ok_or_else(|| corrupt(CorruptReason::HuffmanCode))?;
                let len = read_length(slot, bits);
                self.last_len = len;
                self.copy(len, dist, run)
            }
            _ => {
                let len = read_length(symbol - SYMBOL_MATCH, bits);
                let dist = self.read_distance(bits)?;
                // Far matches are at least one to three bytes longer than their code says.
                let len = len
                    + usize::from(dist > 0x100)
                    + usize::from(dist > 0x2000)
                    + usize::from(dist > 0x4_0000);
                self.dist_cache.copy_within(0..3, 1);
                self.dist_cache[0] = dist;
                self.last_len = len;
                self.copy(len, dist, run)
            }
        }
    }

    fn read_distance(&self, bits: &mut BitReader) -> Result<u64, RarError> {
        let slot = self
            .tables
            .distances
            .decode(bits)
            .ok_or_else(|| corrupt(CorruptReason::HuffmanCode))?;
        let slot = u32::from(slot);
        if slot < 4 {
            return Ok(1 + u64::from(slot));
        }
        let extra_bits = slot / 2 - 1;
        let mut dist = 1 + (u64::from(2 | (slot & 1)) << extra_bits);
        if extra_bits >= 4 {
            // The top bits come from the stream, the low four from a Huffman code.
            if extra_bits > 4 {
                dist += bits.read_wide(extra_bits - 4) << 4;
            }
            let low = self
                .tables
                .low_distances
                .decode(bits)
                .ok_or_else(|| corrupt(CorruptReason::HuffmanCode))?;
            dist += u64::from(low);
        } else {
            dist += u64::from(bits.read(extra_bits));
        }
        Ok(dist)
    }

    fn copy(&mut self, len: usize, dist: u64, run: &mut Run) -> Result<(), RarError> {
        if len as u64 > run.size - run.produced {
            return Err(corrupt(CorruptReason::OutputOverrun));
        }
        if dist == 0 || dist > self.window.max_distance() as u64 {
            return Err(corrupt(CorruptReason::BackReference));
        }
        self.window.copy_match(dist as usize, len);
        run.produced += len as u64;
        Ok(())
    }

    fn read_filter(&mut self, bits: &mut BitReader, run: &mut Run) -> Result<(), RarError> {
        let offset = u64::from(read_filter_value(bits));
        let len = read_filter_value(bits) as usize;
        let kind = match bits.read(3) {
            0 => Kind::Delta {
                channels: bits.read(5) as usize + 1,
            },
            1 => Kind::X86,
            2 => Kind::X86WithJumps,
            3 => Kind::Arm,
            _ => return Err(corrupt(CorruptReason::BadFilter)),
        };
        let start = run.produced + offset;
        let end = start + len as u64;
        // A range must lie inside the entry, after the previous filter, and be shorter than the
        // window so it can wait there until it is complete.
        let acceptable = len <= MAX_FILTER_LEN
            && len < self.limit
            && start >= run.last_filter_end
            && end <= run.size
            && self.filters.len() < MAX_PENDING_FILTERS;
        if !acceptable {
            return Err(corrupt(CorruptReason::BadFilter));
        }
        run.last_filter_end = end;
        self.filters.push_back(Filter { kind, start, len });
        self.schedule(run);
        Ok(())
    }

    /// Writes out what can be written: all decoded data up to the first waiting filter, and
    /// every filter whose range is complete.
    fn service(&mut self, run: &mut Run, out: &mut dyn Write) -> Result<(), RarError> {
        while let Some(&filter) = self.filters.front() {
            if run.produced < filter.start + filter.len as u64 {
                break;
            }
            self.flush_to(run, filter.start, out)?;
            self.filter_data.clear();
            self.window
                .read_into(run.base + filter.start, filter.len, &mut self.filter_data);
            filters::apply(
                filter.kind,
                filter.start,
                &mut self.filter_data,
                &mut self.filter_scratch,
            );
            out.write_all(&self.filter_data)?;
            run.flushed = filter.start + filter.len as u64;
            #[cfg(test)]
            match filter.kind {
                Kind::Delta { .. } => self.coverage.delta += 1,
                Kind::X86 => self.coverage.x86 += 1,
                Kind::X86WithJumps => self.coverage.x86_with_jumps += 1,
                Kind::Arm => self.coverage.arm += 1,
            }
            self.filters.pop_front();
        }
        let upto = self
            .filters
            .front()
            .map_or(run.produced, |f| f.start.min(run.produced));
        self.flush_to(run, upto, out)?;
        self.schedule(run);
        Ok(())
    }

    fn flush_to(&mut self, run: &mut Run, upto: u64, out: &mut dyn Write) -> Result<(), RarError> {
        if upto > run.flushed {
            self.window
                .write_to(run.base + run.flushed, (upto - run.flushed) as usize, out)?;
            run.flushed = upto;
        }
        Ok(())
    }

    /// Decides when the decode loop has to call [`service`](Self::service) next.
    fn schedule(&self, run: &mut Run) {
        let flush = run.flushed + run.flush_at;
        run.next_event = match self.filters.front() {
            // Data after the filter's start cannot be written yet, so the next thing that can
            // happen is the filter completing.
            Some(f) if run.flushed >= f.start => f.start + f.len as u64,
            Some(f) => (f.start + f.len as u64).min(flush),
            None => flush,
        };
    }

    fn read_tables(&mut self, bits: &mut BitReader) -> Result<(), RarError> {
        self.have_tables = false;
        let truncated = |bits: &BitReader| {
            bits.overran()
                .then(|| corrupt(CorruptReason::BlockTruncated))
        };

        // The code lengths of the code-length alphabet come as nibbles, with zero runs.
        let mut lengths = [0u8; BC];
        let mut i = 0;
        while i < BC {
            let value = bits.read(4) as u8;
            if value != 15 {
                lengths[i] = value;
                i += 1;
            } else {
                let count = bits.read(4) as usize;
                if count == 0 {
                    lengths[i] = 15;
                    i += 1;
                } else {
                    i = (i + count + 2).min(BC);
                }
            }
            if let Some(e) = truncated(bits) {
                return Err(e);
            }
        }
        if !self.tables.code_lengths.build(&lengths) {
            return Err(corrupt(CorruptReason::HuffmanTable));
        }

        let table_len = NC + self.distance_slots + LDC + RC;
        let mut lengths = [0u8; MAX_TABLE_LEN];
        let mut i = 0;
        while i < table_len {
            let code = self
                .tables
                .code_lengths
                .decode(bits)
                .ok_or_else(|| corrupt(CorruptReason::HuffmanTable))?;
            match code {
                0..=15 => {
                    lengths[i] = code as u8;
                    i += 1;
                }
                _ => {
                    let count = if code & 1 == 0 {
                        3 + bits.read(3)
                    } else {
                        11 + bits.read(7)
                    } as usize;
                    let end = (i + count).min(table_len);
                    if code < 18 {
                        // Repeat the previous length.
                        let Some(previous) = i.checked_sub(1).map(|p| lengths[p]) else {
                            return Err(corrupt(CorruptReason::HuffmanTable));
                        };
                        lengths[i..end].fill(previous);
                    }
                    i = end;
                }
            }
            if let Some(e) = truncated(bits) {
                return Err(e);
            }
        }

        let (literals, rest) = lengths[..table_len].split_at(NC);
        let (distances, rest) = rest.split_at(self.distance_slots);
        let (low_distances, repeats) = rest.split_at(LDC);
        let built = self.tables.literals.build(literals)
            && self.tables.distances.build(distances)
            && self.tables.low_distances.build(low_distances)
            && self.tables.repeats.build(repeats);
        if !built {
            return Err(corrupt(CorruptReason::HuffmanTable));
        }
        self.have_tables = true;
        Ok(())
    }
}

/// Reads the two-byte block header and its size field. With `may_end`, a stream that ends
/// before the first byte of a header is simply over, which is how a stream looks that omits
/// the block marked last.
fn read_header(packed: &mut dyn Read, may_end: bool) -> Result<Option<BlockHeader>, RarError> {
    let mut head = [0u8; 2];
    if may_end {
        let mut first = [0u8; 1];
        if packed.read(&mut first)? == 0 {
            return Ok(None);
        }
        head[0] = first[0];
        read_exact(packed, &mut head[1..])?;
    } else {
        read_exact(packed, &mut head)?;
    }
    let [flags, checksum] = head;
    let size_bytes = usize::from((flags >> 3) & 7) + 1;
    if size_bytes > 3 {
        return Err(corrupt(CorruptReason::BlockHeader));
    }
    let mut raw = [0u8; 3];
    read_exact(packed, &mut raw[..size_bytes])?;
    if 0x5A ^ flags ^ raw[0] ^ raw[1] ^ raw[2] != checksum {
        return Err(corrupt(CorruptReason::BlockHeader));
    }
    Ok(Some(BlockHeader {
        size: u32::from_le_bytes([raw[0], raw[1], raw[2], 0]) as usize,
        bit_size: (flags & 7) + 1,
        tables: flags & 0x80 != 0,
        last: flags & 0x40 != 0,
    }))
}

fn read_exact(packed: &mut dyn Read, buf: &mut [u8]) -> Result<(), RarError> {
    packed.read_exact(buf).map_err(|e| {
        if e.kind() == io::ErrorKind::UnexpectedEof {
            corrupt(CorruptReason::BlockTruncated)
        } else {
            RarError::Io(e)
        }
    })
}

/// The length a length code stands for, with its extra bits.
fn read_length(code: u16, bits: &mut BitReader) -> usize {
    let code = usize::from(code);
    if code < 8 {
        return 2 + code;
    }
    let extra_bits = (code / 4 - 1) as u32;
    2 + ((4 | (code & 3)) << extra_bits) + bits.read(extra_bits) as usize
}

/// A one-to-four byte little-endian number, preceded by its byte count minus one.
fn read_filter_value(bits: &mut BitReader) -> u32 {
    let count = bits.read(2) + 1;
    (0..count).fold(0, |value, i| value | (bits.read(8) << (8 * i)))
}
