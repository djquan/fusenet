//! Holds an answer of Prowlarr's v1 API to `tests/shapes/prowlarr-v1.toml`: every field of a
//! resource is there with its JSON type, and no other field is. Like the SABnzbd comparator it
//! compares types and never values, because a value is this run's.
//!
//! A type is `string`, `int`, `long`, `number`, `bool`, `datetime`, `any`, the name of an enum
//! or a resource, `array<T>` or `map<T>`, and a `?` at its end lets the value be null.

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

use serde_json::{Map, Number, Value};

/// A type of the shape file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    String,
    Int,
    Long,
    Number,
    Bool,
    DateTime,
    Any,
    /// An enum or a resource, by name.
    Named(String),
    Array(Box<Ty>),
    Map(Box<Ty>),
}

/// A kind and whether the value may be null.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ty {
    pub kind: Kind,
    pub nullable: bool,
}

impl Ty {
    /// Reads `text` as a type: `array<IndexerResource>`, `string?`, `Name`.
    pub fn parse(text: &str) -> Result<Self, String> {
        let (text, nullable) = match text.strip_suffix('?') {
            Some(rest) => (rest, true),
            None => (text, false),
        };
        let inner = |open: &str| -> Result<Box<Ty>, String> {
            let rest = text
                .strip_prefix(open)
                .and_then(|rest| rest.strip_suffix('>'))
                .ok_or_else(|| format!("`{text}` is not a type"))?;
            Ok(Box::new(Self::parse(rest)?))
        };
        let kind = match text {
            "string" => Kind::String,
            "int" => Kind::Int,
            "long" => Kind::Long,
            "number" => Kind::Number,
            "bool" => Kind::Bool,
            "datetime" => Kind::DateTime,
            "any" => Kind::Any,
            _ if text.starts_with("array<") => Kind::Array(inner("array<")?),
            _ if text.starts_with("map<") => Kind::Map(inner("map<")?),
            name if !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric()) => {
                Kind::Named(name.to_owned())
            }
            _ => return Err(format!("`{text}` is not a type")),
        };
        Ok(Self { kind, nullable })
    }
}

/// One endpoint of the file.
#[derive(Debug, Clone)]
pub struct Endpoint {
    pub method: String,
    pub path: String,
    pub returns: Ty,
}

/// The shape file.
#[derive(Debug)]
pub struct Shapes {
    pub endpoints: Vec<Endpoint>,
    enums: BTreeMap<String, Vec<String>>,
    resources: BTreeMap<String, Vec<(String, Ty)>>,
}

/// Where the value that broke a rule is, and what broke it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mismatch {
    pub at: String,
    pub what: String,
}

impl fmt::Display for Mismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.at, self.what)
    }
}

fn kind_of(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

/// `2023-11-14T22:13:20Z`, with optional fraction and a zone as `Z` or `+hh:mm`.
fn is_datetime(text: &str) -> bool {
    let bytes = text.as_bytes();
    let digits = |from: usize, to: usize| {
        bytes
            .get(from..to)
            .is_some_and(|part| part.iter().all(u8::is_ascii_digit))
    };
    let at = |index: usize, wanted: u8| bytes.get(index) == Some(&wanted);
    if !(digits(0, 4)
        && at(4, b'-')
        && digits(5, 7)
        && at(7, b'-')
        && digits(8, 10)
        && at(10, b'T')
        && digits(11, 13)
        && at(13, b':')
        && digits(14, 16)
        && at(16, b':')
        && digits(17, 19))
    {
        return false;
    }
    let mut rest = &text[19..];
    if let Some(fraction) = rest.strip_prefix('.') {
        let length = fraction.bytes().take_while(u8::is_ascii_digit).count();
        if length == 0 {
            return false;
        }
        rest = &fraction[length..];
    }
    rest == "Z"
        || (rest.len() == 6
            && matches!(rest.as_bytes()[0], b'+' | b'-')
            && rest.as_bytes()[1..3].iter().all(u8::is_ascii_digit)
            && rest.as_bytes()[3] == b':'
            && rest.as_bytes()[4..6].iter().all(u8::is_ascii_digit))
}

fn is_whole(number: &Number, low: i64, high: i64) -> bool {
    number
        .as_i64()
        .is_some_and(|whole| (low..=high).contains(&whole))
        || number
            .as_u64()
            .is_some_and(|whole| i64::try_from(whole).is_ok_and(|w| (low..=high).contains(&w)))
}

impl Shapes {
    /// Reads the file the server's tests keep.
    pub fn load() -> Self {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../fusenet-server/tests/shapes/prowlarr-v1.toml");
        let text = std::fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
        Self::parse(&text).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        let table: toml::Table = text.parse().map_err(|error| format!("not TOML: {error}"))?;
        for key in table.keys() {
            if !["endpoint", "enum", "resource"].contains(&key.as_str()) {
                return Err(format!("unknown top-level key `{key}`"));
            }
        }
        let text_of = |value: &toml::Value, what: &str| {
            value
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("{what} must be text"))
        };
        let mut endpoints = Vec::new();
        for entry in table
            .get("endpoint")
            .and_then(toml::Value::as_array)
            .ok_or("no [[endpoint]]")?
        {
            let entry = entry.as_table().ok_or("an endpoint must be a table")?;
            let field = |name: &str| {
                entry
                    .get(name)
                    .ok_or_else(|| format!("an endpoint has no {name}"))
                    .and_then(|value| text_of(value, name))
            };
            endpoints.push(Endpoint {
                method: field("method")?,
                path: field("path")?,
                returns: Ty::parse(&field("returns")?)?,
            });
        }
        let mut enums = BTreeMap::new();
        for (name, list) in table
            .get("enum")
            .and_then(toml::Value::as_table)
            .ok_or("no [enum]")?
        {
            let values = list
                .as_array()
                .ok_or_else(|| format!("enum {name} must be a list"))?
                .iter()
                .map(|value| text_of(value, "an enum value"))
                .collect::<Result<_, _>>()?;
            enums.insert(name.clone(), values);
        }
        let mut resources = BTreeMap::new();
        for (name, fields) in table
            .get("resource")
            .and_then(toml::Value::as_table)
            .ok_or("no [resource]")?
        {
            let fields = fields
                .as_table()
                .ok_or_else(|| format!("resource {name} must be a table"))?
                .iter()
                .map(|(field, ty)| {
                    let ty = Ty::parse(&text_of(ty, field)?)
                        .map_err(|error| format!("{name}.{field}: {error}"))?;
                    Ok((field.clone(), ty))
                })
                .collect::<Result<Vec<_>, String>>()?;
            resources.insert(name.clone(), fields);
        }
        let shapes = Self {
            endpoints,
            enums,
            resources,
        };
        shapes.check_names()?;
        Ok(shapes)
    }

    /// Every name a type uses is an enum or a resource.
    fn check_names(&self) -> Result<(), String> {
        let mut used = Vec::new();
        fn collect(ty: &Ty, used: &mut Vec<String>) {
            match &ty.kind {
                Kind::Named(name) => used.push(name.clone()),
                Kind::Array(inner) | Kind::Map(inner) => collect(inner, used),
                _ => {}
            }
        }
        for endpoint in &self.endpoints {
            collect(&endpoint.returns, &mut used);
        }
        for ty in self.resources.values().flatten().map(|(_, ty)| ty) {
            collect(ty, &mut used);
        }
        for name in used {
            if !self.enums.contains_key(&name) && !self.resources.contains_key(&name) {
                return Err(format!("`{name}` is neither an enum nor a resource"));
            }
        }
        Ok(())
    }

    /// The type an endpoint answers with.
    pub fn returns(&self, method: &str, path: &str) -> &Ty {
        &self
            .endpoints
            .iter()
            .find(|endpoint| endpoint.method == method && endpoint.path == path)
            .unwrap_or_else(|| panic!("the shape file has no {method} {path}"))
            .returns
    }

    /// What is wrong with `value` as an answer of `method path`; empty when it is right.
    pub fn check(&self, method: &str, path: &str, value: &Value) -> Vec<Mismatch> {
        self.check_as(self.returns(method, path), value)
    }

    /// What is wrong with `value` as a `ty`.
    pub fn check_as(&self, ty: &Ty, value: &Value) -> Vec<Mismatch> {
        let mut found = Vec::new();
        self.walk(ty, value, "$", &mut found);
        found
    }

    fn walk(&self, ty: &Ty, value: &Value, at: &str, found: &mut Vec<Mismatch>) {
        let mut wrong = |what: String| {
            found.push(Mismatch {
                at: at.to_owned(),
                what,
            });
        };
        if value.is_null() {
            if !ty.nullable && ty.kind != Kind::Any {
                wrong(format!("null where {:?} is not nullable", ty.kind));
            }
            return;
        }
        match (&ty.kind, value) {
            (Kind::Any, _) => {}
            (Kind::String, Value::String(_)) | (Kind::Bool, Value::Bool(_)) => {}
            (Kind::Number, Value::Number(_)) => {}
            (Kind::Int, Value::Number(n))
                if is_whole(n, i64::from(i32::MIN), i64::from(i32::MAX)) => {}
            (Kind::Long, Value::Number(n)) if is_whole(n, i64::MIN, i64::MAX) => {}
            (Kind::DateTime, Value::String(text)) if is_datetime(text) => {}
            (Kind::Array(item), Value::Array(items)) => {
                for (index, element) in items.iter().enumerate() {
                    self.walk(item, element, &format!("{at}[{index}]"), found);
                }
            }
            (Kind::Map(item), Value::Object(members)) => {
                for (key, element) in members {
                    self.walk(item, element, &format!("{at}.{key}"), found);
                }
            }
            (Kind::Named(name), value) => {
                if let Some(values) = self.enums.get(name) {
                    match value.as_str() {
                        Some(text) if values.iter().any(|known| known == text) => {}
                        _ => wrong(format!("{value} is not one of {name}: {values:?}")),
                    }
                } else if let Value::Object(members) = value {
                    self.walk_resource(name, members, at, found);
                } else {
                    wrong(format!("{} where {name} is an object", kind_of(value)));
                }
            }
            (kind, value) => wrong(format!("{} where {kind:?} was wanted", kind_of(value))),
        }
    }

    fn walk_resource(
        &self,
        name: &str,
        members: &Map<String, Value>,
        at: &str,
        found: &mut Vec<Mismatch>,
    ) {
        let fields = &self.resources[name];
        for (field, ty) in fields {
            match members.get(field) {
                Some(value) => self.walk(ty, value, &format!("{at}.{field}"), found),
                None => found.push(Mismatch {
                    at: format!("{at}.{field}"),
                    what: "the field is missing".to_owned(),
                }),
            }
        }
        for key in members.keys() {
            if !fields.iter().any(|(field, _)| field == key) {
                found.push(Mismatch {
                    at: format!("{at}.{key}"),
                    what: format!("{name} has no such field"),
                });
            }
        }
    }

    /// The smallest value that is right for `ty`: the first of an enum, an empty list, every
    /// field of a resource. For the harness's own tests, which need a right answer to break.
    pub fn sample(&self, ty: &Ty) -> Value {
        self.sample_at(ty, 0)
    }

    /// `depth` counts the lists on the way down, and a list that deep is empty, so a resource
    /// that holds a list of itself ends.
    fn sample_at(&self, ty: &Ty, depth: usize) -> Value {
        match &ty.kind {
            Kind::String => Value::String("text".to_owned()),
            Kind::Int | Kind::Long => Value::from(1),
            Kind::Number => Value::from(1.5),
            Kind::Bool => Value::Bool(true),
            Kind::DateTime => Value::String("2023-11-14T22:13:20Z".to_owned()),
            Kind::Any => Value::Null,
            Kind::Array(_) if depth >= 3 => Value::Array(Vec::new()),
            Kind::Array(item) => Value::Array(vec![self.sample_at(item, depth + 1)]),
            Kind::Map(item) => Value::Object(
                [("key".to_owned(), self.sample_at(item, depth))]
                    .into_iter()
                    .collect(),
            ),
            Kind::Named(name) => match self.enums.get(name) {
                Some(values) => Value::String(values[0].clone()),
                None => Value::Object(
                    self.resources[name]
                        .iter()
                        .map(|(field, ty)| (field.clone(), self.sample_at(ty, depth)))
                        .collect(),
                ),
            },
        }
    }

    /// Whether the value at `pointer` (a JSON pointer, empty for the root) of an answer of type
    /// `ty` is a `map`, whose keys are the data's own and not the shape's.
    pub fn is_map_at(&self, ty: &Ty, pointer: &str) -> bool {
        let mut here = ty;
        for segment in pointer.split('/').skip(1) {
            here = match &here.kind {
                Kind::Array(item) | Kind::Map(item) => item,
                Kind::Named(name) => {
                    let Some(fields) = self.resources.get(name) else {
                        return false;
                    };
                    let Some((_, field)) = fields.iter().find(|(field, _)| field == segment) else {
                        return false;
                    };
                    field
                }
                _ => return false,
            };
        }
        matches!(here.kind, Kind::Map(_))
    }

    /// The names of the fields of a resource, by name.
    pub fn fields_of(&self, name: &str) -> Vec<&str> {
        self.resources[name]
            .iter()
            .map(|(field, _)| field.as_str())
            .collect()
    }
}
