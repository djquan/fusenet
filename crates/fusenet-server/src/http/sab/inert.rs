//! The modes of SABnzbd 4.5.4 that no feature of fusenet stands behind: RSS, quota, sorting and
//! every notification. Each answers what 4.5.4 answers with the feature empty or absent (plan,
//! "SABnzbd API tiers", Tier 3), and does nothing: no request sends a message, runs a script,
//! opens a connection or changes a setting, whatever it carries.
//!
//! One table says which mode answers what, so a mode added later is one row. The texts are those of
//! the installed 4.5.4 (`api.py`, `notifier.py`, `emailer.py`), run on a Linux host with no
//! desktop session: that host is a guess for `test_osd`, whose text is `Not available` there and
//! success on a desktop with a notification daemon.

use super::error::SabError;
use super::reply::SabAnswer;

/// What a mode answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Inert {
    /// `report()`: `{"status":true}`.
    Done,
    /// `report(data=[])`: `{"value":[]}`.
    EmptyList,
    /// `report(data=False)`: `{"value":false}`.
    False,
    /// `report(_MSG_NOT_IMPLEMENTED)`: a mode whose feature is not built.
    NotImplemented,
    /// `report(error=text)`: what a notifier says when it cannot send.
    Failed(&'static str),
}

/// `send_email`, `send_prowl`, `send_pushover`, `send_pushbullet` and `send_nscript` of 4.5.4
/// answer this when the request has no server, key or script. Here no request has anything to
/// send it with, since nothing is sent.
const MISSING: &str = "Cannot send, missing required data";

/// `(mode, name, answer)`. A `name` of `""` means any. `config` is a mode with a name of its own for
/// each row.
const TABLE: &[(&str, &str, Inert)] = &[
    ("rss_now", "", Inert::Done),
    ("reset_quota", "", Inert::Done),
    ("gc_stats", "", Inert::EmptyList),
    // 4.5.4 evaluates the sort string it is given, and says not implemented only when it has no
    // job name or sort string. Sorters are not built, so a preview of one would be of a sort that
    // is never applied: every request is told so.
    ("eval_sort", "", Inert::NotImplemented),
    ("config", "regenerate_certs", Inert::False),
    ("test_email", "", Inert::Failed(MISSING)),
    ("test_prowl", "", Inert::Failed(MISSING)),
    ("test_pushover", "", Inert::Failed(MISSING)),
    ("test_pushbullet", "", Inert::Failed(MISSING)),
    ("test_nscript", "", Inert::Failed(MISSING)),
    // `_HAVE_WINDOWS_TOASTER` is defined only where `sabnzbd.WINDOWS` is, so on Linux the
    // NameError is caught and this is what is answered.
    (
        "test_windows",
        "",
        Inert::Failed("Failed to send Windows notification"),
    ),
    // `sabnzbd.MACOSTRAY` is None off macOS, and its call fails.
    (
        "test_notif",
        "",
        Inert::Failed("Failed to send macOS notification"),
    ),
    ("test_osd", "", Inert::Failed("Not available")),
    // With no `apprise_urls` the notify has no service to send to, and answers false.
    (
        "test_apprise",
        "",
        Inert::Failed("Failed to send one or more Apprise Notifications"),
    ),
];

impl Inert {
    /// The row of `mode` and `name`, if there is one.
    pub(super) fn of(mode: &str, name: &str) -> Option<Self> {
        TABLE
            .iter()
            .find(|(row_mode, row_name, _)| {
                *row_mode == mode && (row_name.is_empty() || *row_name == name)
            })
            .map(|(.., inert)| *inert)
    }

    pub fn answer(self) -> SabAnswer {
        match self {
            Self::Done => super::act::done(),
            Self::EmptyList => SabAnswer::value(&Vec::<String>::new()),
            Self::False => SabAnswer::value(&false),
            Self::NotImplemented => SabAnswer::error(SabError::NotImplemented),
            Self::Failed(text) => SabAnswer::failed(text),
        }
    }
}
