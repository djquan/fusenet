//! The changes to the settings file that the SABnzbd API's `set_config` and `del_config` may
//! make: the allowlist of the plan's "SABnzbd API tiers" as a type.
//!
//! A [`ConfigChange`] can name only a category's `name`, `dir`, `pp`, `priority` and `newznab`,
//! the deletion of a category other than `*`, the `[downloads]` keys `no_dupes`,
//! `history_retention`, `download_free`, `bandwidth_max` and `default_pp`, and the reset of those
//! five to what a file that does not say has. Nothing else of the file can be said in it, so a
//! request cannot write a path outside the category rule, a script name, a key or a server, and
//! cannot take any of them out. `sab::set_config` turns a request into one or refuses it, and
//! [`apply`] is the only place that edits the document for it. The caller runs [`apply`] on the
//! config writer, which checks the result with `Settings::parse` before the file is replaced.

use fusenet::ByteRate;
use fusenet_config::toml_edit::{
    Array, ArrayOfTables, DocumentMut, Item, Table, TableLike, Value, value,
};
use fusenet_config::{ByteSize, HistoryRetention, NoDupes, Pp, Priority};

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

/// The kind of limit `history_retention` puts on history.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetentionKind {
    /// Nothing is let go.
    All,
    /// Jobs older than a number of days.
    Days,
    /// All but a number of the last jobs.
    Number,
}

/// What `set_config` says of `history_retention`, which the file holds as one value, `all`,
/// `days:N` or `number:N`, and 4.5.4 holds as two settings (the kind and the number) and, before
/// 4.5, as one text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetentionChange {
    /// The kind of limit, with the count the file has now, of either kind.
    Kind(RetentionKind),
    /// The count, of the kind the file has now.
    Count(u32),
    /// Both at once, as `30d` or `500`.
    Whole(HistoryRetention),
}

/// A kind of retention that needs a count, or a count that needs a kind, when the file holds
/// `all`, which has neither: there is nothing to take it from, and a made-up one would let go of
/// history.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoCount;

impl RetentionChange {
    /// What the file should say, given what it says now.
    fn resolve(self, now: HistoryRetention) -> Result<HistoryRetention, NoCount> {
        use HistoryRetention::{All, Days, Number};
        match (self, now) {
            (Self::Whole(retention), _) => Ok(retention),
            (Self::Kind(RetentionKind::All), _) => Ok(All),
            (Self::Kind(RetentionKind::Days), Days(n) | Number(n)) => Ok(Days(n)),
            (Self::Kind(RetentionKind::Number), Days(n) | Number(n)) => Ok(Number(n)),
            (Self::Count(n), Days(_)) => Ok(Days(n)),
            (Self::Count(n), Number(_)) => Ok(Number(n)),
            (Self::Kind(_) | Self::Count(_), All) => Err(NoCount),
        }
    }
}

/// The settings that `set_config_default` may put back to their default: the five `[downloads]`
/// keys that `set_config` may write, and no other. Each is a key of the file whose absence is the
/// default, so a reset takes the key out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resettable {
    /// `no_dupes`.
    NoDupes,
    /// `history_retention`, which 4.5.4 holds as `history_retention`, `history_retention_option` and
    /// `history_retention_number`.
    HistoryRetention,
    /// `download_free`.
    DownloadFree,
    /// `bandwidth_max`.
    BandwidthMax,
    /// `default_pp`.
    DefaultPp,
}

impl Resettable {
    /// The key of `[downloads]`.
    fn key(self) -> &'static str {
        match self {
            Self::NoDupes => "no_dupes",
            Self::HistoryRetention => "history_retention",
            Self::DownloadFree => "download_free",
            Self::BandwidthMax => "bandwidth_max",
            Self::DefaultPp => "default_pp",
        }
    }
}

/// A change to the settings file, which `set_config`, `del_config` or `set_config_default` asked
/// for and the allowlist lets through.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigChange {
    /// `set_config` on a category.
    SetCategory(CategorySet),
    /// `del_config` on a category. A category that is not there is already deleted.
    DeleteCategory(Deletable),
    /// `[downloads] no_dupes`.
    SetNoDupes(NoDupes),
    /// `[downloads] history_retention`.
    SetRetention(RetentionChange),
    /// `[downloads] download_free`. None takes the setting out.
    SetDownloadFree(Option<ByteSize>),
    /// `[downloads] bandwidth_max`. None takes the setting out.
    SetBandwidthMax(Option<ByteRate>),
    /// `[downloads] default_pp`.
    SetDefaultPp(Pp),
    /// `set_config_default`: each of these keys of `[downloads]` leaves the file, with the comment
    /// above it and the one after its value, so the setting is what a file that does not say
    /// has. A key that is not there stays not there, and a file with none of them is not changed.
    Reset(Vec<Resettable>),
}

/// Edits `document` as `change` says, keeping its comments and order, and every key it does not
/// name. `retention` is the `history_retention` the file has now. The result is not checked here:
/// `ConfigFile::edit` does that before it writes. On an error `document` is as it was.
pub fn apply(
    document: &mut DocumentMut,
    retention: HistoryRetention,
    change: &ConfigChange,
) -> Result<(), NoCount> {
    match change {
        ConfigChange::SetCategory(set) => {
            if let Some(tables) = tables(document, "category", true) {
                set_category(tables, set);
            }
        }
        ConfigChange::DeleteCategory(name) => {
            if let Some(tables) = tables(document, "category", false) {
                let wanted = name.as_str().to_lowercase();
                tables.retain(|table| !is_named(table, &wanted));
            }
        }
        ConfigChange::SetNoDupes(policy) => {
            set_download(document, "no_dupes", Some(Value::from(policy.name())));
        }
        ConfigChange::SetRetention(change) => {
            let text = retention_text(change.resolve(retention)?);
            set_download(document, "history_retention", Some(Value::from(text)));
        }
        ConfigChange::SetDownloadFree(size) => {
            let text = size.map(|size| Value::from(size.bytes().to_string()));
            set_download(document, "download_free", text);
        }
        ConfigChange::SetBandwidthMax(rate) => {
            let text = rate.map(|rate| Value::from(rate.bytes_per_second().to_string()));
            set_download(document, "bandwidth_max", text);
        }
        ConfigChange::SetDefaultPp(pp) => {
            set_download(
                document,
                "default_pp",
                Some(Value::from(i64::from(pp.number()))),
            );
        }
        ConfigChange::Reset(keys) => {
            for key in keys {
                set_download(document, key.key(), None);
            }
        }
    }
    Ok(())
}

/// How the file writes a retention.
fn retention_text(retention: HistoryRetention) -> String {
    match retention {
        HistoryRetention::All => "all".to_owned(),
        HistoryRetention::Days(n) => format!("days:{n}"),
        HistoryRetention::Number(n) => format!("number:{n}"),
    }
}

/// Gives `[downloads] key` the value `new`, or takes the key out when there is none.
fn set_download(document: &mut DocumentMut, key: &str, new: Option<Value>) {
    match new {
        Some(new) => {
            let item = document
                .entry("downloads")
                .or_insert_with(|| Item::Table(Table::new()));
            if let Some(table) = item.as_table_like_mut() {
                put(table, key, new);
            }
        }
        None => {
            if let Some(table) = document
                .get_mut("downloads")
                .and_then(Item::as_table_like_mut)
            {
                table.remove(key);
            }
        }
    }
}

/// The file's `[[key]]` tables. A list written inline, `key = [{ name = "tv" }]`, is turned into
/// tables so that it can be edited in place. With `create` false a file with none has none.
pub(crate) fn tables<'a>(
    document: &'a mut DocumentMut,
    key: &str,
    create: bool,
) -> Option<&'a mut ArrayOfTables> {
    if !create && !document.contains_key(key) {
        return None;
    }
    let item = document
        .entry(key)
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
pub(crate) fn put(table: &mut dyn TableLike, key: &str, mut new: Value) {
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

/// Gives the secret `key` the value `given` in place of the one the table has, wherever that came
/// from, or leaves it for `None`.
pub(crate) fn put_secret(table: &mut dyn TableLike, key: &str, given: Option<&str>) {
    let Some(given) = given else {
        return;
    };
    table.remove(&format!("{key}_env"));
    table.remove(&format!("{key}_file"));
    put(table, key, Value::from(given));
}
