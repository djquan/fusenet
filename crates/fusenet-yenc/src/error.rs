/// The keyword line a [`DecodeError::BadHeader`] refers to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeaderLine {
    /// `=ybegin`
    Begin,
    /// `=ypart`
    Part,
    /// `=yend`
    End,
}

impl std::fmt::Display for HeaderLine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Begin => "=ybegin",
            Self::Part => "=ypart",
            Self::End => "=yend",
        })
    }
}

/// Why an article could not be decoded. After an error the decoder stays failed and repeats it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DecodeError {
    #[error("article ended without a =ybegin line; the server sent something that is not yEnc")]
    NoHeader,

    #[error(
        "the {line} line is malformed or missing a required field; treat the article as corrupt"
    )]
    BadHeader { line: HeaderLine },

    #[error("the part decodes to {needed} bytes but the output buffer holds {capacity}")]
    OutputTooSmall { needed: u64, capacity: usize },

    #[error("part size is {actual} bytes where {expected} were declared; the article is corrupt")]
    SizeMismatch { expected: u64, actual: u64 },

    #[error("part CRC32 is {actual:08x} where {expected:08x} was declared; the article is corrupt")]
    CrcMismatch { expected: u32, actual: u32 },

    #[error("the article ended before the NNTP terminator; the connection was cut short")]
    Truncated,

    #[error("bytes were fed after the article's terminator; each article needs a new decoder")]
    TrailingAfterTerminator,

    #[error("a data line ends with a lone escape character; the article is corrupt")]
    DanglingEscape,
}
