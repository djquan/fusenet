//! A most-significant-bit-first reader over a byte source, shared by the Huffman decoder and the
//! PPMd range decoder, which both consume the same packed stream.

use std::io::{self, Read};

use crate::error::RarError;

const CAPACITY: usize = 64 * 1024;
/// Zero bytes kept after the data so a peek never needs a bounds special case.
const PAD: usize = 8;

pub(super) struct BitReader<'a> {
    source: &'a mut dyn Read,
    buf: Box<[u8]>,
    pos: usize,
    end: usize,
    /// Bits already taken from `buf[pos]`.
    bit: u32,
    eof: bool,
    overrun: bool,
}

impl<'a> BitReader<'a> {
    pub(super) fn new(source: &'a mut dyn Read) -> Self {
        Self {
            source,
            buf: vec![0u8; CAPACITY + PAD].into_boxed_slice(),
            pos: 0,
            end: 0,
            bit: 0,
            eof: false,
            overrun: false,
        }
    }

    fn refill(&mut self) -> Result<(), RarError> {
        self.buf.copy_within(self.pos..self.end, 0);
        self.end -= self.pos;
        self.pos = 0;
        while self.end < PAD && !self.eof {
            match self.source.read(&mut self.buf[self.end..CAPACITY]) {
                Ok(0) => self.eof = true,
                Ok(n) => self.end += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => {
                    return Err(RarError::Truncated { volume: 0 });
                }
                Err(e) => return Err(RarError::Io(e)),
            }
        }
        self.buf[self.end..self.end + PAD].fill(0);
        Ok(())
    }

    /// The next `n` bits (1 to 32) without consuming them. Past the end of the data they read as
    /// zero; [`overrun`](Self::overrun) tells whether any were consumed.
    #[inline]
    pub(super) fn peek(&mut self, n: u32) -> Result<u32, RarError> {
        debug_assert!((1..=32).contains(&n));
        if self.end - self.pos < PAD && !self.eof {
            self.refill()?;
        }
        let mut window = [0u8; 8];
        window.copy_from_slice(&self.buf[self.pos..self.pos + PAD]);
        let value = u64::from_be_bytes(window) << self.bit;
        Ok((value >> (64 - n)) as u32)
    }

    #[inline]
    pub(super) fn consume(&mut self, n: u32) {
        let total = self.bit + n;
        let pos = self.pos + (total >> 3) as usize;
        let bit = total & 7;
        if pos > self.end || (pos == self.end && bit > 0) {
            self.overrun = true;
            self.pos = self.end;
            self.bit = 0;
        } else {
            self.pos = pos;
            self.bit = bit;
        }
    }

    #[inline]
    pub(super) fn read(&mut self, n: u32) -> Result<u32, RarError> {
        let value = self.peek(n)?;
        self.consume(n);
        Ok(value)
    }

    #[inline]
    pub(super) fn read_byte(&mut self) -> Result<u8, RarError> {
        Ok(self.read(8)? as u8)
    }

    /// Drops the unread bits of the current byte.
    pub(super) fn align(&mut self) {
        if self.bit != 0 {
            self.bit = 0;
            self.pos += 1;
        }
    }

    /// Whether bits past the end of the data were consumed.
    #[inline]
    pub(super) fn overrun(&self) -> bool {
        self.overrun
    }

    /// Forgets an overrun, for a read that was allowed to fail.
    #[cfg(test)]
    pub(super) fn clear_overrun(&mut self) {
        self.overrun = false;
    }

    /// Whether every byte of the source has been consumed, ignoring the unread bits of the
    /// current byte.
    #[cfg(test)]
    pub(super) fn at_end(&mut self) -> Result<bool, RarError> {
        if self.pos < self.end {
            return Ok(false);
        }
        if !self.eof {
            self.refill()?;
        }
        Ok(self.pos >= self.end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_bits_msb_first_across_bytes() {
        let mut src: &[u8] = &[0b1010_1100, 0b0101_0011, 0xFF];
        let mut br = BitReader::new(&mut src);
        assert_eq!(br.read(1).unwrap(), 1);
        assert_eq!(br.read(3).unwrap(), 0b010);
        assert_eq!(br.read(8).unwrap(), 0b1100_0101);
        assert_eq!(br.read(4).unwrap(), 0b0011);
        assert_eq!(br.read(8).unwrap(), 0xFF);
        assert!(!br.overrun());
    }

    #[test]
    fn reading_past_the_end_yields_zeros_and_flags_an_overrun() {
        let mut src: &[u8] = &[0xFF];
        let mut br = BitReader::new(&mut src);
        assert_eq!(br.read(8).unwrap(), 0xFF);
        assert!(!br.overrun());
        assert_eq!(br.peek(8).unwrap(), 0);
        br.consume(1);
        assert!(br.overrun());
        br.clear_overrun();
        assert!(!br.overrun());
    }

    #[test]
    fn align_skips_the_rest_of_the_byte() {
        let mut src: &[u8] = &[0b1110_0000, 0xAB];
        let mut br = BitReader::new(&mut src);
        assert_eq!(br.read(3).unwrap(), 0b111);
        br.align();
        assert_eq!(br.read_byte().unwrap(), 0xAB);
        br.align();
        assert!(br.at_end().unwrap());
    }

    #[test]
    fn spans_refills_of_a_slow_source() {
        struct OneByte(Vec<u8>, usize);
        impl Read for OneByte {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if self.1 == self.0.len() {
                    return Ok(0);
                }
                buf[0] = self.0[self.1];
                self.1 += 1;
                Ok(1)
            }
        }
        let data: Vec<u8> = (0..300u32).map(|i| (i * 7) as u8).collect();
        let mut src = OneByte(data.clone(), 0);
        let mut br = BitReader::new(&mut src);
        for &b in &data {
            assert_eq!(br.read_byte().unwrap(), b);
        }
        assert!(br.at_end().unwrap());
        assert!(!br.overrun());
    }

    #[test]
    fn unexpected_eof_from_the_source_is_truncation() {
        struct Failing;
        impl Read for Failing {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::ErrorKind::UnexpectedEof.into())
            }
        }
        let mut src = Failing;
        let mut br = BitReader::new(&mut src);
        assert!(matches!(br.peek(8), Err(RarError::Truncated { volume: 0 })));
    }
}
