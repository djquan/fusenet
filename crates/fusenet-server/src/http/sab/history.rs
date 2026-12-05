//! `mode=history`: the finished jobs, newest first, and at the top the jobs the engine has
//! finished downloading that the server is still working on (verifying, repairing, unpacking,
//! moving), as SABnzbd lists them.
//!
//! The store pages and filters the finished rows. The few jobs in post-processing are filtered
//! here by the same rules, because they are not finished rows yet.

use std::path::Path;

use serde::Serialize;

use super::format::{units, units_b};
use super::live::LiveProgress;
use super::params::SabParams;
use super::reply::SabAnswer;
use super::slot::{Listed, Status, classify};
use super::{Facts, VERSION};
use crate::domain::{
    JobRow, Outcome, Phase, Pp, QueueState, Source, StageEntry, Timestamp, series_key,
};

/// What a request to `mode=history` asked to see.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HistoryRequest {
    /// Rows to skip.
    pub start: u32,
    /// Rows to show. 0, and anything over 1,000, is 1,000 (plan Q33).
    pub limit: u32,
    /// Part of a name, in any case.
    pub search: Option<String>,
    /// Category names, exactly.
    pub categories: Vec<String>,
    /// Job ids.
    pub nzo_ids: Vec<String>,
    /// Only the failed jobs.
    pub failed_only: bool,
    /// The archive instead of the jobs that are not archived.
    pub archive: bool,
    /// The counter the client last saw. When it is still the current one the answer is `false`.
    pub last_history_update: Option<u64>,
}

impl HistoryRequest {
    pub fn parse(params: &SabParams<'_>) -> Self {
        let count = |key| {
            params
                .integer(key)
                .map_or(0, |n| u32::try_from(n.max(0)).unwrap_or(u32::MAX))
        };
        Self {
            start: count("start"),
            limit: count("limit"),
            search: params.text("search").map(str::to_owned),
            categories: params
                .list(&["cat", "category"])
                .into_iter()
                .map(str::to_owned)
                .collect(),
            nzo_ids: params
                .list(&["nzo_ids"])
                .into_iter()
                .map(str::to_owned)
                .collect(),
            failed_only: params.flag("failed_only"),
            archive: params.flag("archive"),
            last_history_update: params
                .integer("last_history_update")
                .and_then(|n| u64::try_from(n).ok()),
        }
    }

    /// Whether a job that is still being post-processed belongs in this view.
    fn takes_post_processing(&self, row: &JobRow) -> bool {
        let search = self.search.as_ref().map(|search| search.to_lowercase());
        !self.archive
            && !self.failed_only
            && search
                .as_ref()
                .is_none_or(|search| row.name.to_lowercase().contains(search))
            && (self.categories.is_empty()
                || self
                    .categories
                    .iter()
                    .any(|cat| cat == row.category.as_str()))
            && (self.nzo_ids.is_empty() || self.nzo_ids.iter().any(|id| id == row.nzo_id.as_str()))
    }
}

/// The sizes the header shows: everything fetched, and what the last month, week and day did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Totals {
    pub total: u64,
    pub month: u64,
    pub week: u64,
    pub day: u64,
}

/// What the answer is built from, besides the settings.
#[derive(Debug, Clone, Copy)]
pub struct HistoryView<'a> {
    /// The page of finished jobs the store read, newest first.
    pub page: &'a [JobRow],
    /// How many finished jobs match the filters in all.
    pub total: u64,
    /// The jobs that are active, from which those in post-processing are taken.
    pub active: &'a [JobRow],
    /// What the engine says of the jobs it has.
    pub live: &'a LiveProgress,
    /// How many times history changed.
    pub counter: u64,
    /// The time of the request.
    pub now: Timestamp,
    /// The sizes of the header.
    pub totals: Totals,
}

#[derive(Serialize)]
struct Slot {
    completed: i64,
    name: String,
    nzb_name: String,
    category: String,
    pp: &'static str,
    script: &'static str,
    report: &'static str,
    url: Option<String>,
    status: &'static str,
    nzo_id: String,
    storage: Option<String>,
    path: String,
    script_line: &'static str,
    download_time: u64,
    postproc_time: u64,
    stage_log: Vec<StageEntry>,
    downloaded: u64,
    completeness: Option<&'static str>,
    fail_message: String,
    url_info: &'static str,
    bytes: u64,
    meta: Option<&'static str>,
    series: Option<&'static str>,
    md5sum: &'static str,
    password: Option<&'static str>,
    duplicate_key: Option<String>,
    archive: bool,
    time_added: i64,
    size: String,
    action_line: &'static str,
    loaded: bool,
    retry: bool,
}

#[derive(Serialize)]
struct Header {
    noofslots: u64,
    ppslots: usize,
    day_size: String,
    week_size: String,
    month_size: String,
    total_size: String,
    last_history_update: u64,
    slots: Vec<Slot>,
    version: &'static str,
}

#[derive(Serialize)]
struct Reply {
    history: Header,
}

#[derive(Serialize)]
struct Unchanged {
    history: bool,
}

/// SABnzbd's letter for how far post-processing goes: none for a download only.
const fn pp_letter(pp: Pp) -> &'static str {
    match pp {
        Pp::Download => "",
        Pp::Repair => "R",
        Pp::Unpack => "U",
        Pp::UnpackDelete => "D",
    }
}

fn slot(row: &JobRow, status: Status, work_dir: &Path, now: Timestamp) -> Slot {
    let nzb = row.nzb();
    let name = nzb.map_or_else(|| row.name.clone(), |nzb| nzb.target.folder.clone());
    let (completed, report, storage, fail_message) = match &row.phase {
        Phase::Finished(Outcome::Completed {
            finished,
            report,
            storage,
            ..
        }) => (
            *finished,
            Some(report),
            Some(storage.to_string_lossy().into_owned()),
            String::new(),
        ),
        Phase::Finished(Outcome::Failed {
            finished,
            report,
            storage,
            message,
            ..
        }) => (
            *finished,
            report.as_ref(),
            // A job that never ran has no work directory yet, and SABnzbd names the one it
            // would have had.
            storage
                .as_ref()
                .map(|storage| storage.to_string_lossy().into_owned())
                .or_else(|| {
                    nzb.map(|nzb| {
                        work_dir
                            .join(nzb.content.to_string())
                            .to_string_lossy()
                            .into_owned()
                    })
                }),
            message.clone(),
        ),
        _ => (
            now,
            None,
            nzb.map(|nzb| {
                nzb.target
                    .output_dir
                    .join(&nzb.target.folder)
                    .to_string_lossy()
                    .into_owned()
            }),
            String::new(),
        ),
    };
    let size = row.bytes_total;
    Slot {
        completed: completed.secs(),
        nzb_name: match &row.source {
            Source::Upload { file_name } | Source::Watched { file_name } => file_name.clone(),
            _ => format!("{}.nzb", row.name),
        },
        name,
        category: row.category.to_string(),
        pp: pp_letter(row.pp),
        script: "None",
        report: "",
        url: match &row.source {
            Source::Url { url } => Some(url.clone()),
            _ => None,
        },
        status: status.as_str(),
        nzo_id: row.nzo_id.to_string(),
        storage,
        path: nzb.map_or_else(String::new, |nzb| {
            work_dir
                .join(nzb.content.to_string())
                .to_string_lossy()
                .into_owned()
        }),
        script_line: "",
        download_time: report.map_or(0, |report| report.download_secs),
        postproc_time: report.map_or(0, |report| report.postproc_secs),
        stage_log: report.map_or_else(Vec::new, |report| report.stage_log.clone()),
        downloaded: report.map_or(0, |report| report.bytes_fetched),
        completeness: None,
        fail_message,
        url_info: "",
        bytes: size,
        meta: None,
        series: None,
        md5sum: "",
        password: None,
        duplicate_key: series_key(&row.name),
        archive: row.archived,
        time_added: row.added.secs(),
        size: units_b(size),
        action_line: "",
        loaded: false,
        retry: status == Status::Failed,
    }
}

/// The answer to `mode=history`.
pub fn answer(facts: &Facts<'_>, request: &HistoryRequest, view: &HistoryView<'_>) -> SabAnswer {
    if request.last_history_update == Some(view.counter) {
        return SabAnswer::json(&Unchanged { history: false });
    }
    let paused_all = facts.status.paused;
    let in_post: Vec<(&JobRow, Status)> = view
        .active
        .iter()
        .filter(|row| {
            matches!(
                row.phase,
                Phase::Queued {
                    state: QueueState::Active { .. },
                    ..
                }
            )
        })
        .filter_map(|row| match classify(row, view.live, paused_all) {
            Listed::History(status) if request.takes_post_processing(row) => Some((row, status)),
            _ => None,
        })
        .collect();
    let slots: Vec<Slot> = in_post
        .iter()
        .map(|(row, status)| slot(row, *status, facts.work_dir, view.now))
        .chain(
            view.page
                .iter()
                .filter_map(|row| match classify(row, view.live, paused_all) {
                    Listed::History(status) => Some(slot(row, status, facts.work_dir, view.now)),
                    Listed::Queue(_) => None,
                }),
        )
        .collect();
    let totals = view.totals;
    SabAnswer::json(&Reply {
        history: Header {
            noofslots: view.total + in_post.len() as u64,
            ppslots: in_post.len(),
            day_size: units(totals.day),
            week_size: units(totals.week),
            month_size: units(totals.month),
            total_size: units(totals.total),
            last_history_update: view.counter,
            slots,
            version: VERSION,
        },
    })
}
