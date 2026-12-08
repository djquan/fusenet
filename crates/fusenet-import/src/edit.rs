//! Changes to the settings document: the fields an import sets on a table, found to differ from
//! what the table has, and written without touching what the import does not name.

use fusenet_config::toml_edit::{Array, ArrayOfTables, DocumentMut, Item, Table, Value};

/// How a field meets what the table has.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Rule {
    /// The table gets this value.
    Set,
    /// The table keeps its list and gets the numbers of this one that it lacks.
    Union,
}

/// One key the source gives a value for.
#[derive(Clone)]
pub(crate) struct Field {
    pub key: &'static str,
    pub value: Value,
    /// What the table means when it has no such key. A new table is not given a field that holds
    /// it, and an existing one loses the key when the field holds it.
    pub default: Option<Value>,
    pub rule: Rule,
    /// Keys that say the same thing another way, which the field replaces: `password_env`.
    pub clears: &'static [&'static str],
}

impl Field {
    pub fn set(key: &'static str, value: impl Into<Value>) -> Self {
        Self {
            key,
            value: value.into(),
            default: None,
            rule: Rule::Set,
            clears: &[],
        }
    }

    pub fn or_default(mut self, default: impl Into<Value>) -> Self {
        self.default = Some(default.into());
        self
    }

    /// A secret written in the file, which replaces the same secret from `_env` or `_file`.
    pub fn secret(key: &'static str, clears: &'static [&'static str], plain: &str) -> Self {
        Self {
            clears,
            ..Self::set(key, plain)
        }
    }

    pub fn union(key: &'static str, numbers: &[u32]) -> Self {
        let mut list = Array::new();
        for number in numbers {
            list.push(i64::from(*number));
        }
        Self {
            rule: Rule::Union,
            ..Self::set(key, list)
        }
    }

    /// Whether `table` has what this field says already.
    fn holds(&self, table: &Table) -> bool {
        if self.clears.iter().any(|key| table.contains_key(key)) {
            return false;
        }
        match table.get(self.key) {
            None => self
                .default
                .as_ref()
                .is_some_and(|default| same(default, &self.value)),
            Some(item) => item.as_value().is_some_and(|have| match self.rule {
                Rule::Set => same(have, &self.value),
                Rule::Union => contains_all(have, &self.value),
            }),
        }
    }
}

/// Whether two values are the same, ignoring how they are written.
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::String(a), Value::String(b)) => a.value() == b.value(),
        (Value::Integer(a), Value::Integer(b)) => a.value() == b.value(),
        (Value::Boolean(a), Value::Boolean(b)) => a.value() == b.value(),
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b.iter()).all(|(a, b)| same(a, b))
        }
        _ => false,
    }
}

fn contains_all(have: &Value, want: &Value) -> bool {
    match (have, want) {
        (Value::Array(have), Value::Array(want)) => {
            want.iter().all(|w| have.iter().any(|h| same(h, w)))
        }
        _ => false,
    }
}

/// The keys of `fields` that `table` does not hold already.
pub(crate) fn differing(table: &Table, fields: &[Field]) -> Vec<&'static str> {
    fields
        .iter()
        .filter(|field| !field.holds(table))
        .map(|field| field.key)
        .collect()
}

/// Gives `table` what `fields` say. A field that holds the default leaves a table that has no
/// such key alone, and takes the key out of one that has it.
pub(crate) fn write(table: &mut Table, fields: &[Field]) {
    for field in fields {
        if field.holds(table) {
            continue;
        }
        let is_default = field
            .default
            .as_ref()
            .is_some_and(|default| same(default, &field.value));
        for key in field.clears {
            table.remove(key);
        }
        if is_default {
            table.remove(field.key);
            continue;
        }
        let mut value = field.value.clone();
        if field.rule == Rule::Union
            && let (Some(Value::Array(have)), Value::Array(want)) =
                (table.get(field.key).and_then(Item::as_value), &field.value)
        {
            let mut merged = have.clone();
            for number in want.iter() {
                if !merged.iter().any(|h| same(h, number)) {
                    merged.push(number.clone());
                }
            }
            value = Value::Array(merged);
        }
        set(table, field.key, value);
    }
}

/// Gives `key` of `table` the value `value`. A value it replaces keeps its place, the comment
/// above its key and the one beside it.
pub(crate) fn set(table: &mut Table, key: &str, mut value: Value) {
    match table.get_mut(key) {
        Some(Item::Value(old)) => {
            *value.decor_mut() = old.decor().clone();
            *old = value;
        }
        _ => {
            table.insert(key, Item::Value(value));
        }
    }
}

/// The `[[name]]` tables of the document, made if there are none. `Err` when `name` is a key
/// that is not an array of tables, which a hand-written file may have.
pub(crate) fn tables<'d>(
    document: &'d mut DocumentMut,
    name: &str,
) -> Result<&'d mut ArrayOfTables, String> {
    document
        .entry(name)
        .or_insert_with(|| Item::ArrayOfTables(ArrayOfTables::new()))
        .as_array_of_tables_mut()
        .ok_or_else(|| format!("`{name}` in the config file is not a list of [[{name}]] tables"))
}

/// The table `[name]` of the document, made if there is none.
pub(crate) fn table<'d>(
    document: &'d mut DocumentMut,
    name: &str,
) -> Result<&'d mut Table, String> {
    document
        .entry(name)
        .or_insert_with(|| Item::Table(Table::new()))
        .as_table_mut()
        .ok_or_else(|| format!("`{name}` in the config file is not a [{name}] table"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(text: &str) -> DocumentMut {
        text.parse().unwrap()
    }

    fn first(document: &mut DocumentMut) -> &mut Table {
        tables(document, "server").unwrap().get_mut(0).unwrap()
    }

    #[test]
    fn a_field_the_table_holds_is_not_different() {
        let mut d = doc("[[server]]\nhost = \"a\"\nport = 563\n");
        let fields = [Field::set("host", "a"), Field::set("port", 563)];
        assert!(differing(first(&mut d), &fields).is_empty());
    }

    #[test]
    fn a_missing_key_equals_its_default_and_nothing_else() {
        let mut d = doc("[[server]]\nhost = \"a\"\n");
        let table = first(&mut d);
        assert!(differing(table, &[Field::set("tls", true).or_default(true)]).is_empty());
        assert_eq!(
            differing(table, &[Field::set("tls", false).or_default(true)]),
            ["tls"]
        );
        assert_eq!(differing(table, &[Field::set("port", 119)]), ["port"]);
    }

    #[test]
    fn writing_keeps_the_comments_and_the_other_keys_of_the_table() {
        let mut d =
            doc("# top\n[[server]]\nhost = \"a\"  # the host\nport = 563 # the port\nextra = 1\n");
        write(first(&mut d), &[Field::set("port", 119)]);
        let text = d.to_string();
        assert!(text.contains("# top"), "{text}");
        assert!(text.contains("host = \"a\"  # the host"), "{text}");
        assert!(text.contains("port = 119 # the port"), "{text}");
        assert!(text.contains("extra = 1"), "{text}");
    }

    #[test]
    fn a_value_equal_to_the_default_removes_the_key() {
        let mut d = doc("[[server]]\nhost = \"a\"\ntls = false\n");
        write(first(&mut d), &[Field::set("tls", true).or_default(true)]);
        assert!(!d.to_string().contains("tls"), "{d}");
    }

    #[test]
    fn a_secret_written_in_the_file_replaces_the_one_from_the_environment() {
        let mut d = doc("[[server]]\nhost = \"a\"\npassword_env = \"PW\"\n");
        let field = Field::secret("password", &["password_env", "password_file"], "new");
        assert_eq!(
            differing(first(&mut d), std::slice::from_ref(&field)),
            ["password"]
        );
        write(first(&mut d), &[field]);
        let text = d.to_string();
        assert!(
            text.contains("password = \"new\"") && !text.contains("password_env"),
            "{text}"
        );
    }

    #[test]
    fn a_list_is_added_to_and_never_cut() {
        let mut d = doc("[[server]]\nnewznab = [5000]\n");
        let field = Field::union("newznab", &[5030, 5000]);
        assert_eq!(
            differing(first(&mut d), std::slice::from_ref(&field)),
            ["newznab"]
        );
        write(first(&mut d), std::slice::from_ref(&field));
        assert!(d.to_string().contains("newznab = [5000, 5030]"), "{d}");
        assert!(differing(first(&mut d), &[field]).is_empty());
    }

    #[test]
    fn a_key_that_is_not_a_list_of_tables_is_refused_by_name() {
        let mut d = doc("server = 3\n");
        let error = tables(&mut d, "server").map(|_| ()).unwrap_err();
        assert!(error.contains("not a list of [[server]] tables"), "{error}");
    }
}
