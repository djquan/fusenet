//! PPMd variant H, the model RAR 3 uses for text, with RAR's range decoder.
//!
//! The model is Dmitry Shkarin's PPMd var.H as Igor Pavlov's public-domain `Ppmd7.c` presents
//! it; only the range decoder differs from the one 7-Zip uses for `.7z` files. The model lives
//! in one byte arena addressed by 32-bit offsets, exactly as the original lays it out in
//! memory, because the sub-allocator's behaviour when memory runs out (when it restarts the
//! model) is part of the format: an encoder and a decoder must agree on it to the byte.
//!
//! Arena layout, low to high: unused alignment bytes, the text area (raw bytes of the input, which
//! successors may point into), the units area (12-byte units for contexts and for symbol
//! arrays), and one extra unit past the end that serves as the list head while free blocks are
//! merged.

use super::bits::BitReader;
use crate::error::{CorruptReason, RarError};

pub(super) const MIN_ORDER: u32 = 2;
pub(super) const MAX_ORDER: u32 = 64;
/// Largest model memory a block header can declare: a byte of megabytes, plus one.
pub(super) const MAX_MEMORY: usize = 256 << 20;
/// The least memory the model's first allocations fit in.
const MIN_MEMORY: usize = 2048;

const UNIT_SIZE: u32 = 12;
const STATE_SIZE: u32 = 6;
const MAX_FREQ: u32 = 124;
const INT_BITS: u32 = 7;
const PERIOD_BITS: u32 = 7;
const BIN_SCALE: u32 = 1 << (INT_BITS + PERIOD_BITS);
const NUM_INDEXES: usize = 38;

const INIT_BIN_ESC: [u16; 8] = [
    0x3CDD, 0x1F3F, 0x59BF, 0x48F3, 0x64A1, 0x5ABC, 0x6632, 0x6051,
];
const EXP_ESCAPE: [u8; 16] = [25, 14, 9, 7, 5, 5, 4, 4, 4, 3, 3, 3, 2, 2, 2, 2];

fn corrupt() -> RarError {
    RarError::Corrupt {
        volume: 0,
        reason: CorruptReason::Rar4Ppmd,
    }
}

/// RAR's carry-less range decoder.
pub(super) struct RangeDecoder {
    range: u32,
    code: u32,
    low: u32,
}

const TOP: u32 = 1 << 24;
const BOTTOM: u32 = 1 << 15;

impl RangeDecoder {
    /// Starts a range-coded stream: four bytes of code.
    pub(super) fn new(br: &mut BitReader<'_>) -> Result<Self, RarError> {
        let mut code = 0u32;
        for _ in 0..4 {
            code = code << 8 | u32::from(br.read_byte()?);
        }
        if code == u32::MAX {
            return Err(corrupt());
        }
        Ok(Self {
            range: u32::MAX,
            code,
            low: 0,
        })
    }

    /// The position of the next symbol in `[0, total)`.
    fn threshold(&mut self, total: u32) -> Result<u32, RarError> {
        self.range = self.range.checked_div(total).ok_or_else(corrupt)?;
        if self.range == 0 {
            return Err(corrupt());
        }
        Ok(self.code.wrapping_sub(self.low) / self.range)
    }

    fn decode(&mut self, br: &mut BitReader<'_>, start: u32, size: u32) -> Result<(), RarError> {
        self.low = self.low.wrapping_add(start.wrapping_mul(self.range));
        self.range = self.range.wrapping_mul(size);
        self.normalize(br)
    }

    fn normalize(&mut self, br: &mut BitReader<'_>) -> Result<(), RarError> {
        loop {
            if (self.low ^ self.low.wrapping_add(self.range)) >= TOP {
                if self.range >= BOTTOM {
                    return Ok(());
                }
                self.range = self.low.wrapping_neg() & (BOTTOM - 1);
            }
            self.code = self.code << 8 | u32::from(br.read_byte()?);
            self.range <<= 8;
            self.low <<= 8;
        }
    }

    fn decode_bit(&mut self, br: &mut BitReader<'_>, zero_size: u32) -> Result<u32, RarError> {
        let value = self.threshold(BIN_SCALE)?;
        if value < zero_size {
            self.decode(br, 0, zero_size)?;
            Ok(0)
        } else {
            self.decode(br, zero_size, BIN_SCALE - zero_size)?;
            Ok(1)
        }
    }
}

#[derive(Clone, Copy, Default)]
struct See {
    summ: u16,
    shift: u8,
    count: u8,
}

impl See {
    fn update(&mut self) {
        if u32::from(self.shift) < PERIOD_BITS {
            self.count = self.count.wrapping_sub(1);
            if self.count == 0 {
                self.summ = self.summ.wrapping_shl(1);
                self.count = (3u32 << self.shift) as u8;
                self.shift += 1;
            }
        }
    }
}

#[derive(Clone, Copy)]
enum SeeRef {
    Dummy,
    Table(usize, usize),
}

/// A symbol and its frequency, copied out of the arena.
#[derive(Clone, Copy)]
struct State {
    symbol: u8,
    freq: u8,
    successor: u32,
}

/// How often the model took each of its rarer paths, for tests that must know a fixture reaches
/// them.
#[cfg(test)]
#[derive(Default, Debug, Clone, Copy)]
pub(super) struct Paths {
    pub(super) restarts: u32,
    pub(super) glued: u32,
    pub(super) shrunk: u32,
    pub(super) rescaled: u32,
    pub(super) dropped_symbols: u32,
    pub(super) collapsed_to_one: u32,
    pub(super) split_blocks: u32,
}

pub(super) struct Ppmd {
    /// Times the model ran out of memory and started over, which both sides must agree on, and
    /// the other rare paths.
    #[cfg(test)]
    pub(super) paths: Paths,
    mem: Vec<u8>,
    size: u32,
    align: u32,
    min_context: u32,
    max_context: u32,
    found_state: u32,
    order_fall: u32,
    init_esc: u32,
    prev_success: u32,
    max_order: u32,
    hi_bits_flag: u32,
    run_length: i32,
    init_rl: i32,
    glue_count: u32,
    text: u32,
    units_start: u32,
    lo_unit: u32,
    hi_unit: u32,
    index_to_units: [u8; NUM_INDEXES],
    units_to_index: [u8; 128],
    free_list: [u32; NUM_INDEXES],
    ns_to_index: [u8; 256],
    ns_to_bs_index: [u8; 256],
    hb_to_flag: [u8; 256],
    dummy_see: See,
    see: [[See; 16]; 25],
    bin_summ: [[u16; 64]; 128],
}

impl Ppmd {
    pub(super) fn new() -> Box<Self> {
        let mut index_to_units = [0u8; NUM_INDEXES];
        let mut units_to_index = [0u8; 128];
        let mut k = 0usize;
        for (i, units) in index_to_units.iter_mut().enumerate() {
            let step = if i >= 12 { 4 } else { (i >> 2) + 1 };
            for _ in 0..step {
                units_to_index[k] = i as u8;
                k += 1;
            }
            *units = k as u8;
        }

        let mut ns_to_bs_index = [0u8; 256];
        ns_to_bs_index[0] = 0;
        ns_to_bs_index[1] = 2;
        ns_to_bs_index[2..11].fill(4);
        ns_to_bs_index[11..].fill(6);

        let mut ns_to_index = [0u8; 256];
        ns_to_index[0] = 0;
        ns_to_index[1] = 1;
        ns_to_index[2] = 2;
        let (mut m, mut k) = (3u32, 1u32);
        for slot in ns_to_index.iter_mut().skip(3) {
            *slot = m as u8;
            k -= 1;
            if k == 0 {
                m += 1;
                k = m - 2;
            }
        }

        let mut hb_to_flag = [0u8; 256];
        hb_to_flag[0x40..].fill(8);

        Box::new(Self {
            #[cfg(test)]
            paths: Paths::default(),
            mem: Vec::new(),
            size: 0,
            align: 0,
            min_context: 0,
            max_context: 0,
            found_state: 0,
            order_fall: 0,
            init_esc: 0,
            prev_success: 0,
            max_order: 0,
            hi_bits_flag: 0,
            run_length: 0,
            init_rl: 0,
            glue_count: 0,
            text: 0,
            units_start: 0,
            lo_unit: 0,
            hi_unit: 0,
            index_to_units,
            units_to_index,
            free_list: [0; NUM_INDEXES],
            ns_to_index,
            ns_to_bs_index,
            hb_to_flag,
            dummy_see: See::default(),
            see: [[See::default(); 16]; 25],
            bin_summ: [[0; 64]; 128],
        })
    }

    /// Drops the model but keeps its memory for the next one, so that a block without a reset
    /// flag cannot continue a model from another run or one whose last symbol failed.
    pub(super) fn forget(&mut self) {
        self.size = 0;
    }

    /// Whether a model exists to continue, as a block without a reset flag needs.
    pub(super) fn is_ready(&self) -> bool {
        self.size != 0
    }

    /// Starts a fresh model of `size` bytes and the given order, reusing the arena when it is
    /// big enough.
    pub(super) fn init(
        &mut self,
        size: usize,
        max_order: u32,
        limit: usize,
    ) -> Result<(), RarError> {
        if !(MIN_ORDER..=MAX_ORDER).contains(&max_order)
            || !(MIN_MEMORY..=MAX_MEMORY.min(limit)).contains(&size)
        {
            return Err(corrupt());
        }
        let size = size as u32;
        let align = 4 - (size & 3);
        let needed = (align + size + UNIT_SIZE) as usize;
        if self.mem.len() < needed {
            // Only grow: a stream that keeps declaring new sizes costs one allocation per size
            // it has not yet seen, not one per block header.
            self.size = 0;
            self.mem = Vec::new();
            self.mem = vec![0u8; needed];
        }
        self.align = align;
        self.size = size;
        self.max_order = max_order;
        self.restart();
        self.dummy_see = See {
            summ: 0,
            shift: PERIOD_BITS as u8,
            count: 64,
        };
        Ok(())
    }

    // ---- arena access. Offsets come from the model itself. The model only changes by whole
    // symbols, and whatever the input, the symbols decoded are ones an encoder could have sent,
    // so the model is one an encoder builds and its offsets stay inside the arena. The accessors
    // are total anyway so that no input can make them panic.

    #[inline]
    fn byte(&self, at: u32) -> u8 {
        debug_assert!((at as usize) < self.mem.len());
        self.mem.get(at as usize).copied().unwrap_or(0)
    }

    #[inline]
    fn set_byte(&mut self, at: u32, value: u8) {
        debug_assert!((at as usize) < self.mem.len());
        if let Some(slot) = self.mem.get_mut(at as usize) {
            *slot = value;
        }
    }

    #[inline]
    fn word(&self, at: u32) -> u16 {
        u16::from(self.byte(at)) | u16::from(self.byte(at + 1)) << 8
    }

    #[inline]
    fn set_word(&mut self, at: u32, value: u16) {
        self.set_byte(at, value as u8);
        self.set_byte(at + 1, (value >> 8) as u8);
    }

    #[inline]
    fn dword(&self, at: u32) -> u32 {
        match self.mem.get(at as usize..at as usize + 4) {
            Some(&[a, b, c, d]) => u32::from_le_bytes([a, b, c, d]),
            _ => {
                debug_assert!(false, "arena read out of range");
                0
            }
        }
    }

    #[inline]
    fn set_dword(&mut self, at: u32, value: u32) {
        match self.mem.get_mut(at as usize..at as usize + 4) {
            Some(slot) => slot.copy_from_slice(&value.to_le_bytes()),
            None => debug_assert!(false, "arena write out of range"),
        }
    }

    // Context: num_stats u16 @0, summ_freq u16 @2, stats u32 @4, suffix u32 @8. A context with
    // one symbol stores that state in place of summ_freq and stats.
    fn num_stats(&self, c: u32) -> u32 {
        u32::from(self.word(c))
    }
    fn set_num_stats(&mut self, c: u32, v: u32) {
        self.set_word(c, v as u16);
    }
    fn summ_freq(&self, c: u32) -> u32 {
        u32::from(self.word(c + 2))
    }
    fn set_summ_freq(&mut self, c: u32, v: u32) {
        self.set_word(c + 2, v as u16);
    }
    fn stats(&self, c: u32) -> u32 {
        self.dword(c + 4)
    }
    fn set_stats(&mut self, c: u32, v: u32) {
        self.set_dword(c + 4, v);
    }
    fn suffix(&self, c: u32) -> u32 {
        self.dword(c + 8)
    }
    fn set_suffix(&mut self, c: u32, v: u32) {
        self.set_dword(c + 8, v);
    }
    fn one_state(c: u32) -> u32 {
        c + 2
    }

    // State: symbol u8 @0, freq u8 @1, successor u32 @2.
    fn symbol(&self, s: u32) -> u8 {
        self.byte(s)
    }
    fn freq(&self, s: u32) -> u32 {
        u32::from(self.byte(s + 1))
    }
    fn set_freq(&mut self, s: u32, v: u32) {
        self.set_byte(s + 1, v as u8);
    }
    fn successor(&self, s: u32) -> u32 {
        self.dword(s + 2)
    }
    fn set_successor(&mut self, s: u32, v: u32) {
        self.set_dword(s + 2, v);
    }
    fn state(&self, s: u32) -> State {
        State {
            symbol: self.symbol(s),
            freq: self.byte(s + 1),
            successor: self.successor(s),
        }
    }
    fn set_state(&mut self, s: u32, state: State) {
        self.set_byte(s, state.symbol);
        self.set_byte(s + 1, state.freq);
        self.set_successor(s, state.successor);
    }
    fn swap_states(&mut self, a: u32, b: u32) {
        let (x, y) = (self.state(a), self.state(b));
        self.set_state(a, y);
        self.set_state(b, x);
    }

    // ---- sub-allocator

    fn i2u(&self, index: usize) -> u32 {
        u32::from(self.index_to_units.get(index).copied().unwrap_or(0))
    }
    fn u2i(&self, units: u32) -> usize {
        usize::from(
            self.units_to_index
                .get(units.wrapping_sub(1) as usize)
                .copied()
                .unwrap_or(0),
        )
    }
    fn u2b(units: u32) -> u32 {
        units * UNIT_SIZE
    }

    fn insert_node(&mut self, node: u32, index: usize) {
        let head = self.free_list.get(index).copied().unwrap_or(0);
        self.set_dword(node, head);
        if let Some(slot) = self.free_list.get_mut(index) {
            *slot = node;
        }
    }

    fn remove_node(&mut self, index: usize) -> u32 {
        let node = self.free_list.get(index).copied().unwrap_or(0);
        let next = self.dword(node);
        if let Some(slot) = self.free_list.get_mut(index) {
            *slot = next;
        }
        node
    }

    fn split_block(&mut self, ptr: u32, old_index: usize, new_index: usize) {
        let nu = self.i2u(old_index) - self.i2u(new_index);
        let ptr = ptr + Self::u2b(self.i2u(new_index));
        let mut i = self.u2i(nu);
        if self.i2u(i) != nu {
            i -= 1;
            let k = self.i2u(i);
            self.insert_node(ptr + Self::u2b(k), (nu - k - 1) as usize);
        }
        self.insert_node(ptr, i);
    }

    // Free-block node: stamp u16 @0, nu u16 @2, next u32 @4, prev u32 @8. Stamp 0 means free; it
    // overlaps the first field of every allocated block, which is never 0 there.
    fn glue_free_blocks(&mut self) {
        #[cfg(test)]
        {
            self.paths.glued += 1;
        }
        let head = self.align + self.size;
        let mut n = head;
        self.glue_count = 255;

        for i in 0..NUM_INDEXES {
            let nu = self.i2u(i) as u16;
            let mut next = self.free_list[i];
            self.free_list[i] = 0;
            while next != 0 {
                let node = next;
                self.set_dword(node + 4, n);
                self.set_dword(n + 8, node);
                n = node;
                next = self.dword(node);
                self.set_word(node, 0);
                self.set_word(node + 2, nu);
            }
        }
        self.set_word(head, 1);
        self.set_dword(head + 4, n);
        self.set_dword(n + 8, head);
        if self.lo_unit != self.hi_unit {
            self.set_word(self.lo_unit, 1);
        }

        while n != head {
            let node = n;
            let mut nu = u32::from(self.word(node + 2));
            loop {
                let node2 = node + nu * UNIT_SIZE;
                nu += u32::from(self.word(node2 + 2));
                if self.word(node2) != 0 || nu >= 0x10000 {
                    break;
                }
                let prev2 = self.dword(node2 + 8);
                let next2 = self.dword(node2 + 4);
                self.set_dword(prev2 + 4, next2);
                self.set_dword(next2 + 8, prev2);
                self.set_word(node + 2, nu as u16);
            }
            n = self.dword(node + 4);
        }

        n = self.dword(head + 4);
        while n != head {
            let mut node = n;
            let next = self.dword(node + 4);
            let mut nu = u32::from(self.word(node + 2));
            while nu > 128 {
                self.insert_node(node, NUM_INDEXES - 1);
                nu -= 128;
                node += 128 * UNIT_SIZE;
            }
            let mut i = self.u2i(nu);
            if self.i2u(i) != nu {
                i -= 1;
                let k = self.i2u(i);
                self.insert_node(node + k * UNIT_SIZE, (nu - k - 1) as usize);
            }
            self.insert_node(node, i);
            n = next;
        }
    }

    /// Allocates from the slow paths: merge free blocks, split a bigger block, or take from the
    /// gap between the text and the units. Returns 0 when memory is exhausted.
    fn alloc_units_rare(&mut self, index: usize) -> u32 {
        if self.glue_count == 0 {
            self.glue_free_blocks();
            if self.free_list[index] != 0 {
                return self.remove_node(index);
            }
        }
        let mut i = index;
        loop {
            i += 1;
            if i == NUM_INDEXES {
                let bytes = Self::u2b(self.i2u(index));
                self.glue_count = self.glue_count.wrapping_sub(1);
                return if self.units_start - self.text > bytes {
                    self.units_start -= bytes;
                    self.units_start
                } else {
                    0
                };
            }
            if self.free_list[i] != 0 {
                break;
            }
        }
        #[cfg(test)]
        {
            self.paths.split_blocks += 1;
        }
        let block = self.remove_node(i);
        self.split_block(block, i, index);
        block
    }

    fn alloc_units(&mut self, index: usize) -> u32 {
        if self.free_list[index] != 0 {
            return self.remove_node(index);
        }
        let bytes = Self::u2b(self.i2u(index));
        if bytes <= self.hi_unit - self.lo_unit {
            let block = self.lo_unit;
            self.lo_unit += bytes;
            return block;
        }
        self.alloc_units_rare(index)
    }

    fn copy_units(&mut self, to: u32, from: u32, units: u32) {
        let len = (units * UNIT_SIZE) as usize;
        let (to, from) = (to as usize, from as usize);
        if to + len <= self.mem.len() && from + len <= self.mem.len() {
            self.mem.copy_within(from..from + len, to);
        } else {
            debug_assert!(false, "arena copy out of range");
        }
    }

    fn shrink_units(&mut self, old: u32, old_units: u32, new_units: u32) -> u32 {
        #[cfg(test)]
        {
            self.paths.shrunk += 1;
        }
        let i0 = self.u2i(old_units);
        let i1 = self.u2i(new_units);
        if i0 == i1 {
            return old;
        }
        if self.free_list[i1] != 0 {
            let block = self.remove_node(i1);
            self.copy_units(block, old, new_units);
            self.insert_node(old, i0);
            return block;
        }
        self.split_block(old, i0, i1);
        old
    }

    // ---- model

    /// Starts over because memory ran out.
    fn restart_exhausted(&mut self) {
        #[cfg(test)]
        {
            self.paths.restarts += 1;
        }
        self.restart();
    }

    fn restart(&mut self) {
        self.free_list = [0; NUM_INDEXES];
        self.text = self.align;
        self.hi_unit = self.text + self.size;
        self.units_start = self.hi_unit - self.size / 8 / UNIT_SIZE * 7 * UNIT_SIZE;
        self.lo_unit = self.units_start;
        self.glue_count = 0;

        self.order_fall = self.max_order;
        self.init_rl = -(self.max_order.min(12) as i32) - 1;
        self.run_length = self.init_rl;
        self.prev_success = 0;

        self.hi_unit -= UNIT_SIZE;
        let context = self.hi_unit;
        self.min_context = context;
        self.max_context = context;
        self.set_suffix(context, 0);
        self.set_num_stats(context, 256);
        self.set_summ_freq(context, 256 + 1);
        self.found_state = self.lo_unit;
        self.set_stats(context, self.lo_unit);
        let stats = self.lo_unit;
        self.lo_unit += Self::u2b(256 / 2);
        for i in 0..256u32 {
            self.set_state(
                stats + i * STATE_SIZE,
                State {
                    symbol: i as u8,
                    freq: 1,
                    successor: 0,
                },
            );
        }

        for (i, row) in self.bin_summ.iter_mut().enumerate() {
            for (k, &esc) in INIT_BIN_ESC.iter().enumerate() {
                let value = (BIN_SCALE - u32::from(esc) / (i as u32 + 2)) as u16;
                for m in (0..64).step_by(8) {
                    row[k + m] = value;
                }
            }
        }
        for (i, row) in self.see.iter_mut().enumerate() {
            for see in row.iter_mut() {
                see.shift = (PERIOD_BITS - 4) as u8;
                see.summ = ((5 * i as u32 + 10) << see.shift) as u16;
                see.count = 4;
            }
        }
    }

    /// Finds the state for `symbol` among the `count` states from `from`.
    fn find_symbol(&self, from: u32, count: u32, symbol: u8) -> Option<u32> {
        (0..count)
            .map(|i| from + i * STATE_SIZE)
            .find(|&s| self.symbol(s) == symbol)
    }

    /// Builds the chain of one-symbol contexts that follow the symbol just coded. Returns 0 when
    /// memory runs out.
    fn create_successors(&mut self, skip: bool) -> u32 {
        let mut c = self.min_context;
        let up_branch = self.successor(self.found_state);
        let found_symbol = self.symbol(self.found_state);
        let mut chain = [0u32; MAX_ORDER as usize];
        let mut count = 0usize;
        if !skip {
            chain[count] = self.found_state;
            count += 1;
        }
        while self.suffix(c) != 0 {
            c = self.suffix(c);
            let s = if self.num_stats(c) != 1 {
                match self.find_symbol(self.stats(c), self.num_stats(c), found_symbol) {
                    Some(s) => s,
                    None => return 0,
                }
            } else {
                Self::one_state(c)
            };
            let successor = self.successor(s);
            if successor != up_branch {
                c = successor;
                if count == 0 {
                    return c;
                }
                break;
            }
            if count == chain.len() {
                return 0;
            }
            chain[count] = s;
            count += 1;
        }

        let up_symbol = self.byte(up_branch);
        let up_freq = if self.num_stats(c) == 1 {
            self.byte(Self::one_state(c) + 1)
        } else {
            let Some(s) = self.find_symbol(self.stats(c), self.num_stats(c), up_symbol) else {
                return 0;
            };
            let cf = self.freq(s).wrapping_sub(1);
            let s0 = self
                .summ_freq(c)
                .wrapping_sub(self.num_stats(c))
                .wrapping_sub(cf);
            let extra = if 2 * cf <= s0 {
                u32::from(5 * cf > s0)
            } else {
                (2 * cf + 3 * s0 - 1).checked_div(2 * s0).unwrap_or(0)
            };
            (1 + extra) as u8
        };
        let up = State {
            symbol: up_symbol,
            freq: up_freq,
            successor: up_branch + 1,
        };

        while count != 0 {
            let child = if self.hi_unit != self.lo_unit {
                self.hi_unit -= UNIT_SIZE;
                self.hi_unit
            } else if self.free_list[0] != 0 {
                self.remove_node(0)
            } else {
                let block = self.alloc_units_rare(0);
                if block == 0 {
                    return 0;
                }
                block
            };
            self.set_num_stats(child, 1);
            self.set_state(Self::one_state(child), up);
            self.set_suffix(child, c);
            count -= 1;
            self.set_successor(chain[count], child);
            c = child;
        }
        c
    }

    fn update_model(&mut self) {
        let found = self.found_state;
        let found_symbol = self.symbol(found);
        let mut found_successor = self.successor(found);

        if self.freq(found) < MAX_FREQ / 4 && self.suffix(self.min_context) != 0 {
            let c = self.suffix(self.min_context);
            if self.num_stats(c) == 1 {
                let s = Self::one_state(c);
                if self.freq(s) < 32 {
                    self.set_freq(s, self.freq(s) + 1);
                }
            } else {
                let mut s = self.stats(c);
                if self.symbol(s) != found_symbol {
                    match self.find_symbol(s, self.num_stats(c), found_symbol) {
                        Some(found_at) => s = found_at,
                        None => return,
                    }
                    if self.freq(s) >= self.freq(s - STATE_SIZE) {
                        self.swap_states(s, s - STATE_SIZE);
                        s -= STATE_SIZE;
                    }
                }
                if self.freq(s) < MAX_FREQ - 9 {
                    self.set_freq(s, self.freq(s) + 2);
                    self.set_summ_freq(c, self.summ_freq(c) + 2);
                }
            }
        }

        if self.order_fall == 0 {
            let context = self.create_successors(true);
            self.min_context = context;
            self.max_context = context;
            if context == 0 {
                self.restart_exhausted();
                return;
            }
            self.set_successor(self.found_state, context);
            return;
        }

        self.set_byte(self.text, found_symbol);
        self.text += 1;
        let mut successor = self.text;
        if self.text >= self.units_start {
            self.restart_exhausted();
            return;
        }

        if found_successor != 0 {
            if found_successor <= successor {
                let context = self.create_successors(false);
                if context == 0 {
                    self.restart_exhausted();
                    return;
                }
                found_successor = context;
            }
            self.order_fall -= 1;
            if self.order_fall == 0 {
                successor = found_successor;
                self.text -= u32::from(self.max_context != self.min_context);
            }
        } else {
            self.set_successor(self.found_state, successor);
            found_successor = self.min_context;
        }

        let ns = self.num_stats(self.min_context);
        let s0 = self
            .summ_freq(self.min_context)
            .wrapping_sub(ns)
            .wrapping_sub(self.freq(self.found_state).wrapping_sub(1));

        let mut c = self.max_context;
        while c != self.min_context {
            let ns1 = self.num_stats(c);
            if ns1 != 1 {
                if ns1 & 1 == 0 {
                    let old_units = ns1 >> 1;
                    let i = self.u2i(old_units);
                    if i != self.u2i(old_units + 1) {
                        let block = self.alloc_units(i + 1);
                        if block == 0 {
                            self.restart_exhausted();
                            return;
                        }
                        let old = self.stats(c);
                        self.copy_units(block, old, old_units);
                        self.insert_node(old, i);
                        self.set_stats(c, block);
                    }
                }
                let summ = self.summ_freq(c);
                let grow =
                    u32::from(2 * ns1 < ns) + 2 * u32::from(4 * ns1 <= ns && summ <= 8 * ns1);
                self.set_summ_freq(c, summ + grow);
            } else {
                let s = self.alloc_units(0);
                if s == 0 {
                    self.restart_exhausted();
                    return;
                }
                let only = self.state(Self::one_state(c));
                self.set_state(s, only);
                self.set_stats(c, s);
                let freq = if self.freq(s) < MAX_FREQ / 4 - 1 {
                    self.freq(s) << 1
                } else {
                    MAX_FREQ - 4
                };
                self.set_freq(s, freq);
                self.set_summ_freq(c, freq + self.init_esc + u32::from(ns > 3));
            }

            let mut cf = 2 * self.freq(self.found_state) * (self.summ_freq(c) + 6);
            let sf = s0.wrapping_add(self.summ_freq(c));
            if cf < 6 * sf {
                cf = 1 + u32::from(cf > sf) + u32::from(cf >= 4 * sf);
                self.set_summ_freq(c, self.summ_freq(c) + 3);
            } else {
                cf = 4
                    + u32::from(cf >= 9 * sf)
                    + u32::from(cf >= 12 * sf)
                    + u32::from(cf >= 15 * sf);
                self.set_summ_freq(c, self.summ_freq(c) + cf);
            }
            let s = self.stats(c) + ns1 * STATE_SIZE;
            self.set_state(
                s,
                State {
                    symbol: found_symbol,
                    freq: cf as u8,
                    successor,
                },
            );
            self.set_num_stats(c, ns1 + 1);
            c = self.suffix(c);
        }
        self.max_context = found_successor;
        self.min_context = found_successor;
    }

    fn rescale(&mut self) {
        #[cfg(test)]
        {
            self.paths.rescaled += 1;
        }
        let mc = self.min_context;
        let stats = self.stats(mc);
        let mut s = self.found_state;

        let moved = self.state(s);
        while s != stats {
            let before = self.state(s - STATE_SIZE);
            self.set_state(s, before);
            s -= STATE_SIZE;
        }
        self.set_state(s, moved);

        let mut esc_freq = self.summ_freq(mc).wrapping_sub(self.freq(s));
        let adder = u32::from(self.order_fall != 0);
        let first = (self.freq(s) + 4 + adder) >> 1;
        self.set_freq(s, first);
        let mut sum_freq = first;

        let mut i = self.num_stats(mc) - 1;
        while i > 0 {
            s += STATE_SIZE;
            esc_freq = esc_freq.wrapping_sub(self.freq(s));
            let halved = (self.freq(s) + adder) >> 1;
            self.set_freq(s, halved);
            sum_freq += halved;
            if halved > self.freq(s - STATE_SIZE) {
                let tmp = self.state(s);
                let mut s1 = s;
                loop {
                    let before = self.state(s1 - STATE_SIZE);
                    self.set_state(s1, before);
                    s1 -= STATE_SIZE;
                    if s1 == stats || u32::from(tmp.freq) <= self.freq(s1 - STATE_SIZE) {
                        break;
                    }
                }
                self.set_state(s1, tmp);
            }
            i -= 1;
        }

        if self.freq(s) == 0 {
            #[cfg(test)]
            {
                self.paths.dropped_symbols += 1;
            }
            let num_stats = self.num_stats(mc);
            let mut dropped = 0;
            loop {
                dropped += 1;
                s -= STATE_SIZE;
                if self.freq(s) != 0 || s == stats {
                    break;
                }
            }
            esc_freq = esc_freq.wrapping_add(dropped);
            let remaining = num_stats - dropped;
            self.set_num_stats(mc, remaining);
            if remaining == 1 {
                #[cfg(test)]
                {
                    self.paths.collapsed_to_one += 1;
                }
                let mut tmp = self.state(stats);
                loop {
                    tmp.freq -= tmp.freq >> 1;
                    esc_freq >>= 1;
                    if esc_freq <= 1 {
                        break;
                    }
                }
                let index = self.u2i((num_stats + 1) >> 1);
                self.insert_node(stats, index);
                self.found_state = Self::one_state(mc);
                self.set_state(self.found_state, tmp);
                return;
            }
            let n0 = (num_stats + 1) >> 1;
            let n1 = (remaining + 1) >> 1;
            if n0 != n1 {
                let moved = self.shrink_units(stats, n0, n1);
                self.set_stats(mc, moved);
            }
        }
        self.set_summ_freq(mc, sum_freq + esc_freq - (esc_freq >> 1));
        self.found_state = self.stats(mc);
    }

    fn make_esc_freq(&mut self, num_masked: u32) -> (SeeRef, u32) {
        let mc = self.min_context;
        let num_stats = self.num_stats(mc);
        if num_stats == 256 {
            return (SeeRef::Dummy, 1);
        }
        let non_masked = num_stats - num_masked;
        let suffix_stats = self.num_stats(self.suffix(mc));
        let row = usize::from(self.ns_to_index[(non_masked - 1) as usize]);
        let col = usize::from(non_masked < suffix_stats.wrapping_sub(num_stats))
            + 2 * usize::from(self.summ_freq(mc) < 11 * num_stats)
            + 4 * usize::from(num_masked > non_masked)
            + self.hi_bits_flag as usize;
        let see = &mut self.see[row][col];
        let r = u32::from(see.summ >> see.shift);
        see.summ = see.summ.wrapping_sub(r as u16);
        (SeeRef::Table(row, col), r + u32::from(r == 0))
    }

    fn see_mut(&mut self, see: SeeRef) -> &mut See {
        match see {
            SeeRef::Dummy => &mut self.dummy_see,
            SeeRef::Table(row, col) => &mut self.see[row][col],
        }
    }

    fn next_context(&mut self) {
        let c = self.successor(self.found_state);
        if self.order_fall == 0 && c > self.text {
            self.min_context = c;
            self.max_context = c;
        } else {
            self.update_model();
        }
    }

    fn update1(&mut self) {
        let mut s = self.found_state;
        self.set_freq(s, self.freq(s) + 4);
        let mc = self.min_context;
        self.set_summ_freq(mc, self.summ_freq(mc) + 4);
        if self.freq(s) > self.freq(s - STATE_SIZE) {
            self.swap_states(s, s - STATE_SIZE);
            s -= STATE_SIZE;
            self.found_state = s;
            if self.freq(s) > MAX_FREQ {
                self.rescale();
            }
        }
        self.next_context();
    }

    fn update1_0(&mut self) {
        let s = self.found_state;
        let mc = self.min_context;
        self.prev_success = u32::from(2 * self.freq(s) > self.summ_freq(mc));
        self.run_length += self.prev_success as i32;
        self.set_summ_freq(mc, self.summ_freq(mc) + 4);
        self.set_freq(s, self.freq(s) + 4);
        if self.freq(s) > MAX_FREQ {
            self.rescale();
        }
        self.next_context();
    }

    fn update_bin(&mut self) {
        let s = self.found_state;
        let freq = self.freq(s);
        self.set_freq(s, freq + u32::from(freq < 128));
        self.prev_success = 1;
        self.run_length += 1;
        self.next_context();
    }

    fn update2(&mut self) {
        let s = self.found_state;
        let mc = self.min_context;
        self.set_summ_freq(mc, self.summ_freq(mc) + 4);
        self.set_freq(s, self.freq(s) + 4);
        if self.freq(s) > MAX_FREQ {
            self.rescale();
        }
        self.run_length = self.init_rl;
        self.update_model();
    }

    /// Decodes one byte. A symbol that fails part way leaves the model in a state no encoder
    /// reaches (an escape may have moved it to a shorter context without learning anything), so
    /// the model is dropped with it and only a block that starts a fresh one can follow.
    pub(super) fn decode_symbol(
        &mut self,
        rc: &mut RangeDecoder,
        br: &mut BitReader<'_>,
    ) -> Result<u8, RarError> {
        let symbol = self.decode_whole_symbol(rc, br);
        if symbol.is_err() {
            self.forget();
        }
        symbol
    }

    fn decode_whole_symbol(
        &mut self,
        rc: &mut RangeDecoder,
        br: &mut BitReader<'_>,
    ) -> Result<u8, RarError> {
        // 0xFF marks a symbol still possible, 0 one the escape has ruled out.
        let mut mask;
        let mc = self.min_context;
        let num_stats = self.num_stats(mc);
        if num_stats != 1 {
            let mut s = self.stats(mc);
            let summ = self.summ_freq(mc);
            let count = rc.threshold(summ)?;
            let mut hi_cnt = self.freq(s);
            if count < hi_cnt {
                rc.decode(br, 0, hi_cnt)?;
                self.found_state = s;
                let symbol = self.symbol(s);
                self.update1_0();
                return Ok(symbol);
            }
            self.prev_success = 0;
            for _ in 1..num_stats {
                s += STATE_SIZE;
                hi_cnt += self.freq(s);
                if hi_cnt > count {
                    rc.decode(br, hi_cnt - self.freq(s), self.freq(s))?;
                    self.found_state = s;
                    let symbol = self.symbol(s);
                    self.update1();
                    return Ok(symbol);
                }
            }
            if count >= summ {
                return Err(corrupt());
            }
            self.hi_bits_flag =
                u32::from(self.hb_to_flag[usize::from(self.symbol(self.found_state))]);
            rc.decode(br, hi_cnt, summ - hi_cnt)?;
            mask = [0xFFu8; 256];
            let first = self.stats(mc);
            for i in 0..num_stats {
                mask[usize::from(self.symbol(first + i * STATE_SIZE))] = 0;
            }
        } else {
            let one = Self::one_state(mc);
            let suffix = self.suffix(mc);
            if suffix == 0 {
                return Err(corrupt());
            }
            self.hi_bits_flag =
                u32::from(self.hb_to_flag[usize::from(self.symbol(self.found_state))]);
            let row = (self.freq(one) as usize).wrapping_sub(1) & 0x7F;
            let col = self.prev_success as usize
                + usize::from(
                    self.ns_to_bs_index[(self.num_stats(suffix) as usize).wrapping_sub(1) & 0xFF],
                )
                + self.hi_bits_flag as usize
                + 2 * usize::from(self.hb_to_flag[usize::from(self.symbol(one))])
                + ((self.run_length >> 26) & 0x20) as usize;
            let prob = u32::from(self.bin_summ[row][col & 63]);
            if rc.decode_bit(br, prob)? == 0 {
                self.bin_summ[row][col & 63] = (prob + (1 << INT_BITS) - get_mean(prob)) as u16;
                self.found_state = one;
                let symbol = self.symbol(one);
                self.update_bin();
                return Ok(symbol);
            }
            let prob = prob - get_mean(prob);
            self.bin_summ[row][col & 63] = prob as u16;
            self.init_esc = u32::from(EXP_ESCAPE[(prob >> 10) as usize & 15]);
            mask = [0xFFu8; 256];
            mask[usize::from(self.symbol(one))] = 0;
            self.prev_success = 0;
        }

        let mut chain = [0u32; 256];
        loop {
            let num_masked = self.num_stats(self.min_context);
            loop {
                self.order_fall += 1;
                let suffix = self.suffix(self.min_context);
                if suffix == 0 {
                    return Err(corrupt());
                }
                self.min_context = suffix;
                if self.num_stats(suffix) != num_masked {
                    break;
                }
            }
            let mc = self.min_context;
            let total_stats = self.num_stats(mc);
            let wanted = total_stats - num_masked;
            let first = self.stats(mc);
            let mut hi_cnt = 0u32;
            let mut found = 0u32;
            for i in 0..total_stats {
                if found == wanted {
                    break;
                }
                let s = first + i * STATE_SIZE;
                if mask[usize::from(self.symbol(s))] != 0 {
                    hi_cnt += self.freq(s);
                    chain[found as usize] = s;
                    found += 1;
                }
            }
            if found != wanted {
                return Err(corrupt());
            }

            let (see, esc_freq) = self.make_esc_freq(num_masked);
            let freq_sum = esc_freq + hi_cnt;
            let count = rc.threshold(freq_sum)?;
            if count < hi_cnt {
                let mut acc = 0u32;
                let mut chosen = chain[0];
                for &s in &chain[..found as usize] {
                    acc += self.freq(s);
                    chosen = s;
                    if acc > count {
                        break;
                    }
                }
                rc.decode(br, acc - self.freq(chosen), self.freq(chosen))?;
                self.see_mut(see).update();
                self.found_state = chosen;
                let symbol = self.symbol(chosen);
                self.update2();
                return Ok(symbol);
            }
            if count >= freq_sum {
                return Err(corrupt());
            }
            rc.decode(br, hi_cnt, freq_sum - hi_cnt)?;
            let see = self.see_mut(see);
            see.summ = see.summ.wrapping_add(freq_sum as u16);
            for &s in &chain[..found as usize] {
                mask[usize::from(self.symbol(s))] = 0;
            }
        }
    }
}

/// `(summ + 32) >> 7`: how far a binary context's probability moves towards its outcome.
fn get_mean(summ: u32) -> u32 {
    (summ + (1 << (PERIOD_BITS - 2))) >> PERIOD_BITS
}

/// A PPMd encoder over the same model, so tests can build streams that rar does not produce.
#[cfg(test)]
pub(super) mod encoder {
    use super::*;

    /// RAR's carry-less range encoder, the mirror of [`RangeDecoder`].
    pub(in crate::unpack3) struct RangeEncoder {
        low: u32,
        range: u32,
        out: Vec<u8>,
    }

    impl RangeEncoder {
        pub(in crate::unpack3) fn new() -> Self {
            Self {
                low: 0,
                range: u32::MAX,
                out: Vec::new(),
            }
        }

        fn encode(&mut self, start: u32, size: u32, total: u32) {
            self.range /= total;
            self.low = self.low.wrapping_add(start.wrapping_mul(self.range));
            self.range = self.range.wrapping_mul(size);
            loop {
                if (self.low ^ self.low.wrapping_add(self.range)) >= TOP {
                    if self.range >= BOTTOM {
                        break;
                    }
                    self.range = self.low.wrapping_neg() & (BOTTOM - 1);
                }
                self.out.push((self.low >> 24) as u8);
                self.range <<= 8;
                self.low <<= 8;
            }
        }

        /// The bytes of the finished stream: everything shifted out, then the four bytes of
        /// `low` the decoder reads ahead.
        pub(in crate::unpack3) fn finish(mut self) -> Vec<u8> {
            for _ in 0..4 {
                self.out.push((self.low >> 24) as u8);
                self.low <<= 8;
            }
            self.out
        }
    }

    impl Ppmd {
        pub(in crate::unpack3) fn encode_symbol(&mut self, enc: &mut RangeEncoder, symbol: u8) {
            let mut mask = [0xFFu8; 256];
            let mc = self.min_context;
            let num_stats = self.num_stats(mc);
            if num_stats != 1 {
                let first = self.stats(mc);
                let summ = self.summ_freq(mc);
                let mut s = first;
                if self.symbol(s) == symbol {
                    enc.encode(0, self.freq(s), summ);
                    self.found_state = s;
                    self.update1_0();
                    return;
                }
                self.prev_success = 0;
                let mut sum = self.freq(s);
                for _ in 1..num_stats {
                    s += STATE_SIZE;
                    if self.symbol(s) == symbol {
                        enc.encode(sum, self.freq(s), summ);
                        self.found_state = s;
                        self.update1();
                        return;
                    }
                    sum += self.freq(s);
                }
                self.hi_bits_flag =
                    u32::from(self.hb_to_flag[usize::from(self.symbol(self.found_state))]);
                enc.encode(sum, summ - sum, summ);
                for i in 0..num_stats {
                    mask[usize::from(self.symbol(first + i * STATE_SIZE))] = 0;
                }
            } else {
                let one = Self::one_state(mc);
                let suffix = self.suffix(mc);
                self.hi_bits_flag =
                    u32::from(self.hb_to_flag[usize::from(self.symbol(self.found_state))]);
                let row = (self.freq(one) as usize - 1) & 0x7F;
                let col = self.prev_success as usize
                    + usize::from(self.ns_to_bs_index[self.num_stats(suffix) as usize - 1])
                    + self.hi_bits_flag as usize
                    + 2 * usize::from(self.hb_to_flag[usize::from(self.symbol(one))])
                    + ((self.run_length >> 26) & 0x20) as usize;
                let prob = u32::from(self.bin_summ[row][col & 63]);
                if self.symbol(one) == symbol {
                    enc.encode(0, prob, BIN_SCALE);
                    self.bin_summ[row][col & 63] = (prob + (1 << INT_BITS) - get_mean(prob)) as u16;
                    self.found_state = one;
                    self.update_bin();
                    return;
                }
                enc.encode(prob, BIN_SCALE - prob, BIN_SCALE);
                let prob = prob - get_mean(prob);
                self.bin_summ[row][col & 63] = prob as u16;
                self.init_esc = u32::from(EXP_ESCAPE[(prob >> 10) as usize & 15]);
                mask[usize::from(self.symbol(one))] = 0;
                self.prev_success = 0;
            }
            loop {
                let num_masked = self.num_stats(self.min_context);
                loop {
                    self.order_fall += 1;
                    let suffix = self.suffix(self.min_context);
                    assert_ne!(suffix, 0, "the root context holds every byte");
                    self.min_context = suffix;
                    if self.num_stats(suffix) != num_masked {
                        break;
                    }
                }
                let mc = self.min_context;
                let first = self.stats(mc);
                let open: Vec<u32> = (0..self.num_stats(mc))
                    .map(|i| first + i * STATE_SIZE)
                    .filter(|&s| mask[usize::from(self.symbol(s))] != 0)
                    .collect();
                let hi_cnt: u32 = open.iter().map(|&s| self.freq(s)).sum();
                let (see, esc_freq) = self.make_esc_freq(num_masked);
                let freq_sum = esc_freq + hi_cnt;
                if let Some(at) = open.iter().position(|&s| self.symbol(s) == symbol) {
                    let before: u32 = open[..at].iter().map(|&s| self.freq(s)).sum();
                    enc.encode(before, self.freq(open[at]), freq_sum);
                    self.see_mut(see).update();
                    self.found_state = open[at];
                    self.update2();
                    return;
                }
                enc.encode(hi_cnt, esc_freq, freq_sum);
                let see = self.see_mut(see);
                see.summ = see.summ.wrapping_add(freq_sum as u16);
                for &s in &open {
                    mask[usize::from(self.symbol(s))] = 0;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(model: &mut Ppmd, bytes: &[u8], count: usize) -> Result<Vec<u8>, RarError> {
        let mut src = bytes;
        let mut br = BitReader::new(&mut src);
        let mut rc = RangeDecoder::new(&mut br)?;
        (0..count)
            .map(|_| model.decode_symbol(&mut rc, &mut br))
            .collect()
    }

    #[test]
    fn a_model_must_be_initialised_before_it_is_continued() {
        let mut model = Ppmd::new();
        assert!(!model.is_ready());
        model.init(1 << 20, 6, MAX_MEMORY).unwrap();
        assert!(model.is_ready());
    }

    #[test]
    fn invalid_orders_and_sizes_are_rejected() {
        let mut model = Ppmd::new();
        assert!(model.init(1 << 20, 1, MAX_MEMORY).is_err());
        assert!(model.init(1 << 20, 65, MAX_MEMORY).is_err());
        assert!(model.init(MIN_MEMORY - 1, 6, MAX_MEMORY).is_err());
        assert!(model.init(MAX_MEMORY + 1, 6, usize::MAX).is_err());
        assert!(!model.is_ready());
        assert!(model.init(1 << 20, 2, MAX_MEMORY).is_ok());
        assert!(model.init(1 << 20, 64, MAX_MEMORY).is_ok());
        assert!(model.init(MIN_MEMORY, 6, MAX_MEMORY).is_ok());
        // A caller's limit is below the format's own.
        assert!(model.init(2 << 20, 6, 1 << 20).is_err());
        assert!(model.init(1 << 20, 6, 1 << 20).is_ok());
    }

    #[test]
    fn the_range_decoder_refuses_an_all_ones_code() {
        let mut src: &[u8] = &[0xFF; 8];
        let mut br = BitReader::new(&mut src);
        assert!(RangeDecoder::new(&mut br).is_err());
        let mut src: &[u8] = &[0xFF, 0xFF, 0xFF, 0xFE, 0];
        let mut br = BitReader::new(&mut src);
        assert!(RangeDecoder::new(&mut br).is_ok());
    }

    #[test]
    fn a_zero_code_picks_the_first_symbol_of_a_fresh_model() {
        // The root context lists all 256 bytes in order with equal frequency, and a code of zero
        // lies in the first symbol's share.
        let mut model = Ppmd::new();
        model.init(1 << 20, 6, MAX_MEMORY).unwrap();
        assert_eq!(decode(&mut model, &[0; 64], 1).unwrap(), [0]);
    }

    #[test]
    fn any_input_decodes_or_fails_without_panicking() {
        let mut model = Ppmd::new();
        let mut state = 0x1234_5678_9ABC_DEF0u64;
        for round in 0..64 {
            let bytes: Vec<u8> = (0..400)
                .map(|_| {
                    state = state
                        .wrapping_mul(6_364_136_223_846_793_005)
                        .wrapping_add(1_442_695_040_888_963_407);
                    (state >> 56) as u8
                })
                .collect();
            model.init(2048, 2 + round % 40, MAX_MEMORY).unwrap();
            let _ = decode(&mut model, &bytes, 300);
        }
    }

    #[test]
    fn a_model_reusing_a_bigger_arena_decodes_as_a_fresh_one_does() {
        let bytes: Vec<u8> = (0..6000u32)
            .map(|i| (i.wrapping_mul(2_246_822_519) >> 11) as u8)
            .collect();
        for size in [MIN_MEMORY, 3000, 1 << 20] {
            let mut fresh = Ppmd::new();
            fresh.init(size, 8, MAX_MEMORY).unwrap();
            let want = decode(&mut fresh, &bytes, 4000);

            // The same model after a run in a larger arena, whose leftovers are still in it.
            let mut reused = Ppmd::new();
            reused.init(3 << 20, 12, MAX_MEMORY).unwrap();
            let _ = decode(&mut reused, &bytes, 4000);
            reused.init(size, 8, MAX_MEMORY).unwrap();
            let got = decode(&mut reused, &bytes, 4000);
            assert_eq!(
                got.map_err(|e| e.to_string()),
                want.map_err(|e| e.to_string()),
                "arena of {size} bytes"
            );
        }
    }

    #[test]
    fn a_tiny_model_restarts_when_it_runs_out_of_memory() {
        let mut model = Ppmd::new();
        model.init(2048, 16, MAX_MEMORY).unwrap();
        let bytes: Vec<u8> = (0..4000u32)
            .map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8)
            .collect();
        let _ = decode(&mut model, &bytes, 3000);
        assert!(model.paths.restarts > 0);
    }
}
