//! The changes to the settings file that the SABnzbd API's `set_config` and `del_config` may
//! make: the allowlist of the plan's "SABnzbd API tiers" as a type.
//!
//! A [`ConfigChange`] can name only a category's `name`, `dir`, `pp`, `priority` and `newznab`,
//! and the deletion of a category other than `*`. Nothing else of the file can be said in it, so
//! a request cannot write a path outside the category rule, a script name, a key or a server:
//! `sab::set_config` turns a request into one or refuses it, and [`apply`] is the only place
//! that edits the document for it. The caller runs [`apply`] on the config writer, which checks
//! the result with `Settings::parse` before the file is replaced.

use fusenet_config::toml_edit::{
    Array, ArrayOfTables, DocumentMut, Item, Table, TableLike, Value, value,
};
use fusenet_config::{Pp, Priority};

/// What a change does to one key of a table: leaves it, takes it out, or gives it a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field<T> {
    /// The key stays as it is.
    Keep,
    /// The key is taken out, so the setting is what it is with nothing said.
    Clear,
    /// The key gets this value.
    Set(T),
}

/// A category's `dir` as the API may write it: folder names joined by `/`, below `complete_dir`.
/// Every name is not empty, not `.` or `..` and at most 255 bytes, and nothing is a control
/// character or a backslash, so the path can neither leave `complete_dir` nor mean something else
/// on another system.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelativeDir(String);

impl RelativeDir {
    /// The longest name in a path that a file system takes.
    const MAX_NAME: usize = 255;

    /// `text` as a folder, or none if it is not a plain relative path.
    pub fn new(text: &str) -> Option<Self> {
        let plain = text
            .split('/')
            .all(|name| !matches!(name, "" | "." | "..") && name.len() <= Self::MAX_NAME)
            && !text.chars().any(|c| c.is_control() || c == '\\');
        plain.then(|| Self(text.to_owned()))
    }

    /// The path as the file writes it.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The name of a category that may be deleted: any but `*`, which every job without a category
/// goes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Deletable(String);

impl Deletable {
    /// `name`, unless it is the default category's.
    pub fn new(name: &str) -> Option<Self> {
        (name != "*").then(|| Self(name.to_owned()))
    }

    /// The name as the request gave it.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// What `set_config` says of a category. A category that is not in the file is added with these
/// and nothing else; one that is has only the fields said changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CategorySet {
    /// The category, matched without regard to case. A new one is stored in lower case, as
    /// SABnzbd stores it.
    pub name: String,
    /// Where its jobs go below `complete_dir`.
    pub dir: Option<RelativeDir>,
    /// The post-processing level its jobs get when the client says none.
    pub pp: Field<Pp>,
    /// The priority its jobs get when the client says none.
    pub priority: Option<Priority>,
    /// The Newznab categories it covers. None to leave them, an empty list to take them all out.
    pub newznab: Option<Vec<i64>>,
}

/// A change to the settings file, which `set_config` or `del_config` asked for and the allowlist
/// lets through.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigChange {
    /// `set_config` on a category.
    SetCategory(CategorySet),
    /// `del_config` on a category. A category that is not there is already deleted.
    DeleteCategory(Deletable),
}

/// Edits `document` as `change` says, keeping its comments and order, and every key it does not
/// name. The result is not checked here: `ConfigFile::edit` does that before it writes.
pub fn apply(document: &mut DocumentMut, change: &ConfigChange) {
    match change {
        ConfigChange::SetCategory(set) => {
            if let Some(tables) = categories(document, true) {
                set_category(tables, set);
            }
        }
        ConfigChange::DeleteCategory(name) => {
            if let Some(tables) = categories(document, false) {
                let wanted = name.as_str().to_lowercase();
                tables.retain(|table| !is_named(table, &wanted));
            }
        }
    }
}

/// The file's `[[category]]` tables. A list written inline, `category = [{ name = "tv" }]`, is
/// turned into tables so that it can be edited in place. With `create` false a file with no
/// category has none.
fn categories(document: &mut DocumentMut, create: bool) -> Option<&mut ArrayOfTables> {
    if !create && !document.contains_key("category") {
        return None;
    }
    let item = document
        .entry("category")
        .or_insert_with(|| Item::ArrayOfTables(ArrayOfTables::new()));
    if item.is_value() {
        let tables = std::mem::take(item)
            .into_array_of_tables()
            .unwrap_or_default();
        *item = Item::ArrayOfTables(tables);
    }
    item.as_array_of_tables_mut()
}

/// Whether `table` is the category `lower`, which is a name in lower case.
fn is_named(table: &Table, lower: &str) -> bool {
    table
        .get("name")
        .and_then(Item::as_str)
        .is_some_and(|name| name.to_lowercase() == lower)
}

fn set_category(tables: &mut ArrayOfTables, set: &CategorySet) {
    let lower = set.name.to_lowercase();
    let at = tables.iter().position(|table| is_named(table, &lower));
    let table = match at {
        Some(index) => tables.get_mut(index),
        None => {
            let mut table = Table::new();
            table["name"] = value(lower);
            tables.push(table);
            tables.get_mut(tables.len().saturating_sub(1))
        }
    };
    let Some(table) = table else {
        return;
    };
    if let Some(dir) = &set.dir {
        put(table, "dir", Value::from(dir.as_str()));
    }
    match set.pp {
        Field::Keep => {}
        Field::Clear => {
            table.remove("pp");
        }
        Field::Set(pp) => put(table, "pp", Value::from(i64::from(pp.number()))),
    }
    if let Some(priority) = set.priority {
        put(table, "priority", Value::from(priority.name()));
    }
    match set.newznab.as_deref() {
        None => {}
        Some([]) => {
            table.remove("newznab");
        }
        Some(numbers) => put(
            table,
            "newznab",
            Value::from(numbers.iter().copied().collect::<Array>()),
        ),
    }
}

/// Gives `key` of `table` the value `new`. A key that is there keeps its place and the comment
/// after its value; one that is not is added after the others.
fn put(table: &mut dyn TableLike, key: &str, mut new: Value) {
    match table.get_mut(key) {
        Some(Item::Value(old)) => {
            *new.decor_mut() = old.decor().clone();
            *old = new;
        }
        _ => {
            table.insert(key, Item::Value(new));
        }
    }
}
