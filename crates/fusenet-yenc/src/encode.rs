//! yEnc encoder for tests and the test server.

const CR: u8 = b'\r';
const LF: u8 = b'\n';
const ESCAPE: u8 = b'=';

/// Default line length, the draft's typical value.
pub const DEFAULT_LINE_LEN: usize = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PartInfo {
    /// `part=` in `=ybegin` and `=yend`.
    pub number: u32,
    /// `total=`.
    pub total: u32,
    /// First byte of this part in the file, 1-based.
    pub begin: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EncodeOptions<'a> {
    /// Written verbatim after `name=`. Must not contain CR or LF, and the decoder strips
    /// leading and trailing spaces from it.
    pub name: &'a [u8],
    /// `=ybegin size`, the size of the whole file.
    pub file_size: u64,
    /// Characters per line before the line break; 0 acts as 1. An escaped character at the end
    /// of a line makes that line one longer, as the draft requires.
    pub line_len: usize,
    /// `None` for a single-part post. A part holds at least one byte: `=ypart` names its first
    /// and last byte, so an empty part cannot be written, and the decoder refuses the
    /// `end` below `begin` that encoding one would give.
    pub part: Option<PartInfo>,
}

impl Default for EncodeOptions<'_> {
    fn default() -> Self {
        Self {
            name: b"",
            file_size: 0,
            line_len: DEFAULT_LINE_LEN,
            part: None,
        }
    }
}

/// Encodes `data` as a complete NNTP BODY payload: keyword lines and yEnc lines with CRLF, dot
/// stuffed, ending with `\r\n.\r\n`.
///
/// Critical characters (NUL, LF, CR and `=`) are escaped, and so are TAB and SPACE in the first
/// or last column of a line. A `.` in the first column is not escaped but doubled, the NNTP way.
pub fn encode_article(data: &[u8], options: &EncodeOptions) -> Vec<u8> {
    let line_len = options.line_len.max(1);
    let mut out = Vec::with_capacity(data.len() + data.len() / 32 + options.name.len() + 256);
    write_head(&mut out, data.len(), line_len, options);
    write_lines(&mut out, data, line_len);
    write_tail(&mut out, data, options);
    out
}

/// `=ybegin` and, for a part, `=ypart`.
pub(crate) fn write_head(
    out: &mut Vec<u8>,
    data_len: usize,
    line_len: usize,
    options: &EncodeOptions,
) {
    out.extend_from_slice(b"=ybegin ");
    if let Some(part) = &options.part {
        out.extend_from_slice(b"part=");
        push_decimal(out, u64::from(part.number));
        out.extend_from_slice(b" total=");
        push_decimal(out, u64::from(part.total));
        out.push(b' ');
    }
    out.extend_from_slice(b"line=");
    push_decimal(out, line_len as u64);
    out.extend_from_slice(b" size=");
    push_decimal(out, options.file_size);
    out.extend_from_slice(b" name=");
    out.extend_from_slice(options.name);
    push_crlf(out);

    if let Some(part) = &options.part {
        let end = part.begin.saturating_add(data_len as u64).saturating_sub(1);
        out.extend_from_slice(b"=ypart begin=");
        push_decimal(out, part.begin);
        out.extend_from_slice(b" end=");
        push_decimal(out, end);
        push_crlf(out);
    }
}

/// The yEnc data lines, each ending in CRLF.
pub(crate) fn write_lines(out: &mut Vec<u8>, data: &[u8], line_len: usize) {
    let mut column = 0;
    for (index, &byte) in data.iter().enumerate() {
        column = write_byte(out, byte, column, line_len, index + 1 == data.len());
    }
    end_lines(out, column);
}

/// One data byte written at `column` of its line, then the line break if the line is full.
/// Returns the column the next byte starts at, 0 after a break.
pub(crate) fn write_byte(
    out: &mut Vec<u8>,
    byte: u8,
    mut column: usize,
    line_len: usize,
    last: bool,
) -> usize {
    let encoded = byte.wrapping_add(42);
    let ends_line = column + 1 >= line_len || last;
    let escape = match encoded {
        0 | LF | CR | ESCAPE => true,
        b'\t' | b' ' => column == 0 || ends_line,
        _ => false,
    };
    if escape {
        out.push(ESCAPE);
        out.push(encoded.wrapping_add(64));
        column += 2;
    } else {
        if encoded == b'.' && column == 0 {
            out.push(b'.');
        }
        out.push(encoded);
        column += 1;
    }
    if column >= line_len {
        push_crlf(out);
        column = 0;
    }
    column
}

/// Breaks the last line if a byte is on it.
pub(crate) fn end_lines(out: &mut Vec<u8>, column: usize) {
    if column > 0 {
        push_crlf(out);
    }
}

/// `=yend` and the NNTP terminator.
pub(crate) fn write_tail(out: &mut Vec<u8>, data: &[u8], options: &EncodeOptions) {
    out.extend_from_slice(b"=yend size=");
    push_decimal(out, data.len() as u64);
    let crc = crate::crc::hash(data);
    match &options.part {
        Some(part) => {
            out.extend_from_slice(b" part=");
            push_decimal(out, u64::from(part.number));
            out.extend_from_slice(b" pcrc32=");
        }
        None => out.extend_from_slice(b" crc32="),
    }
    push_hex(out, crc);
    push_crlf(out);
    out.extend_from_slice(b".\r\n");
}

fn push_crlf(out: &mut Vec<u8>) {
    out.extend_from_slice(&[CR, LF]);
}

fn push_decimal(out: &mut Vec<u8>, mut n: u64) {
    let mut digits = [0u8; 20];
    let mut at = digits.len();
    loop {
        at -= 1;
        digits[at] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    out.extend_from_slice(&digits[at..]);
}

fn push_hex(out: &mut Vec<u8>, value: u32) {
    for nibble in (0..8).rev() {
        out.push(b"0123456789abcdef"[(value >> (nibble * 4)) as usize & 0xF]);
    }
}
