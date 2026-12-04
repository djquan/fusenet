use std::io::{self, Read, Seek, SeekFrom};

/// Under glibc's 128 KiB mmap threshold, as every buffer on the pool is.
const WINDOW: u64 = 64 * 1024;

/// A seekable input read through one fixed window, so the scanner makes few syscalls on
/// sequential input and its memory does not depend on the input.
pub(crate) struct Source<R> {
    inner: R,
    inner_pos: u64,
    len: u64,
    buf: Vec<u8>,
    buf_off: u64,
    buf_len: usize,
}

impl<R: Read + Seek> Source<R> {
    pub(crate) fn new(mut inner: R) -> io::Result<Self> {
        let len = inner.seek(SeekFrom::End(0))?;
        let window = usize::try_from(len.min(WINDOW)).unwrap_or(usize::MAX);
        Ok(Self {
            inner,
            inner_pos: len,
            len,
            buf: vec![0; window],
            buf_off: 0,
            buf_len: 0,
        })
    }

    pub(crate) fn len(&self) -> u64 {
        self.len
    }

    /// The bytes starting at `off`, up to the end of the window. At least `min(want, len - off)`
    /// of them are returned unless the reader ends early; the slice is empty at or past the end.
    /// `want` must not exceed the window size, which is `min(len, 256 KiB)`.
    pub(crate) fn at(&mut self, off: u64, want: usize) -> io::Result<&[u8]> {
        if off >= self.len {
            return Ok(&[]);
        }
        let need = (want as u64).min(self.len - off);
        let in_window = off >= self.buf_off && off - self.buf_off < self.buf_len as u64;
        let have = if in_window {
            self.buf_len as u64 - (off - self.buf_off)
        } else {
            0
        };
        if have < need {
            self.load(off)?;
        }
        if off < self.buf_off {
            return Ok(&[]);
        }
        let start = usize::try_from(off - self.buf_off).unwrap_or(usize::MAX);
        Ok(self.buf.get(start..self.buf_len).unwrap_or(&[]))
    }

    /// Fills `out` from `off`, or returns `Ok(false)` if the input ends first.
    pub(crate) fn read_exact_at(&mut self, off: u64, out: &mut [u8]) -> io::Result<bool> {
        let mut done = 0;
        while done < out.len() {
            let chunk = self.at(off + done as u64, out.len() - done)?;
            if chunk.is_empty() {
                return Ok(false);
            }
            let n = chunk.len().min(out.len() - done);
            out[done..done + n].copy_from_slice(&chunk[..n]);
            done += n;
        }
        Ok(true)
    }

    /// Fills `out` from `off` straight from the input, past the window, or returns `Ok(false)`
    /// if the input ends first.
    pub(crate) fn read_direct(&mut self, off: u64, out: &mut [u8]) -> io::Result<bool> {
        if self.inner_pos != off {
            self.inner.seek(SeekFrom::Start(off))?;
            self.inner_pos = off;
        }
        let mut filled = 0;
        while filled < out.len() {
            match self.inner.read(&mut out[filled..]) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        self.inner_pos = off + filled as u64;
        Ok(filled == out.len())
    }

    fn load(&mut self, off: u64) -> io::Result<()> {
        if self.inner_pos != off {
            self.inner.seek(SeekFrom::Start(off))?;
            self.inner_pos = off;
        }
        let max = self
            .buf
            .len()
            .min(usize::try_from(self.len - off).unwrap_or(usize::MAX));
        let mut filled = 0;
        while filled < max {
            match self.inner.read(&mut self.buf[filled..max]) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        self.inner_pos = off + filled as u64;
        self.buf_off = off;
        self.buf_len = filled;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    fn bytes(n: usize) -> Vec<u8> {
        (0..n).map(|i| (i % 251) as u8).collect()
    }

    #[test]
    fn serves_a_range_that_straddles_the_window() {
        let data = bytes(WINDOW as usize * 2 + 100);
        let mut src = Source::new(Cursor::new(data.clone())).unwrap();
        let off = WINDOW - 10;
        let mut out = vec![0u8; 64];
        assert!(src.read_exact_at(off, &mut out).unwrap());
        assert_eq!(out, data[off as usize..off as usize + 64]);
    }

    #[test]
    fn reads_backwards_and_past_the_end() {
        let data = bytes(1000);
        let mut src = Source::new(Cursor::new(data.clone())).unwrap();
        assert_eq!(src.at(990, 8).unwrap(), &data[990..]);
        assert_eq!(src.at(3, 8).unwrap()[..8], data[3..11]);
        assert!(src.at(1000, 1).unwrap().is_empty());
        assert!(src.at(5000, 1).unwrap().is_empty());
        let mut out = [0u8; 20];
        assert!(!src.read_exact_at(990, &mut out).unwrap());
    }

    #[test]
    fn empty_input_has_no_bytes() {
        let mut src = Source::new(Cursor::new(Vec::new())).unwrap();
        assert_eq!(src.len(), 0);
        assert!(src.at(0, 1).unwrap().is_empty());
    }

    #[test]
    fn tolerates_a_file_that_shrinks_after_it_was_measured() {
        let path = std::env::temp_dir().join(format!("fusenet-par2-source-{}", std::process::id()));
        std::fs::write(&path, bytes(100)).unwrap();
        let mut src = Source::new(std::fs::File::open(&path).unwrap()).unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(40)
            .unwrap();
        let got = src.at(0, 8).unwrap().len();
        let past = src.at(50, 8).unwrap().len();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(got, 40);
        assert_eq!(past, 0);
    }
}
