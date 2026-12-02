//! Parsing of `=ybegin`, `=ypart` and `=yend` keyword lines.

use crate::error::{DecodeError, HeaderLine};

pub(crate) struct Begin {
    pub name: Vec<u8>,
    pub size: u64,
    pub part: Option<u32>,
    pub total: Option<u32>,
}

pub(crate) struct PartRange {
    pub begin: u64,
    pub end: u64,
}

pub(crate) struct End {
    pub size: u64,
    pub pcrc32: Option<u32>,
    pub crc32: Option<u32>,
}

pub(crate) enum Keyword<'a> {
    Begin(&'a [u8]),
    Part(&'a [u8]),
    End(&'a [u8]),
    Unknown,
}

/// Classifies the bytes that follow `=y` on a keyword line.
pub(crate) fn classify(line: &[u8]) -> Keyword<'_> {
    let word_end = line.iter().position(|&b| b == b' ').unwrap_or(line.len());
    let (word, rest) = line.split_at(word_end);
    match word {
        b"begin" if !rest.is_empty() => Keyword::Begin(rest),
        b"part" => Keyword::Part(rest),
        b"end" => Keyword::End(rest),
        _ => Keyword::Unknown,
    }
}

fn bad(line: HeaderLine) -> DecodeError {
    DecodeError::BadHeader { line }
}

fn parse_u64(value: &[u8]) -> Option<u64> {
    if value.is_empty() {
        return None;
    }
    let mut n: u64 = 0;
    for &b in value {
        if !b.is_ascii_digit() {
            return None;
        }
        n = n.checked_mul(10)?.checked_add(u64::from(b - b'0'))?;
    }
    Some(n)
}

fn parse_u32(value: &[u8]) -> Option<u32> {
    u32::try_from(parse_u64(value)?).ok()
}

fn parse_hex(value: &[u8]) -> Option<u32> {
    if value.is_empty() || value.len() > 8 {
        return None;
    }
    let mut n: u32 = 0;
    for &b in value {
        let digit = char::from(b).to_digit(16)?;
        n = (n << 4) | digit;
    }
    Some(n)
}

/// Splits `key=value` tokens separated by spaces and calls `each` for every one.
fn for_each_pair<'a>(args: &'a [u8], mut each: impl FnMut(&'a [u8], &'a [u8])) {
    for token in args.split(|&b| b == b' ') {
        if let Some(eq) = token.iter().position(|&b| b == b'=') {
            let (key, value) = token.split_at(eq);
            each(key, value.get(1..).unwrap_or_default());
        }
    }
}

fn is_key(key: &[u8], name: &str) -> bool {
    key.eq_ignore_ascii_case(name.as_bytes())
}

fn trim_spaces(mut bytes: &[u8]) -> &[u8] {
    while let [b' ', rest @ ..] = bytes {
        bytes = rest;
    }
    while let [rest @ .., b' '] = bytes {
        bytes = rest;
    }
    bytes
}

/// `Ok(None)` means the line is not a yEnc header at all: the draft says a `=ybegin` without
/// `size=` and `name=` is probably a discussion about yEnc, so decoders ignore it.
pub(crate) fn parse_begin(args: &[u8]) -> Result<Option<Begin>, DecodeError> {
    const NAME: &[u8] = b" name=";
    let Some(name_at) = args.windows(NAME.len()).position(|w| w == NAME) else {
        return Ok(None);
    };
    let (fields, name) = args.split_at(name_at);
    let name = trim_spaces(name.get(NAME.len()..).unwrap_or_default()).to_vec();

    let mut size = None;
    let mut part = None;
    let mut total = None;
    let mut invalid = false;
    for_each_pair(fields, |key, value| {
        if is_key(key, "size") {
            size = parse_u64(value);
            invalid |= size.is_none();
        } else if is_key(key, "part") {
            part = parse_u32(value);
            invalid |= part.is_none();
        } else if is_key(key, "total") {
            total = parse_u32(value);
            invalid |= total.is_none();
        }
    });
    if invalid {
        return Err(bad(HeaderLine::Begin));
    }
    Ok(size.map(|size| Begin {
        name,
        size,
        part,
        total,
    }))
}

pub(crate) fn parse_part(args: &[u8]) -> Result<PartRange, DecodeError> {
    let mut begin = None;
    let mut end = None;
    let mut invalid = false;
    for_each_pair(args, |key, value| {
        if is_key(key, "begin") {
            begin = parse_u64(value);
            invalid |= begin.is_none();
        } else if is_key(key, "end") {
            end = parse_u64(value);
            invalid |= end.is_none();
        }
    });
    match (begin, end, invalid) {
        (Some(begin), Some(end), false) => Ok(PartRange { begin, end }),
        _ => Err(bad(HeaderLine::Part)),
    }
}

pub(crate) fn parse_end(args: &[u8]) -> Result<End, DecodeError> {
    let mut size = None;
    let mut pcrc32 = None;
    let mut crc32 = None;
    let mut invalid = false;
    for_each_pair(args, |key, value| {
        if is_key(key, "size") {
            size = parse_u64(value);
            invalid |= size.is_none();
        } else if is_key(key, "pcrc32") {
            pcrc32 = parse_hex(value);
            invalid |= pcrc32.is_none();
        } else if is_key(key, "crc32") {
            crc32 = parse_hex(value);
            invalid |= crc32.is_none();
        }
    });
    match (size, invalid) {
        (Some(size), false) => Ok(End {
            size,
            pcrc32,
            crc32,
        }),
        _ => Err(bad(HeaderLine::End)),
    }
}
