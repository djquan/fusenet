//! The changes to `[[indexer]]` that the Indexers page may make, as a type: add one, change the
//! fields the page has a form for, switch one on or off, delete one. Like [`crate::config_edit`]
//! it can say nothing else: not a `download` mode, not a `timeout`, not another table. The
//! caller runs [`apply`] on the config writer, which checks the result with `Settings::parse`
//! before the file is replaced, so a change that makes the file invalid writes nothing.
//!
//! [`Fields::from_form`] is the one place text from a form becomes a value, and its messages are
//! what the page tells the person who typed it.

use fusenet_config::toml_edit::{DocumentMut, Item, Table, Value, value};
use std::time::Duration;

use fusenet_config::{DownloadMode, HttpUrl, Indexer, IndexerId, LimitsUnit};

use crate::config_edit::{put, tables};
use crate::settings::Snapshot;

/// The longest name an indexer may be given.
const NAME_MAX: usize = 100;

/// The default priority of an indexer.
const DEFAULT_PRIORITY: u8 = 25;

/// What the form of an indexer says, as the person typed it.
#[derive(Debug, Clone, Copy)]
pub struct Raw<'a> {
    pub name: &'a str,
    pub url: &'a str,
    pub api_path: &'a str,
    /// `None` for a form with no such field, which is the default priority.
    pub priority: Option<&'a str>,
    pub query_limit: &'a str,
    pub grab_limit: &'a str,
    /// `None` for a form with no such field, which is a day.
    pub limits_unit: Option<&'a str>,
    pub allow_private: bool,
}

/// What an indexer's form holds, checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fields {
    name: String,
    url: String,
    api_path: String,
    priority: u8,
    query_limit: Option<u32>,
    grab_limit: Option<u32>,
    unit: LimitsUnit,
    allow_private: bool,
}

/// The field of the form that is at fault, by its name, and the sentence for the person.
pub type FieldError = (&'static str, String);

impl Fields {
    /// Checks a form. The error is a sentence for the person who typed it.
    pub fn from_form(raw: &Raw<'_>) -> Result<Self, String> {
        Self::check(raw).map_err(|(_, text)| text)
    }

    /// Checks a form, and says which field is at fault.
    pub fn check(raw: &Raw<'_>) -> Result<Self, FieldError> {
        let name = raw.name.trim();
        if name.is_empty() {
            return Err(("name", "Name the indexer: the name is empty.".to_owned()));
        }
        if name.chars().count() > NAME_MAX || name.chars().any(char::is_control) {
            return Err((
                "name",
                format!(
                    "The name must be at most {NAME_MAX} characters, with no control characters."
                ),
            ));
        }
        let url = raw.url.trim().parse::<HttpUrl>().map_err(|error| {
            (
                "url",
                format!(
                    "The address is not one fusenet can use: {error}. Write it like https://indexer.example"
                ),
            )
        })?;
        let api_path = match raw.api_path.trim() {
            "" => "/api",
            path => path,
        };
        if !api_path.starts_with('/')
            || api_path.contains(['?', '#'])
            || api_path
                .chars()
                .any(|c| c.is_control() || c.is_whitespace())
        {
            return Err((
                "api_path",
                "The API path must start with / and hold no query or spaces, like /api.".to_owned(),
            ));
        }
        let priority = match raw.priority.map(str::trim) {
            None => DEFAULT_PRIORITY,
            Some(text) => text
                .parse::<u8>()
                .ok()
                .filter(|priority| (1..=50).contains(priority))
                .ok_or((
                    "priority",
                    "Priority is a whole number from 1 to 50. A lower number is asked first."
                        .to_owned(),
                ))?,
        };
        let unit = match raw.limits_unit.map(str::trim) {
            None => LimitsUnit::default(),
            Some(text) => LimitsUnit::ALL
                .iter()
                .copied()
                .find(|unit| unit.name() == text)
                .ok_or(("limits_unit", "Unit must be hour or day.".to_owned()))?,
        };
        Ok(Self {
            name: name.to_owned(),
            url: url.as_str().to_owned(),
            api_path: api_path.to_owned(),
            priority,
            query_limit: limit(raw.query_limit, "Search limit")
                .map_err(|text| ("query_limit", text))?,
            grab_limit: limit(raw.grab_limit, "Grab limit").map_err(|text| ("grab_limit", text))?,
            unit,
            allow_private: raw.allow_private,
        })
    }

    /// The name, as it will be written.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The address, as it will be written.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// The API path, as it will be written.
    pub fn api_path(&self) -> &str {
        &self.api_path
    }

    /// Whether the indexer may reach private addresses.
    pub fn allow_private(&self) -> bool {
        self.allow_private
    }

    /// The indexer these fields make: over `base` when the form is an edit of it (keeping its
    /// timeout and extra parameters), else a new one with `id`. Not written anywhere: a trial of
    /// it asks for its caps.
    pub fn indexer(&self, id: IndexerId, base: Option<&Indexer>) -> Option<Indexer> {
        let url = self.url.parse::<HttpUrl>().ok()?;
        let mut indexer = base.cloned().unwrap_or(Indexer {
            id,
            name: String::new(),
            url: url.clone(),
            api_path: String::new(),
            api_key: None,
            enabled: true,
            allow_private: false,
            priority: DEFAULT_PRIORITY,
            query_limit: None,
            grab_limit: None,
            limits_unit: LimitsUnit::default(),
            timeout: Duration::from_secs(15),
            additional_parameters: String::new(),
            download: DownloadMode::default(),
        });
        indexer.name.clone_from(&self.name);
        indexer.url = url;
        indexer.api_path.clone_from(&self.api_path);
        indexer.priority = self.priority;
        indexer.query_limit = self.query_limit;
        indexer.grab_limit = self.grab_limit;
        indexer.limits_unit = self.unit;
        indexer.allow_private = self.allow_private;
        Some(indexer)
    }
}

/// Whether `fields` would clash with an indexer the settings already have, other than `except`:
/// the same name (in any case), or the same address, API path and key, which would list every
/// release twice. `key` is the key the indexer would have. The settings file itself is not
/// checked here, so a file that already has such a pair still loads.
pub fn clash(
    snap: &Snapshot,
    except: Option<IndexerId>,
    fields: &Fields,
    key: Option<&str>,
) -> Result<(), FieldError> {
    let others = || {
        snap.settings
            .indexers
            .iter()
            .filter(move |cfg| Some(cfg.id) != except)
    };
    if let Some(same) =
        others().find(|cfg| cfg.name.trim().to_lowercase() == fields.name.to_lowercase())
    {
        return Err((
            "name",
            format!("There is already an indexer called {}.", same.name),
        ));
    }
    let Some(key) = key else {
        return Ok(());
    };
    let address = fields.url.trim_end_matches('/');
    if let Some(same) = others().find(|cfg| {
        cfg.url.as_str().trim_end_matches('/') == address
            && cfg.api_path == fields.api_path
            && snap.indexer(cfg.id.get()).and_then(|(_, other)| other) == Some(key)
    }) {
        return Err((
            "url",
            format!("{} already has this address and key.", same.name),
        ));
    }
    Ok(())
}

/// A limit: empty for none, else a whole number of 1 or more.
fn limit(text: &str, what: &str) -> Result<Option<u32>, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    text.parse::<u32>()
        .ok()
        .filter(|limit| *limit >= 1)
        .map(Some)
        .ok_or_else(|| format!("{what} is a whole number of 1 or more, or empty for no limit."))
}

/// A change the page may make to the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// A new indexer. `key` is written in the file as `api_key`.
    Add {
        id: IndexerId,
        key: String,
        fields: Fields,
    },
    /// New values for the fields of the form. `key` is `None` to keep the key the file has, and
    /// replaces it, wherever it came from, when it is given.
    Update {
        id: IndexerId,
        key: Option<String>,
        fields: Fields,
    },
    /// Switches an indexer on or off.
    Enable(IndexerId, bool),
    /// Takes the indexer's table out of the file. The id is never given again: the server
    /// remembers every id it has had.
    Delete(IndexerId),
}

/// There is no `[[indexer]]` with this id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Missing(pub IndexerId);

fn id_of(table: &Table) -> Option<i64> {
    table.get("id").and_then(Item::as_integer)
}

fn table_of(
    tables: &mut fusenet_config::toml_edit::ArrayOfTables,
    id: IndexerId,
) -> Result<&mut Table, Missing> {
    tables
        .iter_mut()
        .find(|table| id_of(table) == Some(i64::from(id.get())))
        .ok_or(Missing(id))
}

/// Edits `document` as `change` says, keeping its comments, its order and every key the change
/// does not name. The result is not checked here: `ConfigFile::edit` does that before it
/// writes. On an error `document` is as it was.
pub fn apply(document: &mut DocumentMut, change: &Change) -> Result<(), Missing> {
    match change {
        Change::Add { id, key, fields } => {
            let tables = tables(document, "indexer", true).ok_or(Missing(*id))?;
            let mut table = Table::new();
            table["id"] = value(i64::from(id.get()));
            tables.push(table);
            let index = tables.len() - 1;
            let table = tables.get_mut(index).ok_or(Missing(*id))?;
            put(table, "api_key", Value::from(key.as_str()));
            write_fields(table, fields);
        }
        Change::Update { id, key, fields } => {
            let tables = tables(document, "indexer", false).ok_or(Missing(*id))?;
            let table = table_of(tables, *id)?;
            if let Some(key) = key {
                table.remove("api_key_env");
                table.remove("api_key_file");
                put(table, "api_key", Value::from(key.as_str()));
            }
            write_fields(table, fields);
        }
        Change::Enable(id, on) => {
            let tables = tables(document, "indexer", false).ok_or(Missing(*id))?;
            let table = table_of(tables, *id)?;
            if *on {
                table.remove("enabled");
            } else {
                put(table, "enabled", Value::from(false));
            }
        }
        Change::Delete(id) => {
            let tables = tables(document, "indexer", false).ok_or(Missing(*id))?;
            table_of(tables, *id)?;
            tables.retain(|table| id_of(table) != Some(i64::from(id.get())));
        }
    }
    Ok(())
}

/// Writes the fields of a form into an indexer's table. A field that has its default value is
/// left out of a table that does not have it, so a new indexer's table says only what is not the
/// default.
fn write_fields(table: &mut Table, fields: &Fields) {
    put(table, "name", Value::from(fields.name.as_str()));
    put(table, "url", Value::from(fields.url.as_str()));
    keep_default(table, "api_path", &fields.api_path, "/api");
    if fields.priority != DEFAULT_PRIORITY || table.contains_key("priority") {
        put(table, "priority", Value::from(i64::from(fields.priority)));
    }
    for (key, limit) in [
        ("query_limit", fields.query_limit),
        ("grab_limit", fields.grab_limit),
    ] {
        match limit {
            Some(limit) => put(table, key, Value::from(i64::from(limit))),
            None => {
                table.remove(key);
            }
        }
    }
    keep_default(
        table,
        "limits_unit",
        fields.unit.name(),
        LimitsUnit::default().name(),
    );
    if fields.allow_private {
        put(table, "allow_private", Value::from(true));
    } else {
        table.remove("allow_private");
    }
}

/// Gives `key` the text `new`, unless it is the default and the table has no such key.
fn keep_default(table: &mut Table, key: &str, new: &str, default: &str) {
    if new != default || table.contains_key(key) {
        put(table, key, Value::from(new));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u16) -> IndexerId {
        IndexerId::new(n).unwrap()
    }

    fn raw<'a>() -> Raw<'a> {
        Raw {
            name: "NZBgeek",
            url: "https://api.nzbgeek.info",
            api_path: "/api",
            priority: None,
            query_limit: "",
            grab_limit: "",
            limits_unit: None,
            allow_private: false,
        }
    }

    #[test]
    fn a_refused_form_names_the_field_at_fault() {
        for (change, field) in [
            (Raw { name: " ", ..raw() }, "name"),
            (
                Raw {
                    url: "nope",
                    ..raw()
                },
                "url",
            ),
            (
                Raw {
                    api_path: "api",
                    ..raw()
                },
                "api_path",
            ),
            (
                Raw {
                    priority: Some("99"),
                    ..raw()
                },
                "priority",
            ),
            (
                Raw {
                    query_limit: "x",
                    ..raw()
                },
                "query_limit",
            ),
            (
                Raw {
                    grab_limit: "0",
                    ..raw()
                },
                "grab_limit",
            ),
            (
                Raw {
                    limits_unit: Some("week"),
                    ..raw()
                },
                "limits_unit",
            ),
        ] {
            let (at, text) = Fields::check(&change).unwrap_err();
            assert_eq!(at, field, "{text}");
            assert_eq!(Fields::from_form(&change).unwrap_err(), text);
        }
    }

    #[test]
    fn the_fields_make_the_indexer_a_trial_asks_and_an_edit_keeps_what_the_form_has_no_field_for() {
        let made = fields(&Raw {
            priority: Some("7"),
            query_limit: "50",
            allow_private: true,
            ..raw()
        });
        let new = made.indexer(id(4), None).unwrap();
        assert_eq!(
            (
                new.id,
                new.name.as_str(),
                new.priority,
                new.query_limit,
                new.allow_private
            ),
            (id(4), "NZBgeek", 7, Some(50), true)
        );
        assert_eq!(new.timeout, Duration::from_secs(15));
        let mut base = new.clone();
        base.timeout = Duration::from_secs(40);
        base.additional_parameters = "&extended=1".to_owned();
        let edited = fields(&raw()).indexer(id(4), Some(&base)).unwrap();
        assert_eq!(edited.timeout, Duration::from_secs(40));
        assert_eq!(edited.additional_parameters, "&extended=1");
        assert_eq!(edited.priority, 25, "the form's own fields are the form's");
    }

    fn fields(raw: &Raw<'_>) -> Fields {
        Fields::from_form(raw).unwrap()
    }

    fn doc(text: &str) -> DocumentMut {
        text.parse().unwrap()
    }

    const FILE: &str = "# my indexers\n[web]\nlisten = \"0.0.0.0:7272\"\n\n[[indexer]]\nid = 1\nname = \"One\" # the first\nurl = \"http://one.example\"\napi_key_env = \"ONE_KEY\"\n\n[[indexer]]\nid = 2\nname = \"Two\"\nurl = \"http://two.example\"\napi_key = \"two-key\"\nenabled = false\ndownload = \"redirect\"\n";

    #[test]
    fn a_form_with_nothing_wrong_gives_the_fields_and_defaults_fill_what_it_leaves() {
        let found = fields(&raw());
        assert_eq!(found.priority, 25);
        assert_eq!(found.unit, LimitsUnit::Day);
        assert_eq!(found.api_path, "/api");
        let mut all = raw();
        all.priority = Some(" 7 ");
        all.query_limit = " 100";
        all.grab_limit = "5 ";
        all.limits_unit = Some("hour");
        all.allow_private = true;
        all.api_path = " ";
        let found = fields(&all);
        assert_eq!(
            (found.priority, found.query_limit, found.grab_limit),
            (7, Some(100), Some(5))
        );
        assert_eq!(found.unit, LimitsUnit::Hour);
        assert!(found.allow_private);
        assert_eq!(found.api_path, "/api", "a blank path is the default");
    }

    #[test]
    fn each_thing_that_is_wrong_is_a_sentence_about_that_field() {
        let wrong = |change: fn(&mut Raw<'static>), word: &str| {
            let mut form = Raw {
                name: "X",
                url: "http://x.example",
                api_path: "/api",
                priority: Some("5"),
                query_limit: "",
                grab_limit: "",
                limits_unit: Some("day"),
                allow_private: false,
            };
            change(&mut form);
            let error = Fields::from_form(&form).unwrap_err();
            assert!(error.contains(word), "{word}: {error}");
        };
        wrong(|f| f.name = "  ", "name");
        wrong(|f| f.name = "bell\u{7}", "name");
        wrong(|f| f.url = "ftp://x.example", "address");
        wrong(|f| f.url = "http://user:pw@x.example", "address");
        wrong(|f| f.url = "http://x.example/?apikey=k", "address");
        wrong(|f| f.api_path = "api", "path");
        wrong(|f| f.api_path = "/a b", "path");
        wrong(|f| f.api_path = "/api#x", "path");
        for priority in ["0", "51", "-1", "x", "", "256", "2.5"] {
            let mut form = raw();
            form.priority = Some(priority);
            assert!(
                Fields::from_form(&form).unwrap_err().contains("Priority"),
                "{priority}"
            );
        }
        for limit in ["0", "-1", "x", "1.5", "99999999999"] {
            let mut form = raw();
            form.query_limit = limit;
            assert!(
                Fields::from_form(&form)
                    .unwrap_err()
                    .contains("Search limit"),
                "{limit}"
            );
            form.query_limit = "";
            form.grab_limit = limit;
            assert!(
                Fields::from_form(&form).unwrap_err().contains("Grab limit"),
                "{limit}"
            );
        }
        let mut form = raw();
        form.limits_unit = Some("week");
        assert!(Fields::from_form(&form).unwrap_err().contains("Unit"));
    }

    #[test]
    fn a_new_indexer_says_only_what_is_not_the_default_and_the_rest_of_the_file_is_untouched() {
        let mut document = doc(FILE);
        let mut form = raw();
        form.allow_private = true;
        let change = Change::Add {
            id: id(3),
            key: "k\"ey\\".to_owned(),
            fields: fields(&form),
        };
        apply(&mut document, &change).unwrap();
        let text = document.to_string();
        assert!(text.starts_with(FILE.trim_end()), "{text}");
        let added = &text[FILE.trim_end().len()..];
        for line in [
            "id = 3",
            "name = \"NZBgeek\"",
            "url = \"https://api.nzbgeek.info\"",
            "allow_private = true",
        ] {
            assert!(added.contains(line), "{line} in {added}");
        }
        assert!(
            !added.contains("priority")
                && !added.contains("api_path")
                && !added.contains("limits_unit")
        );
        let parsed = doc(&text);
        let key = parsed["indexer"]
            .as_array_of_tables()
            .unwrap()
            .iter()
            .find(|table| id_of(table) == Some(3))
            .unwrap()["api_key"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!(key, "k\"ey\\", "a quote and a backslash in a key survive");
    }

    #[test]
    fn an_update_changes_the_form_fields_and_keeps_comments_the_key_and_what_the_form_has_no_field_for()
     {
        let mut document = doc(FILE);
        let mut form = raw();
        form.name = "Two renamed";
        form.url = "http://two.example";
        form.priority = Some("3");
        form.query_limit = "50";
        form.limits_unit = Some("hour");
        form.allow_private = true;
        apply(
            &mut document,
            &Change::Update {
                id: id(2),
                key: None,
                fields: fields(&form),
            },
        )
        .unwrap();
        let text = document.to_string();
        assert!(text.contains("name = \"Two renamed\""), "{text}");
        assert!(text.contains("priority = 3"));
        assert!(text.contains("query_limit = 50"));
        assert!(text.contains("limits_unit = \"hour\""));
        assert!(text.contains("allow_private = true"));
        assert!(text.contains("api_key = \"two-key\""), "the key is kept");
        assert!(
            text.contains("enabled = false"),
            "what the form does not say is kept"
        );
        assert!(text.contains("download = \"redirect\""));
        assert!(
            text.contains("name = \"One\" # the first"),
            "the other table and its comment"
        );
        assert!(text.starts_with("# my indexers\n"));

        let mut again = raw();
        again.name = "Two renamed";
        again.url = "http://two.example";
        again.priority = Some("25");
        apply(
            &mut document,
            &Change::Update {
                id: id(2),
                key: None,
                fields: fields(&again),
            },
        )
        .unwrap();
        let text = document.to_string();
        assert!(
            text.contains("priority = 25"),
            "a key that was there is written, default or not"
        );
        assert!(!text.contains("query_limit") && !text.contains("allow_private"));
        assert!(
            text.contains("limits_unit = \"day\""),
            "a key that was there says the default"
        );
    }

    #[test]
    fn a_new_key_replaces_every_source_of_the_old_one() {
        let mut document = doc(FILE);
        apply(
            &mut document,
            &Change::Update {
                id: id(1),
                key: Some("fresh".to_owned()),
                fields: fields(&raw()),
            },
        )
        .unwrap();
        let text = document.to_string();
        assert!(text.contains("api_key = \"fresh\""), "{text}");
        assert!(!text.contains("api_key_env"), "{text}");
    }

    #[test]
    fn on_and_off_are_the_default_and_a_key_and_a_missing_indexer_changes_nothing() {
        let mut document = doc(FILE);
        apply(&mut document, &Change::Enable(id(2), true)).unwrap();
        assert!(!document.to_string().contains("enabled"));
        apply(&mut document, &Change::Enable(id(1), false)).unwrap();
        assert!(document.to_string().contains("enabled = false"));
        let before = document.to_string();
        for change in [
            Change::Enable(id(9), true),
            Change::Delete(id(9)),
            Change::Update {
                id: id(9),
                key: None,
                fields: fields(&raw()),
            },
        ] {
            assert_eq!(apply(&mut document, &change), Err(Missing(id(9))));
        }
        assert_eq!(document.to_string(), before);
        let mut empty = doc("[web]\nlisten = \"x\"\n");
        assert_eq!(
            apply(&mut empty, &Change::Delete(id(1))),
            Err(Missing(id(1)))
        );
        assert!(
            !empty.to_string().contains("indexer"),
            "no empty table was made"
        );
    }

    #[test]
    fn a_delete_takes_one_table_and_leaves_the_others_and_the_comments() {
        let mut document = doc(FILE);
        apply(&mut document, &Change::Delete(id(1))).unwrap();
        let text = document.to_string();
        assert!(!text.contains("One") && !text.contains("ONE_KEY"), "{text}");
        assert!(text.contains("name = \"Two\"") && text.contains("# my indexers"));
        apply(&mut document, &Change::Delete(id(2))).unwrap();
        let text = document.to_string();
        assert!(!text.contains("Two"));
        assert!(text.contains("listen"));
    }

    #[test]
    fn an_inline_list_of_indexers_is_edited_in_place() {
        let mut document =
            doc("indexer = [{ id = 4, name = \"Inline\", url = \"http://i.example\" }]\n");
        apply(&mut document, &Change::Enable(id(4), false)).unwrap();
        let text = document.to_string();
        assert!(
            text.contains("enabled = false") && text.contains("Inline"),
            "{text}"
        );
    }
}
