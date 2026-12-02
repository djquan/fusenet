//! Test-only writers for RAR 2.9 streams: LZ blocks with a fixed code, PPMd blocks through a
//! real encoder, and filter definitions. They let tests state exactly which symbols the decoder
//! sees, including ones rar never emits, and keep the bytes the stream must decode to.

use super::ppmd::encoder::RangeEncoder;
use super::ppmd::{MAX_MEMORY, Ppmd};
use super::{
    LENGTH_BASE, LENGTH_BITS, LENGTH_SYMBOLS, LOW_SYMBOLS, MAIN_SYMBOLS, OFFSET_BASE, OFFSET_BITS,
    OFFSET_SYMBOLS, SHORT_BASE, SHORT_BITS,
};

pub(super) struct BitWriter {
    bytes: Vec<u8>,
    used: u32,
}

impl BitWriter {
    fn new() -> Self {
        Self {
            bytes: Vec::new(),
            used: 0,
        }
    }

    pub(super) fn put(&mut self, value: u64, bits: u32) {
        for shift in (0..bits).rev() {
            if self.used == 0 {
                self.bytes.push(0);
            }
            let bit = ((value >> shift) & 1) as u8;
            if let Some(last) = self.bytes.last_mut() {
                *last |= bit << (7 - self.used);
            }
            self.used = (self.used + 1) % 8;
        }
    }

    pub(super) fn align(&mut self) {
        self.used = 0;
    }
}

/// Code lengths of the fixed tables every LZ block here uses: nine bits for each literal,
/// length and command symbol, six for distance slots, five for low distance bits and lengths.
/// All of a table's symbols share one length, so a symbol's code is its number.
const MAIN_BITS: u32 = 9;
const OFFSET_CODE_BITS: u32 = 6;
const SMALL_CODE_BITS: u32 = 5;

/// The number of bits a RarVM number takes, written the way the format does.
pub(super) fn put_number(w: &mut BitWriter, value: u32) {
    if value < 16 {
        w.put(0, 2);
        w.put(u64::from(value), 4);
    } else if value < 256 {
        w.put(1, 2);
        w.put(u64::from(value), 8);
    } else if value < 65536 {
        w.put(2, 2);
        w.put(u64::from(value), 16);
    } else {
        w.put(3, 2);
        w.put(u64::from(value), 32);
    }
}

/// Everything a filter definition can say.
#[derive(Default, Clone)]
pub(super) struct Definition<'a> {
    /// `Some(n)` names program `n` (counting from 1; 0 clears them all).
    pub(super) program: Option<u32>,
    /// The bytecode of a program that is new.
    pub(super) bytecode: Option<&'a [u8]>,
    /// Offset of the block from the current position.
    pub(super) start: u32,
    pub(super) plus_258: bool,
    pub(super) length: Option<u32>,
    pub(super) registers: Vec<(usize, u32)>,
    pub(super) global: Option<Vec<u8>>,
}

impl Definition<'_> {
    /// The definition as the stream carries it: a flags byte, the length of the rest, and the
    /// bit-packed fields.
    pub(super) fn encode(&self) -> Vec<u8> {
        let mut flags = 0u8;
        let mut w = BitWriter::new();
        if let Some(program) = self.program {
            flags |= 0x80;
            put_number(&mut w, program);
        }
        put_number(&mut w, self.start);
        if self.plus_258 {
            flags |= 0x40;
        }
        if let Some(length) = self.length {
            flags |= 0x20;
            put_number(&mut w, length);
        }
        if !self.registers.is_empty() {
            flags |= 0x10;
            let mask = self.registers.iter().fold(0u64, |m, (i, _)| m | 1 << i);
            w.put(mask, 7);
            let mut ordered = self.registers.clone();
            ordered.sort_unstable();
            for (_, value) in ordered {
                put_number(&mut w, value);
            }
        }
        if let Some(bytecode) = self.bytecode {
            put_number(&mut w, bytecode.len() as u32);
            for &b in bytecode {
                w.put(u64::from(b), 8);
            }
        }
        if let Some(global) = &self.global {
            flags |= 0x08;
            put_number(&mut w, global.len() as u32);
            for &b in global {
                w.put(u64::from(b), 8);
            }
        }
        let code = w.bytes;
        let mut out = Vec::new();
        match code.len() {
            0 => unreachable!("a definition always has a start"),
            n @ 1..=6 => out.push(flags | (n as u8 - 1)),
            n @ 7..=262 => {
                out.push(flags | 6);
                out.push((n - 7) as u8);
            }
            n => {
                out.push(flags | 7);
                out.extend((n as u16).to_be_bytes());
            }
        }
        out.extend(code);
        out
    }
}

/// An entry being written: LZ and PPMd blocks in turn, and what it must decode to.
pub(super) struct Stream {
    w: BitWriter,
    /// Everything decoded since the last reset, including entries before this one.
    pub(super) history: Vec<u8>,
    entry_start: usize,
    old: [usize; 4],
    last: (usize, usize),
    ppmd: Option<PpmdWriter>,
    model: Box<Ppmd>,
    escape: u8,
}

struct PpmdWriter {
    encoder: RangeEncoder,
}

impl Stream {
    pub(super) fn new() -> Self {
        Self::continuing(Vec::new())
    }

    /// A new entry after `history`, as a solid entry follows the ones before it. The LZ
    /// distance state is not carried over; tests that need it keep one `Stream` and call
    /// [`next_entry`](Self::next_entry).
    pub(super) fn continuing(history: Vec<u8>) -> Self {
        Self {
            w: BitWriter::new(),
            entry_start: history.len(),
            history,
            old: [0; 4],
            last: (0, 0),
            ppmd: None,
            model: Ppmd::new(),
            escape: 2,
        }
    }

    /// Ends this entry's bytes and starts the next one, which sees the same window, distances
    /// and PPMd model.
    pub(super) fn next_entry(&mut self) -> Vec<u8> {
        self.w.align();
        let bytes = std::mem::replace(&mut self.w, BitWriter::new()).bytes;
        self.entry_start = self.history.len();
        bytes
    }

    /// The bytes written for the current entry, and what it decodes to.
    pub(super) fn finish(mut self) -> (Vec<u8>, Vec<u8>) {
        self.w.align();
        (self.w.bytes, self.history[self.entry_start..].to_vec())
    }

    // ---- LZ blocks

    /// Starts an LZ block with the fixed code.
    pub(super) fn table(&mut self) {
        self.w.align();
        self.w.put(0, 1);
        self.w.put(0, 1);
        // Precode: symbols 0 to 15 get four bits each, so a symbol's code is its value.
        for _ in 0..16 {
            self.w.put(4, 4);
        }
        for _ in 0..4 {
            self.w.put(0, 4);
        }
        let lengths = std::iter::repeat_n(MAIN_BITS, MAIN_SYMBOLS)
            .chain(std::iter::repeat_n(OFFSET_CODE_BITS, OFFSET_SYMBOLS))
            .chain(std::iter::repeat_n(SMALL_CODE_BITS, LOW_SYMBOLS))
            .chain(std::iter::repeat_n(SMALL_CODE_BITS, LENGTH_SYMBOLS));
        for length in lengths {
            self.w.put(u64::from(length), 4);
        }
    }

    /// Starts an LZ block that keeps the code lengths of the one before: every length is a
    /// change of zero.
    pub(super) fn table_keeping(&mut self) {
        self.w.align();
        self.w.put(0, 1);
        self.w.put(1, 1);
        for _ in 0..16 {
            self.w.put(4, 4);
        }
        for _ in 0..4 {
            self.w.put(0, 4);
        }
        for _ in 0..MAIN_SYMBOLS + OFFSET_SYMBOLS + LOW_SYMBOLS + LENGTH_SYMBOLS {
            self.w.put(0, 4);
        }
    }

    /// The raw bit writer, for streams that break the format on purpose.
    pub(super) fn bits(&mut self) -> &mut BitWriter {
        &mut self.w
    }

    pub(super) fn literal(&mut self, byte: u8) {
        self.w.put(u64::from(byte), MAIN_BITS);
        self.history.push(byte);
    }

    pub(super) fn literals(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.literal(b);
        }
    }

    /// Mirrors a match in the expected bytes. A match the decoder must refuse adds nothing.
    fn copy_history(&mut self, distance: usize, length: usize) {
        if distance == 0 || distance > self.history.len() {
            return;
        }
        for _ in 0..length {
            let byte = self.history[self.history.len() - distance];
            self.history.push(byte);
        }
    }

    fn length_slot(value: usize) -> usize {
        (0..LENGTH_SYMBOLS)
            .rev()
            .find(|&slot| usize::from(LENGTH_BASE[slot]) <= value)
            .unwrap()
    }

    /// A match written with a length symbol and a distance slot.
    pub(super) fn matched(&mut self, distance: usize, length: usize) {
        let adjust = usize::from(distance >= 0x2000) + usize::from(distance >= 0x40000);
        let coded = length - adjust - 3;
        let slot = Self::length_slot(coded);
        self.w.put(271 + slot as u64, MAIN_BITS);
        self.w.put(
            (coded - usize::from(LENGTH_BASE[slot])) as u64,
            u32::from(LENGTH_BITS[slot]),
        );
        let offset = distance - 1;
        let slot = (0..OFFSET_SYMBOLS)
            .rev()
            .find(|&slot| OFFSET_BASE[slot] as usize <= offset)
            .unwrap();
        let extra = offset - OFFSET_BASE[slot] as usize;
        let bits = u32::from(OFFSET_BITS[slot]);
        self.w.put(slot as u64, OFFSET_CODE_BITS);
        if slot > 9 {
            if bits > 4 {
                self.w.put((extra >> 4) as u64, bits - 4);
            }
            self.w.put((extra & 15) as u64, SMALL_CODE_BITS);
        } else {
            self.w.put(extra as u64, bits);
        }
        self.old.copy_within(0..3, 1);
        self.old[0] = distance;
        self.last = (distance, length);
        self.copy_history(distance, length);
    }

    /// A two-byte match with a distance of up to 256, which has its own symbols.
    pub(super) fn short(&mut self, distance: usize) {
        let offset = distance - 1;
        let slot = (0..8)
            .rev()
            .find(|&slot| usize::from(SHORT_BASE[slot]) <= offset)
            .unwrap();
        self.w.put(263 + slot as u64, MAIN_BITS);
        self.w.put(
            (offset - usize::from(SHORT_BASE[slot])) as u64,
            u32::from(SHORT_BITS[slot]),
        );
        self.old.copy_within(0..3, 1);
        self.old[0] = distance;
        self.last = (distance, 2);
        self.copy_history(distance, 2);
    }

    /// Symbol 258: the last match again.
    pub(super) fn repeat_last(&mut self) {
        self.w.put(258, MAIN_BITS);
        let (distance, length) = self.last;
        self.copy_history(distance, length);
    }

    /// Symbols 259 to 262: one of the last four distances with a fresh length.
    pub(super) fn old_distance(&mut self, index: usize, length: usize) {
        self.w.put(259 + index as u64, MAIN_BITS);
        let coded = length - 2;
        let slot = Self::length_slot(coded);
        self.w.put(slot as u64, SMALL_CODE_BITS);
        self.w.put(
            (coded - usize::from(LENGTH_BASE[slot])) as u64,
            u32::from(LENGTH_BITS[slot]),
        );
        let distance = self.old[index];
        self.old.copy_within(0..index, 1);
        self.old[0] = distance;
        self.last = (distance, length);
        self.copy_history(distance, length);
    }

    /// Symbol 256: the end of a block. `new_table` says a table header follows; otherwise a
    /// second bit says whether one does after the entry.
    pub(super) fn end_of_block(&mut self, new_table: bool, table_after_entry: bool) {
        self.w.put(256, MAIN_BITS);
        if new_table {
            self.w.put(1, 1);
        } else {
            self.w.put(0, 1);
            self.w.put(u64::from(table_after_entry), 1);
        }
    }

    /// Symbol 257 and a filter definition.
    pub(super) fn filter(&mut self, definition: &Definition<'_>) {
        self.w.put(257, MAIN_BITS);
        for byte in definition.encode() {
            self.w.put(u64::from(byte), 8);
        }
    }

    // ---- PPMd blocks

    /// Starts a PPMd block. `fresh` gives the order of a new one-megabyte model; `None`
    /// continues the model of the last block. `escape` is the byte that introduces a command.
    pub(super) fn ppmd_block(&mut self, fresh: Option<u32>, escape: Option<u8>) {
        self.w.align();
        self.w.put(1, 1);
        let mut flags = 0u64;
        if let Some(order) = fresh {
            let coded = if order > 16 {
                16 + (order - 16) / 3
            } else {
                order
            } - 1;
            flags |= 0x20 | u64::from(coded);
        }
        if escape.is_some() {
            flags |= 0x40;
        }
        self.w.put(flags, 7);
        if fresh.is_some() {
            self.w.put(0, 8);
        }
        if let Some(escape) = escape {
            self.w.put(u64::from(escape), 8);
            self.escape = escape;
        }
        if let Some(order) = fresh {
            self.model.init(1 << 20, order, MAX_MEMORY).unwrap();
        }
        self.ppmd = Some(PpmdWriter {
            encoder: RangeEncoder::new(),
        });
    }

    fn symbol(&mut self, byte: u8) {
        let writer = self.ppmd.as_mut().unwrap();
        self.model.encode_symbol(&mut writer.encoder, byte);
    }

    pub(super) fn ppmd_byte(&mut self, byte: u8) {
        self.symbol(byte);
        if byte == self.escape {
            self.symbol(1);
        }
        self.history.push(byte);
    }

    pub(super) fn ppmd_bytes(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.ppmd_byte(b);
        }
    }

    fn command(&mut self, code: u8, arguments: &[u8]) {
        self.symbol(self.escape);
        self.symbol(code);
        for &a in arguments {
            self.symbol(a);
        }
    }

    /// Escape code 4: a match of 32 to 287 bytes from up to 2^24 + 1 bytes back.
    pub(super) fn ppmd_long_match(&mut self, distance: usize, length: usize) {
        let offset = distance - 2;
        self.command(
            4,
            &[
                (offset >> 16) as u8,
                (offset >> 8) as u8,
                offset as u8,
                (length - 32) as u8,
            ],
        );
        self.copy_history(distance, length);
    }

    /// Escape code 5: a run of the last byte.
    pub(super) fn ppmd_run(&mut self, length: usize) {
        self.command(5, &[(length - 4) as u8]);
        self.copy_history(1, length);
    }

    /// Escape code 3: a filter definition, one coded byte at a time.
    pub(super) fn ppmd_filter(&mut self, definition: &Definition<'_>) {
        self.command(3, &definition.encode());
    }

    /// Ends the block with an escape code: 0 says a block header follows, 2 ends the data.
    pub(super) fn ppmd_end(&mut self, code: u8) {
        self.command(code, &[]);
        let writer = self.ppmd.take().unwrap();
        for byte in writer.encoder.finish() {
            self.w.put(u64::from(byte), 8);
        }
    }
}
