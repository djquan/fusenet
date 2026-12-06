//! The typed request: which mode a caller asked for, with its parameters read once.

use super::act::{self, Action};
use super::browse::Browse;
use super::edit::{self, JobEdit};
use super::error::SabError;
use super::history::HistoryRequest;
use super::inert::Inert;
use super::keys::Rotated;
use super::params::SabParams;
use super::queue::QueueQuery;
use super::retry;
use super::server_test::ServerTest;
use super::set_config;
use super::stop::Stop;
use super::surface::{self, Surface};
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
    /// A mode that acts on the history as a whole, the engine's folders or work in progress.
    Surface(Surface),
    /// An edit of the queue's order or of a job in it.
    Edit(JobEdit),
    /// `server_stats`.
    ServerStats,
    /// `set_config`, `del_config` and `set_config_default`, as far as the allowlist lets them go.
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
    /// `config` `set_apikey` and `set_nzbkey`.
    RotateKey(Rotated),
    /// `config` `test_server`: the test, or the text that says it cannot be made.
    TestServer(Result<ServerTest, String>),
    /// `config` `create_backup`.
    CreateBackup,
    /// `shutdown`, `restart` and `restart_repair`.
    Stop(Stop),
    /// `showlog`.
    ShowLog,
    /// `browse`.
    Browse(Browse),
    /// `config` `purge_log_files`.
    PurgeLogs,
    /// A mode no feature stands behind, which answers as 4.5.4 does with the feature empty.
    Inert(Inert),
    /// What SABnzbd answers without looking at any state: an unknown mode, a mode this build
    /// does not answer yet, or parameters it refuses.
    Error(SabError),
}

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
            "status" => surface::of_status(params).map_or_else(
                || Self::full_status(params),
                |parsed| parsed.map_or_else(Self::Error, Self::Surface),
            ),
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
            "config" => Self::of_config(params),
            "showlog" => Self::ShowLog,
            "browse" => Self::Browse(Browse::parse(params)),
            "server_stats" => Self::ServerStats,
            "set_config" => Self::config_edited(set_config::of_set(params)),
            "set_config_default" => Self::config_edited(set_config::of_default(params)),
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
            "move_nzf_bulk" => {
                surface::move_nzf_bulk(params).map_or_else(Self::Error, Self::Surface)
            }
            "cancel_pp" => surface::cancel_pp(params).map_or_else(Self::Error, Self::Surface),
            "pause_pp" | "resume_pp" => Self::Error(SabError::NotImplemented),
            "disconnect" => Self::Surface(Surface::Disconnect),
            "watched_now" => Self::Surface(Surface::WatchedNow),
            "pause" => Self::Act(Action::PauseAll),
            "resume" => Self::Act(Action::ResumeAll),
            "switch" => Self::edited(edit::switch(params)),
            "change_cat" => Self::edited(edit::change_category(params)),
            "change_opts" => Self::edited(edit::change_opts(params)),
            "change_script" => Self::edited(edit::change_script(params)),
            "queue" => Self::of_queue(params),
            "history" if params.name() == "delete" => {
                surface::history_delete_bulk(params, act::archive_wanted(params))
                    .map_or_else(|| Self::acted(act::history_delete(params)), Self::Surface)
            }
            "history" if params.name() == "mark_as_completed" => {
                Self::acted(retry::of_mark_completed(params))
            }
            "history" => Self::History(HistoryRequest::parse(params)),
            mode => match Stop::of(mode) {
                Some(stop) => Self::Stop(stop),
                None => Inert::of(mode, params.name())
                    .map_or(Self::Error(SabError::NotImplemented), Self::Inert),
            },
        }
    }

    /// `mode=queue`: the action `name` says, or the list.
    fn of_queue(params: &SabParams<'_>) -> Self {
        if params.name() == "delete"
            && let Some(purge) = surface::queue_delete_all(params)
        {
            return Self::Edit(purge);
        }
        if let Some(nzf) = surface::delete_nzf(params) {
            return nzf.map_or_else(Self::Error, Self::Surface);
        }
        match (act::of_queue(params), edit::of_queue(params)) {
            (Some(acted), _) => Self::acted(acted),
            (None, Some(edited)) => Self::edited(edited),
            (None, None) => Self::Queue(QueueQuery::parse(params)),
        }
    }

    /// `mode=config`, which does what its `name` says.
    fn of_config(params: &SabParams<'_>) -> Self {
        if let Some(which) = Rotated::of(params.name()) {
            return Self::RotateKey(which);
        }
        match params.name() {
            "test_server" => Self::TestServer(ServerTest::parse(params)),
            "create_backup" => Self::CreateBackup,
            "purge_log_files" => Self::PurgeLogs,
            name => act::of_config(params)
                .map(Self::Act)
                .or_else(|| Inert::of("config", name).map(Self::Inert))
                .unwrap_or(Self::Error(SabError::NotImplemented)),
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
