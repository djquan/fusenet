//! Systematic single mutations of a JSON document, to prove the comparator catches each one.
//!
//! Every node of the document (the root, every object member, every array element) is a site.
//! At each site there is one type flip per other JSON type, plus the structural mutations below.
//! Each [`Mutant`] changes exactly one site.

use serde_json::{Map, Number, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    Null,
    Bool,
    Number,
    String,
    Array,
    Object,
}

pub const ALL_KINDS: [Kind; 6] = [
    Kind::Null,
    Kind::Bool,
    Kind::Number,
    Kind::String,
    Kind::Array,
    Kind::Object,
];

pub fn kind_of(value: &Value) -> Kind {
    match value {
        Value::Null => Kind::Null,
        Value::Bool(_) => Kind::Bool,
        Value::Number(_) => Kind::Number,
        Value::String(_) => Kind::String,
        Value::Array(_) => Kind::Array,
        Value::Object(_) => Kind::Object,
    }
}

/// A smallest value of a type: the replacement a type flip writes.
pub fn sample(kind: Kind) -> Value {
    match kind {
        Kind::Null => Value::Null,
        Kind::Bool => Value::Bool(true),
        Kind::Number => Value::Number(Number::from(0)),
        Kind::String => Value::String("x".into()),
        Kind::Array => Value::Array(Vec::new()),
        Kind::Object => Value::Object(Map::new()),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    Key(String),
    Index(usize),
}

pub type Path = Vec<Step>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mutation {
    /// The node becomes the smallest value of another type.
    Flip(Kind),
    /// A non-empty array becomes `[]`.
    Empty,
    /// An object member is removed.
    RemoveKey,
    /// An object gains a member the document does not have.
    AddKey,
}

#[derive(Debug, Clone)]
pub struct Mutant {
    pub path: Path,
    pub mutation: Mutation,
    pub value: Value,
}

pub fn render_path(path: &[Step]) -> String {
    let mut out = String::from("$");
    for step in path {
        match step {
            Step::Key(k) => {
                out.push('.');
                out.push_str(k);
            }
            Step::Index(i) => out.push_str(&format!("[{i}]")),
        }
    }
    out
}

fn visit(value: &Value, path: &mut Path, f: &mut impl FnMut(&Value, &Path)) {
    f(value, path);
    match value {
        Value::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                path.push(Step::Index(i));
                visit(item, path, f);
                path.pop();
            }
        }
        Value::Object(map) => {
            for (k, v) in map {
                path.push(Step::Key(k.clone()));
                visit(v, path, f);
                path.pop();
            }
        }
        _ => {}
    }
}

fn get_mut<'a>(root: &'a mut Value, path: &[Step]) -> Option<&'a mut Value> {
    let mut node = root;
    for step in path {
        node = match (step, node) {
            (Step::Key(k), Value::Object(m)) => m.get_mut(k)?,
            (Step::Index(i), Value::Array(a)) => a.get_mut(*i)?,
            _ => return None,
        };
    }
    Some(node)
}

/// Every mutant of `doc`: the type flips and the structural mutations, one site each.
pub fn mutants(doc: &Value) -> Vec<Mutant> {
    let mut sites: Vec<(Path, Value)> = Vec::new();
    visit(doc, &mut Vec::new(), &mut |v, p| {
        sites.push((p.clone(), v.clone()))
    });
    let mut out = Vec::new();
    let mut push = |path: &Path, mutation: Mutation, edit: &dyn Fn(&mut Value)| {
        let mut value = doc.clone();
        if path.is_empty() {
            edit(&mut value);
        } else if let Some(node) = get_mut(&mut value, path) {
            edit(node);
        }
        out.push(Mutant {
            path: path.clone(),
            mutation,
            value,
        });
    };
    for (path, node) in &sites {
        for kind in ALL_KINDS {
            if kind != kind_of(node) {
                push(path, Mutation::Flip(kind), &|n| *n = sample(kind));
            }
        }
        match node {
            Value::Array(items) if !items.is_empty() => {
                push(path, Mutation::Empty, &|n| *n = Value::Array(Vec::new()));
            }
            Value::Object(map) => {
                for key in map.keys() {
                    let key = key.clone();
                    push(path, Mutation::RemoveKey, &move |n| {
                        if let Value::Object(m) = n {
                            m.remove(&key);
                        }
                    });
                }
                push(path, Mutation::AddKey, &|n| {
                    if let Value::Object(m) = n {
                        m.insert("fusenet_extra_key".into(), Value::Bool(true));
                    }
                });
            }
            _ => {}
        }
    }
    out
}

/// A second, structurally different description of a document: every (path, type) pair, with
/// array elements collapsed to `[]`. Two documents with equal facts have the same shape. The
/// comparator and this function are written separately, so agreement between them is evidence.
pub fn facts(doc: &Value) -> std::collections::BTreeSet<(String, Kind)> {
    fn walk(v: &Value, path: &str, out: &mut std::collections::BTreeSet<(String, Kind)>) {
        out.insert((path.to_owned(), kind_of(v)));
        match v {
            Value::Array(items) => {
                for item in items {
                    walk(item, &format!("{path}[]"), out);
                }
            }
            Value::Object(map) => {
                for (k, item) in map {
                    walk(item, &format!("{path}.{k}"), out);
                }
            }
            _ => {}
        }
    }
    let mut out = std::collections::BTreeSet::new();
    walk(doc, "$", &mut out);
    out
}
