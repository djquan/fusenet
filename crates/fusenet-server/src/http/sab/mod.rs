//! The SABnzbd API as pure mapping: a request's parameters in, the answer SABnzbd 4.5.4 would
//! give from the settings, the job rows and a few measured numbers out. No IO, no clock, no
//! shared state, so every answer is a function of its arguments and the recorded fixtures can
//! hold it to 4.5.4.
//!
//! ```text
//!   Routed.params ──► SabParams ──► required_access(mode) ──► authorize(Presented)
//!                                                │ Err(Denial)  403, plain text
//!                                                ▼ Ok
//!                                    SabRequest::parse ──► Version  Auth  GetConfig  GetCats  Error
//!                                         │                                    answered at once
//!                                         └──► FullStatus  Queue  History  AddFile  AddUrl  AddLocal  Act  Edit
//!                                              RotateKey  TestServer  CreateBackup  Stop  ShowLog  PurgeLogs  Browse
//!                                                        a Need: the caller reads or does it
//!                                                ▼
//!                                       SabAnswer: status, content type, JSON bytes
//!                                                │ formatted(output)
//!                                                ▼
//!                                       output=xml: the XML of the JSON, by `xml`
//! ```
//!
//! [`plan`] runs the first half. The handler behind rows 1 and 4 of the router calls it with the
//! request's merged `Params` and what the router found it `Presented`, builds [`Facts`] from the
//! app state, and either sends [`SabAnswer::into_response`] or runs the [`Need`] (`http/api.rs`)
//! and calls the function of that mode: [`status::full_status`], [`queue::answer`],
//! [`history::answer`], the add of `crate::add`, the answer of [`act`] or [`edit`], the answer of
//! [`set_config`], [`keys::rotated`], [`server_test`], [`backup`], [`showlog`] or [`browse`]. Then
//! [`SabAnswer::formatted`] writes it as the request asked, which is JSON as it is built or, for
//! `output=xml`, the XML of it, whatever mode made it.

pub mod act;
pub mod add;
pub mod backup;
pub mod browse;
pub mod config;
pub mod edit;
pub mod files;
pub mod format;
pub mod history;
pub mod inert;
pub mod info;
pub mod keys;
pub mod live;
pub mod queue;
pub mod retry;
pub mod server_test;
pub mod set_config;
pub mod showlog;
pub mod slot;
pub mod speed;
pub mod stats;
pub mod status;
pub mod stop;
pub mod surface;
pub mod xml;

mod access;
mod config_table;
mod error;
mod params;
mod probe;
mod reply;
mod request;

use std::path::Path;

use fusenet_config::Settings;

use crate::add::Wanted;
use crate::config_edit::ConfigChange;
use crate::http::body::Params;
use crate::http::key::{Credentials, KeyLevel, Presented};

pub use access::{Access, Denial, authorize, required_access, reveals_secrets};
pub use act::Action;
pub use edit::JobEdit;
pub use error::SabError;
pub use history::{HistoryRequest, HistoryView, Totals};
pub use keys::Rotated;
pub use live::{JobProgress, LiveProgress};
pub use params::{Output, SabParams};
pub use queue::{QueueQuery, QueueView};
pub use reply::SabAnswer;
pub use request::SabRequest;
pub use server_test::ServerTest;
pub use status::{DiskSpace, StatusInput, Warning, WarningKind};
pub use stop::Stop;
pub use surface::Surface;

/// What `mode=version` says. It is numeric and dotted, because Mylar parses it as PEP 440 and
/// CouchPotato splits it on dots, and no lower than the 3.2.0 Mylar needs for `nzo_ids` polling
/// (plan Q8). fusenet's own version is `fusenet_version` beside it.
pub const VERSION: &str = "4.5.0";

/// Everything an answer reads besides the request.
#[derive(Debug, Clone, Copy)]
pub struct Facts<'a> {
    pub settings: &'a Settings,
    /// The full key, resolved. The settings hold where a secret comes from, not its value.
    pub api_key: &'a str,
    /// The NZB key, resolved.
    pub nzb_key: &'a str,
    /// Whether a UI password is set, wherever its hash is kept. `get_config` shows that and never
    /// the hash.
    pub password_set: bool,
    /// Where jobs in progress live: `download_dir`, as an absolute path.
    pub work_dir: &'a Path,
    /// Where finished jobs go, as an absolute path, so the arrs never need `fullstatus` for it.
    pub complete_dir: &'a Path,
    /// The data directory.
    pub data_dir: &'a Path,
    /// The settings file.
    pub config_file: &'a Path,
    pub status: &'a StatusInput,
}

/// What a request needs before it can be answered: numbers the server measures, rows of the store,
/// or the add itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Need {
    /// `fullstatus`: the disks, the warnings and the pause.
    FullStatus { skip_dashboard: bool },
    /// `queue`: every job that is not finished, and the same numbers.
    Queue(QueueQuery),
    /// `history`: a page of finished jobs, and the jobs being post-processed.
    History(HistoryRequest),
    /// `addfile`: the upload.
    AddFile(Wanted),
    /// `addurl`: the link.
    AddUrl { url: String, wanted: Wanted },
    /// `addlocalfile`: the path the caller named, which the add reads only if it may.
    AddLocal { path: String, wanted: Wanted },
    /// A change to the queue or the history, which the dispatcher makes.
    Act(Action),
    /// A mode that acts on the history as a whole, the engine's folders or work in progress.
    Surface(Surface),
    /// An edit of the queue's order or of a job in it.
    Edit(JobEdit),
    /// `server_stats`: what each server sent, by day.
    ServerStats,
    /// `set_config`, `del_config` and `set_config_default`: a change to the settings file, which the
    /// config writer makes.
    EditConfig(ConfigChange),
    /// `get_files`: the files of the job `value` names.
    Files { value: String },
    /// `warnings`: the stored warnings, which `clear` first removes.
    Warnings { clear: bool },
    /// `config` `set_apikey` and `set_nzbkey`: a new key, stored and applied by the config writer.
    RotateKey(Rotated),
    /// `config` `test_server`: a login to a news server, which the caller judges the address of
    /// first.
    TestServer(ServerTest),
    /// `config` `create_backup`: a copy of the database and the settings files.
    CreateBackup,
    /// `shutdown`, `restart` and `restart_repair`: the answer, and then the stop.
    Stop(Stop),
    /// `showlog`: the end of the log and the settings file, which the caller reads.
    ShowLog,
    /// `config` `purge_log_files`: the log emptied and what rolled over removed.
    PurgeLogs,
    /// `browse`: the folders of the machine, which the caller lists.
    Browse(browse::Browse),
    /// `get_scripts`: a listing of `scripts_dir`.
    Scripts,
}

/// What a request comes to once its key is checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Plan {
    /// The answer, which needs nothing the settings do not hold: a refusal, an error, `version`,
    /// `auth`, `get_config`, `get_cats`, a mode that no feature stands behind, and a test of a
    /// server that cannot be made.
    Answer(SabAnswer),
    /// The caller reads or does what `need` says, and answers with the function of this module
    /// that takes it. `level` is the credential of the request.
    Needs { need: Need, level: Option<KeyLevel> },
}

/// The answer to a request to `/api` that reached row 1 or row 4 of the router, or what it needs.
///
/// A mode this build does not know has the full key's level, so only the full key is told it is
/// not implemented. The answers are JSON here, and the caller writes them in the request's output
/// with [`SabAnswer::formatted`].
pub fn plan(
    params: &Params,
    presented: Presented,
    credentials: &dyn Credentials,
    facts: &Facts<'_>,
) -> Plan {
    let params = SabParams::new(params);
    if let Err(denial) = authorize(required_access(params.mode()), presented) {
        return Plan::Answer(SabAnswer::denied(denial));
    }
    let level = presented.level();
    let need = |need| Plan::Needs { need, level };
    Plan::Answer(match SabRequest::parse(&params) {
        SabRequest::Version => probe::version(params.output()),
        SabRequest::Auth { key } => probe::auth(credentials, key.as_deref()),
        SabRequest::GetConfig { section, keyword } => {
            config::get_config(facts, level, section.as_deref(), keyword.as_deref())
        }
        SabRequest::GetCats => config::get_cats(facts),
        SabRequest::Error(error) => SabAnswer::error(error),
        SabRequest::FullStatus { skip_dashboard } => {
            return need(Need::FullStatus { skip_dashboard });
        }
        SabRequest::Queue(query) => return need(Need::Queue(query)),
        SabRequest::History(request) => return need(Need::History(request)),
        SabRequest::AddFile(wanted) => return need(Need::AddFile(wanted)),
        SabRequest::AddUrl { url, wanted } => return need(Need::AddUrl { url, wanted }),
        SabRequest::AddLocal { path, wanted } => return need(Need::AddLocal { path, wanted }),
        SabRequest::Act(action) => return need(Need::Act(action)),
        SabRequest::Surface(surface) => return need(Need::Surface(surface)),
        SabRequest::Edit(edit) => return need(Need::Edit(edit)),
        SabRequest::ServerStats => return need(Need::ServerStats),
        SabRequest::EditConfig(change) => return need(Need::EditConfig(change)),
        SabRequest::Files { value } => return need(Need::Files { value }),
        SabRequest::Scripts => return need(Need::Scripts),
        SabRequest::Translate { value } => info::translate(&value),
        SabRequest::Warnings { clear } => return need(Need::Warnings { clear }),
        SabRequest::RotateKey(which) => return need(Need::RotateKey(which)),
        SabRequest::TestServer(test) => {
            match test.and_then(|test| test.with_known_server(facts.settings)) {
                Ok(test) => return need(Need::TestServer(test)),
                Err(message) => server_test::refused(&message),
            }
        }
        SabRequest::CreateBackup => return need(Need::CreateBackup),
        SabRequest::Stop(stop) => return need(Need::Stop(stop)),
        SabRequest::ShowLog => return need(Need::ShowLog),
        SabRequest::PurgeLogs => return need(Need::PurgeLogs),
        SabRequest::Browse(browse) => return need(Need::Browse(browse)),
        SabRequest::Inert(inert) => inert.answer(),
    })
}
