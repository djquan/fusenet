//! Canonical Huffman decoding tables.
//!
//! RAR 5.0 codes are at most 15 bits long and canonical: codes of one length are consecutive,
//! shorter codes sort first, and equal lengths are ordered by symbol. Codes up to
//! [`QUICK_BITS`] long resolve with one table lookup; longer ones with a search over the
//! per-length limits.

use super::bits::BitReader;

const QUICK_BITS: u32 = 10;
const MAX_LEN: usize = 15;

/// The largest alphabet in RAR 5.0 is the 306-symbol literal/length table.
pub(super) const MAX_SYMBOLS: usize = 306;

/// A decoding table for one alphabet.
pub(super) struct Table {
    /// Indexed by the next [`QUICK_BITS`] bits: `length << 9 | symbol`, or 0 when no code of
    /// at most [`QUICK_BITS`] bits starts with them.
    quick: [u16; 1 << QUICK_BITS],
    /// Exclusive upper bound of the codes of at most each length, as a 16-bit left-aligned
    /// value.
    limit: [u32; MAX_LEN + 1],
    /// The first code of each length, left-aligned to 16 bits.
    start: [u32; MAX_LEN + 1],
    /// Index into `symbols` of the first code of each length.
    first: [u16; MAX_LEN + 1],
    /// Symbols ordered by (code length, symbol).
    symbols: [u16; MAX_SYMBOLS],
}

impl Table {
    pub(super) fn new() -> Self {
        Self {
            quick: [0; 1 << QUICK_BITS],
            limit: [0; MAX_LEN + 1],
            start: [0; MAX_LEN + 1],
            first: [0; MAX_LEN + 1],
            symbols: [0; MAX_SYMBOLS],
        }
    }

    /// Builds the table for symbols `0..lengths.len()` whose code lengths are `lengths`
    /// (0 means unused, 1 to 15 are bit lengths).
    ///
    /// Returns false, leaving the table unusable, when the lengths over-subscribe the code
    /// space or do not fit the alphabet. Incomplete codes are legal: RAR gives a lone symbol
    /// a one-bit code, and the unused bit patterns fail at decode time instead.
    pub(super) fn build(&mut self, lengths: &[u8]) -> bool {
        if lengths.len() > MAX_SYMBOLS {
            return false;
        }
        let mut count = [0u32; MAX_LEN + 1];
        for &len in lengths {
            let Some(slot) = count.get_mut(usize::from(len)) else {
                return false;
            };
            *slot += 1;
        }
        count[0] = 0;

        let used: u32 = (1..=MAX_LEN).map(|len| count[len] << (MAX_LEN - len)).sum();
        if used > 1 << MAX_LEN {
            return false;
        }

        self.quick.fill(0);
        let mut code = 0u32;
        let mut index = 0u32;
        let mut next_code = [0u32; MAX_LEN + 1];
        let mut next_index = [0u32; MAX_LEN + 1];
        for len in 1..=MAX_LEN {
            self.start[len] = code << (16 - len);
            self.first[len] = index as u16;
            next_code[len] = code;
            next_index[len] = index;
            code += count[len];
            index += count[len];
            self.limit[len] = code << (16 - len);
            code <<= 1;
        }

        for (symbol, &len) in lengths.iter().enumerate() {
            if len == 0 {
                continue;
            }
            let len = usize::from(len);
            let rank = next_index[len] as usize;
            self.symbols[rank] = symbol as u16;
            next_index[len] += 1;
            let value = next_code[len];
            next_code[len] += 1;
            if len as u32 <= QUICK_BITS {
                let shift = QUICK_BITS as usize - len;
                let from = (value as usize) << shift;
                let entry = (len as u16) << 9 | symbol as u16;
                self.quick[from..from + (1 << shift)].fill(entry);
            }
        }
        true
    }

    /// Decodes one symbol, or `None` when the next bits start no code of this table.
    #[inline]
    pub(super) fn decode(&self, bits: &mut BitReader) -> Option<u16> {
        let window = bits.peek(16);
        let quick = self.quick[(window >> (16 - QUICK_BITS)) as usize];
        if quick != 0 {
            bits.skip(u32::from(quick >> 9));
            return Some(quick & 0x1FF);
        }
        self.decode_long(window, bits)
    }

    fn decode_long(&self, window: u32, bits: &mut BitReader) -> Option<u16> {
        for len in QUICK_BITS as usize + 1..=MAX_LEN {
            if window < self.limit[len] {
                let rank = usize::from(self.first[len])
                    + ((window - self.start[len]) >> (16 - len)) as usize;
                let symbol = *self.symbols.get(rank)?;
                bits.skip(len as u32);
                return Some(symbol);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::unpack5::bits::PAD;

    /// Writes `symbol`'s canonical code the slow, obvious way, from the definition.
    fn encode(lengths: &[u8], symbol: usize, out: &mut Vec<bool>) {
        let len = lengths[symbol];
        let mut code = 0u32;
        let mut first = 0u32;
        for l in 1..=len {
            let count = lengths.iter().filter(|&&x| x == l).count() as u32;
            if l < len {
                first = (first + count) << 1;
            }
            code = first;
        }
        let before = lengths[..symbol].iter().filter(|&&x| x == len).count() as u32;
        code += before;
        for i in (0..len).rev() {
            out.push(code >> i & 1 == 1);
        }
    }

    fn pack(bits: &[bool]) -> BitReader {
        let mut data = vec![0u8; bits.len().div_ceil(8)];
        for (i, &b) in bits.iter().enumerate() {
            if b {
                data[i / 8] |= 0x80 >> (i % 8);
            }
        }
        data.extend([0; PAD]);
        BitReader::new(data, bits.len())
    }

    fn roundtrip(lengths: &[u8]) {
        let mut table = Table::new();
        assert!(table.build(lengths));
        let used: Vec<usize> = (0..lengths.len()).filter(|&s| lengths[s] != 0).collect();
        let mut bits = Vec::new();
        for &s in &used {
            encode(lengths, s, &mut bits);
        }
        let mut reader = pack(&bits);
        for &s in &used {
            assert_eq!(table.decode(&mut reader), Some(s as u16), "symbol {s}");
        }
        assert!(reader.at_end());
    }

    #[test]
    fn complete_code_with_short_and_long_lengths() {
        let mut lengths = vec![0u8; 306];
        // 1 + 2 + 4 + ... leaves room: lengths 1..=15, one symbol each, then two at 15.
        for (i, l) in lengths.iter_mut().enumerate().take(15) {
            *l = i as u8 + 1;
        }
        lengths[15] = 15;
        roundtrip(&lengths);
    }

    #[test]
    fn many_symbols_around_the_quick_table_boundary() {
        let mut lengths = vec![0u8; 306];
        for (i, l) in lengths.iter_mut().enumerate() {
            *l = match i % 4 {
                0 => 9,
                1 => 10,
                2 => 11,
                _ => 12,
            };
        }
        roundtrip(&lengths);
    }

    #[test]
    fn lone_symbol_gets_a_one_bit_code_and_the_other_pattern_fails() {
        let mut lengths = [0u8; 20];
        lengths[7] = 1;
        let mut table = Table::new();
        assert!(table.build(&lengths));
        let mut zero = pack(&[false]);
        assert_eq!(table.decode(&mut zero), Some(7));
        let mut one = pack(&[true, true, true, true, true, true, true, true]);
        assert_eq!(table.decode(&mut one), None);
    }

    #[test]
    fn empty_table_decodes_nothing() {
        let mut table = Table::new();
        assert!(table.build(&[0; 64]));
        let mut r = pack(&[false; 16]);
        assert_eq!(table.decode(&mut r), None);
    }

    #[test]
    fn over_subscribed_codes_are_rejected() {
        let mut table = Table::new();
        assert!(!table.build(&[1, 1, 1]));
        assert!(!table.build(&[2, 2, 2, 2, 1]));
        let lengths: Vec<u8> = std::iter::repeat_n(8u8, 257).collect();
        assert!(!table.build(&lengths));
    }

    #[test]
    fn exactly_complete_code_is_accepted() {
        let mut table = Table::new();
        assert!(table.build(&[1, 2, 3, 3]));
        assert!(table.build(&[2, 2, 2, 2]));
        let lengths: Vec<u8> = std::iter::repeat_n(8u8, 256).collect();
        assert!(table.build(&lengths));
    }

    #[test]
    fn lengths_above_fifteen_and_oversized_alphabets_are_rejected() {
        let mut table = Table::new();
        assert!(!table.build(&[16]));
        assert!(!table.build(&[0; 307]));
    }

    #[test]
    fn matches_a_reference_decoder_on_random_valid_tables() {
        let mut state = 0x2545_F491_4F6C_DD1Du64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for round in 0..200 {
            let n = 2 + (next() % 300) as usize;
            let mut lengths = vec![0u8; n];
            let mut budget: i64 = 1 << 15;
            for l in lengths.iter_mut() {
                let len = 1 + (next() % 15) as u8;
                let cost = 1i64 << (15 - len);
                if cost <= budget && next() % 4 != 0 {
                    *l = len;
                    budget -= cost;
                }
            }
            if lengths.iter().all(|&l| l == 0) {
                continue;
            }
            let mut table = Table::new();
            assert!(table.build(&lengths), "round {round}");
            let used: Vec<usize> = (0..n).filter(|&s| lengths[s] != 0).collect();
            let mut bits = Vec::new();
            let mut order = Vec::new();
            for _ in 0..200 {
                let s = used[(next() % used.len() as u64) as usize];
                encode(&lengths, s, &mut bits);
                order.push(s);
            }
            let mut reader = pack(&bits);
            for &s in &order {
                assert_eq!(table.decode(&mut reader), Some(s as u16), "round {round}");
            }
        }
    }
}
