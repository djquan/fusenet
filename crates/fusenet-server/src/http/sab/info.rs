//! The small modes that read nothing of the jobs: `get_scripts`, `translate` and `warnings`.

use serde::Serialize;

use super::reply::SabAnswer;
use super::status::{Warning, WarningEntry};
use crate::domain::ScriptName;

#[derive(Serialize)]
struct Scripts<'a> {
    scripts: Vec<&'a str>,
}

/// `get_scripts` from the listing of `scripts_dir`, `None` when it is not set or cannot be read.
/// 4.5.4's `list_scripts` puts `None` first, and only when it could read the folder, so with no
/// folder the list is empty (fixture `get_scripts`).
pub fn scripts(listing: Option<&[ScriptName]>) -> SabAnswer {
    let scripts = match listing {
        Some(names) => std::iter::once("None")
            .chain(names.iter().map(ScriptName::as_str))
            .collect(),
        None => Vec::new(),
    };
    SabAnswer::json(&Scripts { scripts })
}

#[derive(Serialize)]
struct Translated<'a> {
    value: &'a str,
}

/// `translate`: `T(value)` of 4.5.4 in the only language this build speaks, which is English, so
/// the text comes back as it came, and an empty one as the empty text.
pub fn translate(value: &str) -> SabAnswer {
    SabAnswer::json(&Translated { value })
}

#[derive(Serialize)]
struct Warnings {
    warnings: Vec<WarningEntry>,
}

/// `warnings`: the list as `{type, text, time, origin}`, oldest first, the entries of `fullstatus`.
pub fn warnings(list: &[Warning]) -> SabAnswer {
    SabAnswer::json(&Warnings {
        warnings: list.iter().map(WarningEntry::of).collect(),
    })
}

#[derive(Serialize)]
struct Cleared {
    status: bool,
}

/// What `warnings` answers to `name=clear`. 4.5.4's `clear()` returns nothing for `report()` to
/// list, so the answer is a bare `{"status":true}`, and not the empty list.
pub fn cleared() -> SabAnswer {
    SabAnswer::json(&Cleared { status: true })
}
