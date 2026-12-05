//! A strict reader of the Prometheus text exposition format 0.0.4, for the tests of `/metrics`.
//! It takes nothing the format does not allow, and nothing `fusenet` has no reason to write:
//! every metric has one `# HELP` and one `# TYPE` before its first sample, a family's samples are
//! together, no series is written twice, every value is a finite number, a counter's name ends in
//! `_total`, and a label value holds only the three escapes the format defines. A document that
//! passes is one a Prometheus server scrapes.
//!
//! Included with `#[path]` by the tests that read an exposition, so that they all judge it the
//! same way.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, BTreeSet};

/// The labels of a sample, in the order they are written.
pub type Labels = Vec<(String, String)>;

/// One line of values: a metric, its labels and its number.
#[derive(Debug, Clone, PartialEq)]
pub struct Sample {
    pub name: String,
    pub labels: Labels,
    pub value: f64,
}

/// A metric's `# HELP` and `# TYPE`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Family {
    pub name: String,
    pub kind: String,
    pub help: String,
}

/// A document that passed.
#[derive(Debug, Clone)]
pub struct Exposition {
    pub families: Vec<Family>,
    pub samples: Vec<Sample>,
}

fn is_metric_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_' || c == ':')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == ':')
}

fn is_label_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !name.starts_with("__")
}

/// Reads `\\` and `\n`, the two escapes of a `# HELP` text, and nothing else.
fn help_text(text: &str) -> Result<String, String> {
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('\\') => out.push('\\'),
            Some('n') => out.push('\n'),
            other => return Err(format!("a HELP text has the escape \\{other:?}")),
        }
    }
    Ok(out)
}

/// Reads the labels of a sample, from just after the `{`, up to and including the `}`, and says
/// the rest of the line.
fn labels(mut rest: &str) -> Result<(Labels, &str), String> {
    let mut found: Labels = Vec::new();
    loop {
        if let Some(after) = rest.strip_prefix('}') {
            return Ok((found, after));
        }
        if !found.is_empty() {
            rest = rest
                .strip_prefix(',')
                .ok_or_else(|| format!("no comma between labels at {rest:?}"))?;
        }
        let equals = rest
            .find('=')
            .ok_or_else(|| format!("a label with no = at {rest:?}"))?;
        let name = &rest[..equals];
        if !is_label_name(name) {
            return Err(format!("{name:?} is not a label name"));
        }
        if found.iter().any(|(other, _)| other == name) {
            return Err(format!("the label {name} is twice in one sample"));
        }
        rest = rest[equals + 1..]
            .strip_prefix('"')
            .ok_or_else(|| format!("the value of {name} does not open with a quote"))?;
        let mut value = String::new();
        let mut chars = rest.char_indices();
        let end = loop {
            let Some((at, c)) = chars.next() else {
                return Err(format!("the value of {name} does not end"));
            };
            match c {
                '"' => break at,
                '\n' => return Err(format!("a raw newline in the value of {name}")),
                '\\' => match chars.next() {
                    Some((_, '\\')) => value.push('\\'),
                    Some((_, '"')) => value.push('"'),
                    Some((_, 'n')) => value.push('\n'),
                    other => {
                        return Err(format!("the value of {name} has the escape \\{other:?}"));
                    }
                },
                c => value.push(c),
            }
        };
        found.push((name.to_owned(), value));
        rest = &rest[end + 1..];
    }
}

impl Exposition {
    /// The document, or the first rule it breaks.
    pub fn parse(text: &str) -> Result<Self, String> {
        let body = text
            .strip_suffix('\n')
            .ok_or("the document does not end with a newline")?;
        let mut families: Vec<Family> = Vec::new();
        let mut helps: BTreeMap<String, String> = BTreeMap::new();
        let mut samples: Vec<Sample> = Vec::new();
        let mut closed: BTreeSet<String> = BTreeSet::new();
        let mut current: Option<String> = None;
        let mut seen: BTreeSet<String> = BTreeSet::new();
        for line in body.split('\n') {
            if line.is_empty() {
                return Err("a blank line".into());
            }
            if let Some(rest) = line.strip_prefix("# HELP ") {
                let (name, help) = rest.split_once(' ').unwrap_or((rest, ""));
                if !is_metric_name(name) {
                    return Err(format!("{name:?} is not a metric name"));
                }
                if helps.insert(name.to_owned(), help_text(help)?).is_some() {
                    return Err(format!("two HELP lines for {name}"));
                }
            } else if let Some(rest) = line.strip_prefix("# TYPE ") {
                let (name, kind) = rest
                    .split_once(' ')
                    .ok_or_else(|| format!("a TYPE line with no type: {line:?}"))?;
                if !is_metric_name(name) {
                    return Err(format!("{name:?} is not a metric name"));
                }
                if !["counter", "gauge", "histogram", "summary", "untyped"].contains(&kind) {
                    return Err(format!("{kind:?} is not a type"));
                }
                if families.iter().any(|family| family.name == name) {
                    return Err(format!("two TYPE lines for {name}"));
                }
                if kind == "counter" && !name.ends_with("_total") {
                    return Err(format!("the counter {name} does not end in _total"));
                }
                let help = helps
                    .get(name)
                    .ok_or_else(|| format!("{name} has a TYPE and no HELP before it"))?
                    .clone();
                if let Some(previous) = current.replace(name.to_owned()) {
                    closed.insert(previous);
                }
                families.push(Family {
                    name: name.to_owned(),
                    kind: kind.to_owned(),
                    help,
                });
            } else if line.starts_with('#') {
                return Err(format!("a comment that is neither HELP nor TYPE: {line:?}"));
            } else {
                let name_end = line
                    .find(['{', ' '])
                    .ok_or_else(|| format!("a sample with no value: {line:?}"))?;
                let name = &line[..name_end];
                if !is_metric_name(name) {
                    return Err(format!("{name:?} is not a metric name"));
                }
                if !families.iter().any(|family| family.name == name) {
                    return Err(format!("a sample of {name} before its TYPE"));
                }
                if current.as_deref() != Some(name) || closed.contains(name) {
                    return Err(format!("the samples of {name} are not together"));
                }
                let rest = &line[name_end..];
                let (labels, rest) = match rest.strip_prefix('{') {
                    Some(inside) => labels(inside)?,
                    None => (Vec::new(), rest),
                };
                let value = rest
                    .strip_prefix(' ')
                    .ok_or_else(|| format!("no space before the value: {line:?}"))?;
                if value.contains(' ') {
                    return Err(format!("a timestamp or a stray space: {line:?}"));
                }
                let value: f64 = value
                    .parse()
                    .map_err(|_| format!("{value:?} is not a number"))?;
                if !value.is_finite() {
                    return Err(format!("{name} is {value}"));
                }
                let mut key = labels.clone();
                key.sort();
                if !seen.insert(format!("{name}{key:?}")) {
                    return Err(format!("the series {name}{labels:?} is written twice"));
                }
                samples.push(Sample {
                    name: name.to_owned(),
                    labels,
                    value,
                });
            }
        }
        if let Some(name) = helps
            .keys()
            .find(|name| !families.iter().any(|family| &family.name == *name))
        {
            return Err(format!("{name} has a HELP and no TYPE"));
        }
        Ok(Self { families, samples })
    }

    /// The samples of one metric.
    pub fn series(&self, name: &str) -> Vec<&Sample> {
        self.samples
            .iter()
            .filter(|sample| sample.name == name)
            .collect()
    }

    /// The value of the one series of `name` with exactly these labels.
    pub fn value(&self, name: &str, labels: &[(&str, &str)]) -> Option<f64> {
        self.samples
            .iter()
            .find(|sample| {
                sample.name == name
                    && sample.labels.len() == labels.len()
                    && labels.iter().all(|(key, value)| {
                        sample.labels.iter().any(|(k, v)| k == key && v == value)
                    })
            })
            .map(|sample| sample.value)
    }

    /// The values `label` has in the series of `name`, in the order they are written.
    pub fn label_values(&self, name: &str, label: &str) -> Vec<String> {
        self.series(name)
            .into_iter()
            .filter_map(|sample| {
                sample
                    .labels
                    .iter()
                    .find(|(key, _)| key == label)
                    .map(|(_, value)| value.clone())
            })
            .collect()
    }

    /// The names of the metrics, in the order they are written.
    pub fn names(&self) -> Vec<&str> {
        self.families
            .iter()
            .map(|family| family.name.as_str())
            .collect()
    }
}
