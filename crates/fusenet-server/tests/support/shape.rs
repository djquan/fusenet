//! The response shape comparator: status code, `Content-Type`, and a type tree of the body.
//!
//! JSON bodies become a [`Shape`], the union type of the document: every key, each value's JSON
//! type, and for a list the union of its elements' shapes. Values are never compared. XML bodies
//! become an element-name tree, in which an element that is empty in the recording says nothing of
//! its children, as an empty list does in JSON. `text/html` and `text/plain` bodies compare exactly, because
//! clients match on them (Medusa looks for `API Key Required`). Every other body is not compared.

use std::collections::BTreeMap;
use std::fmt;

use serde_json::Value;

/// A recorded or live HTTP response, reduced to what the comparator reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    pub content_type: Option<String>,
    pub body: Vec<u8>,
    /// The body is a note about the body, not the body (`shutdown.body`): only the status and the
    /// content type are compared.
    pub body_not_recorded: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ParseError {
    StatusLine(String),
    Header(String),
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::StatusLine(l) => write!(f, "bad status line: {l:?}"),
            Self::Header(l) => write!(f, "bad header line: {l:?}"),
        }
    }
}

impl std::error::Error for ParseError {}

impl Response {
    /// Parses the text of a `<name>.response.txt` (status line and headers) and its body.
    pub fn from_head_and_body(head: &str, body: Vec<u8>) -> Result<Self, ParseError> {
        let mut lines = head.lines();
        let status_line = lines.next().unwrap_or_default();
        let mut parts = status_line.split_whitespace();
        let status = match (parts.next(), parts.next().map(str::parse::<u16>)) {
            (Some(v), Some(Ok(code))) if v.starts_with("HTTP/") => code,
            _ => return Err(ParseError::StatusLine(status_line.to_owned())),
        };
        let mut content_type = None;
        for line in lines {
            if line.trim().is_empty() {
                continue;
            }
            let (name, value) = line
                .split_once(':')
                .ok_or_else(|| ParseError::Header(line.to_owned()))?;
            if name.eq_ignore_ascii_case("content-type") {
                content_type = Some(value.trim().to_owned());
            }
        }
        Ok(Self {
            status,
            content_type,
            body,
            body_not_recorded: false,
        })
    }
}

/// `application/json;charset=UTF-8` and `application/json; charset=utf-8` are the same type.
pub fn normalize_content_type(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for (i, part) in value.split(';').enumerate() {
        if i > 0 {
            out.push(';');
        }
        let part = part.trim();
        match part.split_once('=') {
            Some((k, v)) => {
                out.push_str(&k.trim().to_ascii_lowercase());
                out.push('=');
                out.push_str(&v.trim().to_ascii_lowercase());
            }
            None => out.push_str(&part.to_ascii_lowercase()),
        }
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BodyClass {
    Json,
    Xml,
    Text,
    Opaque,
}

fn body_class(content_type: Option<&str>) -> BodyClass {
    let Some(ct) = content_type else {
        return BodyClass::Opaque;
    };
    let normalized = normalize_content_type(ct);
    let media = normalized.split(';').next().unwrap_or_default();
    match media {
        "application/json" => BodyClass::Json,
        "text/xml" | "application/xml" => BodyClass::Xml,
        "text/html" | "text/plain" => BodyClass::Text,
        _ => BodyClass::Opaque,
    }
}

const NULL: u8 = 1;
const BOOL: u8 = 2;
const NUMBER: u8 = 4;
const STRING: u8 = 8;
const ARRAY: u8 = 16;
const OBJECT: u8 = 32;
const KINDS: [u8; 6] = [NULL, BOOL, NUMBER, STRING, ARRAY, OBJECT];

fn kind_names(kinds: u8) -> String {
    if kinds == 0 {
        return "nothing".to_owned();
    }
    let names = ["null", "bool", "number", "string", "array", "object"];
    let mut out = Vec::new();
    for (bit, name) in KINDS.iter().zip(names) {
        if kinds & bit != 0 {
            out.push(name);
        }
    }
    out.join("|")
}

/// The union type of every value seen at one place in a JSON document.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Shape {
    kinds: u8,
    /// The union of the elements of every array merged into this shape. `kinds == 0` means no
    /// array merged here had an element.
    elements: Option<Box<Shape>>,
    members: BTreeMap<String, Shape>,
}

impl Shape {
    pub fn of(value: &Value) -> Self {
        let mut shape = Self::default();
        match value {
            Value::Null => shape.kinds = NULL,
            Value::Bool(_) => shape.kinds = BOOL,
            Value::Number(_) => shape.kinds = NUMBER,
            Value::String(_) => shape.kinds = STRING,
            Value::Array(items) => {
                shape.kinds = ARRAY;
                let mut union = Shape::default();
                for item in items {
                    union.merge(Shape::of(item));
                }
                shape.elements = Some(Box::new(union));
            }
            Value::Object(map) => {
                shape.kinds = OBJECT;
                for (k, v) in map {
                    shape.members.insert(k.clone(), Shape::of(v));
                }
            }
        }
        shape
    }

    fn merge(&mut self, other: Shape) {
        self.kinds |= other.kinds;
        if let Some(theirs) = other.elements {
            match &mut self.elements {
                Some(ours) => ours.merge(*theirs),
                None => self.elements = Some(theirs),
            }
        }
        for (k, v) in other.members {
            match self.members.get_mut(&k) {
                Some(ours) => ours.merge(v),
                None => {
                    self.members.insert(k, v);
                }
            }
        }
    }

    fn element_shape(&self) -> Option<&Shape> {
        self.elements.as_deref().filter(|e| e.kinds != 0)
    }
}

/// An element-name tree: each name, with the union of the children of every element of that name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct XmlShape {
    children: BTreeMap<String, XmlShape>,
}

impl XmlShape {
    fn merge(&mut self, other: XmlShape) {
        for (k, v) in other.children {
            match self.children.get_mut(&k) {
                Some(ours) => ours.merge(v),
                None => {
                    self.children.insert(k, v);
                }
            }
        }
    }
}

/// Parses an XML document into its root name and element tree.
pub fn xml_shape(body: &[u8]) -> Result<(String, XmlShape), String> {
    use quick_xml::Reader;
    use quick_xml::events::Event;

    let text = std::str::from_utf8(body).map_err(|e| e.to_string())?;
    let mut reader = Reader::from_str(text);
    let mut stack: Vec<(String, XmlShape)> = Vec::new();
    let mut root: Option<(String, XmlShape)> = None;
    loop {
        match reader.read_event().map_err(|e| e.to_string())? {
            Event::Start(e) => {
                let name = e.name().as_ref().to_owned();
                stack.push((name, XmlShape::default()));
            }
            Event::Empty(e) => {
                let name = e.name().as_ref().to_owned();
                close(&mut stack, &mut root, name, XmlShape::default());
            }
            Event::End(_) => {
                let (name, shape) = stack.pop().ok_or("unbalanced end tag")?;
                close(&mut stack, &mut root, name, shape);
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if !stack.is_empty() {
        return Err("unclosed element".to_owned());
    }
    root.ok_or_else(|| "no root element".to_owned())
}

fn close(
    stack: &mut [(String, XmlShape)],
    root: &mut Option<(String, XmlShape)>,
    name: String,
    shape: XmlShape,
) {
    match stack.last_mut() {
        Some((_, parent)) => match parent.children.get_mut(&name) {
            Some(existing) => existing.merge(shape),
            None => {
                parent.children.insert(name, shape);
            }
        },
        None => *root = Some((name, shape)),
    }
}

/// How the keys of the two sides relate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Every key is on both sides.
    Exact,
    /// Every key of the actual response is in the expected one (`get_config*`: fusenet answers
    /// fewer keys than SABnzbd's whole configuration).
    Subset,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    Status {
        expected: u16,
        actual: u16,
    },
    ContentType {
        expected: String,
        actual: String,
    },
    BodyParse {
        side: &'static str,
        detail: String,
    },
    Type {
        expected: String,
        actual: String,
    },
    MissingKey,
    ExtraKey,
    /// The expected list has elements and the actual list has none.
    EmptyList,
    Text,
    XmlName,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mismatch {
    pub path: String,
    pub problem: Problem,
}

impl fmt::Display for Mismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {:?}", self.path, self.problem)
    }
}

/// Compares `actual` against `expected`. An empty result means the shapes match.
pub fn compare(expected: &Response, actual: &Response, mode: Mode) -> Vec<Mismatch> {
    let mut out = Vec::new();
    if expected.status != actual.status {
        out.push(Mismatch {
            path: "status".into(),
            problem: Problem::Status {
                expected: expected.status,
                actual: actual.status,
            },
        });
    }
    let norm = |r: &Response| r.content_type.as_deref().map(normalize_content_type);
    if norm(expected) != norm(actual) {
        out.push(Mismatch {
            path: "content-type".into(),
            problem: Problem::ContentType {
                expected: norm(expected).unwrap_or_default(),
                actual: norm(actual).unwrap_or_default(),
            },
        });
        return out;
    }
    if expected.body_not_recorded {
        return out;
    }
    match body_class(expected.content_type.as_deref()) {
        BodyClass::Json => compare_json(expected, actual, mode, &mut out),
        BodyClass::Xml => compare_xml(expected, actual, mode, &mut out),
        BodyClass::Text => {
            if expected.body.trim_ascii() != actual.body.trim_ascii() {
                out.push(Mismatch {
                    path: "body".into(),
                    problem: Problem::Text,
                });
            }
        }
        BodyClass::Opaque => {}
    }
    out
}

fn compare_json(expected: &Response, actual: &Response, mode: Mode, out: &mut Vec<Mismatch>) {
    let parse = |side: &'static str, r: &Response| {
        serde_json::from_slice::<Value>(&r.body).map_err(|e| Mismatch {
            path: "body".into(),
            problem: Problem::BodyParse {
                side,
                detail: e.to_string(),
            },
        })
    };
    match (parse("expected", expected), parse("actual", actual)) {
        (Ok(e), Ok(a)) => diff(&Shape::of(&e), &Shape::of(&a), mode, "$", out),
        (e, a) => out.extend([e, a].into_iter().filter_map(Result::err)),
    }
}

fn diff(expected: &Shape, actual: &Shape, mode: Mode, path: &str, out: &mut Vec<Mismatch>) {
    if expected.kinds != actual.kinds {
        out.push(Mismatch {
            path: path.to_owned(),
            problem: Problem::Type {
                expected: kind_names(expected.kinds),
                actual: kind_names(actual.kinds),
            },
        });
        return;
    }
    if expected.kinds & ARRAY != 0 {
        match (expected.element_shape(), actual.element_shape()) {
            (Some(e), Some(a)) => diff(e, a, mode, &format!("{path}[]"), out),
            (Some(_), None) => out.push(Mismatch {
                path: format!("{path}[]"),
                problem: Problem::EmptyList,
            }),
            // An empty expected list says nothing about its elements.
            (None, _) => {}
        }
    }
    if expected.kinds & OBJECT != 0 {
        for (key, e) in &expected.members {
            let child = format!("{path}.{key}");
            match actual.members.get(key) {
                Some(a) => diff(e, a, mode, &child, out),
                None if mode == Mode::Exact => out.push(Mismatch {
                    path: child,
                    problem: Problem::MissingKey,
                }),
                None => {}
            }
        }
        for key in actual.members.keys() {
            if !expected.members.contains_key(key) {
                out.push(Mismatch {
                    path: format!("{path}.{key}"),
                    problem: Problem::ExtraKey,
                });
            }
        }
    }
}

fn compare_xml(expected: &Response, actual: &Response, mode: Mode, out: &mut Vec<Mismatch>) {
    let parse = |side: &'static str, r: &Response| {
        xml_shape(&r.body).map_err(|detail| Mismatch {
            path: "body".into(),
            problem: Problem::BodyParse { side, detail },
        })
    };
    match (parse("expected", expected), parse("actual", actual)) {
        (Ok((en, e)), Ok((an, a))) => {
            if en != an {
                out.push(Mismatch {
                    path: "/".into(),
                    problem: Problem::XmlName,
                });
            } else {
                diff_xml(&e, &a, mode, &format!("/{en}"), out);
            }
        }
        (e, a) => out.extend([e, a].into_iter().filter_map(Result::err)),
    }
}

fn diff_xml(
    expected: &XmlShape,
    actual: &XmlShape,
    mode: Mode,
    path: &str,
    out: &mut Vec<Mismatch>,
) {
    // An element with nothing in it says nothing of what may be in it: a list that was empty in
    // the recording, as `diff` has it for JSON.
    if expected.children.is_empty() {
        return;
    }
    for (name, e) in &expected.children {
        let child = format!("{path}/{name}");
        match actual.children.get(name) {
            Some(a) => diff_xml(e, a, mode, &child, out),
            None if mode == Mode::Exact => out.push(Mismatch {
                path: child,
                problem: Problem::MissingKey,
            }),
            None => {}
        }
    }
    for name in actual.children.keys() {
        if !expected.children.contains_key(name) {
            out.push(Mismatch {
                path: format!("{path}/{name}"),
                problem: Problem::XmlName,
            });
        }
    }
}
