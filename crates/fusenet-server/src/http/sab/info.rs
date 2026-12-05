//! The small modes that read nothing of the jobs: `get_scripts`, `translate` and `warnings`.

use serde::Serialize;

use super::reply::SabAnswer;
use super::status::{Warning, WarningEntry};

#[derive(Serialize)]
struct Scripts {
    scripts: [&'static str; 1],
}

/// `get_scripts`. 4.5.4 lists the script folder with `None` first, so with no scripts it is
/// `None` alone. Nothing runs a script before M11, and `change_script` takes only `None`.
pub fn scripts() -> SabAnswer {
    SabAnswer::json(&Scripts { scripts: ["None"] })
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
