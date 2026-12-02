use crate::error::CorruptReason;

/// Bounds-checked little-endian reader over a header's bytes.
pub(crate) struct Cursor<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    pub(crate) fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    pub(crate) fn remaining(&self) -> usize {
        self.buf.len() - self.pos
    }

    pub(crate) fn position(&self) -> usize {
        self.pos
    }

    pub(crate) fn bytes(&mut self, n: usize) -> Result<&'a [u8], CorruptReason> {
        if n > self.remaining() {
            return Err(CorruptReason::HeaderTooShort);
        }
        let out = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        Ok(out)
    }

    pub(crate) fn array<const N: usize>(&mut self) -> Result<[u8; N], CorruptReason> {
        let mut out = [0u8; N];
        out.copy_from_slice(self.bytes(N)?);
        Ok(out)
    }

    pub(crate) fn u8(&mut self) -> Result<u8, CorruptReason> {
        Ok(self.bytes(1)?[0])
    }

    pub(crate) fn u16(&mut self) -> Result<u16, CorruptReason> {
        Ok(u16::from_le_bytes(self.array()?))
    }

    pub(crate) fn u32(&mut self) -> Result<u32, CorruptReason> {
        Ok(u32::from_le_bytes(self.array()?))
    }

    /// RAR 5.0 variable-length integer: 7 data bits per byte, low bits first, high bit set when
    /// more bytes follow. At most 10 bytes, and the tenth may only carry the top bit of a `u64`.
    pub(crate) fn vint(&mut self) -> Result<u64, CorruptReason> {
        let (value, used) = parse_vint(&self.buf[self.pos..])?;
        self.pos += used;
        Ok(value)
    }

    pub(crate) fn skip(&mut self, n: usize) -> Result<(), CorruptReason> {
        self.bytes(n).map(|_| ())
    }
}

/// Decodes a vint from the start of `buf`, returning the value and the bytes it used.
pub(crate) fn parse_vint(buf: &[u8]) -> Result<(u64, usize), CorruptReason> {
    let mut value = 0u64;
    for (i, &byte) in buf.iter().take(10).enumerate() {
        let bits = u64::from(byte & 0x7F);
        let shift = 7 * i as u32;
        if shift == 63 && bits > 1 {
            return Err(CorruptReason::VintOverflow);
        }
        value |= bits << shift;
        if byte & 0x80 == 0 {
            return Ok((value, i + 1));
        }
    }
    if buf.len() >= 10 {
        Err(CorruptReason::VintOverflow)
    } else {
        Err(CorruptReason::HeaderTooShort)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vint_single_and_multi_byte() {
        assert_eq!(parse_vint(&[0x00]), Ok((0, 1)));
        assert_eq!(parse_vint(&[0x7F]), Ok((127, 1)));
        assert_eq!(parse_vint(&[0x80, 0x01]), Ok((128, 2)));
        assert_eq!(parse_vint(&[0xFF, 0x7F]), Ok((16383, 2)));
        assert_eq!(parse_vint(&[0xE5, 0x8E, 0x26]), Ok((624_485, 3)));
    }

    #[test]
    fn vint_ignores_trailing_bytes() {
        assert_eq!(parse_vint(&[0x05, 0xFF, 0xFF]), Ok((5, 1)));
    }

    #[test]
    fn vint_accepts_preallocated_padding() {
        assert_eq!(parse_vint(&[0x80, 0x80, 0x80, 0x00]), Ok((0, 4)));
        assert_eq!(parse_vint(&[0x85, 0x80, 0x00]), Ok((5, 3)));
    }

    #[test]
    fn vint_u64_max() {
        let mut bytes = [0xFFu8; 10];
        bytes[9] = 0x01;
        assert_eq!(parse_vint(&bytes), Ok((u64::MAX, 10)));
    }

    #[test]
    fn vint_tenth_byte_above_one_overflows() {
        let mut bytes = [0xFFu8; 10];
        bytes[9] = 0x02;
        assert_eq!(parse_vint(&bytes), Err(CorruptReason::VintOverflow));
    }

    #[test]
    fn vint_eleven_bytes_overflows() {
        let mut bytes = [0x80u8; 11];
        bytes[10] = 0;
        assert_eq!(parse_vint(&bytes), Err(CorruptReason::VintOverflow));
    }

    #[test]
    fn vint_ten_continuations_overflow_even_without_more_input() {
        assert_eq!(parse_vint(&[0x80; 10]), Err(CorruptReason::VintOverflow));
    }

    #[test]
    fn vint_cut_short_is_too_short() {
        assert_eq!(parse_vint(&[]), Err(CorruptReason::HeaderTooShort));
        assert_eq!(parse_vint(&[0x80]), Err(CorruptReason::HeaderTooShort));
        assert_eq!(parse_vint(&[0x80; 9]), Err(CorruptReason::HeaderTooShort));
    }

    #[test]
    fn cursor_reads_and_bounds_checks() {
        let data = [1, 2, 3, 4, 5, 6, 7, 0x81, 0x01];
        let mut c = Cursor::new(&data);
        assert_eq!(c.u8(), Ok(1));
        assert_eq!(c.u16(), Ok(0x0302));
        assert_eq!(c.u32(), Ok(0x0706_0504));
        assert_eq!(c.vint(), Ok(129));
        assert_eq!(c.remaining(), 0);
        assert_eq!(c.u8(), Err(CorruptReason::HeaderTooShort));
        assert_eq!(c.bytes(1), Err(CorruptReason::HeaderTooShort));
        assert_eq!(c.vint(), Err(CorruptReason::HeaderTooShort));
    }

    #[test]
    fn cursor_failed_read_does_not_advance() {
        let mut c = Cursor::new(&[1, 2, 3]);
        assert!(c.bytes(4).is_err());
        assert_eq!(c.position(), 0);
        assert_eq!(c.array::<3>(), Ok([1, 2, 3]));
    }
}
