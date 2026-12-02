//! RAR 2.9 / 3.x decompression: LZ with Huffman tables, PPMd variant H, and the standard
//! filters.
//!
//! The decoder is written from libarchive's BSD-licensed RAR reader and the public-domain PPMd
//! variant H sources; no unrar code was read. The stream layout, in the order the decoder meets
//! it:
//!
//! * A block starts on a byte boundary with one bit saying PPMd or LZ.
//! * An LZ block carries a table header (a "keep the old lengths" bit, 20 four-bit precode
//!   lengths, then 404 delta-coded code lengths for the literal/length, distance, low-distance
//!   and repeat-length codes) and then symbols until an end-of-block symbol.
//! * A PPMd block carries a flag byte (model reset, memory size, escape byte), then range-coded
//!   bytes; an escape byte followed by a code byte carries the in-band commands.
//! * Either block type can define a filter, which transforms a later span of the output.
//!
//! Errors from this module have `volume: 0`: the decoder is handed an already joined packed
//! stream and cannot know which volume a defect came from.

mod bits;
mod filters;
mod huffman;
mod window;

use std::io::{Read, Write};

use bits::BitReader;
use filters::Filters;
use huffman::Huffman;
use window::Window;

use crate::error::{CorruptReason, RarError, Unsupported};

/// Smallest window. Filter blocks are up to 0x3C000 bytes and must fit in the window with a
/// match of slack, which a 64 KiB dictionary alone would not allow.
const MIN_WINDOW: usize = 256 * 1024;
/// The largest dictionary RAR 4 can declare.
const MAX_WINDOW: usize = 4 * 1024 * 1024;
/// More than the longest match any block type can emit (260 in LZ blocks, 287 in PPMd blocks).
const SLACK: u64 = 300;
/// How much output is gathered before it is written.
const CHUNK: u64 = 64 * 1024;

const MAIN_SYMBOLS: usize = 299;
const OFFSET_SYMBOLS: usize = 60;
const LOW_SYMBOLS: usize = 17;
const LENGTH_SYMBOLS: usize = 28;
const TABLE_SIZE: usize = MAIN_SYMBOLS + OFFSET_SYMBOLS + LOW_SYMBOLS + LENGTH_SYMBOLS;
const PRECODE_SYMBOLS: usize = 20;

const LENGTH_BASE: [u16; LENGTH_SYMBOLS] = [
    0, 1, 2, 3, 4, 5, 6, 7, 8, 10, 12, 14, 16, 20, 24, 28, 32, 40, 48, 56, 64, 80, 96, 112, 128,
    160, 192, 224,
];
const LENGTH_BITS: [u8; LENGTH_SYMBOLS] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5,
];
const OFFSET_BASE: [u32; OFFSET_SYMBOLS] = [
    0, 1, 2, 3, 4, 6, 8, 12, 16, 24, 32, 48, 64, 96, 128, 192, 256, 384, 512, 768, 1024, 1536,
    2048, 3072, 4096, 6144, 8192, 12288, 16384, 24576, 32768, 49152, 65536, 98304, 131072, 196608,
    262144, 327680, 393216, 458752, 524288, 589824, 655360, 720896, 786432, 851968, 917504, 983040,
    1048576, 1310720, 1572864, 1835008, 2097152, 2359296, 2621440, 2883584, 3145728, 3407872,
    3670016, 3932160,
];
const OFFSET_BITS: [u8; OFFSET_SYMBOLS] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13, 14, 14, 15, 15, 16, 16, 16, 16, 16, 16, 16, 16, 16, 16, 16, 16, 16, 16, 18, 18, 18, 18, 18,
    18, 18, 18, 18, 18, 18, 18,
];
const SHORT_BASE: [u8; 8] = [0, 4, 8, 16, 32, 64, 128, 192];
const SHORT_BITS: [u8; 8] = [2, 2, 3, 4, 5, 6, 6, 6];

/// Whether the entry's "version needed to extract" is one this decoder handles. Versions 15,
/// 20 and 26 are the RAR 1.5 and 2.0 formats, which are not implemented.
pub(crate) fn check_version(version: u8) -> Result<(), RarError> {
    match version {
        29 | 36 => Ok(()),
        0..=28 => Err(RarError::UnsupportedArchive {
            reason: Unsupported::LegacyMethod,
        }),
        other => Err(RarError::UnsupportedArchive {
            reason: Unsupported::Rar4Version(other),
        }),
    }
}

fn corrupt(reason: CorruptReason) -> RarError {
    RarError::Corrupt { volume: 0, reason }
}

fn truncated() -> RarError {
    RarError::Truncated { volume: 0 }
}

struct Tables {
    main: Huffman,
    offset: Huffman,
    low: Huffman,
    length: Huffman,
}

/// Everything the LZ block type carries from one block, and from one solid entry, to the next.
struct Lz {
    tables: Option<Tables>,
    /// The code lengths of the last table, which the next table's lengths are deltas of.
    lengths: [u8; TABLE_SIZE],
    old: [usize; 4],
    last_offset: usize,
    last_length: usize,
    low: usize,
    low_repeats: u32,
}

impl Lz {
    fn new() -> Self {
        Self {
            tables: None,
            lengths: [0; TABLE_SIZE],
            old: [0; 4],
            last_offset: 0,
            last_length: 0,
            low: 0,
            low_repeats: 0,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Lz,
}

/// Decoder for RAR 2.9 / 3.x data. One value serves one run of solid entries: a non-solid call
/// to [`unpack`](Self::unpack) starts over.
///
/// Memory is the window (the declared dictionary, between 256 KiB and 4 MiB), a 64 KiB input
/// buffer, and a PPMd model of at most the size its block header declares.
pub(crate) struct Unpack3 {
    window_size: usize,
    window: Window,
    lz: Lz,
    filters: Filters,
    mode: Mode,
    /// The next block header has not been read.
    need_table: bool,
    /// Whether the window and the model describe the entries decoded so far.
    started: bool,
    failed: bool,
}

impl Unpack3 {
    pub(crate) fn new(dictionary_size: u64) -> Self {
        let size = usize::try_from(dictionary_size)
            .unwrap_or(MAX_WINDOW)
            .clamp(MIN_WINDOW, MAX_WINDOW)
            .next_power_of_two();
        Self {
            window_size: size,
            window: Window::new(),
            lz: Lz::new(),
            filters: Filters::new(),
            mode: Mode::Lz,
            need_table: true,
            started: false,
            failed: false,
        }
    }

    /// The standard filter programs the stream has defined since the last reset.
    #[cfg(test)]
    fn filter_kinds(&self) -> Vec<filters::Standard> {
        self.filters.kinds()
    }

    /// Decodes one entry. `packed` yields exactly the entry's packed bytes. Writes exactly
    /// `unpacked_size` bytes to `out`, or fails. When `solid` is false everything is reset
    /// first; when it is true the window, tables and models continue from the previous entry.
    pub(crate) fn unpack(
        &mut self,
        packed: &mut dyn Read,
        unpacked_size: u64,
        solid: bool,
        out: &mut dyn Write,
    ) -> Result<(), RarError> {
        if solid && self.failed {
            return Err(corrupt(CorruptReason::Rar4SolidState));
        }
        if !solid || !self.started {
            self.reset();
        }
        if unpacked_size == 0 {
            return Ok(());
        }
        let result = self.run(packed, unpacked_size, out);
        if result.is_err() {
            self.failed = true;
        }
        result
    }

    fn reset(&mut self) {
        self.window.reset(self.window_size);
        self.lz = Lz::new();
        self.filters.clear();
        self.mode = Mode::Lz;
        self.need_table = true;
        self.started = true;
        self.failed = false;
    }

    fn run(
        &mut self,
        packed: &mut dyn Read,
        unpacked_size: u64,
        out: &mut dyn Write,
    ) -> Result<(), RarError> {
        let mut br = BitReader::new(packed);
        let entry_start = self.window.pos;
        let target = entry_start
            .checked_add(unpacked_size)
            .ok_or_else(|| corrupt(CorruptReason::FieldOutOfRange))?;
        self.window.limit = target;
        self.filters.start_entry();
        let room = self.window.size() as u64 - SLACK;
        let mut flushed = entry_start;
        loop {
            // Bytes before the first pending filter block cannot change any more.
            let pos = self.window.pos;
            let hold = self.filters.first().map_or(pos, |b| b.start.min(pos));
            flushed = self.flush(flushed, hold, out)?;
            if let Some(block) = self.filters.take_ready(pos) {
                if block.start != flushed {
                    return Err(corrupt(CorruptReason::Rar4Filter));
                }
                let offset = (block.start - entry_start) as u32;
                let source = self.window.range(block.start, block.end());
                let filtered = self.filters.run(&block, offset, source)?;
                out.write_all(filtered)?;
                flushed = block.end();
                continue;
            }
            if pos >= target {
                break;
            }
            let mut stop = target.min(flushed + room);
            match self.filters.first() {
                Some(block) if block.start <= pos => stop = stop.min(block.end()),
                _ => stop = stop.min(flushed + CHUNK),
            }
            if stop <= pos {
                return Err(corrupt(CorruptReason::Rar4Filter));
            }
            self.decode_until(&mut br, stop)?;
        }
        if let Some(block) = self.filters.first()
            && block.start < target
        {
            return Err(corrupt(CorruptReason::Rar4Filter));
        }
        self.finish_entry(&mut br);
        Ok(())
    }

    /// Reads the end-of-block marker that follows the last byte of an entry, which says whether
    /// the next solid entry starts with a table header. Without a readable marker a header is
    /// assumed, which is what RAR writes.
    fn finish_entry(&mut self, br: &mut BitReader<'_>) {
        let mut new_table = true;
        if !self.need_table {
            match self.mode {
                Mode::Lz => {
                    if let Some(tables) = self.lz.tables.as_ref()
                        && matches!(tables.main.decode(br), Ok(256))
                    {
                        let first = br.read(1).unwrap_or(1);
                        let second = if first == 1 {
                            1
                        } else {
                            br.read(1).unwrap_or(1)
                        };
                        new_table = second == 1;
                    }
                }
            }
        }
        if br.overrun() {
            new_table = true;
        }
        self.need_table = new_table;
    }

    /// Writes the decoded bytes in `[from, to)` to `out`.
    fn flush(&self, from: u64, to: u64, out: &mut dyn Write) -> Result<u64, RarError> {
        let (a, b) = self.window.range(from, to);
        out.write_all(a)?;
        out.write_all(b)?;
        Ok(to)
    }

    /// Decodes until the window position reaches `stop` (a match may carry it a little past),
    /// or until a block ends.
    fn decode_until(&mut self, br: &mut BitReader<'_>, stop: u64) -> Result<(), RarError> {
        while self.window.pos < stop {
            if self.need_table {
                self.read_block_header(br)?;
            }
            match self.mode {
                Mode::Lz => self.lz_run(br, stop)?,
            }
        }
        Ok(())
    }

    fn read_block_header(&mut self, br: &mut BitReader<'_>) -> Result<(), RarError> {
        br.align();
        if br.read(1)? == 1 {
            return Err(RarError::UnsupportedArchive {
                reason: Unsupported::Compressed,
            });
        }
        self.mode = Mode::Lz;
        self.lz.low = 0;
        self.lz.low_repeats = 0;
        self.read_lz_tables(br)?;
        if br.overrun() {
            return Err(truncated());
        }
        self.need_table = false;
        Ok(())
    }

    fn read_lz_tables(&mut self, br: &mut BitReader<'_>) -> Result<(), RarError> {
        if br.read(1)? == 0 {
            self.lz.lengths = [0; TABLE_SIZE];
        }
        let mut precode = [0u8; PRECODE_SYMBOLS];
        let mut i = 0;
        while i < PRECODE_SYMBOLS {
            let length = br.read(4)? as u8;
            if length == 15 {
                let zeros = br.read(4)? as usize;
                if zeros != 0 {
                    let end = (i + zeros + 2).min(PRECODE_SYMBOLS);
                    precode[i..end].fill(0);
                    i = end;
                    continue;
                }
            }
            precode[i] = length;
            i += 1;
        }
        let precode = Huffman::new(&precode)?;

        let lengths = &mut self.lz.lengths;
        let mut i = 0;
        while i < TABLE_SIZE {
            let symbol = precode.decode(br)?;
            if br.overrun() {
                return Err(truncated());
            }
            match symbol {
                0..=15 => {
                    lengths[i] = (lengths[i] + symbol as u8) & 0x0F;
                    i += 1;
                }
                16..=19 => {
                    let repeat = symbol < 18;
                    if repeat && i == 0 {
                        return Err(corrupt(CorruptReason::Rar4HuffmanTable));
                    }
                    let count = if symbol & 1 == 0 {
                        br.read(3)? as usize + 3
                    } else {
                        br.read(7)? as usize + 11
                    };
                    let end = (i + count).min(TABLE_SIZE);
                    if repeat {
                        let value = lengths[i - 1];
                        lengths[i..end].fill(value);
                    } else {
                        lengths[i..end].fill(0);
                    }
                    i = end;
                }
                _ => return Err(corrupt(CorruptReason::Rar4PrefixCode)),
            }
        }

        let (main, rest) = lengths.split_at(MAIN_SYMBOLS);
        let (offset, rest) = rest.split_at(OFFSET_SYMBOLS);
        let (low, length) = rest.split_at(LOW_SYMBOLS);
        self.lz.tables = Some(Tables {
            main: Huffman::new(main)?,
            offset: Huffman::new(offset)?,
            low: Huffman::new(low)?,
            length: Huffman::new(length)?,
        });
        Ok(())
    }

    fn lz_run(&mut self, br: &mut BitReader<'_>, stop: u64) -> Result<(), RarError> {
        let Self {
            window,
            lz,
            filters,
            ..
        } = self;
        let Some(tables) = lz.tables.as_ref() else {
            return Err(corrupt(CorruptReason::Rar4PrefixCode));
        };
        while window.pos < stop {
            let symbol = usize::from(tables.main.decode(br)?);
            if symbol < 256 {
                if br.overrun() {
                    return Err(truncated());
                }
                window.literal(symbol as u8);
                continue;
            }
            let (distance, length) = match symbol {
                256 => {
                    let new_tables = if br.read(1)? == 1 {
                        true
                    } else {
                        br.read(1)? == 1
                    };
                    if br.overrun() {
                        return Err(truncated());
                    }
                    self.need_table = new_tables;
                    return Ok(());
                }
                257 => {
                    let (flags, code) = filters::read_definition(|| br.read_byte())?;
                    if br.overrun() {
                        return Err(truncated());
                    }
                    filters.define(flags, &code, window.pos)?;
                    continue;
                }
                258 => {
                    if lz.last_length == 0 {
                        continue;
                    }
                    (lz.last_offset, lz.last_length)
                }
                259..=262 => {
                    let index = symbol - 259;
                    let distance = lz.old[index];
                    let slot = usize::from(tables.length.decode(br)?);
                    let mut length = usize::from(LENGTH_BASE[slot]) + 2;
                    let bits = u32::from(LENGTH_BITS[slot]);
                    if bits > 0 {
                        length += br.read(bits)? as usize;
                    }
                    lz.old.copy_within(0..index, 1);
                    lz.old[0] = distance;
                    (distance, length)
                }
                263..=270 => {
                    let slot = symbol - 263;
                    let mut distance = usize::from(SHORT_BASE[slot]) + 1;
                    distance += br.read(u32::from(SHORT_BITS[slot]))? as usize;
                    lz.old.copy_within(0..3, 1);
                    lz.old[0] = distance;
                    (distance, 2)
                }
                _ => {
                    let slot = symbol - 271;
                    let mut length = usize::from(LENGTH_BASE[slot]) + 3;
                    let bits = u32::from(LENGTH_BITS[slot]);
                    if bits > 0 {
                        length += br.read(bits)? as usize;
                    }
                    let slot = usize::from(tables.offset.decode(br)?);
                    let mut distance = OFFSET_BASE[slot] as usize + 1;
                    let bits = u32::from(OFFSET_BITS[slot]);
                    if slot > 9 {
                        if bits > 4 {
                            distance += (br.read(bits - 4)? as usize) << 4;
                        }
                        if lz.low_repeats > 0 {
                            lz.low_repeats -= 1;
                            distance += lz.low;
                        } else {
                            let low = usize::from(tables.low.decode(br)?);
                            if low == 16 {
                                lz.low_repeats = 15;
                                distance += lz.low;
                            } else {
                                distance += low;
                                lz.low = low;
                            }
                        }
                    } else if bits > 0 {
                        distance += br.read(bits)? as usize;
                    }
                    if distance >= 0x40000 {
                        length += 1;
                    }
                    if distance >= 0x2000 {
                        length += 1;
                    }
                    lz.old.copy_within(0..3, 1);
                    lz.old[0] = distance;
                    (distance, length)
                }
            };
            if br.overrun() {
                return Err(truncated());
            }
            lz.last_offset = distance;
            lz.last_length = length;
            window.copy(distance, length)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
