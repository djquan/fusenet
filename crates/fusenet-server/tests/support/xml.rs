//! A reader of the answers of `output=xml`, for the tests of the XML writer. It parses a document
//! as a client does, holds it to the XML 1.0 grammar for names and characters, and says whether it
//! is the XML of a JSON value as SABnzbd 4.5.4 writes it. It is written from `api.py` (`report`,
//! `XmlOutputFactory`, `plural_to_single`) and the grammar, and shares nothing with the writer it
//! checks, so a mistake in one is not copied into the other.

use quick_xml::Reader;
use quick_xml::events::{BytesRef, BytesStart, Event};
use serde_json::Value;

pub const PROLOG: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" ?>\n";

/// XML 1.0, fifth edition: `NameStartChar` without the colon, which a namespace-aware parser
/// reads as a prefix.
const NAME_START: &[(u32, u32)] = &[
    (0x41, 0x5A),
    (0x5F, 0x5F),
    (0x61, 0x7A),
    (0xC0, 0xD6),
    (0xD8, 0xF6),
    (0xF8, 0x2FF),
    (0x370, 0x37D),
    (0x37F, 0x1FFF),
    (0x200C, 0x200D),
    (0x2070, 0x218F),
    (0x2C00, 0x2FEF),
    (0x3001, 0xD7FF),
    (0xF900, 0xFDCF),
    (0xFDF0, 0xFFFD),
    (0x10000, 0xEFFFF),
];

/// What `NameChar` adds to `NameStartChar`.
const NAME_REST: &[(u32, u32)] = &[
    (0x2D, 0x2E),
    (0x30, 0x39),
    (0xB7, 0xB7),
    (0x300, 0x36F),
    (0x203F, 0x2040),
];

/// `Char`: what may be in a document at all.
const CHAR: &[(u32, u32)] = &[
    (0x9, 0xA),
    (0xD, 0xD),
    (0x20, 0xD7FF),
    (0xE000, 0xFFFD),
    (0x10000, 0x10FFFF),
];

fn within(ranges: &[(u32, u32)], c: char) -> bool {
    ranges
        .iter()
        .any(|(low, high)| (*low..=*high).contains(&u32::from(c)))
}

/// Whether `name` is an XML name with no colon.
pub fn is_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| within(NAME_START, c))
        && chars.all(|c| within(NAME_START, c) || within(NAME_REST, c))
}

/// The element a JSON key becomes: the key when it is a name, else each character that cannot be
/// in a name is a `_`, a name that cannot start with its first character gets a `_` before it,
/// and no key at all is `_`.
pub fn element_name(key: &str) -> String {
    let mut name: String = key
        .chars()
        .map(|c| {
            if within(NAME_START, c) || within(NAME_REST, c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    if !name.chars().next().is_some_and(|c| within(NAME_START, c)) {
        name.insert(0, '_');
    }
    name
}

/// What a client reads of an element: its name, its text if it has no children, its children.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Element {
    pub name: String,
    pub text: String,
    pub children: Vec<Element>,
}

impl Element {
    pub fn child(&self, name: &str) -> Option<&Element> {
        self.children.iter().find(|child| child.name == name)
    }
}

fn checked_name(start: &BytesStart<'_>) -> Result<String, String> {
    let name = start.name().as_ref().to_owned();
    let content: &str = start;
    if content != name {
        return Err(format!("<{content}> has more than a name"));
    }
    if !is_name(&name) {
        return Err(format!("{name:?} is not an XML name without a colon"));
    }
    Ok(name)
}

fn reference(reference: &BytesRef<'_>) -> Result<char, String> {
    if let Some(c) = reference.resolve_char_ref().map_err(|e| e.to_string())? {
        return Ok(c);
    }
    match &**reference {
        "amp" => Ok('&'),
        "lt" => Ok('<'),
        "gt" => Ok('>'),
        "quot" => Ok('"'),
        "apos" => Ok('\''),
        other => Err(format!("&{other}; is not a predefined entity")),
    }
}

fn add_text(open: &mut [Element], text: &str) -> Result<(), String> {
    let element = open
        .last_mut()
        .ok_or_else(|| format!("text {text:?} outside the root element"))?;
    element.text.push_str(text);
    Ok(())
}

/// Parses `body` as the document 4.5.4 writes: the prolog, one root element with no attributes,
/// the line feed that ends every element, and one more. An element has children or text, never both, and every character and name is
/// XML 1.0's.
pub fn parse(body: &[u8]) -> Result<Element, String> {
    let text = std::str::from_utf8(body).map_err(|e| format!("not UTF-8: {e}"))?;
    if let Some(bad) = text.chars().find(|c| !within(CHAR, *c)) {
        return Err(format!("{bad:?} is not a character XML allows"));
    }
    if text.contains('\r') {
        return Err(
            "a carriage return in the document, which a parser reads as a line feed".into(),
        );
    }
    let document = text
        .strip_prefix(PROLOG)
        .ok_or("no prolog")?
        .strip_suffix("\n\n")
        .ok_or("the root is not followed by two line feeds")?;
    let mut reader = Reader::from_str(document);
    let mut open: Vec<Element> = Vec::new();
    let mut root = None;
    loop {
        match reader.read_event().map_err(|e| e.to_string())? {
            Event::Start(start) => open.push(Element {
                name: checked_name(&start)?,
                ..Element::default()
            }),
            Event::End(_) => {
                let mut done = open.pop().ok_or("an end tag with nothing open")?;
                if !done.children.is_empty() {
                    if done.text != "\n".repeat(done.children.len()) {
                        return Err(format!("<{}> mixes text and elements", done.name));
                    }
                    done.text.clear();
                }
                match open.last_mut() {
                    Some(parent) => parent.children.push(done),
                    None if root.is_some() => return Err("a second root element".into()),
                    None => root = Some(done),
                }
            }
            Event::Text(text) => add_text(&mut open, &text.xml10_content())?,
            Event::GeneralRef(found) => add_text(&mut open, &reference(&found)?.to_string())?,
            Event::Eof => break,
            other => return Err(format!("{other:?} is not in what 4.5.4 writes")),
        }
    }
    if !open.is_empty() {
        return Err("an element is not closed".into());
    }
    root.ok_or_else(|| "no root element".into())
}

/// `_PLURAL_TO_SINGLE` of `api.py`.
fn singular(plural: &str) -> Option<&'static str> {
    Some(match plural {
        "categories" => "category",
        "servers" => "server",
        "rss" => "feed",
        "scripts" => "script",
        "warnings" => "warning",
        "files" => "file",
        "jobs" => "job",
        _ => return None,
    })
}

/// `str()` of what Python made of the JSON value, with the characters XML forbids replaced by
/// U+FFFD as the writer does. A null is empty as a member and `None` as an item of a list.
fn text_of(value: &Value, item: bool) -> String {
    match value {
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Null if item => "None".into(),
        Value::Null => String::new(),
        Value::Number(number) => number.to_string(),
        Value::String(text) => text
            .chars()
            .map(|c| if within(CHAR, c) { c } else { '\u{FFFD}' })
            .collect(),
        Value::Array(_) | Value::Object(_) => unreachable!("a container has no text"),
    }
}

fn describe(element: &Element) -> String {
    format!(
        "<{}> with {} children",
        element.name,
        element.children.len()
    )
}

/// Whether `element` is what `XmlOutputFactory.run(element.name, value)` writes: an object has a
/// child for each key, a list one for each item named by `plural_to_single`, and anything else
/// its `str()`. `item` says the value is an item of a list. The order of an object's members is
/// not compared, because a `serde_json::Value` does not keep it.
pub fn is_xml_of(value: &Value, element: &Element, item: bool) -> Result<(), String> {
    check(value, element, item, &element.name)
}

fn check(value: &Value, element: &Element, item: bool, at: &str) -> Result<(), String> {
    match value {
        Value::Object(members) => {
            if element.children.len() != members.len() {
                return Err(format!(
                    "{at}: {} but the object has {} members",
                    describe(element),
                    members.len()
                ));
            }
            let mut unused: Vec<(String, &Value)> = members
                .iter()
                .map(|(key, value)| (element_name(key), value))
                .collect();
            for child in &element.children {
                let found = unused
                    .iter()
                    .position(|(name, _)| *name == child.name)
                    .ok_or_else(|| format!("{at}: no member for <{}>", child.name))?;
                let (_, member) = unused.remove(found);
                check(member, child, false, &format!("{at}/{}", child.name))?;
            }
            Ok(())
        }
        Value::Array(items) => {
            if element.children.len() != items.len() {
                return Err(format!(
                    "{at}: {} but the list has {} items",
                    describe(element),
                    items.len()
                ));
            }
            for (index, (member, child)) in items.iter().zip(&element.children).enumerate() {
                let default = match member {
                    Value::Object(_) => "slot",
                    Value::Array(_) => "list",
                    _ => "item",
                };
                let name = singular(&element.name).unwrap_or(default);
                if child.name != name {
                    return Err(format!(
                        "{at}: item {index} is <{}>, not <{name}>",
                        child.name
                    ));
                }
                check(member, child, true, &format!("{at}/{name}[{index}]"))?;
            }
            Ok(())
        }
        scalar => {
            let text = text_of(scalar, item);
            if !element.children.is_empty() || element.text != text {
                return Err(format!(
                    "{at}: {} with text {:?}, expected {text:?}",
                    describe(element),
                    element.text
                ));
            }
            Ok(())
        }
    }
}

/// Whether `root` is the XML `report` makes of the answer whose JSON is `value`. An object with
/// one member is `report(keyword=<member>)`, so its element is the root. Every other value is
/// `report(keyword="")`, the content of `<result>`, and so is `{"status": <bool>}`, which is
/// `report()`, unless `status_is_element` says the answer is `report(keyword="status")`.
pub fn is_document_of(
    value: &Value,
    root: &Element,
    status_is_element: bool,
) -> Result<(), String> {
    if let Value::Object(members) = value
        && let Some((key, member)) = members.iter().next()
        && members.len() == 1
        && (status_is_element || !(key == "status" && member.is_boolean()))
    {
        let name = element_name(key);
        if root.name != name {
            return Err(format!("the root is <{}>, not <{name}>", root.name));
        }
        return check(member, root, false, &root.name);
    }
    if root.name != "result" {
        return Err(format!("the root is <{}>, not <result>", root.name));
    }
    check(value, root, false, "result")
}
