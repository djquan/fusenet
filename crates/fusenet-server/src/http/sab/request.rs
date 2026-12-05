//! The typed request: which mode a caller asked for, with its parameters read once.

use super::act::{self, Action};
use super::edit::{self, JobEdit};
use super::error::SabError;
use super::history::HistoryRequest;
use super::params::SabParams;
use super::queue::QueueQuery;
use super::set_config;
use super::retry;
use crate::add::Wanted;
use crate::config_edit::ConfigChange;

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
    /// `addlocalfile` with its path, as the request gave it.
    AddLocal {
        path: String,
        wanted: Wanted,
    },
    /// `queue` with no action: the list.
    Queue(QueueQuery),
    /// `history` with no action: the list.
    History(HistoryRequest),
    /// A change to the queue or the history.
    Act(Action),
    /// An edit of the queue's order or of a job in it.
    Edit(JobEdit),
    /// `server_stats`.
    ServerStats,
    /// `set_config` and `del_config`, as far as the allowlist lets them go.
    EditConfig(ConfigChange),
    /// `get_files` for the job `value` names, which may name none.
    Files {
        value: String,
    },
    /// `get_scripts`.
    Scripts,
    /// `translate` with the text to translate, empty when there is none.
    Translate {
        value: String,
    },
    /// `warnings`: the list, or with `name=clear` the list emptied.
    Warnings {
        clear: bool,
    },
    /// What SABnzbd answers without looking at any state: an unknown mode, a mode this build
    /// does not answer yet, or parameters it refuses.
    Error(SabError),
}

/// The actions of `mode=queue` this build does not answer yet. A `name` that is none of them and
/// none of those it does lists the queue, as in SABnzbd.
const QUEUE_ACTIONS: [&str; 1] = ["delete_nzf"];

/// The actions of `mode=history` this build does not answer yet. `delete` it does.
const HISTORY_ACTIONS: [&str; 1] = ["mark_as_completed"];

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
            "addlocalfile" => match params.text("name").filter(|path| !path.is_empty()) {
                Some(path) => Self::AddLocal {
                    path: path.to_owned(),
                    wanted: Wanted::from_params(params),
                },
                None => Self::Error(SabError::NoValue),
            },
            "config" => {
                act::of_config(params).map_or(Self::Error(SabError::NotImplemented), Self::Act)
            }
            "server_stats" => Self::ServerStats,
            "set_config" => Self::config_edited(set_config::of_set(params)),
            "del_config" => Self::config_edited(set_config::of_del(params)),
            "retry" => Self::acted(retry::of_retry(params)),
            "retry_all" => Self::Act(Action::RetryAll),
            "get_files" => params
                .text("value")
                .map_or(Self::Error(SabError::NoValue), |value| Self::Files {
                    value: value.to_owned(),
                }),
            "get_scripts" => Self::Scripts,
            "translate" => Self::Translate {
                value: params.text("value").unwrap_or_default().to_owned(),
            },
            "warnings" => match params.name() {
                "" | "show" => Self::Warnings { clear: false },
                "clear" => Self::Warnings { clear: true },
                _ => Self::Error(SabError::NotImplemented),
            },
            "pause" => Self::Act(Action::PauseAll),
            "resume" => Self::Act(Action::ResumeAll),
            "switch" => Self::edited(edit::switch(params)),
            "change_cat" => Self::edited(edit::change_category(params)),
            "change_opts" => Self::edited(edit::change_opts(params)),
            "change_script" => Self::edited(edit::change_script(params)),
            "queue" => match (act::of_queue(params), edit::of_queue(params)) {
                (Some(acted), _) => Self::acted(acted),
                (None, Some(edited)) => Self::edited(edited),
                (None, None) if QUEUE_ACTIONS.contains(&params.name()) => {
                    Self::Error(SabError::NotImplemented)
                }
                (None, None) => Self::Queue(QueueQuery::parse(params)),
            },
            "history" if params.name() == "delete" => Self::acted(act::history_delete(params)),
            "history" if HISTORY_ACTIONS.contains(&params.name()) => {
                Self::Error(SabError::NotImplemented)
            }
            "history" => Self::History(HistoryRequest::parse(params)),
            _ => Self::Error(SabError::NotImplemented),
        }
    }

    fn acted(action: Result<Action, SabError>) -> Self {
        action.map_or_else(Self::Error, Self::Act)
    }

    fn config_edited(change: Result<ConfigChange, SabError>) -> Self {
        change.map_or_else(Self::Error, Self::EditConfig)
    }

    fn edited(edit: Result<JobEdit, SabError>) -> Self {
        edit.map_or_else(Self::Error, Self::Edit)
    }

    fn full_status(params: &SabParams<'_>) -> Self {
        Self::FullStatus {
            skip_dashboard: params.flag("skip_dashboard"),
        }
    }
}
