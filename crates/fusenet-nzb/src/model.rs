use std::num::NonZeroU32;

use crate::name::segment_total;

/// A parsed NZB.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Nzb {
    pub meta: Meta,
    /// Files with at least one valid segment, in document order.
    pub files: Vec<NzbFile>,
    pub warnings: Vec<Warning>,
}

/// The `<head><meta type="...">` entries. Types are case sensitive, values are trimmed, and
/// entries with an empty value are dropped.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Meta {
    /// First `title` wins.
    pub title: Option<String>,
    /// First `category` wins.
    pub category: Option<String>,
    /// Every `password`; the spec lets it repeat and clients try all of them.
    pub passwords: Vec<String>,
    pub tags: Vec<String>,
    /// `X-` and unknown types as `(type, value)`, in document order.
    pub other: Vec<(String, String)>,
}

/// One `<file>`: a post's file as a list of articles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NzbFile {
    pub subject: String,
    pub poster: String,
    /// Unix seconds. The spec calls it unreliable, so a bad value is `None`, never an error.
    pub date: Option<i64>,
    pub groups: Vec<String>,
    /// Sorted by number, duplicates removed (first in document order kept).
    pub segments: Vec<Segment>,
    /// Numbers missing below the highest segment number, and up to the `(1/yy)` total in the
    /// subject when it has one. The total is ignored when the gaps it implies would outgrow the
    /// document, see [`InvalidSegment::NumberOutOfRange`].
    pub gaps: Vec<SegmentNumber>,
    /// File name read from the subject. Untrusted: it can contain path separators.
    pub name_guess: Option<String>,
    /// Derived from `name_guess`; a guess.
    pub kind: FileKind,
}

impl NzbFile {
    /// Whether the size of any of its articles is an estimate.
    pub fn size_estimated(&self) -> bool {
        self.segments.iter().any(|segment| segment.bytes_estimated)
    }

    /// Whether the subject's `(1/yy)` total says how many articles the file has and the NZB
    /// lists every one of them. Without a total, nothing says an NZB that leaves out the
    /// file's last articles left any out.
    pub fn lists_every_article(&self) -> bool {
        self.gaps.is_empty()
            && segment_total(&self.subject)
                .is_some_and(|total| self.segments.last().map(|s| s.number.get()) == Some(total))
    }
}

/// The largest [`Segment::bytes`]: twice the largest decoded article fusenet accepts (16 MiB), the
/// most yEnc's escaping makes of it. A larger `bytes` is no article's size, and believing it
/// would stretch the article's deadline and speed-limit charge and the job's size by as much.
pub const MAX_SEGMENT_BYTES: u64 = 32 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    pub number: SegmentNumber,
    /// Encoded article size, from 1 to [`MAX_SEGMENT_BYTES`]. Sizes deadlines, rate limiting,
    /// progress and disk-space estimates, never a buffer or a file offset. When the NZB's
    /// `bytes` is broken this is an estimate, see [`Warning::EstimatedBytes`].
    pub bytes: u64,
    /// `bytes` is an estimate, and no bound on the article's size.
    pub bytes_estimated: bool,
    pub message_id: MessageId,
}

/// A 1-based segment number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SegmentNumber(NonZeroU32);

impl SegmentNumber {
    pub fn new(number: u32) -> Option<Self> {
        NonZeroU32::new(number).map(Self)
    }

    pub fn get(self) -> u32 {
        self.0.get()
    }
}

/// An article message-id without the surrounding `<>`.
///
/// Holds 1 to 248 bytes in `0x21..=0x7E` excluding `<` and `>`. That rules out whitespace and
/// control characters, so a message-id can be put in an NNTP command without injecting another.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MessageId(String);

/// RFC 3977 section 3.6 allows 250 octets including the angle brackets.
const MESSAGE_ID_MAX_LEN: usize = 248;

impl MessageId {
    /// Trims whitespace, strips one surrounding `<>` pair if present, then validates.
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        let id = trimmed
            .strip_prefix('<')
            .and_then(|rest| rest.strip_suffix('>'))
            .unwrap_or(trimmed);
        let valid = (1..=MESSAGE_ID_MAX_LEN).contains(&id.len())
            && id
                .bytes()
                .all(|b| matches!(b, 0x21..=0x7e) && b != b'<' && b != b'>');
        valid.then(|| Self(id.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// What a file probably is, judged from its name guess.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    Par2Index,
    /// `name.volNNN+MMM.par2` holds `Some(MMM)` recovery blocks. A name like `name.vol-07.par2`
    /// or `name.vol7.par2` marks a volume without saying how many, and only its bytes tell.
    Par2Volume {
        blocks: Option<u32>,
    },
    Payload,
}

/// Tolerated sloppiness. Parsing succeeded, but the NZB did not say what the spec says.
///
/// `file` is the zero-based position of the `<file>` element in the document. It can differ from
/// the index into [`Nzb::files`] when earlier files were dropped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Warning {
    /// A later segment repeated a number; it was dropped.
    DuplicateSegment { file: usize, number: SegmentNumber },
    /// A segment was dropped. Its number becomes a gap when it lies below another segment.
    InvalidSegment { file: usize, reason: InvalidSegment },
    /// A kept segment's `bytes` was missing, not a decimal integer, zero, or larger than
    /// [`MAX_SEGMENT_BYTES`]. The article is still fetched; its [`Segment::bytes`] is the median
    /// of the sizes the file's other segments list, or a typical article size when none lists
    /// one.
    EstimatedBytes { file: usize, number: SegmentNumber },
    /// The file has no valid segment and was dropped.
    FileWithoutSegments { file: usize },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvalidSegment {
    /// `number` missing, not a decimal integer, zero, or too large for `u32`.
    Number,
    /// Not a valid [`MessageId`].
    MessageId,
    /// The number lies so far past the previous segment that listing the numbers in between as
    /// gaps would take more memory than the document is long. Gaps across all files are limited
    /// to the document's byte length so that memory stays proportional to the input.
    NumberOutOfRange,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(raw: &str) -> Option<String> {
        MessageId::parse(raw).map(|id| id.as_str().to_owned())
    }

    #[test]
    fn plain_id_is_kept() {
        assert_eq!(
            id("abc123@news.example.com").as_deref(),
            Some("abc123@news.example.com")
        );
    }

    #[test]
    fn surrounding_whitespace_and_one_bracket_pair_are_removed() {
        assert_eq!(id("<abc@x>").as_deref(), Some("abc@x"));
        assert_eq!(id("  <abc@x>\r\n ").as_deref(), Some("abc@x"));
        assert_eq!(id("\n abc@x \t").as_deref(), Some("abc@x"));
    }

    #[test]
    fn brackets_must_come_as_a_pair() {
        assert_eq!(id("<abc@x"), None);
        assert_eq!(id("abc@x>"), None);
        assert_eq!(id("<<abc@x>>"), None);
        assert_eq!(id("<a>b@x"), None);
        assert_eq!(id("<>"), None);
        assert_eq!(id("<"), None);
    }

    #[test]
    fn empty_and_whitespace_only_are_invalid() {
        assert_eq!(id(""), None);
        assert_eq!(id("   \n"), None);
    }

    #[test]
    fn inner_whitespace_and_controls_are_invalid() {
        assert_eq!(id("abc def@x"), None);
        assert_eq!(id("abc\ndef@x"), None);
        assert_eq!(id("abc\r\ndef@x"), None);
        assert_eq!(id("abc\tdef@x"), None);
        assert_eq!(id("abc\0def@x"), None);
        assert_eq!(id("abc\u{7f}def@x"), None);
        assert_eq!(id("< abc@x >"), None);
    }

    #[test]
    fn non_ascii_is_invalid() {
        assert_eq!(id("caf\u{e9}@x"), None);
        assert_eq!(id("\u{2603}@x"), None);
        assert_eq!(id("abc\u{a0}def"), None);
    }

    #[test]
    fn printable_ascii_other_than_angle_brackets_is_valid() {
        let all: String = (0x21u8..=0x7e)
            .filter(|b| *b != b'<' && *b != b'>')
            .map(char::from)
            .collect();
        assert_eq!(id(&all).as_deref(), Some(all.as_str()));
    }

    #[test]
    fn length_limit_is_248_bytes_without_brackets() {
        assert_eq!(id("a").as_deref(), Some("a"));
        assert!(id(&"a".repeat(248)).is_some());
        assert_eq!(id(&"a".repeat(249)), None);
        assert!(id(&format!("<{}>", "a".repeat(248))).is_some());
        assert_eq!(id(&format!("<{}>", "a".repeat(249))), None);
    }

    #[test]
    fn segment_numbers_are_one_based() {
        assert_eq!(SegmentNumber::new(0), None);
        assert_eq!(SegmentNumber::new(1).map(SegmentNumber::get), Some(1));
        assert_eq!(
            SegmentNumber::new(u32::MAX).map(SegmentNumber::get),
            Some(u32::MAX)
        );
    }
}
