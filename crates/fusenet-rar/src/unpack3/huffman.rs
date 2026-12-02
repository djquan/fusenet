//! Canonical Huffman codes as RAR 2.9 builds them from a list of code lengths: shorter codes
//! come first, equal lengths are ordered by symbol, and a length of zero means the symbol is
//! unused.

use super::bits::BitReader;
use crate::error::{CorruptReason, RarError};

/// The longest code RAR writes.
pub(super) const MAX_LENGTH: usize = 15;
/// Codes up to this many bits resolve with one table lookup.
const FAST_BITS: u32 = 10;

pub(super) struct Huffman {
    /// Indexed by the next `FAST_BITS` bits: `length << 12 | symbol`, or 0 when the code is
    /// longer (or no code starts with those bits).
    fast: Box<[u16]>,
    /// For each length, one past the last code of that length, left-aligned to 15 bits.
    limit: [u32; MAX_LENGTH + 1],
    /// For each length, the first code of that length.
    first: [u32; MAX_LENGTH + 1],
    /// For each length, the index in `symbols` of its first code.
    start: [u32; MAX_LENGTH + 1],
    /// Symbols ordered by (length, symbol).
    symbols: Box<[u16]>,
}

impl Huffman {
    /// A code with no symbols, which fails every decode.
    pub(super) fn empty() -> Self {
        Self {
            fast: vec![0u16; 1 << FAST_BITS].into_boxed_slice(),
            limit: [0; MAX_LENGTH + 1],
            first: [0; MAX_LENGTH + 1],
            start: [0; MAX_LENGTH + 1],
            symbols: Box::default(),
        }
    }

    /// Builds the code for `lengths` (each at most 15). Over-subscribed lengths are rejected.
    /// Incomplete codes are accepted, because RAR writes them: an unused table has no symbols
    /// at all, and a table with one symbol has a single one-bit code.
    pub(super) fn new(lengths: &[u8]) -> Result<Self, RarError> {
        let mut count = [0u32; MAX_LENGTH + 1];
        for &len in lengths {
            let len = usize::from(len);
            if len > MAX_LENGTH {
                return Err(corrupt());
            }
            count[len] += 1;
        }
        count[0] = 0;

        let mut huffman = Self::empty();
        let mut code = 0u32;
        let mut index = 0u32;
        for (len, &n) in count.iter().enumerate().skip(1) {
            huffman.first[len] = code;
            huffman.start[len] = index;
            code += n;
            index += n;
            if code > 1 << len {
                return Err(corrupt());
            }
            huffman.limit[len] = code << (MAX_LENGTH - len);
            code <<= 1;
        }

        let mut next = huffman.start;
        let mut symbols = vec![0u16; index as usize];
        for (symbol, &len) in lengths.iter().enumerate() {
            if len != 0 {
                let slot = &mut next[usize::from(len)];
                symbols[*slot as usize] = symbol as u16;
                *slot += 1;
            }
        }
        for len in 1..=FAST_BITS as usize {
            for k in 0..count[len] {
                let code = huffman.first[len] + k;
                let symbol = symbols[(huffman.start[len] + k) as usize];
                let entry = (len as u16) << 12 | symbol;
                let low = (code << (FAST_BITS as usize - len)) as usize;
                let span = 1usize << (FAST_BITS as usize - len);
                huffman.fast[low..low + span].fill(entry);
            }
        }
        huffman.symbols = symbols.into_boxed_slice();
        Ok(huffman)
    }

    #[inline]
    pub(super) fn decode(&self, br: &mut BitReader<'_>) -> Result<u16, RarError> {
        let bits = br.peek(MAX_LENGTH as u32)?;
        let entry = self.fast[(bits >> (MAX_LENGTH as u32 - FAST_BITS)) as usize];
        if entry != 0 {
            br.consume(u32::from(entry >> 12));
            return Ok(entry & 0x0FFF);
        }
        for len in FAST_BITS as usize + 1..=MAX_LENGTH {
            if bits < self.limit[len] {
                let code = bits >> (MAX_LENGTH - len);
                let index = self.start[len] + code.wrapping_sub(self.first[len]);
                let symbol = self.symbols.get(index as usize).ok_or_else(corrupt_code)?;
                br.consume(len as u32);
                return Ok(*symbol);
            }
        }
        Err(corrupt_code())
    }
}

fn corrupt() -> RarError {
    RarError::Corrupt {
        volume: 0,
        reason: CorruptReason::Rar4HuffmanTable,
    }
}

fn corrupt_code() -> RarError {
    RarError::Corrupt {
        volume: 0,
        reason: CorruptReason::Rar4PrefixCode,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode_all(lengths: &[u8], bytes: &[u8], symbols: usize) -> Result<Vec<u16>, RarError> {
        let code = Huffman::new(lengths)?;
        let mut src = bytes;
        let mut br = BitReader::new(&mut src);
        (0..symbols).map(|_| code.decode(&mut br)).collect()
    }

    #[test]
    fn assigns_canonical_codes_by_length_then_symbol() {
        // Lengths 2,1,3,3 give codes: sym1 = 0, sym0 = 10, sym2 = 110, sym3 = 111, so the bits
        // 0 10 110 111 0 decode to 1, 0, 2, 3, 1.
        let got = decode_all(&[2, 1, 3, 3], &[0b0101_1011, 0b1000_0000], 5).unwrap();
        assert_eq!(got, [1, 0, 2, 3, 1]);
    }

    #[test]
    fn decodes_codes_longer_than_the_fast_table() {
        // Lengths 1..=11 plus a second code of length 11 complete the code, so the last two
        // symbols take the codes 0b11111111110 and 0b11111111111.
        let mut lengths: Vec<u8> = (1..=11).collect();
        lengths.push(11);
        let bytes = [0b1111_1111, 0b1101_1111, 0b1111_1100];
        let got = decode_all(&lengths, &bytes, 2).unwrap();
        assert_eq!(got, [10, 11]);
    }

    #[test]
    fn symbols_with_equal_length_keep_symbol_order() {
        let got = decode_all(&[2, 2, 2, 2], &[0b00_01_10_11], 4).unwrap();
        assert_eq!(got, [0, 1, 2, 3]);
    }

    #[test]
    fn over_subscribed_lengths_are_rejected() {
        assert!(matches!(
            Huffman::new(&[1, 1, 1]),
            Err(RarError::Corrupt {
                reason: CorruptReason::Rar4HuffmanTable,
                ..
            })
        ));
        assert!(Huffman::new(&[2, 2, 2, 2, 1]).is_err());
    }

    #[test]
    fn incomplete_codes_decode_their_symbols_and_fail_on_the_gap() {
        // One symbol with a one-bit code 0; the pattern 1 is unassigned.
        assert_eq!(decode_all(&[0, 1], &[0b0000_0000], 3).unwrap(), [1, 1, 1]);
        assert!(matches!(
            decode_all(&[0, 1], &[0b1000_0000], 1),
            Err(RarError::Corrupt {
                reason: CorruptReason::Rar4PrefixCode,
                ..
            })
        ));
    }

    #[test]
    fn an_empty_code_fails_every_decode() {
        assert!(matches!(
            decode_all(&[0, 0, 0], &[0x00], 1),
            Err(RarError::Corrupt {
                reason: CorruptReason::Rar4PrefixCode,
                ..
            })
        ));
    }

    #[test]
    fn lengths_above_fifteen_are_rejected() {
        assert!(Huffman::new(&[16]).is_err());
    }
}
