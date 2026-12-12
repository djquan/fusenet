use std::borrow::Cow;

use quick_xml::XmlVersion;
use quick_xml::escape::resolve_predefined_entity;
use quick_xml::events::{BytesRef, BytesStart, Event};
use quick_xml::reader::Reader;

use crate::error::ParseError;
use crate::model::{
    InvalidSegment, MAX_SEGMENT_BYTES, MessageId, Meta, Nzb, NzbFile, Segment, SegmentNumber,
    Warning,
};
use crate::name::{classify, guess_name, segment_total};

const GZIP_MAGIC: [u8; 2] = [0x1f, 0x8b];
const UTF8_BOM: [u8; 3] = [0xef, 0xbb, 0xbf];

/// UTF-8 where the bytes are, and Latin-1 for each byte that is not: a Latin-1 title under a
/// UTF-8 prolog, as older posts carry, reads as it was meant.
fn utf8_or_latin1(body: &[u8]) -> String {
    let mut text = String::with_capacity(body.len());
    for chunk in body.utf8_chunks() {
        text.push_str(chunk.valid());
        text.extend(chunk.invalid().iter().map(|&b| char::from(b)));
    }
    text
}

/// Whether the document starts with a prolog whose `encoding` is UTF-8.
fn declares_utf8(body: &[u8]) -> bool {
    let Some(prolog) = body.strip_prefix(b"<?xml") else {
        return false;
    };
    let end = prolog
        .windows(2)
        .position(|pair| pair == b"?>")
        .unwrap_or(prolog.len());
    let prolog = &prolog[..end];
    let Some(at) = prolog
        .windows(b"encoding".len())
        .position(|word| word == b"encoding")
    else {
        return false;
    };
    let value = prolog[at + b"encoding".len()..]
        .iter()
        .copied()
        .skip_while(|b| b.is_ascii_whitespace() || *b == b'=')
        .skip_while(|b| matches!(b, b'"' | b'\''))
        .take_while(|b| !matches!(b, b'"' | b'\''))
        .collect::<Vec<u8>>();
    value.eq_ignore_ascii_case(b"utf-8") || value.eq_ignore_ascii_case(b"utf8")
}

/// The size a segment gets when neither it nor any other segment of its file lists a valid one:
/// a typical article of about 700 KiB decoded, plus yEnc's overhead.
const TYPICAL_ARTICLE_BYTES: u64 = 750 * 1024;

/// Parses the bytes of an NZB.
///
/// Namespace, DOCTYPE, prolog, unknown elements and unknown attributes are ignored. Text must be
/// UTF-8 or, if the input is not valid UTF-8, it is read as Latin-1, unless its byte order mark or
/// its prolog says it is UTF-8: then only each byte that is not reads as Latin-1. Only the five
/// predefined XML entities and numeric references are known; a DTD can neither define nor expand
/// entities.
///
/// Memory use is proportional to the input length.
pub fn parse(input: &[u8]) -> Result<Nzb, ParseError> {
    if input.starts_with(&GZIP_MAGIC) {
        return Err(ParseError::Gzip);
    }
    let body = input.strip_prefix(&UTF8_BOM).unwrap_or(input);
    let bom_len = (input.len() - body.len()) as u64;
    let text = match std::str::from_utf8(body) {
        Ok(text) => Cow::Borrowed(text),
        Err(_) if bom_len > 0 || declares_utf8(body) => Cow::Owned(utf8_or_latin1(body)),
        Err(_) => Cow::Owned(body.iter().map(|&b| char::from(b)).collect()),
    };
    let mut reader = Reader::from_str(&text);
    let mut builder = Builder::new(input.len());
    loop {
        let step = match reader.read_event() {
            Ok(event) => builder.event(event),
            Err(err) => Err(Fault::Xml(err.to_string())),
        };
        match step {
            Ok(Flow::Continue) => {}
            Ok(Flow::Done) => return builder.finish(),
            Err(Fault::NotNzb) => return Err(ParseError::NotNzb),
            Err(Fault::Xml(message)) => {
                return Err(ParseError::Xml {
                    position: reader.buffer_position().saturating_add(bom_len),
                    message,
                });
            }
        }
    }
}

enum Flow {
    Continue,
    Done,
}

enum Fault {
    NotNzb,
    Xml(String),
}

impl Fault {
    fn xml(message: &str) -> Self {
        Self::Xml(message.to_owned())
    }
}

/// Where the parser is, by element. An element is only recognised under its expected parent, so a
/// stray `<segment>` outside `<segments>` is as ignorable as any unknown element.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Ctx {
    Nzb,
    Head,
    Meta,
    File,
    Groups,
    Group,
    Segments,
    Segment,
    Other,
}

impl Ctx {
    fn collects_text(self) -> bool {
        matches!(self, Self::Meta | Self::Group | Self::Segment)
    }
}

struct Builder {
    stack: Vec<Ctx>,
    /// Text of the innermost `<meta>`, `<group>` or `<segment>`.
    text: String,
    meta: Meta,
    meta_type: Option<String>,
    files: Vec<NzbFile>,
    warnings: Vec<Warning>,
    files_seen: usize,
    file: Option<FileInProgress>,
    segment: Option<SegmentAttrs>,
    /// How many gap entries the rest of the document may still create.
    gap_budget: u64,
}

struct FileInProgress {
    index: usize,
    subject: String,
    poster: String,
    date: Option<i64>,
    groups: Vec<String>,
    segments: Vec<Listed>,
}

/// A segment as the document lists it, before its file is complete.
struct Listed {
    number: SegmentNumber,
    /// `None` when the `bytes` attribute is broken or absurd; the file's other segments
    /// estimate it.
    bytes: Option<u64>,
    message_id: MessageId,
}

struct SegmentAttrs {
    number: Option<SegmentNumber>,
    bytes: Option<u64>,
}

impl Builder {
    fn new(input_len: usize) -> Self {
        Self {
            stack: Vec::new(),
            text: String::new(),
            meta: Meta::default(),
            meta_type: None,
            files: Vec::new(),
            warnings: Vec::new(),
            files_seen: 0,
            file: None,
            segment: None,
            gap_budget: u64::try_from(input_len).unwrap_or(u64::MAX),
        }
    }

    fn event(&mut self, event: Event<'_>) -> Result<Flow, Fault> {
        match event {
            Event::Start(start) => self.start(&start)?,
            Event::Empty(start) => {
                self.start(&start)?;
                return self.end();
            }
            Event::End(_) => return self.end(),
            Event::Text(text) => self.text(&text)?,
            Event::CData(data) => self.text(&data.into_inner())?,
            Event::GeneralRef(reference) => self.reference(&reference)?,
            Event::Eof => {
                return Err(Fault::xml(if self.stack.is_empty() {
                    "no root element"
                } else {
                    "unexpected end of document"
                }));
            }
            Event::Comment(_) | Event::Decl(_) | Event::PI(_) | Event::DocType(_) => {}
        }
        Ok(Flow::Continue)
    }

    fn start(&mut self, start: &BytesStart<'_>) -> Result<(), Fault> {
        let name = start.local_name();
        let ctx = match (self.stack.last(), name.as_ref()) {
            (None, "nzb") => Ctx::Nzb,
            (None, _) => return Err(Fault::NotNzb),
            (Some(Ctx::Nzb), "head") => Ctx::Head,
            (Some(Ctx::Nzb), "file") => Ctx::File,
            (Some(Ctx::Head), "meta") => Ctx::Meta,
            (Some(Ctx::File), "groups") => Ctx::Groups,
            (Some(Ctx::File), "segments") => Ctx::Segments,
            (Some(Ctx::Groups), "group") => Ctx::Group,
            (Some(Ctx::Segments), "segment") => Ctx::Segment,
            _ => Ctx::Other,
        };
        self.stack.push(ctx);
        match ctx {
            Ctx::Meta => {
                let [kind] = attributes(start, ["type"])?;
                self.meta_type = kind.map(Cow::into_owned);
                self.text.clear();
            }
            Ctx::File => {
                let [subject, poster, date] = attributes(start, ["subject", "poster", "date"])?;
                self.file = Some(FileInProgress {
                    index: self.files_seen,
                    subject: subject.map(Cow::into_owned).unwrap_or_default(),
                    poster: poster.map(Cow::into_owned).unwrap_or_default(),
                    date: date.and_then(|d| d.trim().parse().ok()),
                    groups: Vec::new(),
                    segments: Vec::new(),
                });
                self.files_seen += 1;
            }
            Ctx::Group => self.text.clear(),
            Ctx::Segment => {
                let [number, bytes] = attributes(start, ["number", "bytes"])?;
                self.segment = Some(SegmentAttrs {
                    number: number.and_then(|n| SegmentNumber::new(n.trim().parse().ok()?)),
                    bytes: bytes
                        .and_then(|b| b.trim().parse().ok())
                        .filter(|bytes| (1..=MAX_SEGMENT_BYTES).contains(bytes)),
                });
                self.text.clear();
            }
            Ctx::Nzb | Ctx::Head | Ctx::Groups | Ctx::Segments | Ctx::Other => {}
        }
        Ok(())
    }

    fn end(&mut self) -> Result<Flow, Fault> {
        let Some(ctx) = self.stack.pop() else {
            return Err(Fault::xml("unmatched end tag"));
        };
        match ctx {
            Ctx::Meta => self.finish_meta(),
            Ctx::Group => {
                let group = self.text.trim();
                if let (Some(file), false) = (self.file.as_mut(), group.is_empty()) {
                    file.groups.push(group.to_owned());
                }
            }
            Ctx::Segment => self.finish_segment(),
            Ctx::File => self.finish_file(),
            Ctx::Nzb => return Ok(Flow::Done),
            Ctx::Head | Ctx::Groups | Ctx::Segments | Ctx::Other => {}
        }
        Ok(Flow::Continue)
    }

    fn text(&mut self, text: &str) -> Result<(), Fault> {
        match self.stack.last() {
            Some(ctx) if ctx.collects_text() => self.text.push_str(text),
            None if !text.trim().is_empty() => {
                return Err(Fault::xml("text outside the root element"));
            }
            _ => {}
        }
        Ok(())
    }

    fn reference(&mut self, reference: &BytesRef<'_>) -> Result<(), Fault> {
        let resolved = reference
            .resolve_char_ref()
            .map_err(|err| Fault::Xml(err.to_string()))?;
        let mut buf = [0; 4];
        let resolved = match resolved {
            Some(ch) => ch.encode_utf8(&mut buf),
            None => resolve_predefined_entity(reference)
                .ok_or_else(|| Fault::Xml(format!("unrecognized entity &{};", &**reference)))?,
        };
        self.text(resolved)
    }

    fn finish_meta(&mut self) {
        let value = self.text.trim();
        let Some(kind) = self.meta_type.take() else {
            return;
        };
        if value.is_empty() {
            return;
        }
        let value = value.to_owned();
        match kind.as_str() {
            "title" => {
                self.meta.title.get_or_insert(value);
            }
            "category" => {
                self.meta.category.get_or_insert(value);
            }
            "password" => self.meta.passwords.push(value),
            "tag" => self.meta.tags.push(value),
            _ => self.meta.other.push((kind, value)),
        }
    }

    /// A segment without a valid number or message-id is dropped with one warning, the first
    /// reason that applies. A broken `bytes` alone does not drop it, see [`Builder::finish_file`].
    fn finish_segment(&mut self) {
        let (Some(attrs), Some(file)) = (self.segment.take(), self.file.as_mut()) else {
            return;
        };
        let reason = match (attrs.number, MessageId::parse(&self.text)) {
            (Some(number), Some(message_id)) => {
                file.segments.push(Listed {
                    number,
                    bytes: attrs.bytes,
                    message_id,
                });
                return;
            }
            (None, _) => InvalidSegment::Number,
            (_, None) => InvalidSegment::MessageId,
        };
        self.warnings.push(Warning::InvalidSegment {
            file: file.index,
            reason,
        });
    }

    fn finish_file(&mut self) {
        let Some(file) = self.file.take() else {
            return;
        };
        let file_index = file.index;
        let mut candidates = file.segments;
        candidates.sort_by_key(|segment| segment.number);

        let mut kept: Vec<Listed> = Vec::with_capacity(candidates.len());
        let mut gaps = Vec::new();
        let mut previous = 0u32;
        for segment in candidates {
            let number = segment.number.get();
            if number == previous {
                self.warnings.push(Warning::DuplicateSegment {
                    file: file_index,
                    number: segment.number,
                });
                continue;
            }
            let missing = u64::from(number.saturating_sub(previous).saturating_sub(1));
            if missing > self.gap_budget {
                self.warnings.push(Warning::InvalidSegment {
                    file: file_index,
                    reason: InvalidSegment::NumberOutOfRange,
                });
                continue;
            }
            self.gap_budget = self.gap_budget.saturating_sub(missing);
            gaps.extend((previous.saturating_add(1)..number).filter_map(SegmentNumber::new));
            previous = number;
            kept.push(segment);
        }

        if kept.is_empty() {
            self.warnings
                .push(Warning::FileWithoutSegments { file: file_index });
            return;
        }

        if let Some(total) = segment_total(&file.subject) {
            let missing = u64::from(total.saturating_sub(previous));
            if missing <= self.gap_budget {
                self.gap_budget = self.gap_budget.saturating_sub(missing);
                gaps.extend((previous.saturating_add(1)..=total).filter_map(SegmentNumber::new));
            }
        }

        let mut listed: Vec<u64> = kept.iter().filter_map(|segment| segment.bytes).collect();
        let estimate = upper_median(&mut listed).unwrap_or(TYPICAL_ARTICLE_BYTES);
        let segments = kept
            .into_iter()
            .map(|segment| {
                let bytes = segment.bytes.unwrap_or_else(|| {
                    self.warnings.push(Warning::EstimatedBytes {
                        file: file_index,
                        number: segment.number,
                    });
                    estimate
                });
                Segment {
                    number: segment.number,
                    bytes,
                    bytes_estimated: segment.bytes.is_none(),
                    message_id: segment.message_id,
                }
            })
            .collect();

        let name_guess = guess_name(&file.subject);
        self.files.push(NzbFile {
            kind: classify(name_guess.as_deref()),
            name_guess,
            subject: file.subject,
            poster: file.poster,
            date: file.date,
            groups: file.groups,
            segments,
            gaps,
        });
    }

    fn finish(self) -> Result<Nzb, ParseError> {
        if self.files.is_empty() {
            return Err(ParseError::NoFiles);
        }
        Ok(Nzb {
            meta: self.meta,
            files: self.files,
            warnings: self.warnings,
        })
    }
}

/// The middle value, or the larger of the middle two. A post's articles are one size but the
/// last, so this is that size; unlike the largest, one absurd value cannot inflate it.
fn upper_median(values: &mut [u64]) -> Option<u64> {
    let middle = values.len() / 2;
    (!values.is_empty()).then(|| *values.select_nth_unstable(middle).1)
}

/// Reads the named attributes in one pass; the first of a repeated attribute wins.
///
/// Attribute names are matched as written, so `xml:lang` never counts as `lang`. The repeat check
/// quick-xml offers compares every pair of attributes, so it is off to keep the cost linear.
fn attributes<'a, const N: usize>(
    start: &'a BytesStart<'_>,
    names: [&str; N],
) -> Result<[Option<Cow<'a, str>>; N], Fault> {
    let mut found: [Option<Cow<'a, str>>; N] = std::array::from_fn(|_| None);
    let mut attrs = start.attributes();
    attrs.with_checks(false);
    for attr in attrs {
        let attr = attr.map_err(|err| Fault::Xml(err.to_string()))?;
        let Some(slot) = names
            .iter()
            .position(|name| *name == attr.key.as_ref())
            .and_then(|i| found.get_mut(i))
        else {
            continue;
        };
        if slot.is_none() {
            let value = attr
                .normalized_value(XmlVersion::Implicit1_0)
                .map_err(|err| Fault::Xml(err.to_string()))?;
            *slot = Some(value);
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nzb_with_files(files: usize, segment_numbers: &[u32]) -> Vec<u8> {
        let mut doc = String::from("<nzb>");
        for _ in 0..files {
            doc.push_str(r#"<file subject="s"><segments>"#);
            for number in segment_numbers {
                doc.push_str(&format!(
                    r#"<segment bytes="1" number="{number}">id@x</segment>"#
                ));
            }
            doc.push_str("</segments></file>");
        }
        doc.push_str("</nzb>");
        doc.into_bytes()
    }

    /// One file whose segments carry the given `bytes` attributes, numbered from 1; `None`
    /// leaves the attribute out.
    fn nzb_with_sizes(sizes: &[Option<&str>]) -> Nzb {
        let mut doc = String::from(r#"<nzb><file subject="s"><segments>"#);
        for (index, size) in sizes.iter().enumerate() {
            let number = index + 1;
            let bytes = size.map_or_else(String::new, |size| format!(r#"bytes="{size}" "#));
            doc.push_str(&format!(
                r#"<segment {bytes}number="{number}">id{number}@x</segment>"#
            ));
        }
        doc.push_str("</segments></file></nzb>");
        parse(doc.as_bytes()).unwrap()
    }

    fn sizes(nzb: &Nzb) -> Vec<u64> {
        nzb.files[0].segments.iter().map(|s| s.bytes).collect()
    }

    fn estimated(numbers: &[u32]) -> Vec<Warning> {
        numbers
            .iter()
            .map(|&n| Warning::EstimatedBytes {
                file: 0,
                number: SegmentNumber::new(n).unwrap(),
            })
            .collect()
    }

    #[test]
    fn every_broken_size_keeps_its_segment_with_the_files_typical_size() {
        let broken = [
            ("missing", None),
            ("empty", Some("")),
            ("not a decimal", Some("12x")),
            ("hexadecimal", Some("0x10")),
            ("zero", Some("0")),
            ("padded zero", Some(" 0 ")),
            ("overflow", Some("18446744073709551616")),
            ("a petabyte", Some("1000000000000000")),
            ("one past the largest", Some("33554433")),
            ("the largest u64", Some("18446744073709551615")),
            ("negative", Some("-5")),
            ("whitespace only", Some(" \t ")),
            ("fraction", Some("1.5")),
        ];
        for (case, size) in broken {
            let nzb = nzb_with_sizes(&[Some("700"), size, Some("700"), Some("300")]);
            assert_eq!(sizes(&nzb), [700, 700, 700, 300], "{case}");
            assert_eq!(nzb.files[0].gaps, [], "{case}");
            assert_eq!(nzb.warnings, estimated(&[2]), "{case}");
            assert!(nzb.files[0].size_estimated(), "{case}");
            let marked: Vec<bool> = nzb.files[0]
                .segments
                .iter()
                .map(|segment| segment.bytes_estimated)
                .collect();
            assert_eq!(marked, [false, true, false, false], "{case}");
        }
    }

    #[test]
    fn a_file_lists_every_article_only_when_its_segments_reach_the_subjects_total() {
        let file = |subject: &str, numbers: &[u32]| {
            let mut doc = format!(r#"<nzb><file subject="{subject}"><segments>"#);
            for number in numbers {
                doc.push_str(&format!(
                    r#"<segment bytes="1" number="{number}">id{number}@x</segment>"#
                ));
            }
            doc.push_str("</segments></file></nzb>");
            parse(doc.as_bytes()).unwrap().files.remove(0)
        };
        assert!(file("a.bin yEnc (1/3)", &[1, 2, 3]).lists_every_article());
        assert!(file("a.bin yEnc (1/1)", &[1]).lists_every_article());
        for (case, subject, numbers) in [
            ("no total", "a.bin yEnc", &[1, 2, 3][..]),
            ("the last articles unlisted", "a.bin yEnc (1/4)", &[1, 2, 3]),
            (
                "an article in between unlisted",
                "a.bin yEnc (1/3)",
                &[1, 3],
            ),
            ("listed past the total", "a.bin yEnc (1/2)", &[1, 2, 3]),
            (
                "a total past what the document can list",
                "a (1/4000000000)",
                &[1],
            ),
        ] {
            assert!(!file(subject, numbers).lists_every_article(), "{case}");
        }
    }

    #[test]
    fn valid_sizes_are_trimmed_and_taken_as_listed() {
        let nzb = nzb_with_sizes(&[Some(" 42 "), Some("33554432"), Some("1")]);
        assert_eq!(sizes(&nzb), [42, MAX_SEGMENT_BYTES, 1]);
        assert_eq!(nzb.warnings, []);
        assert!(!nzb.files[0].size_estimated());
    }

    #[test]
    fn a_file_without_one_valid_size_gets_a_typical_article_size() {
        let nzb = nzb_with_sizes(&[None, Some("x"), Some("0")]);
        assert_eq!(sizes(&nzb), [TYPICAL_ARTICLE_BYTES; 3]);
        assert_eq!(nzb.warnings, estimated(&[1, 2, 3]));
    }

    #[test]
    fn one_large_size_does_not_become_the_estimate() {
        let nzb = nzb_with_sizes(&[Some("700"), Some("30000000"), Some("700"), None]);
        assert_eq!(sizes(&nzb), [700, 30_000_000, 700, 700]);
    }

    #[test]
    fn the_estimate_leans_to_the_larger_of_the_two_middle_sizes() {
        let nzb = nzb_with_sizes(&[Some("300"), Some("700"), None]);
        assert_eq!(sizes(&nzb), [300, 700, 700]);
    }

    #[test]
    fn another_files_sizes_do_not_inform_the_estimate() {
        let doc = concat!(
            r#"<nzb><file subject="a"><segments><segment bytes="500" number="1">a@x</segment>"#,
            r#"</segments></file><file subject="b"><segments><segment number="1">b@x</segment>"#,
            "</segments></file></nzb>",
        );
        let nzb = parse(doc.as_bytes()).unwrap();
        assert_eq!(nzb.files[1].segments[0].bytes, TYPICAL_ARTICLE_BYTES);
        assert_eq!(
            nzb.warnings,
            [Warning::EstimatedBytes {
                file: 1,
                number: SegmentNumber::new(1).unwrap()
            }]
        );
    }

    #[test]
    fn a_segment_dropped_for_another_reason_is_not_also_estimated() {
        let doc = concat!(
            r#"<nzb><file subject="s"><segments>"#,
            r#"<segment bytes="700" number="1">first@x</segment>"#,
            r#"<segment number="1">duplicate@x</segment>"#,
            r#"<segment number="2">bad id@x</segment>"#,
            r#"<segment number="x">nonumber@x</segment>"#,
            "</segments></file></nzb>",
        );
        let nzb = parse(doc.as_bytes()).unwrap();
        assert_eq!(sizes(&nzb), [700]);
        assert_eq!(
            nzb.warnings,
            [
                Warning::InvalidSegment {
                    file: 0,
                    reason: InvalidSegment::MessageId
                },
                Warning::InvalidSegment {
                    file: 0,
                    reason: InvalidSegment::Number
                },
                Warning::DuplicateSegment {
                    file: 0,
                    number: SegmentNumber::new(1).unwrap()
                },
            ]
        );
    }

    #[test]
    fn a_duplicate_number_keeps_the_first_listing_even_when_its_size_is_broken() {
        let doc = concat!(
            r#"<nzb><file subject="s"><segments>"#,
            r#"<segment number="1">first@x</segment>"#,
            r#"<segment bytes="700" number="1">second@x</segment>"#,
            "</segments></file></nzb>",
        );
        let nzb = parse(doc.as_bytes()).unwrap();
        let file = &nzb.files[0];
        assert_eq!(file.segments.len(), 1);
        assert_eq!(file.segments[0].message_id.as_str(), "first@x");
        assert_eq!(file.segments[0].bytes, TYPICAL_ARTICLE_BYTES);
    }

    #[test]
    fn gaps_across_all_files_stay_within_the_input_length() {
        let doc = nzb_with_files(2000, &[1, 5000]);
        let nzb = parse(&doc).unwrap();
        let gaps: usize = nzb.files.iter().map(|f| f.gaps.len()).sum();
        assert!(gaps <= doc.len(), "{gaps} gaps from {} bytes", doc.len());
        assert!(gaps > 0 && nzb.files.len() == 2000);
        assert!(nzb.warnings.contains(&Warning::InvalidSegment {
            file: 1999,
            reason: InvalidSegment::NumberOutOfRange,
        }));
    }

    #[test]
    fn modest_gaps_are_always_listed() {
        let numbers: Vec<u32> = (1..=60).chain([200]).collect();
        let nzb = parse(&nzb_with_files(1, &numbers)).unwrap();
        assert_eq!(nzb.files[0].gaps.len(), 139);
        assert_eq!(nzb.warnings, []);
    }

    #[test]
    fn input_length_alone_decides_the_gap_budget() {
        let doc = nzb_with_files(1, &[1, 1000]);
        assert!(doc.len() < 1000);
        let nzb = parse(&doc).unwrap();
        assert_eq!(nzb.files[0].gaps.len(), 0);
        assert_eq!(nzb.files[0].segments.len(), 1);
    }

    #[test]
    fn gzip_is_detected_before_anything_else() {
        assert_eq!(parse(&[0x1f, 0x8b]), Err(ParseError::Gzip));
        assert_eq!(
            parse(&[0x1f]),
            Err(ParseError::Xml {
                position: 1,
                message: "text outside the root element".to_owned()
            })
        );
    }

    #[test]
    fn latin1_fallback_applies_to_the_whole_document() {
        let mut doc = b"<nzb><head><meta type=\"title\">caf".to_vec();
        doc.push(0xe9);
        doc.extend_from_slice(b"</meta></head><file subject=\"s\"><segments><segment bytes=\"1\" number=\"1\">id@x</segment></segments></file></nzb>");
        let nzb = parse(&doc).unwrap();
        assert_eq!(nzb.meta.title.as_deref(), Some("café"));
    }

    #[test]
    fn a_document_that_says_it_is_utf8_reads_a_byte_that_is_not_as_latin1() {
        for prolog in [
            &b"<?xml version=\"1.0\" encoding=\"utf-8\"?>"[..],
            &UTF8_BOM,
        ] {
            let mut doc = prolog.to_vec();
            doc.extend_from_slice(
                "<nzb><head><meta type=\"title\">Pokémon</meta><meta type=\"tag\">Am".as_bytes(),
            );
            doc.push(0xe9);
            doc.extend_from_slice(b"lie</meta></head><file subject=\"s\"><segments><segment bytes=\"1\" number=\"1\">id@x</segment></segments></file></nzb>");
            let nzb = parse(&doc).unwrap();
            assert_eq!(nzb.meta.title.as_deref(), Some("Pokémon"));
            assert_eq!(nzb.meta.tags, ["Amélie"]);
        }
    }

    #[test]
    fn utf8_multibyte_text_is_not_mistaken_for_latin1() {
        let doc = "<nzb><head><meta type=\"title\">café</meta></head><file subject=\"s\"><segments><segment bytes=\"1\" number=\"1\">id@x</segment></segments></file></nzb>";
        let nzb = parse(doc.as_bytes()).unwrap();
        assert_eq!(nzb.meta.title.as_deref(), Some("café"));
    }
}
