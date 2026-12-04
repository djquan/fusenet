//! Streaming yEnc decoder fused with NNTP framing.

use crate::crc;
use crate::error::{DecodeError, HeaderLine};
use crate::header::{self, Keyword};

#[allow(unsafe_code)]
mod simd;

/// Longest keyword line the decoder buffers. The draft allows file names of 256 characters,
/// at most 1 KiB as UTF-8, so a longer `=ybegin`, `=ypart` or `=yend` line is rejected.
pub const MAX_KEYWORD_LINE: usize = if cfg!(kani) { 64 } else { 2048 };

const ESCAPE_OFFSET: u8 = 64 + 42;
const DATA_OFFSET: u8 = 42;

/// Result of one [`Decoder::feed`] call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Feed {
    /// Bytes of the input the decoder used. Less than the input length when the terminator was
    /// found, and the rest belongs to whatever follows the article, or when the window of a
    /// [windowed](Decoder::with_window) decoder filled up.
    pub consumed: usize,
    pub status: Status,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    NeedMore,
    /// The NNTP terminator was seen and the article validated.
    Done(Part),
}

/// A decoded article part. The data is in `out[..len]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    /// Raw bytes of `=ybegin name=`, with leading and trailing spaces removed.
    pub name: Vec<u8>,
    /// `=ybegin size`, the size of the whole file.
    pub file_size: u64,
    pub part: Option<u32>,
    pub total: Option<u32>,
    /// First byte of this part in the file, 1-based. 1 for a single-part post.
    pub begin: u64,
    /// Last byte of this part in the file, inclusive.
    pub end: u64,
    /// Decoded bytes written to `out[..len]`, or through the window of a
    /// [windowed](Decoder::with_window) decoder.
    pub len: usize,
    pub crc: Crc,
}

/// Where a part's bytes go, from its headers: known before its first data byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placement {
    /// `=ybegin size`, the size of the whole file.
    pub file_size: u64,
    /// `=ybegin part`, if the article had one.
    pub part: Option<u32>,
    /// First byte of this part in the file, 1-based.
    pub begin: u64,
    /// Last byte of this part in the file, inclusive.
    pub end: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Crc {
    /// The CRC32 of the decoded part, which matched the one the article declared.
    Verified(u32),
    /// The article declared no CRC that covers exactly this part.
    NotProvided,
}

/// The code that decodes the bytes of data lines. Every kernel gives the same result as
/// [`Kernel::Scalar`], which is the reference the others are tested against.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kernel {
    Scalar,
    /// aarch64.
    Neon,
    /// x86_64 baseline.
    Sse2,
    /// x86_64 with SSSE3.
    Ssse3,
    /// x86_64 with AVX2.
    Avx2,
    /// x86_64 with AVX-512 BW and VBMI2, whose byte compress packs a block in one instruction.
    Avx512,
}

impl Kernel {
    pub const ALL: [Kernel; 6] = [
        Kernel::Scalar,
        Kernel::Neon,
        Kernel::Sse2,
        Kernel::Ssse3,
        Kernel::Avx2,
        Kernel::Avx512,
    ];

    /// Whether this CPU can run the kernel.
    pub fn is_supported(self) -> bool {
        simd::Engine::new(self).is_some()
    }
}

/// Where the decoder is within a line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Start,
    /// `.` at the start of a line: a stuffed dot or the terminator.
    Dot,
    /// `=` at the start of a line: a keyword line or an escaped data byte.
    Eq,
    /// Inside a data line.
    Line,
    /// `=` inside a data line.
    Escape,
    /// Collecting a keyword line after `=y`.
    Keyword,
    /// Ignoring the rest of the line.
    Skip,
}

/// Which part of the article the decoder is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Before `=ybegin`.
    Seek,
    /// After a multi-part `=ybegin`, waiting for `=ypart`.
    AwaitPart,
    Data,
    /// After `=yend`, waiting for the terminator.
    Tail,
    Done,
}

#[cfg_attr(kani, derive(Clone))]
struct Header {
    name: Vec<u8>,
    file_size: u64,
    part: Option<u32>,
    total: Option<u32>,
    begin: u64,
    end: u64,
}

impl Header {
    fn expected_len(&self) -> u64 {
        if self.end < self.begin {
            0
        } else {
            (self.end - self.begin).saturating_add(1)
        }
    }
}

/// Streaming decoder for one article.
///
/// Feed it the BODY response after the `222` line, in chunks of any size. It removes NNTP dot
/// stuffing, finds the terminator, checks the `=y` keyword lines, unescapes the data into the
/// caller's buffer and verifies the CRC32, reading each input byte once.
///
/// One decoder decodes one article. After an error or [`Status::Done`] it only repeats that
/// outcome.
#[cfg_attr(kani, derive(Clone))]
pub struct Decoder {
    engine: simd::Engine,
    mode: Mode,
    phase: Phase,
    failed: Option<DecodeError>,
    line: [u8; MAX_KEYWORD_LINE],
    line_len: usize,
    line_overflow: bool,
    pending: Option<Header>,
    placement: Option<Placement>,
    limit: usize,
    produced: u64,
    /// Bytes of the part the CRC has seen.
    hashed: usize,
    /// The largest part a windowed decoder accepts; `None` when `out` holds the whole part.
    window: Option<usize>,
    /// The byte of the part that `out[0]` holds: what the caller has drained.
    base: usize,
    crc: crc::Hasher,
    verified: Option<Part>,
}

impl Default for Decoder {
    fn default() -> Self {
        Self::new()
    }
}

impl Decoder {
    /// A decoder using the fastest kernel this CPU supports.
    pub fn new() -> Self {
        Self::with_engine(simd::Engine::best())
    }

    /// A decoder using `kernel`, or `None` if this CPU cannot run it.
    pub fn with_kernel(kernel: Kernel) -> Option<Self> {
        simd::Engine::new(kernel).map(Self::with_engine)
    }

    pub fn kernel(&self) -> Kernel {
        self.engine.kernel()
    }

    fn with_engine(engine: simd::Engine) -> Self {
        Self {
            engine,
            mode: Mode::Start,
            phase: Phase::Seek,
            failed: None,
            line: [0; MAX_KEYWORD_LINE],
            line_len: 0,
            line_overflow: false,
            pending: None,
            placement: None,
            limit: 0,
            produced: 0,
            hashed: 0,
            window: None,
            base: 0,
            crc: crc::Hasher::new(),
            verified: None,
        }
    }

    /// This decoder, writing a part of up to `max_part` bytes through a window instead of
    /// into one buffer that holds it all.
    ///
    /// The `out` given to [`feed`](Self::feed) is then the window, of any length but 0, which
    /// need not be the same slice on every call. The decoded bytes of the part not yet drained
    /// are `out[..window_len()]`, and they are byte [`window_start`](Self::window_start) of the
    /// part onwards; [`drain`](Self::drain) hands them back and the next byte goes to `out[0]`.
    /// `feed` stops taking input once the window is full, so a window ends where the caller
    /// chose. A part that declares more than `max_part` bytes fails with
    /// [`DecodeError::OutputTooSmall`] before any data is decoded.
    pub fn with_window(mut self, max_part: usize) -> Self {
        self.window = Some(max_part);
        self
    }

    /// Decoded bytes in the window that were not drained: `out[..window_len()]`.
    pub fn window_len(&self) -> usize {
        self.written() - self.base
    }

    /// The byte of the part that `out[0]` holds, 0-based.
    pub fn window_start(&self) -> u64 {
        self.base as u64
    }

    /// The caller took `out[..window_len()]`; the next decoded byte goes to `out[0]`. Does
    /// nothing unless the decoder is [windowed](Self::with_window).
    pub fn drain(&mut self) {
        if self.window.is_some() {
            self.base = self.written();
        }
    }

    /// Where the part goes, once its headers have been read and before its first data byte.
    pub fn placement(&self) -> Option<Placement> {
        self.placement
    }

    /// Bytes of the part decoded into place so far.
    fn written(&self) -> usize {
        usize::try_from(self.produced)
            .unwrap_or(usize::MAX)
            .min(self.limit)
    }

    /// Decodes as much of `input` as it can. Data bytes go to `out`, which must be the same
    /// slice on every call; the decoder tracks its own write position.
    ///
    /// `out` must hold the largest part the caller accepts. A part that declares more than
    /// `out.len()` bytes fails with [`DecodeError::OutputTooSmall`] before any data is written.
    /// Bytes of `out` past the decoded length are unspecified: a vector kernel may write there
    /// before it learns the article is short. A [windowed](Self::with_window) decoder takes
    /// `out` as its window instead.
    pub fn feed(&mut self, input: &[u8], out: &mut [u8]) -> Result<Feed, DecodeError> {
        if let Some(error) = &self.failed {
            return Err(error.clone());
        }
        if self.phase == Phase::Done {
            return Err(DecodeError::TrailingAfterTerminator);
        }
        let result = self.run(input, out).and_then(|feed| {
            self.sync_crc(out)?;
            Ok(feed)
        });
        if let Err(error) = &result {
            self.failed = Some(error.clone());
        }
        result
    }

    /// Call when the connection delivered all it will. Fails with [`DecodeError::Truncated`]
    /// unless the article already finished.
    pub fn finish(&self) -> Result<(), DecodeError> {
        if let Some(error) = &self.failed {
            return Err(error.clone());
        }
        if self.phase == Phase::Done {
            Ok(())
        } else {
            Err(DecodeError::Truncated)
        }
    }

    fn run(&mut self, input: &[u8], out: &mut [u8]) -> Result<Feed, DecodeError> {
        let mut i = 0;
        while let Some(&b) = input.get(i) {
            if self.window.is_some() && self.window_len() >= out.len() {
                break;
            }
            if b == b'\r' {
                i += 1;
                continue;
            }
            match self.mode {
                Mode::Start => {
                    i += 1;
                    match b {
                        b'\n' => {}
                        b'.' => self.mode = Mode::Dot,
                        b'=' => self.mode = Mode::Eq,
                        _ => self.start_line(b, out)?,
                    }
                }
                Mode::Dot => match b {
                    b'\n' => {
                        let part = self.finish_article(out)?;
                        return Ok(Feed {
                            consumed: i + 1,
                            status: Status::Done(part),
                        });
                    }
                    b'.' => {
                        i += 1;
                        self.start_line(b'.', out)?;
                    }
                    _ => self.start_line(b'.', out)?,
                },
                Mode::Eq => {
                    if b == b'y' {
                        i += 1;
                        self.mode = Mode::Keyword;
                        self.line_len = 0;
                        self.line_overflow = false;
                    } else {
                        match self.phase {
                            Phase::Data => self.mode = Mode::Escape,
                            Phase::AwaitPart => return Err(bad(HeaderLine::Part)),
                            _ => self.mode = Mode::Skip,
                        }
                    }
                }
                Mode::Line => {
                    i += self.decode_line(input.get(i..).unwrap_or_default(), out);
                }
                Mode::Escape => {
                    i += 1;
                    if b == b'\n' {
                        return Err(DecodeError::DanglingEscape);
                    }
                    self.emit(out, b.wrapping_sub(ESCAPE_OFFSET));
                    self.mode = Mode::Line;
                }
                Mode::Keyword => {
                    i += 1;
                    if b == b'\n' {
                        self.mode = Mode::Start;
                        self.keyword_line(out)?;
                    } else if let Some(slot) = self.line.get_mut(self.line_len) {
                        *slot = b;
                        self.line_len += 1;
                    } else {
                        self.line_overflow = true;
                    }
                }
                Mode::Skip => {
                    let rest = input.get(i..).unwrap_or_default();
                    match rest.iter().position(|&c| c == b'\n') {
                        Some(at) => {
                            i += at + 1;
                            self.mode = Mode::Start;
                        }
                        None => i = input.len(),
                    }
                }
            }
        }
        Ok(Feed {
            consumed: i,
            status: Status::NeedMore,
        })
    }

    /// Handles the first byte of a line that is neither `=` nor the terminator.
    fn start_line(&mut self, b: u8, out: &mut [u8]) -> Result<(), DecodeError> {
        match self.phase {
            Phase::Data => {
                self.emit(out, b.wrapping_sub(DATA_OFFSET));
                self.mode = Mode::Line;
            }
            Phase::AwaitPart => return Err(bad(HeaderLine::Part)),
            _ => self.mode = Mode::Skip,
        }
        Ok(())
    }

    /// Decodes data bytes of the current line until it ends or hits an escape. Returns how
    /// many bytes of `input` it used.
    fn decode_line(&mut self, input: &[u8], out: &mut [u8]) -> usize {
        let room = (self.limit - self.base).min(out.len());
        // Where a windowed decoder stops: the window's end, unless the part ends first, and
        // then bytes past the part are counted, not written, so the size check catches them.
        let window_end = match self.window {
            Some(_) if self.limit - self.base >= out.len() => out.len(),
            _ => usize::MAX,
        };
        let mut at = usize::try_from(self.produced)
            .unwrap_or(usize::MAX)
            .saturating_sub(self.base);
        let mut used = 0;
        if let Some(run) = self.engine.decode(input, out, room, at) {
            at = run.at;
            used = run.used;
            if run.mode != Mode::Line {
                self.mode = run.mode;
                self.produced = u64::try_from(at.saturating_add(self.base)).unwrap_or(u64::MAX);
                return used;
            }
        }
        for &b in input.get(used..).unwrap_or_default() {
            match b {
                b'\n' => {
                    self.mode = Mode::Start;
                    used += 1;
                    break;
                }
                b'=' => {
                    self.mode = Mode::Escape;
                    used += 1;
                    break;
                }
                b'\r' => used += 1,
                _ if at >= window_end => break,
                _ => {
                    if let Some(slot) = out.get_mut(at).filter(|_| at < room) {
                        *slot = b.wrapping_sub(DATA_OFFSET);
                    }
                    at = at.saturating_add(1);
                    used += 1;
                }
            }
        }
        self.produced = u64::try_from(at.saturating_add(self.base)).unwrap_or(u64::MAX);
        used
    }

    fn emit(&mut self, out: &mut [u8], byte: u8) {
        if let Ok(at) = usize::try_from(self.produced)
            && at < self.limit
            && let Some(slot) = out.get_mut(at - self.base)
        {
            *slot = byte;
        }
        self.produced = self.produced.saturating_add(1);
    }

    fn sync_crc(&mut self, out: &[u8]) -> Result<(), DecodeError> {
        let written = self.written();
        if written > self.hashed {
            let Some(fresh) = out.get(self.hashed - self.base..written - self.base) else {
                return Err(DecodeError::OutputTooSmall {
                    needed: self.limit as u64,
                    capacity: out.len(),
                });
            };
            self.crc.update(fresh);
            self.hashed = written;
        }
        Ok(())
    }

    fn keyword_line(&mut self, out: &mut [u8]) -> Result<(), DecodeError> {
        let line = self.line.get(..self.line_len).unwrap_or_default();
        let overflow = self.line_overflow;
        match (self.phase, header::classify(line)) {
            (Phase::Seek, Keyword::Begin(args)) => {
                if overflow {
                    return Err(bad(HeaderLine::Begin));
                }
                let Some(begin) = header::parse_begin(args)? else {
                    return Ok(());
                };
                let header = Header {
                    name: begin.name,
                    file_size: begin.size,
                    part: begin.part,
                    total: begin.total,
                    begin: 1,
                    end: begin.size,
                };
                if begin.part.is_some() {
                    self.pending = Some(header);
                    self.phase = Phase::AwaitPart;
                } else {
                    self.start_data(header, out)?;
                }
                Ok(())
            }
            (Phase::AwaitPart, Keyword::Part(args)) => {
                if overflow {
                    return Err(bad(HeaderLine::Part));
                }
                let range = header::parse_part(args)?;
                let Some(mut header) = self.pending.take() else {
                    return Err(bad(HeaderLine::Part));
                };
                if range.begin < 1 || range.begin > range.end || range.end > header.file_size {
                    return Err(bad(HeaderLine::Part));
                }
                header.begin = range.begin;
                header.end = range.end;
                self.start_data(header, out)
            }
            (Phase::AwaitPart, _) => Err(bad(HeaderLine::Part)),
            (Phase::Data, Keyword::End(args)) => {
                if overflow {
                    return Err(bad(HeaderLine::End));
                }
                let end = header::parse_end(args)?;
                self.sync_crc(out)?;
                let part = self.verify(Some(end))?;
                self.verified = Some(part);
                self.phase = Phase::Tail;
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn start_data(&mut self, header: Header, out: &[u8]) -> Result<(), DecodeError> {
        let needed = header.expected_len();
        let capacity = self.window.unwrap_or(out.len());
        let limit = match usize::try_from(needed) {
            Ok(limit) if limit <= capacity => limit,
            _ => return Err(DecodeError::OutputTooSmall { needed, capacity }),
        };
        self.limit = limit;
        self.placement = Some(Placement {
            file_size: header.file_size,
            part: header.part,
            begin: header.begin,
            end: header.end,
        });
        self.pending = Some(header);
        self.phase = Phase::Data;
        Ok(())
    }

    fn finish_article(&mut self, out: &[u8]) -> Result<Part, DecodeError> {
        let part = match self.phase {
            Phase::Seek => return Err(DecodeError::NoHeader),
            Phase::AwaitPart => return Err(bad(HeaderLine::Part)),
            Phase::Data => {
                self.sync_crc(out)?;
                self.verify(None)?
            }
            Phase::Tail => self.verified.take().ok_or(DecodeError::Truncated)?,
            Phase::Done => return Err(DecodeError::TrailingAfterTerminator),
        };
        self.phase = Phase::Done;
        Ok(part)
    }

    /// Checks sizes and the CRC against the headers. `end` is `None` when the article had no
    /// `=yend` line.
    fn verify(&mut self, end: Option<header::End>) -> Result<Part, DecodeError> {
        let Some(header) = self.pending.take() else {
            return Err(DecodeError::NoHeader);
        };
        let expected = header.expected_len();
        if self.produced != expected {
            return Err(DecodeError::SizeMismatch {
                expected,
                actual: self.produced,
            });
        }
        let mut crc = Crc::NotProvided;
        if let Some(end) = end {
            if end.size != expected {
                return Err(DecodeError::SizeMismatch {
                    expected,
                    actual: end.size,
                });
            }
            let covers_file = header.begin == 1 && header.end == header.file_size;
            let declared = end.pcrc32.or(end.crc32.filter(|_| covers_file));
            if let Some(declared) = declared {
                let actual = self.crc.clone().finalize();
                if actual != declared {
                    return Err(DecodeError::CrcMismatch {
                        expected: declared,
                        actual,
                    });
                }
                crc = Crc::Verified(actual);
            }
        }
        Ok(Part {
            name: header.name,
            file_size: header.file_size,
            part: header.part,
            total: header.total,
            begin: header.begin,
            end: header.end,
            len: self.limit,
            crc,
        })
    }
}

fn bad(line: HeaderLine) -> DecodeError {
    DecodeError::BadHeader { line }
}

#[cfg(kani)]
mod proofs;
