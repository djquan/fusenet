//! `output=xml`: the JSON an answer is built as, written as the XML SABnzbd 4.5.4 writes
//! (`api.py`, `report` and `XmlOutputFactory`), by one pass that knows no mode.
//!
//! ```text
//!   {"queue":{"version":"4.5.0","slots":[{"index":0}],"paused":false}}
//!
//!   <?xml version="1.0" encoding="UTF-8" ?>
//!   <queue><version>4.5.0</version>
//!   <slots><slot><index>0</index>
//!   </slot>
//!   </slots>
//!   <paused>False</paused>
//!   </queue>
//!
//! ```
//!
//! An element is `<name>`, what is in it and `</name>` with a line feed. An object's members are
//! its children, in the order of the document, and a list's items are children named from the
//! list's own name: `plural_to_single` of 4.5.4 for the seven names it knows (`categories` is
//! `category`), else `slot` for an object, `list` for a list and `item` for the rest. A bool is
//! `True` or `False`, a null is empty, except in a list, where Python writes `str(None)`.
//!
//! The root is what `report` makes of it. An object with one member is `report(keyword=<member>)`,
//! so its element is the root. Any other value is `report(keyword="")`, the content of `<result>`.
//! So is `{"status":<bool>}`, which is `report()` and `rename`, though not `change_cat`,
//! `change_opts` and `change_script`, which report `status` as a keyword: `status_is_element`
//! says the answer is one of those.
//!
//! Where this differs from 4.5.4, it differs to be well formed. Text is escaped as 4.5.4 escapes
//! it (`&`, `<`, `>`) and a carriage return is written as a character reference, so a parser does
//! not read it as a line feed. A character XML 1.0 forbids becomes U+FFFD. A key that is not an
//! XML name, which 4.5.4 writes as it is and so writes a document no parser takes, becomes one:
//! each character a name cannot hold, and the colon, is `_`; a name that cannot start with its
//! first character gets a `_` before it; and no key at all is `_`.
//!
//! The JSON is read once with serde's visitors and written as it is read, so what the writer holds
//! besides its output is the depth of the document, which `serde_json` caps.

use std::io::Write;
use std::ops::Range;

use serde::de::{DeserializeSeed, Deserializer as _, MapAccess, SeqAccess, Visitor};

const PROLOG: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" ?>\n";

/// The XML of `json`, which must be one JSON document: the prolog, the root and a line feed.
/// `status_is_element` is for an answer of 4.5.4's `report(keyword="status", ...)`.
pub fn from_json(json: &[u8], status_is_element: bool) -> Result<Vec<u8>, serde_json::Error> {
    let mut out = Vec::with_capacity(PROLOG.len() + json.len() + json.len() / 2);
    out.extend_from_slice(PROLOG.as_bytes());
    let mut input = serde_json::Deserializer::from_slice(json);
    if json.iter().find(|byte| !byte.is_ascii_whitespace()) == Some(&b'{') {
        let root = Root {
            out: &mut out,
            status_is_element,
        };
        (&mut input).deserialize_map(root)?;
    } else {
        Element {
            out: &mut out,
            name: Name::Pending(Some("result")),
        }
        .deserialize(&mut input)?;
    }
    input.end()?;
    out.push(b'\n');
    Ok(out)
}

/// Where an element's name is. It is written when the element opens, and written again, from
/// where it is, when it closes.
enum Name {
    /// The name is in the output already, at this range, because the key it came from was read
    /// before its value.
    Written(Range<usize>),
    /// The name is not written yet: the one it is given, or the one its kind has by default.
    Pending(Option<&'static str>),
}

/// What an element was, which only the top of a document needs to know.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Written {
    Bool,
    Other,
}

/// A value, written as an element.
struct Element<'a> {
    out: &'a mut Vec<u8>,
    name: Name,
}

impl<'de> DeserializeSeed<'de> for Element<'_> {
    type Value = Written;

    fn deserialize<D: serde::Deserializer<'de>>(self, input: D) -> Result<Written, D::Error> {
        input.deserialize_any(self)
    }
}

impl Element<'_> {
    /// Opens the element, with the name `default` if it has none, and says where the name is.
    fn open(&mut self, default: &'static str) -> Range<usize> {
        match &self.name {
            Name::Written(range) => range.clone(),
            Name::Pending(given) => open(self.out, given.unwrap_or(default)),
        }
    }

    /// An element whose content is `text`.
    fn leaf(mut self, written: Written, text: impl FnOnce(&mut Vec<u8>)) -> Written {
        let name = self.open("item");
        text(self.out);
        close(self.out, name);
        written
    }
}

impl<'de> Visitor<'de> for Element<'_> {
    type Value = Written;

    fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("any JSON value")
    }

    fn visit_bool<E>(self, value: bool) -> Result<Written, E> {
        let text: &[u8] = if value { b"True" } else { b"False" };
        Ok(self.leaf(Written::Bool, |out| out.extend_from_slice(text)))
    }

    fn visit_i64<E>(self, value: i64) -> Result<Written, E> {
        Ok(self.leaf(Written::Other, |out| {
            let _ = write!(out, "{value}");
        }))
    }

    fn visit_u64<E>(self, value: u64) -> Result<Written, E> {
        Ok(self.leaf(Written::Other, |out| {
            let _ = write!(out, "{value}");
        }))
    }

    fn visit_f64<E>(self, value: f64) -> Result<Written, E> {
        Ok(self.leaf(Written::Other, |out| {
            out.extend_from_slice(python_float(value).as_bytes());
        }))
    }

    fn visit_str<E>(self, value: &str) -> Result<Written, E> {
        Ok(self.leaf(Written::Other, |out| escape(out, value)))
    }

    /// A null is empty as a member and `None` as an item of a list, as Python's `str` has it.
    fn visit_unit<E>(self) -> Result<Written, E> {
        let in_list = matches!(self.name, Name::Pending(_));
        Ok(self.leaf(Written::Other, |out| {
            if in_list {
                out.extend_from_slice(b"None");
            }
        }))
    }

    fn visit_seq<A: SeqAccess<'de>>(mut self, mut seq: A) -> Result<Written, A::Error> {
        let name = self.open("list");
        let item = singular(&self.out[name.clone()]);
        while seq
            .next_element_seed(Element {
                out: &mut *self.out,
                name: Name::Pending(item),
            })?
            .is_some()
        {}
        close(self.out, name);
        Ok(Written::Other)
    }

    fn visit_map<A: MapAccess<'de>>(mut self, map: A) -> Result<Written, A::Error> {
        let name = self.open("slot");
        members(self.out, map)?;
        close(self.out, name);
        Ok(Written::Other)
    }
}

/// An object's key, written as the open tag of the element its value will be.
struct Key<'a> {
    out: &'a mut Vec<u8>,
}

impl<'de> DeserializeSeed<'de> for Key<'_> {
    type Value = Range<usize>;

    fn deserialize<D: serde::Deserializer<'de>>(self, input: D) -> Result<Range<usize>, D::Error> {
        input.deserialize_str(self)
    }
}

impl Visitor<'_> for Key<'_> {
    type Value = Range<usize>;

    fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("a string")
    }

    fn visit_str<E>(self, key: &str) -> Result<Range<usize>, E> {
        Ok(open(self.out, key))
    }
}

/// What the members of an object came to.
#[derive(Default)]
struct Members {
    count: usize,
    /// The name and the kind of the last one.
    last: Option<(Range<usize>, Written)>,
}

fn members<'de, A: MapAccess<'de>>(out: &mut Vec<u8>, mut map: A) -> Result<Members, A::Error> {
    let mut members = Members::default();
    while let Some(name) = map.next_key_seed(Key { out: &mut *out })? {
        let written = map.next_value_seed(Element {
            out: &mut *out,
            name: Name::Written(name.clone()),
        })?;
        members.count += 1;
        members.last = Some((name, written));
    }
    Ok(members)
}

/// The top of a document that is an object.
struct Root<'a> {
    out: &'a mut Vec<u8>,
    status_is_element: bool,
}

impl<'de> Visitor<'de> for Root<'_> {
    type Value = ();

    fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("a JSON object")
    }

    fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<(), A::Error> {
        let start = self.out.len();
        let found = members(self.out, map)?;
        let names_itself = match &found.last {
            Some((name, written)) if found.count == 1 => {
                self.status_is_element
                    || !(*written == Written::Bool && &self.out[name.clone()] == b"status")
            }
            _ => false,
        };
        if !names_itself {
            const OPEN: &[u8] = b"<result>";
            self.out.extend_from_slice(OPEN);
            self.out[start..].rotate_right(OPEN.len());
            self.out.extend_from_slice(b"</result>\n");
        }
        Ok(())
    }
}

/// `plural_to_single` of 4.5.4, without its default.
fn singular(plural: &[u8]) -> Option<&'static str> {
    Some(match plural {
        b"categories" => "category",
        b"servers" => "server",
        b"rss" => "feed",
        b"scripts" => "script",
        b"warnings" => "warning",
        b"files" => "file",
        b"jobs" => "job",
        _ => return None,
    })
}

/// Writes `<name>` and says where the name is.
fn open(out: &mut Vec<u8>, name: &str) -> Range<usize> {
    out.push(b'<');
    let start = out.len();
    let mut first = true;
    for c in name.chars() {
        let c = if is_name_char(c) { c } else { '_' };
        if first && !is_name_start(c) {
            out.push(b'_');
        }
        first = false;
        push(out, c);
    }
    if first {
        out.push(b'_');
    }
    let name = start..out.len();
    out.push(b'>');
    name
}

/// Writes `</name>` and the line feed, for the name that is already in `out`.
fn close(out: &mut Vec<u8>, name: Range<usize>) {
    out.extend_from_slice(b"</");
    out.extend_from_within(name);
    out.extend_from_slice(b">\n");
}

fn push(out: &mut Vec<u8>, c: char) {
    out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
}

/// `NameStartChar` of XML 1.0 without the colon, which a parser that knows namespaces takes for the
/// end of a prefix.
fn is_name_start(c: char) -> bool {
    matches!(c,
        'A'..='Z' | '_' | 'a'..='z'
        | '\u{C0}'..='\u{D6}' | '\u{D8}'..='\u{F6}' | '\u{F8}'..='\u{2FF}'
        | '\u{370}'..='\u{37D}' | '\u{37F}'..='\u{1FFF}' | '\u{200C}'..='\u{200D}'
        | '\u{2070}'..='\u{218F}' | '\u{2C00}'..='\u{2FEF}' | '\u{3001}'..='\u{D7FF}'
        | '\u{F900}'..='\u{FDCF}' | '\u{FDF0}'..='\u{FFFD}' | '\u{10000}'..='\u{EFFFF}')
}

fn is_name_char(c: char) -> bool {
    is_name_start(c)
        || matches!(c, '-' | '.' | '0'..='9' | '\u{B7}' | '\u{300}'..='\u{36F}' | '\u{203F}'..='\u{2040}')
}

/// `Char` of XML 1.0: what a document may hold.
fn is_xml_char(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\r' | '\u{20}'..='\u{FFFD}' | '\u{10000}'..)
}

/// `xml_name` of 4.5.4 (`xml.sax.saxutils.escape`: `&`, `<` and `>`, and no quote), and the two
/// changes that keep a document well formed.
pub(in crate::http) fn escape(out: &mut Vec<u8>, text: &str) {
    let mut from = 0;
    for (at, c) in text.char_indices() {
        let written: &[u8] = match c {
            '&' => b"&amp;",
            '<' => b"&lt;",
            '>' => b"&gt;",
            '\r' => b"&#13;",
            c if !is_xml_char(c) => "\u{FFFD}".as_bytes(),
            _ => continue,
        };
        out.extend_from_slice(&text.as_bytes()[from..at]);
        out.extend_from_slice(written);
        from = at + c.len_utf8();
    }
    out.extend_from_slice(&text.as_bytes()[from..]);
}

/// Python's `str` of a float: Rust's `{:?}` is the shortest digits that read back, as Python's
/// is, and has the same range without an exponent, but writes `1e16` where Python writes `1e+16`
/// and `1e-7` where Python writes `1e-07`.
fn python_float(value: f64) -> String {
    let text = format!("{value:?}");
    match text.split_once('e') {
        Some((digits, exponent)) => {
            let exponent: i32 = exponent.parse().unwrap_or_default();
            let sign = if exponent < 0 { '-' } else { '+' };
            format!("{digits}e{sign}{:02}", exponent.abs())
        }
        None => text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_float_has_the_digits_and_the_exponent_python_writes() {
        for (value, text) in [
            (1.0, "1.0"),
            (0.1, "0.1"),
            (-2.5, "-2.5"),
            (100.0, "100.0"),
            (1e15, "1000000000000000.0"),
            (1e16, "1e+16"),
            (1.5e-7, "1.5e-07"),
            (0.0001, "0.0001"),
            (0.00001, "1e-05"),
            (1e100, "1e+100"),
            (1.2345678901234568e17, "1.2345678901234568e+17"),
            (-0.0, "-0.0"),
        ] {
            assert_eq!(python_float(value), text);
        }
    }

    #[test]
    fn a_name_is_written_once_and_closed_from_where_it_is() {
        let mut out = Vec::new();
        let name = open(&mut out, "a b");
        close(&mut out, name);
        assert_eq!(out, b"<a_b></a_b>\n");
    }
}
