//! A reader for the INI dialect of Python's `configobj` 5.0.9, which is what `sabnzbd.ini` is
//! written in: `[section]`, `[[subsection]]` nested by the number of brackets, `key = value`, values
//! that are quoted, triple-quoted over several lines, or comma lists, and `#` comments.
//!
//! `configobj` matches each line with regular expressions, and a quirk of its dialect is whatever
//! those expressions do: `a#b` is the value `a` and a comment, `a,` is a list of one, and a line with
//! a lone quote is an error. This file matches the same expressions by hand, with the same order of
//! preference and the same backtracking, so that a file means here what it means to SABnzbd. The
//! tests run both over the same lines, and `scripts/import-fixtures/configobj-oracle.py` makes
//! the expected answers with `configobj` itself.
//!
//! The grammar is `configobj` 5.0.9's, by Michael Foord and Nicola Larosa (BSD-3-Clause,
//! <https://github.com/DiffSK/configobj>). The regular expressions quoted in the comments below are
//! its own; the code that matches them is written here in Rust.
//!
//! The input is hostile. The file, each line and the number of sections and keys are bounded, and
//! the matching has a step budget, so a line built to make the matching exponential is refused.

use std::cell::Cell;
use std::collections::HashSet;

/// The largest file read.
pub const MAX_BYTES: usize = 8 * 1024 * 1024;
/// The longest line read. A schedule or RSS filter is a few hundred bytes.
const MAX_LINE: usize = 16 * 1024;
/// How many `[[[...]]]` levels are read.
const MAX_DEPTH: usize = 6;
/// How many sections and keys are read.
const MAX_ENTRIES: usize = 200_000;
/// How many steps matching one line may take.
const STEP_BUDGET: u32 = 2_000_000;
/// How many members one list may have. The matching recurses once for each, so this also keeps
/// the stack small.
const MAX_MEMBERS: u32 = 300;

/// What a key holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    /// A string.
    Str(String),
    /// A comma list. `a,` and `a, b` are lists; `,` is the empty list.
    List(Vec<String>),
}

/// One entry of a section, in the order the file has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    /// `key = value`.
    Value(Value),
    /// `[[name]]` and what follows it.
    Section(Section),
}

/// A section: the root of the file, or a `[name]` in it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Section {
    /// Keys and subsections in file order. A name is in it once.
    pub entries: Vec<(String, Entry)>,
}

impl Section {
    /// The value of `key`, if it is a key and not a subsection.
    pub fn value(&self, key: &str) -> Option<&Value> {
        self.entries.iter().find_map(|(name, entry)| match entry {
            Entry::Value(value) if name == key => Some(value),
            _ => None,
        })
    }

    /// The string `key` holds. A list gives its first member, which is what a setting that SABnzbd
    /// keeps as a string reads as when someone put a comma in it.
    pub fn text(&self, key: &str) -> Option<&str> {
        match self.value(key)? {
            Value::Str(text) => Some(text),
            Value::List(items) => items.first().map(String::as_str),
        }
    }

    /// The subsection called `name`.
    pub fn section(&self, name: &str) -> Option<&Section> {
        self.entries.iter().find_map(|(have, entry)| match entry {
            Entry::Section(section) if have == name => Some(section),
            _ => None,
        })
    }

    /// The keys, in file order.
    pub fn values(&self) -> impl Iterator<Item = (&str, &Value)> {
        self.entries.iter().filter_map(|(name, entry)| match entry {
            Entry::Value(value) => Some((name.as_str(), value)),
            Entry::Section(_) => None,
        })
    }

    /// The subsections, in file order.
    pub fn sections(&self) -> impl Iterator<Item = (&str, &Section)> {
        self.entries.iter().filter_map(|(name, entry)| match entry {
            Entry::Section(section) => Some((name.as_str(), section)),
            Entry::Value(_) => None,
        })
    }
}

/// Why a file is not read. The line number counts from 1.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ParseError {
    /// The file is larger than [`MAX_BYTES`].
    #[error("the file is larger than {} MiB", MAX_BYTES / (1024 * 1024))]
    TooLarge,
    /// A line is not UTF-8.
    #[error("line {0} is not UTF-8 text")]
    NotUtf8(usize),
    /// A line is longer than the reader takes.
    #[error("line {0} is longer than {MAX_LINE} bytes")]
    LineTooLong(usize),
    /// The file has more sections and keys than the reader takes.
    #[error("the file has more than {MAX_ENTRIES} sections and keys")]
    TooManyEntries,
    /// A line is neither a section, a key, a comment nor blank.
    #[error("line {0} is not a section, a `key = value` or a comment")]
    Invalid(usize),
    /// A value is quoted wrongly, or is a list that is not one.
    #[error("line {0}: the value is quoted wrongly")]
    BadValue(usize),
    /// A `'''` value that is not closed, or closed wrongly.
    #[error("line {0}: a triple-quoted value that is not closed")]
    BadMultiline(usize),
    /// `[[a]` or `[[[a]]]` below `[x]`: the brackets do not nest.
    #[error("line {0}: the section's brackets do not nest")]
    Nesting(usize),
    /// A section or a key that the same section has already.
    #[error("line {0}: `{1}` is there already")]
    Duplicate(usize, String),
    /// A line that the matching gave up on.
    #[error("line {0} is too complicated to read")]
    TooComplex(usize),
}

/// Reads the text of a `configobj` file.
pub fn parse(bytes: &[u8]) -> Result<Section, ParseError> {
    if bytes.len() > MAX_BYTES {
        return Err(ParseError::TooLarge);
    }
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    let mut lines = Vec::new();
    for (index, raw) in bytes.split(|b| *b == b'\n').enumerate() {
        if raw.len() > MAX_LINE {
            return Err(ParseError::LineTooLong(index + 1));
        }
        let line = std::str::from_utf8(raw).map_err(|_| ParseError::NotUtf8(index + 1))?;
        lines.push(line.trim_end_matches(['\r', '\n']));
    }
    // `readlines` gives no line for the empty text after the last newline.
    if bytes.last() == Some(&b'\n') || bytes.is_empty() {
        lines.pop();
    }
    Parser::new(&lines).run()
}

/// A section while the file is being read: its keys, and its subsections by position in `nodes`.
#[derive(Default)]
struct Node {
    entries: Vec<(String, Slot)>,
    names: HashSet<String>,
}

enum Slot {
    Value(Value),
    Sub(usize),
}

struct Parser<'a> {
    lines: &'a [&'a str],
    /// Every section so far; the root is 0.
    nodes: Vec<Node>,
    /// The sections from the root to the one that new keys go in, by position in `nodes`.
    path: Vec<usize>,
    entries: usize,
}

impl<'a> Parser<'a> {
    fn new(lines: &'a [&'a str]) -> Self {
        Self {
            lines,
            nodes: vec![Node::default()],
            path: vec![0],
            entries: 0,
        }
    }

    fn run(mut self) -> Result<Section, ParseError> {
        let mut index = 0;
        while index < self.lines.len() {
            let line = self.lines[index];
            let number = index + 1;
            let trimmed = line.trim_matches(is_space);
            if trimmed.is_empty() || trimmed.starts_with('#') {
                index += 1;
                continue;
            }
            let chars: Vec<char> = line.chars().collect();
            let matcher = Matcher::new(&chars);
            if let Some(marker) = matcher.section_marker() {
                self.section(&marker, number)?;
                index += 1;
                continue;
            }
            if matcher.exhausted() {
                return Err(ParseError::TooComplex(number));
            }
            let Some((key, value_start)) = matcher.keyword() else {
                return Err(if matcher.exhausted() {
                    ParseError::TooComplex(number)
                } else {
                    ParseError::Invalid(number)
                });
            };
            let rest = &chars[value_start..];
            let (value, next) =
                if rest.starts_with(&['"', '"', '"']) || rest.starts_with(&['\'', '\'', '\'']) {
                    let quote: String = rest[..3].iter().collect();
                    let (text, last) = self.multiline(&quote, rest, index, number)?;
                    (Value::Str(text), last + 1)
                } else {
                    (Self::value(rest, number)?, index + 1)
                };
            let key = unquote(&key);
            self.set(key, Slot::Value(value), number)?;
            index = next;
        }
        Ok(self.build(0))
    }

    fn build(&self, at: usize) -> Section {
        let entries = self.nodes[at]
            .entries
            .iter()
            .map(|(name, slot)| {
                let entry = match slot {
                    Slot::Value(value) => Entry::Value(value.clone()),
                    Slot::Sub(sub) => Entry::Section(self.build(*sub)),
                };
                (name.clone(), entry)
            })
            .collect();
        Section { entries }
    }

    fn set(&mut self, name: String, slot: Slot, number: usize) -> Result<(), ParseError> {
        self.entries += 1;
        if self.entries > MAX_ENTRIES {
            return Err(ParseError::TooManyEntries);
        }
        let here = self.path.last().copied().unwrap_or(0);
        let node = &mut self.nodes[here];
        if !node.names.insert(name.clone()) {
            return Err(ParseError::Duplicate(number, name));
        }
        node.entries.push((name, slot));
        Ok(())
    }

    fn section(&mut self, marker: &Marker, number: usize) -> Result<(), ParseError> {
        if marker.open != marker.close {
            return Err(ParseError::Nesting(number));
        }
        let depth = marker.open;
        let current = self.path.len() - 1;
        if depth > current + 1 || depth > MAX_DEPTH {
            return Err(ParseError::Nesting(number));
        }
        self.path.truncate(depth);
        let name = unquote(&marker.name);
        let sub = self.nodes.len();
        self.set(name, Slot::Sub(sub), number)?;
        self.nodes.push(Node::default());
        self.path.push(sub);
        Ok(())
    }

    fn value(rest: &[char], number: usize) -> Result<Value, ParseError> {
        let matcher = Matcher::new(rest);
        let result = matcher.value();
        if matcher.exhausted() {
            return Err(ParseError::TooComplex(number));
        }
        let bad = || ParseError::BadValue(number);
        let found = result.ok_or_else(bad)?;
        let list_values: String = rest[..found.items_end].iter().collect();
        if list_values.is_empty() && found.single.is_none() && !found.empty_list {
            return Err(bad());
        }
        if found.empty_list {
            return Ok(Value::List(Vec::new()));
        }
        let mut single = found
            .single
            .map(|(from, to)| rest[from..to].iter().collect::<String>());
        if let Some(text) = &single {
            single = if !list_values.is_empty() && text.is_empty() {
                None
            } else if text.is_empty() {
                Some(String::new())
            } else {
                Some(unquote(text))
            };
        }
        if list_values.is_empty() {
            return single.map(Value::Str).ok_or_else(bad);
        }
        let list_chars: Vec<char> = list_values.chars().collect();
        let list = Matcher::new(&list_chars);
        let mut members = Vec::new();
        for member in list.find_all() {
            if member.is_empty() {
                return Err(bad());
            }
            members.push(unquote(&member));
        }
        if list.exhausted() {
            return Err(ParseError::TooComplex(number));
        }
        members.extend(single);
        Ok(Value::List(members))
    }

    /// A `'''` or `"""` value that may run over several lines. Returns the text and the index of
    /// the line it ends on.
    fn multiline(
        &self,
        quote: &str,
        rest: &[char],
        index: usize,
        number: usize,
    ) -> Result<(String, usize), ParseError> {
        let bad = || ParseError::BadMultiline(number);
        let rest: String = rest.iter().collect();
        if let Some(text) = closed_on_one_line(&rest, quote) {
            return Ok((text, index));
        }
        let first = &rest[3..];
        if first.contains(quote) {
            return Err(bad());
        }
        let mut text = first.to_owned();
        let mut at = index;
        loop {
            at += 1;
            let Some(line) = self.lines.get(at) else {
                return Err(bad());
            };
            text.push('\n');
            if !line.contains(quote) {
                text.push_str(line);
                continue;
            }
            let ending = closed_at_start(line, quote).ok_or_else(bad)?;
            text.push_str(&ending);
            return Ok((text, at));
        }
    }
}

/// `'''text'''` and an optional comment, all of the value: the lazy `^'''(.*?)'''\s*(#.*)?$`.
fn closed_on_one_line(value: &str, quote: &str) -> Option<String> {
    let inner = &value[3..];
    let mut from = 0;
    while let Some(found) = inner[from..].find(quote) {
        let end = from + found;
        if only_comment(&inner[end + 3..]) {
            return Some(inner[..end].to_owned());
        }
        from = end + 1;
    }
    None
}

/// `text'''` and an optional comment on a line that continues a value: `^(.*?)'''\s*(#.*)?$`.
fn closed_at_start(line: &str, quote: &str) -> Option<String> {
    let mut from = 0;
    while let Some(found) = line[from..].find(quote) {
        let end = from + found;
        if only_comment(&line[end + 3..]) {
            return Some(line[..end].to_owned());
        }
        from = end + 1;
    }
    None
}

/// Whether `text` is white space, then perhaps a comment: `\s*(#.*)?$`.
fn only_comment(text: &str) -> bool {
    let text = text.trim_start_matches(is_space);
    text.is_empty() || text.starts_with('#')
}

/// What Python's `str.isspace` and a `\s` in a regular expression call white space.
fn is_space(c: char) -> bool {
    c.is_whitespace() || ('\x1c'..='\x1f').contains(&c)
}

/// `configobj`'s `_unquote`: a value that starts and ends with the same quote loses them.
fn unquote(text: &str) -> String {
    let mut chars = text.chars();
    match (chars.next(), text.chars().next_back()) {
        (Some(first @ ('"' | '\'')), Some(last)) if first == last => {
            let inner: Vec<char> = text.chars().collect();
            if inner.len() < 2 {
                String::new()
            } else {
                inner[1..inner.len() - 1].iter().collect()
            }
        }
        _ => text.to_owned(),
    }
}

/// What a section line matched.
#[derive(Debug)]
struct Marker {
    open: usize,
    name: String,
    close: usize,
}

/// What a `key = value` value matched, as positions in the value.
#[derive(Debug)]
struct ValueMatch {
    /// The end of the comma-terminated members that come first.
    items_end: usize,
    /// The last member, or the whole value if it is no list.
    single: Option<(usize, usize)>,
    /// A lone comma.
    empty_list: bool,
}

/// A backtracking matcher over one line. Each method matches one piece of a regular expression at
/// `pos`, and calls the continuation with every position the piece can end at, the one the
/// expression would try first first. The first continuation that answers `Some` ends the search.
struct Matcher<'a> {
    s: &'a [char],
    /// How many spaces start at each position, counted once: the matching asks at every end it
    /// tries.
    spaces: Vec<usize>,
    steps: Cell<u32>,
    members_deep: Cell<u32>,
    out_of_steps: Cell<bool>,
}

type Next<'k, R> = &'k dyn Fn(usize) -> Option<R>;

impl<'a> Matcher<'a> {
    fn new(s: &'a [char]) -> Self {
        let mut spaces = vec![0; s.len()];
        let mut run = 0;
        for (count, c) in spaces.iter_mut().zip(s).rev() {
            run = if is_space(*c) { run + 1 } else { 0 };
            *count = run;
        }
        Self {
            s,
            spaces,
            steps: Cell::new(STEP_BUDGET),
            members_deep: Cell::new(0),
            out_of_steps: Cell::new(false),
        }
    }

    fn exhausted(&self) -> bool {
        self.out_of_steps.get()
    }

    /// Spends a step. `false` once the budget is gone, and from then on every match fails.
    fn step(&self) -> bool {
        let left = self.steps.get();
        if left == 0 {
            self.out_of_steps.set(true);
            return false;
        }
        self.steps.set(left - 1);
        true
    }

    fn at(&self, pos: usize) -> Option<char> {
        self.s.get(pos).copied()
    }

    fn spaces_from(&self, pos: usize) -> usize {
        self.spaces.get(pos).copied().unwrap_or(0)
    }

    /// `".*?"`: each closing quote that a later piece accepts, the nearest first.
    fn quoted<R>(&self, pos: usize, quote: char, k: Next<R>) -> Option<R> {
        if self.at(pos) != Some(quote) {
            return None;
        }
        for end in pos + 1..self.s.len() {
            if !self.step() {
                return None;
            }
            if self.s[end] == quote
                && let Some(found) = k(end + 1)
            {
                return Some(found);
            }
        }
        None
    }

    /// `\s*,\s*`.
    fn comma<R>(&self, pos: usize, k: Next<R>) -> Option<R> {
        let comma = pos + self.spaces_from(pos);
        if self.at(comma) != Some(',') {
            return None;
        }
        let after = comma + 1;
        for spaces in (0..=self.spaces_from(after)).rev() {
            if !self.step() {
                return None;
            }
            if let Some(found) = k(after + spaces) {
                return Some(found);
            }
        }
        None
    }

    /// `[^'",#][^,#]*?`: a member of a list that is not the last.
    fn unquoted_member<R>(&self, pos: usize, k: Next<R>) -> Option<R> {
        let first = self.at(pos)?;
        if matches!(first, '\'' | '"' | ',' | '#') {
            return None;
        }
        let mut end = pos + 1;
        loop {
            if !self.step() {
                return None;
            }
            if let Some(found) = k(end) {
                return Some(found);
            }
            match self.at(end) {
                Some(c) if c != ',' && c != '#' => end += 1,
                _ => return None,
            }
        }
    }

    /// `[^'",#\s][^,]*?`: the last member, which may hold a `#`.
    fn unquoted_last<R>(&self, pos: usize, k: Next<R>) -> Option<R> {
        let first = self.at(pos)?;
        if matches!(first, '\'' | '"' | ',' | '#') || is_space(first) {
            return None;
        }
        let mut end = pos + 1;
        loop {
            if !self.step() {
                return None;
            }
            if let Some(found) = k(end) {
                return Some(found);
            }
            match self.at(end) {
                Some(c) if c != ',' => end += 1,
                _ => return None,
            }
        }
    }

    /// `(?:(?:".*?")|(?:'.*?')|(?:[^'",#][^,#]*?))\s*,\s*` repeated, as many as can be.
    fn members<R>(&self, pos: usize, k: Next<R>) -> Option<R> {
        let deep = self.members_deep.get();
        if deep >= MAX_MEMBERS {
            self.out_of_steps.set(true);
            return None;
        }
        self.members_deep.set(deep + 1);
        let more = |end: usize| self.comma(end, &|after| self.members(after, k));
        let found = self
            .quoted(pos, '"', &more)
            .or_else(|| self.quoted(pos, '\'', &more))
            .or_else(|| self.unquoted_member(pos, &more));
        self.members_deep.set(deep);
        if found.is_some() {
            return found;
        }
        k(pos)
    }

    /// `\s*(#.*)?$`.
    fn tail(&self, pos: usize) -> bool {
        let after = pos + self.spaces_from(pos);
        after >= self.s.len() || self.s[after] == '#'
    }

    /// The whole value of a key: `configobj`'s `_valueexp`.
    fn value(&self) -> Option<ValueMatch> {
        let list = self.members(0, &|items_end| {
            let found = |single: Option<(usize, usize)>| {
                let end = single.map_or(items_end, |(_, to)| to);
                self.tail(end).then_some(ValueMatch {
                    items_end,
                    single,
                    empty_list: false,
                })
            };
            let single = self
                .quoted(items_end, '"', &|end| found(Some((items_end, end))))
                .or_else(|| self.quoted(items_end, '\'', &|end| found(Some((items_end, end)))))
                .or_else(|| self.unquoted_last(items_end, &|end| found(Some((items_end, end)))));
            if single.is_some() {
                return single;
            }
            if (items_end == 0 || self.s[items_end - 1] != ',')
                && let Some(empty) = found(Some((items_end, items_end)))
            {
                return Some(empty);
            }
            found(None)
        });
        if list.is_some() {
            return list;
        }
        if self.at(0) == Some(',') && self.tail(1) {
            return Some(ValueMatch {
                items_end: 0,
                single: None,
                empty_list: true,
            });
        }
        None
    }

    /// `findall` of the members of a list, as `configobj`'s `_listvalueexp` does.
    fn find_all(&self) -> Vec<String> {
        let mut members = Vec::new();
        let mut pos = 0;
        while pos < self.s.len() {
            match self.member_at(pos) {
                Some((text, end)) => {
                    members.push(text);
                    pos = end;
                }
                None => pos += 1,
            }
            if self.exhausted() {
                break;
            }
        }
        members
    }

    /// `(".*?"|'.*?'|[^'",#]?.*?)\s*,\s*` at `pos`: the member and where the match ends.
    fn member_at(&self, pos: usize) -> Option<(String, usize)> {
        let text = |from: usize, to: usize| self.s[from..to].iter().collect::<String>();
        let ends = |member_end: usize| {
            let comma = member_end + self.spaces_from(member_end);
            if self.at(comma) == Some(',') {
                let after = comma + 1;
                Some(after + self.spaces_from(after))
            } else {
                None
            }
        };
        let quoted = |quote: char| {
            self.quoted(pos, quote, &|end| {
                ends(end).map(|after| (text(pos, end), after))
            })
        };
        if let Some(found) = quoted('"').or_else(|| quoted('\'')) {
            return Some(found);
        }
        let lazy_any = |from: usize| -> Option<(String, usize)> {
            for end in from..=self.s.len() {
                if !self.step() {
                    return None;
                }
                if let Some(after) = ends(end) {
                    return Some((text(pos, end), after));
                }
            }
            None
        };
        match self.at(pos) {
            Some(c) if !matches!(c, '\'' | '"' | ',' | '#') => {
                lazy_any(pos + 1).or_else(|| lazy_any(pos))
            }
            _ => lazy_any(pos),
        }
    }

    /// `\s*` then a section marker: `configobj`'s `_sectionmarker`.
    fn section_marker(&self) -> Option<Marker> {
        let indent = self.spaces_from(0);
        for skipped in (0..=indent).rev() {
            if !self.step() {
                return None;
            }
            let found = self.opens(skipped, &|after_open, open| {
                let name = |end: usize| {
                    self.closes(end, &|after_close, close| {
                        self.tail(after_close).then(|| Marker {
                            open,
                            name: self.s[after_open..end].iter().collect(),
                            close,
                        })
                    })
                };
                self.quoted_name(after_open, '"', &name)
                    .or_else(|| self.quoted_name(after_open, '\'', &name))
                    .or_else(|| self.bare_name(after_open, &name))
            });
            if found.is_some() {
                return found;
            }
        }
        None
    }

    /// `(?:\[\s*)+`, greedy: the position after it and how many `[` it had.
    ///
    /// The ends are tried in the regex's order without recursing, so a line of thousands of `[`
    /// needs no more stack than one. Each frame is a `[` of the run, how many came before it, and
    /// how many of the spaces after it are still to be tried, the most first, plus one.
    fn opens<R>(&self, pos: usize, k: &dyn Fn(usize, usize) -> Option<R>) -> Option<R> {
        if self.at(pos) != Some('[') {
            return None;
        }
        let mut frames = vec![(pos, 0, self.spaces_from(pos + 1) + 1)];
        while let Some(frame) = frames.last_mut() {
            let (bracket, count, left) = *frame;
            if left == 0 {
                frames.pop();
                if count > 0
                    && let Some(found) = k(bracket, count)
                {
                    return Some(found);
                }
                continue;
            }
            frame.2 = left - 1;
            if !self.step() {
                frames.pop();
                continue;
            }
            let next = bracket + left;
            if self.at(next) == Some('[') {
                frames.push((next, count + 1, self.spaces_from(next + 1) + 1));
            } else if let Some(found) = k(next, count + 1) {
                return Some(found);
            }
        }
        None
    }

    /// `(?:\s*\])+`, greedy, without recursing, as [`Self::opens`].
    fn closes<R>(&self, pos: usize, k: &dyn Fn(usize, usize) -> Option<R>) -> Option<R> {
        // Where the `\s*\]` after each count of `]` starts: the first is `pos`, after none.
        let mut starts = vec![pos];
        while let Some(&from) = starts.last() {
            let bracket = from + self.spaces_from(from);
            if self.at(bracket) != Some(']') {
                break;
            }
            if !self.step() {
                starts.pop();
                break;
            }
            starts.push(bracket + 1);
        }
        starts
            .iter()
            .enumerate()
            .skip(1)
            .rev()
            .find_map(|(count, &end)| k(end, count))
    }

    /// `"\s*\S.*?\s*"`: a quoted name with something in it.
    fn quoted_name<R>(&self, pos: usize, quote: char, k: Next<R>) -> Option<R> {
        self.quoted(pos, quote, &|end| {
            let inner = &self.s[pos + 1..end - 1];
            if inner.iter().any(|c| !is_space(*c)) {
                k(end)
            } else {
                None
            }
        })
    }

    /// `[^'"\s].*?`: a name that is not quoted, as short as the rest allows.
    fn bare_name<R>(&self, pos: usize, k: Next<R>) -> Option<R> {
        let first = self.at(pos)?;
        if matches!(first, '\'' | '"') || is_space(first) {
            return None;
        }
        for end in pos + 1..=self.s.len() {
            if !self.step() {
                return None;
            }
            if let Some(found) = k(end) {
                return Some(found);
            }
        }
        None
    }

    /// `^(\s*)(key)\s*=\s*(.*)$`: the key and where the value starts. `configobj`'s `_keyword`.
    fn keyword(&self) -> Option<(String, usize)> {
        let indent = self.spaces_from(0);
        for skipped in (0..=indent).rev() {
            if !self.step() {
                return None;
            }
            let after_key = |end: usize| {
                let equals = end + self.spaces_from(end);
                (self.at(equals) == Some('=')).then(|| {
                    let after = equals + 1;
                    (end, after + self.spaces_from(after))
                })
            };
            let key = |end: usize| after_key(end).map(|(key_end, value)| (skipped, key_end, value));
            let found = self
                .quoted(skipped, '"', &key)
                .or_else(|| self.quoted(skipped, '\'', &key))
                .or_else(|| self.bare_key(skipped, &key));
            if let Some((from, to, value)) = found {
                return Some((self.s[from..to].iter().collect(), value));
            }
        }
        None
    }

    /// `[^'"=].*?`.
    fn bare_key<R>(&self, pos: usize, k: Next<R>) -> Option<R> {
        let first = self.at(pos)?;
        if matches!(first, '\'' | '"' | '=') {
            return None;
        }
        for end in pos + 1..=self.s.len() {
            if !self.step() {
                return None;
            }
            if let Some(found) = k(end) {
                return Some(found);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests;
