//! What every settings form shares: a field as a template prints it, the errors of a submit
//! sorted by the field they belong to, and how a refused edit of the file becomes one.

use crate::config_edit::put;
use fusenet_config::toml_edit::{Array, Value};
use fusenet_config::{ConfigError, MASK, SecretSource, WriteError};

use crate::config_writer::ConfigWriterError;
use crate::domain::Timestamp;
use crate::http::ctx::field;
use crate::http::date::iso8601;

/// How a field is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Text,
    Number,
    /// A password or a key. Its value is the mask or nothing, never a stored secret; in the answer
    /// that refuses a form it is what that request sent.
    Secret,
    Select,
    Check,
    /// One entry on each line.
    Lines,
}

#[derive(Debug, Clone)]
pub struct Choice {
    pub value: String,
    pub label: String,
    pub selected: bool,
}

/// One input of a form, with everything the template prints for it. An empty `hint` or `error`
/// is not printed. No field has a placeholder: what an empty field means is its hint.
#[derive(Debug, Clone)]
pub struct Field {
    pub id: String,
    pub name: &'static str,
    pub label: String,
    kind: Kind,
    pub value: String,
    pub checked: bool,
    pub choices: Vec<Choice>,
    pub hint: String,
    pub error: String,
    /// The fewest characters the browser lets through, 0 for no such check.
    pub min_length: usize,
    pub disabled: bool,
    /// Hints that depend on what another select of the form is set to, each with the value it is
    /// for. The page shows the one the select holds and no script runs.
    pub by_kind: Vec<KindHint>,
    /// What the field sent when its page was loaded, which the form sends back beside it as
    /// `was_<name>` ([`Unchanged`]).
    pub was: Option<String>,
}

/// A hint for one choice of a select, which the stylesheet shows while that choice is made.
#[derive(Debug, Clone)]
pub struct KindHint {
    pub kind: &'static str,
    pub text: String,
}

impl Field {
    fn new(prefix: &str, name: &'static str, label: &str, kind: Kind) -> Self {
        Self {
            id: format!("{prefix}-{name}"),
            name,
            label: label.to_owned(),
            kind,
            value: String::new(),
            checked: false,
            choices: Vec::new(),
            hint: String::new(),
            error: String::new(),
            min_length: 0,
            disabled: false,
            by_kind: Vec::new(),
            was: None,
        }
    }

    /// What a browser sends for the field as it is drawn: a select's choice, a ticked box's `on`,
    /// and nothing for a field that is turned off.
    fn sends(&self) -> &str {
        if self.disabled {
            return "";
        }
        match self.kind {
            Kind::Select => self
                .choices
                .iter()
                .find(|choice| choice.selected)
                .or(self.choices.first())
                .map_or("", |choice| choice.value.as_str()),
            Kind::Check if self.checked => "on",
            Kind::Check => "",
            _ => &self.value,
        }
    }

    pub fn text(prefix: &str, name: &'static str, label: &str, value: &str) -> Self {
        Self {
            value: value.to_owned(),
            ..Self::new(prefix, name, label, Kind::Text)
        }
    }

    pub fn number(prefix: &str, name: &'static str, label: &str, value: &str) -> Self {
        Self {
            value: value.to_owned(),
            ..Self::new(prefix, name, label, Kind::Number)
        }
    }

    pub fn secret(prefix: &str, name: &'static str, label: &str, value: &str) -> Self {
        Self {
            value: value.to_owned(),
            ..Self::new(prefix, name, label, Kind::Secret)
        }
    }

    pub fn lines(prefix: &str, name: &'static str, label: &str, value: &str) -> Self {
        Self {
            value: value.to_owned(),
            ..Self::new(prefix, name, label, Kind::Lines)
        }
    }

    pub fn check(prefix: &str, name: &'static str, label: &str, checked: bool) -> Self {
        Self {
            checked,
            ..Self::new(prefix, name, label, Kind::Check)
        }
    }

    pub fn select(
        prefix: &str,
        name: &'static str,
        label: &str,
        chosen: &str,
        choices: &[(&str, &str)],
    ) -> Self {
        Self {
            choices: choices
                .iter()
                .map(|(value, label)| Choice {
                    value: (*value).to_owned(),
                    label: (*label).to_owned(),
                    selected: *value == chosen,
                })
                .collect(),
            ..Self::new(prefix, name, label, Kind::Select)
        }
    }

    #[must_use]
    pub fn hint(mut self, hint: &str) -> Self {
        self.hint = hint.to_owned();
        self
    }

    #[must_use]
    pub fn by_kind(mut self, hints: Vec<(&'static str, String)>) -> Self {
        self.by_kind = hints
            .into_iter()
            .map(|(kind, text)| KindHint { kind, text })
            .collect();
        self
    }

    #[must_use]
    pub fn min_length(mut self, min: usize) -> Self {
        self.min_length = min;
        self
    }

    #[must_use]
    pub fn disabled(mut self, hint: &str) -> Self {
        self.disabled = true;
        self.hint = hint.to_owned();
        self
    }

    /// The error of the last submit that names this field. A mask at fault stands for no secret
    /// that could be sent again, so its field is empty.
    #[must_use]
    pub fn with_error(mut self, errors: &Errors) -> Self {
        if let Some(message) = errors.of(self.name) {
            self.error = message.to_owned();
            if self.kind == Kind::Secret && self.value == MASK {
                self.value.clear();
            }
        }
        self
    }

    pub fn is_check(&self) -> bool {
        self.kind == Kind::Check
    }

    pub fn is_select(&self) -> bool {
        self.kind == Kind::Select
    }

    pub fn is_lines(&self) -> bool {
        self.kind == Kind::Lines
    }

    /// The `type` of an `<input>`.
    pub fn input_type(&self) -> &'static str {
        if self.kind == Kind::Secret {
            "password"
        } else {
            "text"
        }
    }

    /// What the browser's keyboard should offer.
    pub fn input_mode(&self) -> &'static str {
        if self.kind == Kind::Number {
            "numeric"
        } else {
            "text"
        }
    }
}

/// Gives each field what its twin in `shown`, the same form drawn from the values the page was
/// loaded with, sends.
pub fn remember(fields: &mut [Field], shown: &[Field]) {
    for (field, shown) in fields.iter_mut().zip(shown) {
        field.was = Some(shown.sends().to_owned());
    }
}

/// The fields a submit sent back as its page showed them: each whose `was_<name>` is its value.
/// A save leaves the keys of these fields as the file has them, so that what another route set
/// after the page was loaded stays. A field sent with no `was_`, as a client other than the page
/// sends it, is not one of them.
#[derive(Debug, Clone, Default)]
pub struct Unchanged(Vec<String>);

impl Unchanged {
    pub fn of(form: &[(String, String)]) -> Self {
        Self(
            form.iter()
                .filter_map(|(key, was)| {
                    let name = key.strip_prefix("was_")?;
                    (was.trim() == field(form, name).trim()).then(|| name.to_owned())
                })
                .collect(),
        )
    }

    /// Whether every field of `names` came back as the page showed it.
    pub fn all(&self, names: &[&str]) -> bool {
        names
            .iter()
            .all(|name| self.0.iter().any(|kept| kept == name))
    }
}

/// One thing a list row says of its item: a term and its value, which the row shows with no form
/// open.
#[derive(Debug, Clone)]
pub struct Fact {
    pub label: &'static str,
    pub value: String,
    /// Whether the value is what the item has with nothing set: it is drawn soft, and a phone
    /// leaves it out.
    pub quiet: bool,
    /// Whether System counts it too, so that a phone leaves it out here.
    pub counted: bool,
    /// What a value that says only "Default" is now. Empty for none.
    pub title: String,
}

impl Fact {
    pub fn text(label: &'static str, value: impl Into<String>) -> Self {
        Self {
            label,
            value: value.into(),
            quiet: false,
            counted: false,
            title: String::new(),
        }
    }

    /// A value the item takes from the default, which is `now`.
    pub fn inherited(label: &'static str, now: &str) -> Self {
        Self {
            quiet: true,
            title: now.to_owned(),
            ..Self::text(label, "Default")
        }
    }

    /// A sum that System's table of the servers has too.
    pub fn counted(label: &'static str, value: impl Into<String>) -> Self {
        Self {
            counted: true,
            ..Self::text(label, value)
        }
    }

    /// `value`, soft when there is nothing in it.
    pub fn quiet_if(self, quiet: bool) -> Self {
        Self { quiet, ..self }
    }
}

/// A time as the page prints it: a `<time>` the page script turns into the visitor's own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stamp {
    pub iso: String,
    pub secs: i64,
}

impl Stamp {
    pub fn of(at: Timestamp) -> Self {
        Self {
            iso: iso8601(at.secs()),
            secs: at.secs(),
        }
    }
}

/// No errors, for a form that is shown as it is.
pub static NO_ERRORS: Errors = Errors {
    fields: Vec::new(),
    general: Vec::new(),
    changed: false,
};

/// What was wrong with a submit: a message for each field that has one, and the rest.
#[derive(Debug, Clone, Default)]
pub struct Errors {
    fields: Vec<(String, String)>,
    pub general: Vec<String>,
    /// The file changed on disk since it was read, which **Reload config** answers.
    pub changed: bool,
}

impl Errors {
    pub fn field(&mut self, name: &str, message: impl Into<String>) {
        if self.of(name).is_none() {
            self.fields.push((name.to_owned(), message.into()));
        }
    }

    pub fn general(&mut self, message: impl Into<String>) {
        self.general.push(message.into());
    }

    pub fn of(&self, name: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|(field, _)| field == name)
            .map(|(_, message)| message.as_str())
    }

    pub fn is_empty(&self) -> bool {
        self.fields.is_empty() && self.general.is_empty() && !self.changed
    }

    /// One error for a form that has none of its own.
    pub fn one(message: impl Into<String>) -> Self {
        let mut errors = Self::default();
        errors.general(message);
        errors
    }

    /// The same errors in words: a message that the settings file wrote for itself has its
    /// `quotes` taken off, which a person reads as code.
    #[must_use]
    pub fn in_words(&self) -> Self {
        let plain = |message: &String| message.replace('`', "");
        Self {
            fields: self
                .fields
                .iter()
                .map(|(field, message)| (field.clone(), plain(message)))
                .collect(),
            general: self.general.iter().map(plain).collect(),
            changed: self.changed,
        }
    }

    /// The same errors with each field message also in the general list, for a page that lists
    /// what is wrong above the form as well as beside it.
    pub fn all_messages(&self) -> Vec<String> {
        let mut all = self.general.clone();
        all.extend(self.fields.iter().map(|(_, message)| message.clone()));
        all
    }
}

/// Why an edit of the settings did not happen, apart from what the form itself got wrong.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rejected {
    /// The table the form was made for is not where it was: the file changed under the page.
    Stale,
    /// The edit is refused, with a reason a person can act on.
    Message(String),
}

/// The word that names the key a refusal of the settings is about: the part after the comma of
/// `[web], local_networks`, a key standing alone as `rate_limit`, else the first word in
/// backticks of the message.
fn key_of(at: Option<&str>, message: &str) -> Option<String> {
    if let Some((_, key)) = at.and_then(|at| at.split_once(", ")) {
        return Some(key.trim().to_owned());
    }
    if let Some(key) = at.filter(|at| !at.starts_with('[')) {
        return Some(key.to_owned());
    }
    let (_, rest) = message.split_once('`')?;
    let (key, _) = rest.split_once('`')?;
    Some(key.to_owned())
}

/// Sorts what the settings refused into `errors`. `keys` says which field each key of the file
/// is, and `scope` is the table the form edits as the message names it (`[[server]] number 3`):
/// a refusal of another `[[...]]` table is not about this form.
pub fn refused(
    error: &ConfigError,
    scope: &str,
    keys: &[(&str, &'static str)],
    errors: &mut Errors,
) {
    let ConfigError::Invalid(invalid) = error else {
        errors.general(error.to_string());
        return;
    };
    let elsewhere = invalid
        .at
        .as_deref()
        .is_some_and(|at| at.starts_with("[[") && at != scope);
    let field = (!elsewhere)
        .then(|| key_of(invalid.at.as_deref(), &invalid.message))
        .flatten()
        .and_then(|key| {
            let key = key
                .strip_suffix("_env")
                .or_else(|| key.strip_suffix("_file"))
                .map_or(key.clone(), str::to_owned);
            keys.iter()
                .find(|(known, _)| *known == key)
                .map(|(_, f)| *f)
        });
    match field {
        Some(field) => errors.field(field, invalid.message.clone()),
        None if elsewhere => errors.general(format!(
            "The settings file has a problem in another table: {}",
            invalid.message
        )),
        None => errors.general(invalid.message.clone()),
    }
}

/// What a secret's field says when the secret lives outside the settings file (D20): where, and
/// that it is changed there. `found` says whether that place gave a value; a variable that is
/// not set says only that.
pub fn secret_note(source: Option<&SecretSource>, found: bool) -> Option<String> {
    match source? {
        SecretSource::Env(variable) if found => Some(format!(
            "From the environment variable {variable}. Change it there."
        )),
        SecretSource::Env(variable) => Some(format!("{variable} is not set.")),
        SecretSource::File(path) if found => Some(format!(
            "From the file {}. Change it there.",
            path.display()
        )),
        SecretSource::File(path) => Some(format!("{} cannot be read.", path.display())),
        _ => None,
    }
}

/// How an edit through the writer ended.
#[derive(Debug)]
pub enum Saved {
    Done,
    /// The form was wrong, or the edit was refused. The settings are as they were.
    Failed(Errors),
    /// The page was made from settings that have changed since.
    Stale,
}

/// Turns what the config writer answered into [`Saved`].
pub fn settle(
    answer: Result<Result<(), Rejected>, ConfigWriterError>,
    scope: &str,
    keys: &[(&str, &'static str)],
) -> Saved {
    match answer {
        Ok(Ok(())) => Saved::Done,
        Ok(Err(Rejected::Stale)) => Saved::Stale,
        Ok(Err(Rejected::Message(message))) => Saved::Failed(Errors::one(message)),
        Err(ConfigWriterError::Write(WriteError::Changed { path })) => {
            tracing::info!(path = %path.display(), "a save was refused: the file changed on disk");
            let mut errors =
                Errors::one("config.toml was changed outside fusenet, so nothing was saved.");
            errors.changed = true;
            Saved::Failed(errors)
        }
        Err(ConfigWriterError::Write(WriteError::Invalid(error))) => {
            let mut errors = Errors::default();
            refused(&error, scope, keys, &mut errors);
            Saved::Failed(errors)
        }
        Err(error @ ConfigWriterError::Apply(_)) => Saved::Failed(Errors::one(error.to_string())),
        Err(error) => Saved::Failed(Errors::one(error.to_string())),
    }
}

pub(super) fn list_key(
    table: &mut dyn fusenet_config::toml_edit::TableLike,
    key: &str,
    items: &[String],
) {
    if items.is_empty() {
        table.remove(key);
    } else {
        put(
            table,
            key,
            Value::from(items.iter().map(String::as_str).collect::<Array>()),
        );
    }
}

/// Splits what a person typed into the entries of a list: one to a line, or several to a line
/// with commas between, with no blank entry.
pub fn entries(text: &str) -> Vec<String> {
    text.split(['\n', ',', '\r'])
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn invalid(at: Option<&str>, message: &str) -> ConfigError {
        ConfigError::Invalid(fusenet_config::Invalid {
            file: None,
            line: None,
            at: at.map(str::to_owned),
            message: message.to_owned(),
        })
    }

    const KEYS: [(&str, &str); 3] = [
        ("connections", "connections"),
        ("password", "password"),
        ("local_networks", "local_networks"),
    ];

    #[test]
    fn a_refusal_lands_on_the_field_whose_key_the_message_names() {
        let mut errors = Errors::default();
        refused(
            &invalid(
                Some("[[server]] number 2"),
                "`connections` is 0; it must be at least 1",
            ),
            "[[server]] number 2",
            &KEYS,
            &mut errors,
        );
        assert_eq!(
            errors.of("connections"),
            Some("`connections` is 0; it must be at least 1")
        );
        assert!(errors.general.is_empty());
    }

    #[test]
    fn a_refusal_of_a_value_names_its_key_after_the_comma_of_the_table() {
        let mut errors = Errors::default();
        refused(
            &invalid(
                Some("[web], local_networks"),
                "`300.1.1.1` is not an address or range",
            ),
            "",
            &KEYS,
            &mut errors,
        );
        assert!(errors.of("local_networks").is_some());
    }

    #[test]
    fn a_secret_source_key_is_the_field_of_the_secret() {
        let mut errors = Errors::default();
        refused(
            &invalid(
                Some("[[server]] number 1"),
                "`password_env` is empty; name an environment variable",
            ),
            "[[server]] number 1",
            &KEYS,
            &mut errors,
        );
        assert!(errors.of("password").is_some());
    }

    #[test]
    fn a_refusal_about_another_table_or_a_key_with_no_field_is_a_general_error() {
        let mut errors = Errors::default();
        refused(
            &invalid(Some("[[server]] number 1"), "`host` is empty"),
            "[[server]] number 2",
            &KEYS,
            &mut errors,
        );
        refused(
            &invalid(
                Some("[web]"),
                "`auth` is external, which needs `auth_header`",
            ),
            "",
            &KEYS,
            &mut errors,
        );
        assert!(errors.of("connections").is_none());
        assert_eq!(errors.general.len(), 2, "{errors:?}");
        assert!(errors.general[0].contains("another table"));
    }

    fn form(fields: &[(&str, &str)]) -> Vec<(String, String)> {
        fields
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect()
    }

    #[test]
    fn a_field_is_unchanged_only_when_it_comes_back_as_its_page_showed_it() {
        let unchanged = Unchanged::of(&form(&[
            ("a", "1"),
            ("was_a", "1"),
            ("b", "2"),
            ("was_b", "1"),
            ("c", "3"),
            ("was_d", " "),
            ("was_e", "5"),
            ("f", " 6 "),
            ("was_f", "6"),
        ]));
        assert!(unchanged.all(&["a"]));
        assert!(!unchanged.all(&["b"]), "changed");
        assert!(!unchanged.all(&["c"]), "sent with no was_");
        assert!(
            unchanged.all(&["d"]),
            "empty, and not sent, as a field turned off"
        );
        assert!(!unchanged.all(&["e"]), "emptied, or turned off");
        assert!(
            unchanged.all(&["f"]),
            "compared as the form reads it, trimmed"
        );
        assert!(unchanged.all(&["a", "d"]) && !unchanged.all(&["a", "b"]));
        assert!(!Unchanged::default().all(&["a"]));
    }

    #[test]
    fn a_field_remembers_what_its_twin_sends() {
        let choices = [("x", "X"), ("y", "Y")];
        let mut fields = vec![
            Field::text("p", "t", "T", "now"),
            Field::select("p", "s", "S", "y", &choices),
            Field::check("p", "c", "C", false),
        ];
        let mut off = Field::text("p", "o", "O", "hidden");
        off.disabled = true;
        let shown = [
            Field::text("p", "t", "T", "then"),
            Field::select("p", "s", "S", "x", &choices),
            Field::check("p", "c", "C", true),
        ];
        remember(&mut fields, &shown);
        let was: Vec<_> = fields.iter().map(|f| f.was.clone().unwrap()).collect();
        assert_eq!(was, ["then", "x", "on"]);
        let mut twin = [Field::text("p", "o", "O", "")];
        remember(&mut twin, &[off]);
        assert_eq!(twin[0].was.as_deref(), Some(""));
    }

    #[test]
    fn a_list_is_split_on_lines_and_commas_without_blanks() {
        assert_eq!(
            entries("10.0.0.0/8, 192.168.1.0/24\r\n\n  fe80::/10 ,"),
            ["10.0.0.0/8", "192.168.1.0/24", "fe80::/10"]
        );
        assert!(entries(" \n, ").is_empty());
    }
}
