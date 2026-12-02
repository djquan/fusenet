use std::borrow::Cow;

use quick_xml::XmlVersion;
use quick_xml::escape::resolve_predefined_entity;
use quick_xml::events::{BytesRef, BytesStart, Event};
use quick_xml::reader::Reader;

use crate::error::ParseError;
use crate::model::{
    InvalidSegment, MessageId, Meta, Nzb, NzbFile, Segment, SegmentNumber, Warning,
};
use crate::name::{classify, guess_name, segment_total};

const GZIP_MAGIC: [u8; 2] = [0x1f, 0x8b];
const UTF8_BOM: [u8; 3] = [0xef, 0xbb, 0xbf];

/// Parses the bytes of an NZB.
///
/// Namespace, DOCTYPE, prolog, unknown elements and unknown attributes are ignored. Text must be
/// UTF-8 or, if the input is not valid UTF-8, it is read as Latin-1. Only the five predefined XML
/// entities and numeric references are known; a DTD can neither define nor expand entities.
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
    segments: Vec<Segment>,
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
                        .filter(|&bytes| bytes > 0),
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

    /// A segment that fails validation is dropped with one warning, the first reason that applies.
    fn finish_segment(&mut self) {
        let (Some(attrs), Some(file)) = (self.segment.take(), self.file.as_mut()) else {
            return;
        };
        let reason = match (attrs.number, attrs.bytes, MessageId::parse(&self.text)) {
            (Some(number), Some(bytes), Some(message_id)) => {
                file.segments.push(Segment {
                    number,
                    bytes,
                    message_id,
                });
                return;
            }
            (None, ..) => InvalidSegment::Number,
            (_, None, _) => InvalidSegment::Bytes,
            (.., None) => InvalidSegment::MessageId,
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

        let mut segments: Vec<Segment> = Vec::with_capacity(candidates.len());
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
            segments.push(segment);
        }

        if segments.is_empty() {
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
    fn utf8_multibyte_text_is_not_mistaken_for_latin1() {
        let doc = "<nzb><head><meta type=\"title\">café</meta></head><file subject=\"s\"><segments><segment bytes=\"1\" number=\"1\">id@x</segment></segments></file></nzb>";
        let nzb = parse(doc.as_bytes()).unwrap();
        assert_eq!(nzb.meta.title.as_deref(), Some("café"));
    }
}
