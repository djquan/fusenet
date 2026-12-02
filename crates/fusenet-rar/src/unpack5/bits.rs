//! MSB-first bit reader over one compressed block.

/// Zero bytes kept after the block, so a 64-bit load at any position inside the block is in
/// bounds. A read that starts past even that returns zeros.
pub(super) const PAD: usize = 8;

/// The bits of one block. RAR 5.0 packs bits from the most significant end of each byte.
pub(super) struct BitReader {
    data: Vec<u8>,
    pos: usize,
    end: usize,
}

impl BitReader {
    /// `data` is the block followed by [`PAD`] zero bytes; `end` is the bit offset where the
    /// block's codes stop.
    pub(super) fn new(data: Vec<u8>, end: usize) -> Self {
        Self { data, pos: 0, end }
    }

    pub(super) fn into_data(self) -> Vec<u8> {
        self.data
    }

    /// True once every bit of the block has been consumed.
    #[inline]
    pub(super) fn at_end(&self) -> bool {
        self.pos >= self.end
    }

    /// True when a code ran past the end of the block.
    pub(super) fn overran(&self) -> bool {
        self.pos > self.end
    }

    /// The 64 bits starting at the current position, most significant first. At least 57 of
    /// them are real; the rest are zero past the end of the data.
    #[inline]
    fn word(&self) -> u64 {
        let byte = self.pos >> 3;
        let word = match self.data.get(byte..byte + 8) {
            Some(b) => u64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]),
            None => self.tail(byte),
        };
        word << (self.pos & 7)
    }

    #[cold]
    fn tail(&self, byte: usize) -> u64 {
        let mut buf = [0u8; 8];
        if let Some(rest) = self.data.get(byte..) {
            let n = rest.len().min(8);
            buf[..n].copy_from_slice(&rest[..n]);
        }
        u64::from_be_bytes(buf)
    }

    /// The next `n` bits (1 to 32) without consuming them.
    #[inline]
    pub(super) fn peek(&self, n: u32) -> u32 {
        (self.word() >> (64 - n)) as u32
    }

    #[inline]
    pub(super) fn skip(&mut self, n: u32) {
        self.pos += n as usize;
    }

    /// Consumes and returns the next `n` bits (0 to 32).
    #[inline]
    pub(super) fn read(&mut self, n: u32) -> u32 {
        if n == 0 {
            return 0;
        }
        let value = self.peek(n);
        self.skip(n);
        value
    }

    /// Consumes and returns the next `n` bits (0 to 57).
    #[inline]
    pub(super) fn read_wide(&mut self, n: u32) -> u64 {
        if n == 0 {
            return 0;
        }
        let value = self.word() >> (64 - n);
        self.skip(n);
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reader(bytes: &[u8], end: usize) -> BitReader {
        let mut data = bytes.to_vec();
        data.extend([0; PAD]);
        BitReader::new(data, end)
    }

    #[test]
    fn reads_most_significant_bit_first() {
        let mut r = reader(&[0b1010_0101, 0b1100_0011], 16);
        assert_eq!(r.read(1), 1);
        assert_eq!(r.read(3), 0b010);
        assert_eq!(r.read(4), 0b0101);
        assert_eq!(r.read(8), 0b1100_0011);
        assert!(r.at_end());
        assert!(!r.overran());
    }

    #[test]
    fn peek_does_not_consume_and_crosses_bytes() {
        let r = reader(&[0xAB, 0xCD, 0xEF, 0x01, 0x23], 40);
        assert_eq!(r.peek(16), 0xABCD);
        assert_eq!(r.peek(32), 0xABCD_EF01);
        let mut r = r;
        r.skip(4);
        assert_eq!(r.peek(16), 0xBCDE);
    }

    #[test]
    fn reads_past_the_data_are_zero_and_overrun_is_reported() {
        let mut r = reader(&[0xFF], 8);
        assert_eq!(r.read(8), 0xFF);
        assert!(r.at_end());
        assert_eq!(r.read(16), 0);
        assert!(r.overran());
        r.skip(1000);
        assert_eq!(r.read(32), 0);
    }

    #[test]
    fn wide_reads_return_up_to_fifty_seven_bits() {
        let bytes: Vec<u8> = (0..16u8)
            .map(|i| i.wrapping_mul(53).wrapping_add(7))
            .collect();
        for shift in 0..8u32 {
            let mut r = reader(&bytes, 128);
            r.skip(shift);
            let got = r.read_wide(57);
            let want = (0..57).fold(0u64, |acc, i| {
                let bit = (shift + i) as usize;
                (acc << 1) | u64::from((bytes[bit / 8] >> (7 - bit % 8)) & 1)
            });
            assert_eq!(got, want, "shift {shift}");
        }
        assert_eq!(reader(&bytes, 128).read_wide(0), 0);
    }

    #[test]
    fn thirty_two_bit_reads_work_at_every_alignment() {
        let bytes: Vec<u8> = (0..16u8)
            .map(|i| i.wrapping_mul(37).wrapping_add(11))
            .collect();
        for shift in 0..8u32 {
            let mut r = reader(&bytes, 128);
            r.skip(shift);
            let got = r.read(32);
            let want = (0..32).fold(0u32, |acc, i| {
                let bit = (shift + i) as usize;
                (acc << 1) | u32::from((bytes[bit / 8] >> (7 - bit % 8)) & 1)
            });
            assert_eq!(got, want, "shift {shift}");
        }
    }
}
