//! `showlog`: 4.5.4 answers its log file and then a copy of its settings file as an attachment,
//! with what is secret taken out by three rules (`api.py`, `_api_showlog`): the values of the JSON
//! pairs and ini keys that name a user, a password or a key become `<REMOVED>`, every run of 25
//! letters and digits becomes `<HASH>`, and the name of the user the process runs as becomes
//! `<USERNAME>`. This is the text of it, as a function of what was read: the end of the log, the
//! settings file and the user's name. Reading them is `http/process.rs`.
//!
//! ```text
//!   header
//!   the end of the log, but for the lines the setup token is on     ─┐
//!   the settings file, every value of a key named for a secret out  ─┤ the redactor of the log,
//!                                                                    │ by value and by name
//!                                                                    ▼
//!   every run of 25 letters and digits is <HASH>; the user's name is <USERNAME>
//! ```
//!
//! The setup token is the one secret the log shows, so that a person can read it, and the one the
//! answer must not: its lines go before anything else, and its 32 hexadecimal digits would be a
//! `<HASH>` besides. A secret that the server holds is found wherever it is. One it does not hold
//! can only be found by its name or its length, and the UI password is such a one, since only its
//! hash is kept.

use fusenet_config::toml_edit::{DocumentMut, Item, TableLike, Value};

use super::reply::SabAnswer;
use crate::logging::SETUP_TOKEN_LINE;
use crate::redact::Redactor;

/// The most of the log's end the answer holds.
pub const LOG_TAIL: usize = 4 * 1024 * 1024;
/// The largest settings file that is shown. A file past it is left out.
pub const SETTINGS_MAX: usize = 1024 * 1024;
/// What the attachment is called.
pub const FILE_NAME: &str = "fusenet.log";

const HEADER: &str = "--------------------------------\n\nThe log includes a copy of your config.toml with\nall usernames, passwords and keys removed.\n\n--------------------------------\n";
const NO_LOG: &str = "\nFile log disabled or not found.\n\n";
const SETTINGS_HEAD: &str = "--------------------------------\nconfig.toml (usernames, passwords, keys and tokens removed)\n--------------------------------\n";
const NO_SETTINGS: &str = "The settings file could not be read or is too big to show.\n";
const NOT_TOML: &str = "The settings file is not valid TOML now, so it is not shown.\n";
const REMOVED: &str = "<REMOVED>";
const HASH: &str = "<HASH>";
const USERNAME: &str = "<USERNAME>";
/// The length of a run of letters and digits that is taken for a key or a hash.
const HASH_RUN: usize = 25;
/// What a key of the settings file has in its name when its value is secret, in any case.
const SECRET_WORDS: [&str; 7] = [
    "key", "password", "token", "secret", "hash", "login", "user",
];

/// What the answer is made of.
#[derive(Debug, Clone, Copy)]
pub struct Parts<'a> {
    /// The end of the log, or none when there is no log file.
    pub log: Option<&'a str>,
    /// The settings file, or none when it cannot be read or is too big.
    pub settings: Option<&'a str>,
    /// The name of the user the process runs as.
    pub user: Option<&'a str>,
}

/// The text of the answer.
pub fn compose(parts: &Parts<'_>, redactor: &Redactor) -> String {
    let mut text = String::from(HEADER);
    match parts.log {
        Some(log) => push_log(&mut text, log),
        None => text.push_str(NO_LOG),
    }
    text.push_str(SETTINGS_HEAD);
    match parts.settings {
        Some(settings) => text.push_str(&without_secrets(settings)),
        None => text.push_str(NO_SETTINGS),
    }
    let text = hashed(&redactor.redact(&text));
    match parts.user.filter(|user| !user.is_empty()) {
        Some(user) => replace_word(&text, user, USERNAME),
        None => text,
    }
}

/// The end of the log as the UI shows it: without the lines the setup token is on, and with every
/// secret the server holds taken out. Unlike [`compose`] it leaves long runs of letters and digits
/// alone, since a person reading their own log needs the job ids in it.
pub fn visible_log(log: &str, redactor: &Redactor) -> String {
    let mut text = String::with_capacity(log.len());
    push_log(&mut text, log);
    redactor.redact(&text).into_owned()
}

/// The attachment: plain text whatever `output` says.
pub fn answer(text: String) -> SabAnswer {
    SabAnswer::download(FILE_NAME, text.into_bytes())
}

/// The log, without the lines that show a setup token, ending in a line feed.
fn push_log(text: &mut String, log: &str) {
    for line in log.split_inclusive('\n') {
        if !line.starts_with(SETUP_TOKEN_LINE) {
            text.push_str(line);
        }
    }
    if !text.ends_with('\n') {
        text.push('\n');
    }
}

/// The settings file with the value of every key named for a secret taken out and the rest as it
/// was, comments and all. A key that only says where a secret comes from (`api_key_env`,
/// `password_file`) is kept: the secret is not in the file, and where it comes from is what
/// someone who reads the log needs. An empty value is kept, which says that nothing is set.
fn without_secrets(settings: &str) -> String {
    match settings.parse::<DocumentMut>() {
        Ok(mut document) => {
            hide_in(document.as_table_mut());
            document.to_string()
        }
        Err(_) => NOT_TOML.to_owned(),
    }
}

fn hide_in(table: &mut dyn TableLike) {
    for (key, item) in table.iter_mut() {
        let secret = is_secret_name(key.get());
        match item {
            Item::Value(value) if secret => hide(value),
            Item::Value(value) => hide_in_value(value),
            Item::Table(inner) => hide_in(inner),
            Item::ArrayOfTables(tables) => tables.iter_mut().for_each(|inner| hide_in(inner)),
            Item::None => {}
        }
    }
}

fn hide_in_value(value: &mut Value) {
    match value {
        Value::InlineTable(inner) => hide_in(inner),
        Value::Array(items) => items.iter_mut().for_each(hide_in_value),
        _ => {}
    }
}

fn hide(value: &mut Value) {
    if value.as_str() == Some("") {
        return;
    }
    let decor = value.decor().clone();
    let mut hidden = Value::from(REMOVED);
    *hidden.decor_mut() = decor;
    *value = hidden;
}

fn is_secret_name(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    !(name.ends_with("_env") || name.ends_with("_file"))
        && SECRET_WORDS.iter().any(|word| name.contains(word))
}

/// `text` with every run of at least [`HASH_RUN`] ASCII letters and digits, all of it, as `<HASH>`.
/// 4.5.4 replaces the first 25 and leaves what follows, which shows the end of a longer key.
fn hashed(text: &str) -> String {
    fn push_run(out: &mut String, run: &str) {
        if run.len() >= HASH_RUN {
            out.push_str(HASH);
        } else {
            out.push_str(run);
        }
    }
    let mut out = String::with_capacity(text.len());
    let mut run: Option<usize> = None;
    for (at, c) in text.char_indices() {
        if c.is_ascii_alphanumeric() {
            run.get_or_insert(at);
            continue;
        }
        if let Some(start) = run.take() {
            push_run(&mut out, &text[start..at]);
        }
        out.push(c);
    }
    if let Some(start) = run {
        push_run(&mut out, &text[start..]);
    }
    out
}

/// `text` with `word` replaced by `with` wherever it is a word of its own: not part of a longer
/// name, as `dan` is of `abundance`. 4.5.4 replaces it anywhere.
fn replace_word(text: &str, word: &str, with: &str) -> String {
    let in_a_word = |c: char| c.is_alphanumeric() || c == '_';
    let mut out = String::with_capacity(text.len());
    let mut kept = 0;
    for (at, _) in text.match_indices(word) {
        let end = at + word.len();
        let before = text[..at].chars().next_back();
        let after = text[end..].chars().next();
        if before.is_some_and(in_a_word) || after.is_some_and(in_a_word) {
            continue;
        }
        out.push_str(&text[kept..at]);
        out.push_str(with);
        kept = end;
    }
    out.push_str(&text[kept..]);
    out
}
