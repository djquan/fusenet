//! RAR 3 filters. The format ships each filter as a RarVM program, but RAR only ever emits six
//! of them. A program is recognised by a fingerprint (its length and the CRC-32 of its
//! bytecode) and run natively; any other program is unsupported rather than interpreted.

use std::collections::VecDeque;

use crate::error::{CorruptReason, RarError, Unsupported};

/// The RarVM address space; a filter block must fit in the part below the global data.
const WORK_SIZE: u32 = 0x3C000;
const VM_MEMORY_SIZE: u32 = 0x40000;
const MAX_PROGRAM_BYTES: u32 = 0x10000;
const MAX_GLOBAL_BYTES: u32 = 0x2000 - 0x40;
/// Most byte channels a delta or audio filter can have.
const MAX_CHANNELS: u32 = 128;
/// RAR defines each standard program once and queues blocks just ahead of the data they cover,
/// so a stream that piles up more than this is hostile, and the cap keeps its memory bounded.
const MAX_PROGRAMS: usize = 1024;
const MAX_PENDING: usize = 1024;
/// rar writes one filter per block. The format lets more run in turn over the same block, but
/// each is a pass over up to [`WORK_SIZE`] bytes bought with a few bytes of definition, so a
/// long chain only multiplies the work per byte of output.
const MAX_CHAIN: usize = 4;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Standard {
    Delta,
    E8,
    E8E9,
    Itanium,
    Rgb,
    Audio,
}

impl Standard {
    /// `length << 32 | crc32` of the program bytecode, including its leading XOR byte.
    ///
    /// Five of the six were read from archives made by rar 6.24. The Itanium one was not: no
    /// rar release available here emits that filter, so its value is unconfirmed. A wrong value
    /// only makes Itanium archives unsupported, and a wrong filter body fails the checksum.
    fn from_fingerprint(fingerprint: u64) -> Option<Self> {
        match fingerprint {
            0x1D_0E06_077D => Some(Self::Delta),
            0x35_AD57_6887 => Some(Self::E8),
            0x39_3CD7_E57E => Some(Self::E8E9),
            0x78_3769_893F => Some(Self::Itanium),
            0x95_1C2C_5DC8 => Some(Self::Rgb),
            0xD8_BC85_E701 => Some(Self::Audio),
            _ => None,
        }
    }
}

struct Program {
    kind: Standard,
    /// The block length the last use of this program declared; a later use may omit it.
    last_length: u32,
}

/// A filter applied to `[start, start + length)` of the output, in window positions.
#[derive(Clone, Copy, Debug)]
pub(super) struct Block {
    program: usize,
    pub(super) start: u64,
    pub(super) length: u32,
    registers: [u32; 8],
}

impl Block {
    pub(super) fn end(&self) -> u64 {
        self.start + u64::from(self.length)
    }
}

pub(super) struct Filters {
    programs: Vec<Program>,
    /// The program a definition that does not name one refers to.
    last_program: usize,
    pending: VecDeque<Block>,
    /// Block data and, for filters that do not work in place, their result.
    data: Vec<u8>,
    spare: Vec<u8>,
}

fn bad_filter() -> RarError {
    RarError::Corrupt {
        volume: 0,
        reason: CorruptReason::Rar4Filter,
    }
}

impl Filters {
    pub(super) fn new() -> Self {
        Self {
            programs: Vec::new(),
            last_program: 0,
            pending: VecDeque::new(),
            data: Vec::new(),
            spare: Vec::new(),
        }
    }

    /// Forgets the blocks that were never run, as a new entry starts. The programs stay: a
    /// solid entry may refer to one defined in an earlier entry.
    pub(super) fn start_entry(&mut self) {
        self.pending.clear();
    }

    pub(super) fn clear(&mut self) {
        self.programs.clear();
        self.last_program = 0;
        self.pending.clear();
    }

    /// The standard filters defined so far, in definition order.
    #[cfg(test)]
    pub(super) fn kinds(&self) -> Vec<Standard> {
        self.programs.iter().map(|p| p.kind).collect()
    }

    pub(super) fn first(&self) -> Option<&Block> {
        self.pending.front()
    }

    /// Takes the first block if all of its data has been decoded.
    pub(super) fn take_ready(&mut self, pos: u64) -> Option<Block> {
        if self.pending.front()?.end() > pos {
            return None;
        }
        self.pending.pop_front()
    }

    /// Reads a filter definition (`code`, led by its `flags` byte) made when the window was at
    /// `pos`, and queues the block it describes.
    pub(super) fn define(&mut self, flags: u8, code: &[u8], pos: u64) -> Result<(), RarError> {
        let mut reader = MemoryBits::new(code);
        let count = self.programs.len();
        let mut index = self.last_program;
        if flags & 0x80 != 0 {
            let number = reader.number() as usize;
            if number == 0 {
                self.programs.clear();
                self.pending.clear();
                index = 0;
            } else {
                index = number - 1;
            }
            if index > count {
                return Err(bad_filter());
            }
            self.last_program = index;
        }
        if index > self.programs.len() {
            return Err(bad_filter());
        }

        let mut start = u64::from(reader.number()) + pos;
        if flags & 0x40 != 0 {
            start += 258;
        }
        let length = if flags & 0x20 != 0 {
            reader.number()
        } else {
            self.programs.get(index).map_or(0, |p| p.last_length)
        };
        if length == 0 || length > WORK_SIZE {
            return Err(bad_filter());
        }

        let mut registers = [0u32; 8];
        registers[3] = WORK_SIZE;
        registers[4] = length;
        registers[7] = VM_MEMORY_SIZE;
        if flags & 0x10 != 0 {
            let mask = reader.bits(7);
            for (i, register) in registers.iter_mut().enumerate().take(7) {
                if mask & (1 << i) != 0 {
                    *register = reader.number();
                }
            }
        }

        if index == self.programs.len() {
            if index >= MAX_PROGRAMS {
                return Err(bad_filter());
            }
            let size = reader.number();
            if size == 0 || size > MAX_PROGRAM_BYTES {
                return Err(bad_filter());
            }
            let bytecode: Vec<u8> = (0..size).map(|_| reader.bits(8) as u8).collect();
            if reader.eof {
                return Err(bad_filter());
            }
            let kind = recognise(&bytecode)?;
            self.programs.push(Program {
                kind,
                last_length: 0,
            });
        }
        self.programs[index].last_length = length;

        if flags & 0x08 != 0 {
            let size = reader.number();
            if size > MAX_GLOBAL_BYTES {
                return Err(bad_filter());
            }
            for _ in 0..size {
                reader.bits(8);
            }
        }
        if reader.eof {
            return Err(bad_filter());
        }
        if registers[4] != length {
            return Err(bad_filter());
        }

        let block = Block {
            program: index,
            start,
            length,
            registers,
        };
        let chain = self
            .pending
            .iter()
            .rev()
            .take_while(|b| b.start == start && b.length == length)
            .count();
        if chain >= MAX_CHAIN
            || (chain == 0 && self.pending.back().is_some_and(|last| start < last.end()))
            || self.pending.len() >= MAX_PENDING
        {
            return Err(bad_filter());
        }
        self.pending.push_back(block);
        Ok(())
    }

    /// Runs `first` on the bytes `source` yields, then each queued block over the same span on
    /// the result of the one before. `offset` is the position of the span's first byte within
    /// the entry. Returns the filtered bytes.
    pub(super) fn run(
        &mut self,
        first: &Block,
        offset: u32,
        source: (&[u8], &[u8]),
    ) -> Result<&[u8], RarError> {
        self.data.clear();
        self.data.extend_from_slice(source.0);
        self.data.extend_from_slice(source.1);
        self.apply(first, offset)?;
        while let Some(next) = self.pending.front().copied() {
            if next.start != first.start || next.length != first.length {
                break;
            }
            self.pending.pop_front();
            self.apply(&next, offset)?;
        }
        Ok(&self.data)
    }

    fn apply(&mut self, block: &Block, offset: u32) -> Result<(), RarError> {
        let kind = self
            .programs
            .get(block.program)
            .ok_or_else(bad_filter)?
            .kind;
        let regs = &block.registers;
        let data = &mut self.data;
        let spare = &mut self.spare;
        match kind {
            Standard::E8 => e8(data, offset, false)?,
            Standard::E8E9 => e8(data, offset, true)?,
            Standard::Itanium => itanium(data, offset)?,
            Standard::Delta => {
                delta(data, spare, regs[0])?;
                std::mem::swap(data, spare);
            }
            Standard::Rgb => {
                rgb(data, spare, regs[0], regs[1])?;
                std::mem::swap(data, spare);
            }
            Standard::Audio => {
                audio(data, spare, regs[0])?;
                std::mem::swap(data, spare);
            }
        }
        Ok(())
    }
}

/// Reads a filter definition from a byte source: a flags byte, a length (stored in the flags,
/// or in one or two following bytes), and that many bytes of definition.
pub(super) fn read_definition(
    mut next: impl FnMut() -> Result<u8, RarError>,
) -> Result<(u8, Vec<u8>), RarError> {
    let flags = next()?;
    let mut length = usize::from(flags & 7) + 1;
    if length == 7 {
        length = usize::from(next()?) + 7;
    } else if length == 8 {
        let high = usize::from(next()?);
        length = high << 8 | usize::from(next()?);
    }
    let mut code = Vec::with_capacity(length);
    for _ in 0..length {
        code.push(next()?);
    }
    Ok((flags, code))
}

fn recognise(bytecode: &[u8]) -> Result<Standard, RarError> {
    let (first, rest) = bytecode.split_first().ok_or_else(bad_filter)?;
    if rest.iter().fold(0u8, |x, b| x ^ b) != *first {
        return Err(bad_filter());
    }
    let fingerprint = (bytecode.len() as u64) << 32 | u64::from(crc32fast::hash(bytecode));
    Standard::from_fingerprint(fingerprint).ok_or(RarError::UnsupportedArchive {
        reason: Unsupported::Rar4Filter,
    })
}

/// Reads the bit-packed fields of a filter definition. Reading past the end yields zeros and
/// sets `eof`, which the caller checks once.
struct MemoryBits<'a> {
    bytes: &'a [u8],
    next: usize,
    bits: u64,
    available: u32,
    eof: bool,
}

impl<'a> MemoryBits<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            next: 0,
            bits: 0,
            available: 0,
            eof: false,
        }
    }

    fn bits(&mut self, count: u32) -> u32 {
        while self.available < count {
            let Some(&byte) = self.bytes.get(self.next) else {
                self.eof = true;
                return 0;
            };
            self.bits = self.bits << 8 | u64::from(byte);
            self.next += 1;
            self.available += 8;
        }
        self.available -= count;
        ((self.bits >> self.available) & ((1u64 << count) - 1)) as u32
    }

    /// RarVM's variable-length number: a two-bit tag picks 4, 8, 16 or 32 bits, and the 8-bit
    /// form below 16 stands for a negative number written in 12 bits.
    fn number(&mut self) -> u32 {
        match self.bits(2) {
            0 => self.bits(4),
            1 => {
                let value = self.bits(8);
                if value >= 16 {
                    value
                } else {
                    0xFFFF_FF00 | value << 4 | self.bits(4)
                }
            }
            2 => self.bits(16),
            _ => self.bits(32),
        }
    }
}

fn check_channels(channels: u32) -> Result<usize, RarError> {
    if (1..=MAX_CHANNELS).contains(&channels) {
        Ok(channels as usize)
    } else {
        Err(bad_filter())
    }
}

/// Each channel is a byte stream stored as differences from the byte before.
fn delta(data: &[u8], out: &mut Vec<u8>, channels: u32) -> Result<(), RarError> {
    let channels = check_channels(channels)?;
    out.clear();
    out.resize(data.len(), 0);
    let mut source = data.iter();
    for channel in 0..channels {
        let mut last = 0u8;
        for slot in out.iter_mut().skip(channel).step_by(channels) {
            let diff = source.next().ok_or_else(bad_filter)?;
            last = last.wrapping_sub(*diff);
            *slot = last;
        }
    }
    Ok(())
}

/// Call and jump operands were made absolute so repeated calls to one function compress; this
/// turns them back into relative ones.
fn e8(data: &mut [u8], offset: u32, include_e9: bool) -> Result<(), RarError> {
    const FILE_SIZE: u32 = 0x0100_0000;
    if data.len() <= 4 {
        return Err(bad_filter());
    }
    let mut i = 0;
    while i + 5 <= data.len() {
        let opcode = data[i];
        if opcode == 0xE8 || (include_e9 && opcode == 0xE9) {
            let position = offset.wrapping_add(i as u32 + 1);
            let operand = &mut data[i + 1..i + 5];
            let address = i32::from_le_bytes([operand[0], operand[1], operand[2], operand[3]]);
            let converted = if address < 0 && position >= address.unsigned_abs() {
                Some(address.wrapping_add(FILE_SIZE as i32))
            } else if address >= 0 && (address as u32) < FILE_SIZE {
                Some(address.wrapping_sub(position as i32))
            } else {
                None
            };
            if let Some(value) = converted {
                operand.copy_from_slice(&value.to_le_bytes());
            }
            i += 4;
        }
        i += 1;
    }
    Ok(())
}

/// IA-64 instruction bundles are 16 bytes: a 5-bit template and three 41-bit slots. For the
/// templates that hold a branch unit, a call (`opcode` 5) carries a 20-bit bundle-relative
/// target that was made absolute; this subtracts the bundle number again.
///
/// Checked only against bundles built by hand: rar 6.24 never writes this filter, so no
/// archive or `unrar` run confirms it.
fn itanium(data: &mut [u8], offset: u32) -> Result<(), RarError> {
    const MASKS: [u8; 16] = [4, 4, 6, 6, 0, 0, 7, 7, 4, 4, 0, 0, 4, 4, 0, 0];
    if data.len() > WORK_SIZE as usize {
        return Err(bad_filter());
    }
    let mut bundle = offset >> 4;
    let mut pos = 0;
    while pos + 21 < data.len() {
        if let Some(template) = (data[pos] & 0x1F).checked_sub(0x10) {
            let mask = MASKS[usize::from(template)];
            for slot in 0..3 {
                if mask & (1 << slot) == 0 {
                    continue;
                }
                let start = slot * 41 + 5;
                if get_bits(&data[pos..], start + 37, 4) == 5 {
                    let target = get_bits(&data[pos..], start + 13, 20);
                    let absolute = target.wrapping_sub(bundle) & 0xF_FFFF;
                    set_bits(&mut data[pos..], absolute, start + 13, 20);
                }
            }
        }
        pos += 16;
        bundle = bundle.wrapping_add(1);
    }
    Ok(())
}

fn get_bits(data: &[u8], bit: usize, count: u32) -> u32 {
    let at = bit / 8;
    let word = u32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]);
    (word >> (bit & 7)) & (u32::MAX >> (32 - count))
}

fn set_bits(data: &mut [u8], value: u32, bit: usize, count: u32) {
    let at = bit / 8;
    let shift = bit & 7;
    let word = u32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]);
    let mask = (u32::MAX >> (32 - count)) << shift;
    let word = (word & !mask) | (value << shift & mask);
    data[at..at + 4].copy_from_slice(&word.to_le_bytes());
}

/// Bitmap rows of 24-bit pixels. Each colour channel is predicted from the pixel to the left and
/// the pixels above and above-right, picking whichever of the two neighbours is closer, and the
/// red and blue channels are stored as differences from green.
fn rgb(data: &[u8], out: &mut Vec<u8>, stride: u32, green_offset: u32) -> Result<(), RarError> {
    let length = data.len();
    let stride = stride as usize;
    if length < 3 || stride > length || green_offset > 2 {
        return Err(bad_filter());
    }
    out.clear();
    out.resize(length, 0);
    let mut source = data.iter();
    for channel in 0..3 {
        let mut byte = 0u8;
        let mut at = channel;
        while at < length {
            if at >= stride {
                let above = i32::from(out[at - stride]);
                let above_right = i32::from(out.get(at - stride + 3).copied().unwrap_or(0));
                let left = i32::from(byte);
                let d1 = (above_right - above).abs();
                let d2 = (left - above).abs();
                let d3 = (above_right - above + left - above).abs();
                if d1 > d2 || d1 > d3 {
                    byte = if d2 <= d3 {
                        above_right as u8
                    } else {
                        above as u8
                    };
                }
            }
            byte = byte.wrapping_sub(*source.next().ok_or_else(bad_filter)?);
            out[at] = byte;
            at += 3;
        }
    }
    let mut at = green_offset as usize;
    while at + 2 < length {
        out[at] = out[at].wrapping_add(out[at + 1]);
        out[at + 2] = out[at + 2].wrapping_add(out[at + 1]);
        at += 3;
    }
    Ok(())
}

#[derive(Default)]
struct AudioChannel {
    weight: [i32; 3],
    delta: [i32; 3],
    last_delta: i32,
    error: [i32; 7],
    count: u32,
    last_byte: u8,
}

/// 8-bit audio samples interleaved by channel. Each channel runs an adaptive predictor from its
/// last byte and last three differences, whose three weights are nudged every 32 samples
/// towards the predictor that has made the smallest errors.
fn audio(data: &[u8], out: &mut Vec<u8>, channels: u32) -> Result<(), RarError> {
    let channels = check_channels(channels)?;
    out.clear();
    out.resize(data.len(), 0);
    let mut source = data.iter();
    for channel in 0..channels {
        let mut state = AudioChannel::default();
        for slot in out.iter_mut().skip(channel).step_by(channels) {
            let coded = i32::from(*source.next().ok_or_else(bad_filter)? as i8);
            state.delta[2] = state.delta[1];
            state.delta[1] = state.last_delta - state.delta[0];
            state.delta[0] = state.last_delta;
            let predicted = ((8 * i32::from(state.last_byte)
                + state.weight[0] * state.delta[0]
                + state.weight[1] * state.delta[1]
                + state.weight[2] * state.delta[2])
                >> 3)
                & 0xFF;
            let byte = (predicted - coded) as u8;
            let error = coded * 8;
            state.error[0] += error.abs();
            state.error[1] += (error - state.delta[0]).abs();
            state.error[2] += (error + state.delta[0]).abs();
            state.error[3] += (error - state.delta[1]).abs();
            state.error[4] += (error + state.delta[1]).abs();
            state.error[5] += (error - state.delta[2]).abs();
            state.error[6] += (error + state.delta[2]).abs();
            state.last_delta = i32::from(byte.wrapping_sub(state.last_byte) as i8);
            *slot = byte;
            state.last_byte = byte;
            if state.count & 0x1F == 0 {
                let best = (1..7).fold(0, |best, k| {
                    if state.error[k] < state.error[best] {
                        k
                    } else {
                        best
                    }
                });
                state.error = [0; 7];
                match best {
                    1 if state.weight[0] >= -16 => state.weight[0] -= 1,
                    2 if state.weight[0] < 16 => state.weight[0] += 1,
                    3 if state.weight[1] >= -16 => state.weight[1] -= 1,
                    4 if state.weight[1] < 16 => state.weight[1] += 1,
                    5 if state.weight[2] >= -16 => state.weight[2] -= 1,
                    6 if state.weight[2] < 16 => state.weight[2] += 1,
                    _ => {}
                }
            }
            state.count += 1;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delta_undoes_per_channel_differences() {
        let mut out = Vec::new();
        // The source holds channel 0 first, then channel 1, each as the running difference
        // `previous - byte`. Channel 0 is 10, 20, 30 and channel 1 is 1, 2, 3, interleaved.
        delta(&[246, 246, 246, 255, 255, 255], &mut out, 2).unwrap();
        assert_eq!(out, [10, 1, 20, 2, 30, 3]);
        delta(&[246], &mut out, 1).unwrap();
        assert_eq!(out, [10]);
    }

    #[test]
    fn delta_rejects_zero_and_excess_channels() {
        let mut out = Vec::new();
        assert!(delta(&[1, 2], &mut out, 0).is_err());
        assert!(delta(&[1, 2], &mut out, 129).is_err());
    }

    #[test]
    fn e8_turns_absolute_targets_back_into_relative_ones() {
        // A call at offset 0 whose operand 0x10 is absolute: relative to the end of the
        // opcode byte (position 1) it becomes 0x10 - 1.
        let mut data = [0xE8, 0x10, 0, 0, 0, 0x90, 0x90];
        e8(&mut data, 0, false).unwrap();
        assert_eq!(data, [0xE8, 0x0F, 0, 0, 0, 0x90, 0x90]);

        // A negative operand is relative already when the call sits too early to reach it, and
        // otherwise gains the 2^24 file size: at position 3 the operand -2 becomes 0xFFFFFE.
        let mut data = [0x90, 0x90, 0xE8, 0xFE, 0xFF, 0xFF, 0xFF, 0x90];
        e8(&mut data, 0, false).unwrap();
        assert_eq!(data, [0x90, 0x90, 0xE8, 0xFE, 0xFF, 0xFF, 0x00, 0x90]);
        let mut data = [0xE8, 0xFE, 0xFF, 0xFF, 0xFF, 0x90];
        e8(&mut data, 0, false).unwrap();
        assert_eq!(data, [0xE8, 0xFE, 0xFF, 0xFF, 0xFF, 0x90]);

        // Operands at or above 2^24 stay as they are.
        let mut data = [0xE8, 0, 0, 0, 1, 0x90];
        e8(&mut data, 0, false).unwrap();
        assert_eq!(data, [0xE8, 0, 0, 0, 1, 0x90]);
    }

    #[test]
    fn e8_uses_the_file_offset_of_the_block() {
        let mut data = [0xE8, 0x10, 0, 0, 0, 0x90];
        e8(&mut data, 0x100, false).unwrap();
        // position = 0x100 + 1, so 0x10 - 0x101 = -0xF1 = 0xFFFFFF0F.
        assert_eq!(data, [0xE8, 0x0F, 0xFF, 0xFF, 0xFF, 0x90]);
    }

    #[test]
    fn only_the_e9_variant_converts_jumps_and_calls_skip_their_operand() {
        let jump = [0xE9, 0x10, 0, 0, 0, 0x90];
        let mut plain = jump;
        e8(&mut plain, 0, false).unwrap();
        assert_eq!(plain, jump);
        let mut both = jump;
        e8(&mut both, 0, true).unwrap();
        assert_eq!(both, [0xE9, 0x0F, 0, 0, 0, 0x90]);

        // An E8 byte inside an operand is not an opcode: the operand 0x10E8 becomes 0x10E7 and
        // the bytes after it are scanned from the sixth.
        let mut data = [0xE8, 0xE8, 0x10, 0, 0, 0x90, 0x90];
        e8(&mut data, 0, false).unwrap();
        assert_eq!(data, [0xE8, 0xE7, 0x10, 0, 0, 0x90, 0x90]);
    }

    #[test]
    fn e8_needs_more_than_four_bytes() {
        assert!(e8(&mut [0xE8, 0, 0, 0], 0, false).is_err());
        assert!(e8(&mut [0xE8, 0, 0, 0, 0], 0, false).is_ok());
    }

    /// Builds a 128-bit IA-64 bundle: the template, then three 41-bit slots.
    fn bundle(template: u8, slots: [u64; 3]) -> [u8; 16] {
        let mut bits = u128::from(template);
        for (i, slot) in slots.iter().enumerate() {
            assert!(*slot < 1 << 41);
            bits |= u128::from(*slot) << (5 + 41 * i);
        }
        bits.to_le_bytes()
    }

    /// A branch-unit slot with opcode 5 (a call) and a 20-bit target in bits 13 to 32.
    fn call(target: u32) -> u64 {
        5 << 37 | u64::from(target) << 13 | 0x0ABC
    }

    #[test]
    fn itanium_subtracts_the_bundle_number_from_call_targets() {
        // Template 0x10 (MIB) has its branch unit in slot 2. The bundle is the fourth, so the
        // target 0x1234 was stored as 0x1234 + 3.
        let mut data = Vec::new();
        for _ in 0..3 {
            data.extend(bundle(0x00, [0, 0, 0]));
        }
        data.extend(bundle(0x10, [0x1_FFFF, 0x0_5555, call(0x1237)]));
        data.extend([0; 16]);
        let mut want = data.clone();
        want[48..64].copy_from_slice(&bundle(0x10, [0x1_FFFF, 0x0_5555, call(0x1234)]));
        itanium(&mut data, 0).unwrap();
        assert_eq!(data, want);
    }

    #[test]
    fn itanium_wraps_targets_to_twenty_bits_and_honours_the_file_offset() {
        // At file offset 0x200 the first bundle is number 0x20, which exceeds the stored target.
        let mut data = Vec::new();
        data.extend(bundle(0x16, [call(5), 0, 0]));
        data.extend([0; 32]);
        let mut want = data.clone();
        // Template 0x16 (BBB) puts a branch unit in every slot; only slot 0 holds a call.
        want[..16].copy_from_slice(&bundle(
            0x16,
            [call(5u32.wrapping_sub(0x20) & 0xF_FFFF), 0, 0],
        ));
        itanium(&mut data, 0x200).unwrap();
        assert_eq!(data, want);
    }

    #[test]
    fn itanium_leaves_other_slots_templates_and_opcodes_alone() {
        let not_a_call = 4 << 37 | 0x7_BEEF << 13;
        let mut data = Vec::new();
        // Opcode 4 in a branch slot, a call in slot 0 of an MIB bundle (not a branch unit), and
        // a call under template 0x14, which has no branch unit at all.
        data.extend(bundle(0x16, [0, 0, not_a_call]));
        data.extend(bundle(0x10, [call(0x99), 0, 0]));
        data.extend(bundle(0x14, [call(0x99), call(0x99), call(0x99)]));
        data.extend([0; 16]);
        let before = data.clone();
        itanium(&mut data, 0).unwrap();
        assert_eq!(data, before);
    }

    #[test]
    fn itanium_ignores_a_tail_shorter_than_a_bundle_and_its_slack() {
        let mut data = bundle(0x10, [0, 0, call(7)]).to_vec();
        let before = data.clone();
        itanium(&mut data, 0).unwrap();
        assert_eq!(data, before);
    }

    #[test]
    fn rgb_predicts_from_the_left_in_the_first_row_and_adds_green_back() {
        let mut out = Vec::new();
        // One row of three pixels (10, 5, 1), (20, 5, 2) and (30, 5, 3), with a stride that
        // covers the whole block so no pixel has a row above. Red and blue are stored minus
        // green: 5, 15, 25 and 252, 253, 254. Each channel is stored as `previous - value`, one
        // channel after the other.
        let source = [251, 246, 246, 251, 0, 0, 4, 255, 255];
        rgb(&source, &mut out, 9, 0).unwrap();
        assert_eq!(out, [10, 5, 1, 20, 5, 2, 30, 5, 3]);
    }

    #[test]
    fn rgb_rejects_impossible_geometry() {
        let mut out = Vec::new();
        assert!(rgb(&[0; 2], &mut out, 0, 0).is_err());
        assert!(rgb(&[0; 9], &mut out, 10, 0).is_err());
        assert!(rgb(&[0; 9], &mut out, 3, 3).is_err());
    }

    #[test]
    fn audio_of_silence_stays_silent_and_rejects_bad_channel_counts() {
        let mut out = Vec::new();
        audio(&[0; 70], &mut out, 2).unwrap();
        assert_eq!(out, [0; 70]);
        assert!(audio(&[0; 4], &mut out, 0).is_err());
        assert!(audio(&[0; 4], &mut out, 200).is_err());
    }

    #[test]
    fn fingerprints_name_exactly_the_six_standard_programs() {
        let all = [
            (0x1D_0E06_077D, Standard::Delta),
            (0x35_AD57_6887, Standard::E8),
            (0x39_3CD7_E57E, Standard::E8E9),
            (0x78_3769_893F, Standard::Itanium),
            (0x95_1C2C_5DC8, Standard::Rgb),
            (0xD8_BC85_E701, Standard::Audio),
        ];
        for (fingerprint, kind) in all {
            assert_eq!(Standard::from_fingerprint(fingerprint), Some(kind));
        }
        assert_eq!(Standard::from_fingerprint(0x1D_0E06_077E), None);
        assert_eq!(Standard::from_fingerprint(0), None);
    }

    #[test]
    fn programs_need_a_valid_xor_byte_and_a_known_fingerprint() {
        // The leading byte of a program is the XOR of the rest.
        let program = [0x0A ^ 0x0B, 0x0A, 0x0B];
        assert!(matches!(
            recognise(&program),
            Err(RarError::UnsupportedArchive {
                reason: Unsupported::Rar4Filter
            })
        ));
        let broken = [0x00, 0x0A, 0x0B];
        assert!(matches!(
            recognise(&broken),
            Err(RarError::Corrupt {
                reason: CorruptReason::Rar4Filter,
                ..
            })
        ));
        assert!(recognise(&[]).is_err());
    }

    #[test]
    fn variable_length_numbers_use_a_two_bit_tag() {
        // Tag 0 carries 4 bits: 00 0101 -> 5.
        assert_eq!(MemoryBits::new(&[0b0001_0100]).number(), 5);
        // Tag 1 carries 8 bits, which are the number itself from 16 up: 01 0010_0000 -> 32.
        assert_eq!(MemoryBits::new(&[0b0100_1000, 0b0000_0000]).number(), 32);
        // Below 16 the 8 bits are a negative number in 12 bits: 01 0000_0011 then 4 more bits
        // 1010 gives 0xFFFFFF00 | 3 << 4 | 0xA.
        assert_eq!(
            MemoryBits::new(&[0b0100_0000, 0b1110_1010]).number(),
            0xFFFF_FF3A
        );
        // Tag 2 carries 16 bits: 10 then 0x1234.
        assert_eq!(
            MemoryBits::new(&[0b1000_0100, 0b1000_1101, 0b0000_0000]).number(),
            0x1234
        );
        // Tag 3 carries 32 bits.
        let mut reader = MemoryBits::new(&[0xC0 | 0x3F, 0xFF, 0xFF, 0xFF, 0xC0]);
        assert_eq!(reader.number(), 0xFFFF_FFFF);
        assert!(!reader.eof);
    }

    #[test]
    fn reading_past_the_end_sets_eof_and_yields_zero() {
        let mut reader = MemoryBits::new(&[0xFF]);
        assert_eq!(reader.bits(8), 0xFF);
        assert!(!reader.eof);
        assert_eq!(reader.bits(1), 0);
        assert!(reader.eof);
    }
}
