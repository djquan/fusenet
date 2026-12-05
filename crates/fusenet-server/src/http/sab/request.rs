//! The typed request: which mode a caller asked for, with its parameters read once.

use super::error::SabError;
use super::history::HistoryRequest;
use super::params::{SabParams, is_integer};
use super::queue::QueueQuery;
use crate::add::Wanted;

/// A request to `/api` as far as this build answers it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SabRequest {
    Version,
    /// `key` is what `key=` held; none when it was missing or empty.
    Auth {
        key: Option<String>,
    },
    GetConfig {
        section: Option<String>,
        keyword: Option<String>,
    },
    GetCats,
    /// `fullstatus`, and `status` with no action, which is the same answer.
    FullStatus {
        skip_dashboard: bool,
    },
    /// `addfile`: the file is a part of the request, which the handler holds.
    AddFile(Wanted),
    /// `addurl` with its link.
    AddUrl {
        url: String,
        wanted: Wanted,
    },
    /// `queue` with no action: the list.
    Queue(QueueQuery),
    /// `history` with no action: the list.
    History(HistoryRequest),
    /// What SABnzbd answers without looking at any state: an unknown mode, a mode this build
    /// does not answer yet, or parameters it refuses.
    Error(SabError),
}

/// The actions of `mode=queue` this build does not answer yet. A `name` that is none of them lists
/// the queue, as in SABnzbd.
const QUEUE_ACTIONS: [&str; 9] = [
    "delete",
    "delete_nzf",
    "rename",
    "change_complete_action",
    "purge",
    "pause",
    "resume",
    "priority",
    "sort",
];

/// The actions of `mode=history` this build does not answer yet.
const HISTORY_ACTIONS: [&str; 2] = ["delete", "mark_as_completed"];

/// The actions of `mode=status`. Any other name is `fullstatus`.
const STATUS_ACTIONS: [&str; 5] = [
    "unblock_server",
    "delete_orphan",
    "delete_all_orphan",
    "add_orphan",
    "add_all_orphan",
];

impl SabRequest {
    pub fn parse(params: &SabParams<'_>) -> Self {
        let owned = |key: &str| params.text(key).map(str::to_owned);
        match params.mode() {
            "version" => Self::Version,
            "auth" => Self::Auth { key: owned("key") },
            "get_config" => Self::GetConfig {
                section: owned("section"),
                keyword: owned("keyword"),
            },
            "get_cats" => Self::GetCats,
            "fullstatus" => Self::full_status(params),
            "status" if STATUS_ACTIONS.contains(&params.name()) => {
                Self::Error(SabError::NotImplemented)
            }
            "status" => Self::full_status(params),
            "addfile" => Self::AddFile(Wanted::from_params(params)),
            "addurl" => match params
                .text("name")
                .map(str::trim)
                .filter(|url| !url.is_empty())
            {
                Some(url) => Self::AddUrl {
                    url: url.to_owned(),
                    wanted: Wanted::from_params(params),
                },
                None => Self::Error(SabError::NoValue),
            },
            "queue" if params.name() == "priority" => Self::Error(queue_priority(params)),
            "queue" if QUEUE_ACTIONS.contains(&params.name()) => {
                Self::Error(SabError::NotImplemented)
            }
            "queue" => Self::Queue(QueueQuery::parse(params)),
            "history" if HISTORY_ACTIONS.contains(&params.name()) => {
                Self::Error(SabError::NotImplemented)
            }
            "history" => Self::History(HistoryRequest::parse(params)),
            _ => Self::Error(SabError::NotImplemented),
        }
    }

    fn full_status(params: &SabParams<'_>) -> Self {
        Self::FullStatus {
            skip_dashboard: params.flag("skip_dashboard"),
        }
    }
}

/// `_api_queue_priority` (`api.py:241`) checks its parameters before it looks at a job. With ids
/// and a priority that is not an integer it says so; with either missing it wants two. A good
/// pair goes on to the queue, which is not built yet.
fn queue_priority(params: &SabParams<'_>) -> SabError {
    let has_ids = params
        .text("value")
        .is_some_and(|ids| ids.split(',').any(|id| !id.trim().is_empty()));
    match (has_ids, params.text("value2")) {
        (true, Some(priority)) if is_integer(priority) => SabError::NotImplemented,
        (true, Some(_)) => SabError::ExpectsInteger,
        _ => SabError::ExpectsTwoParameters,
    }
}
