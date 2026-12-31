//! The History page as it shows: a page of finished jobs, read through the filters the form and
//! the address hold. Everything here is a pure function of the rows, so the page, the stream's
//! refresh and the tests all say the same thing.
//!
//! ```text
//!   ?search=&category=&failed=1&archived=1&page=2 ──► Filter ──► HistoryQuery ──► the store
//!   the rows of the page, how many match in all ───────────────► Listing { entries, page, pages }
//! ```

use crate::add::name::blank_url_keys;
use crate::domain::{
    CategoryName, FailKind, JobRow, NzoId, Outcome, Phase, ScriptOutput, Source, StageEntry,
    Storage,
};
use crate::http::body::Params;
use crate::http::date::iso8601;
use crate::http::sab::slot::priority_name;
use crate::http::ui::fmt;
use crate::http::ui::watched::Watched;
use crate::store::{Counted, HistoryQuery};

/// The most rows a page shows, unless the address asks for more.
pub const PAGE: usize = 50;

/// The page sizes the page offers.
pub const SIZES: [u32; 3] = [50, 100, 200];

/// The most characters of a search that the page reads: what a person types fits.
const LONGEST_SEARCH: usize = 200;

/// What the form and the address ask to see.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Filter {
    /// Words of a name, in any case and order.
    pub search: String,
    /// One category's name, or nothing for every category.
    pub category: String,
    pub failed: bool,
    /// A failure code, pending or dismissed, or empty for every cause.
    pub cause: String,
    /// The archive instead of the jobs that are not archived.
    pub archived: bool,
    /// The page asked for, counted from 1.
    pub page: u32,
    /// How many rows a page holds: one of [`SIZES`].
    pub size: u32,
}

impl Default for Filter {
    fn default() -> Self {
        Self {
            search: String::new(),
            category: String::new(),
            failed: false,
            cause: String::new(),
            archived: false,
            page: 1,
            size: PAGE as u32,
        }
    }
}

/// A check box is on when it says so: a value that is no word for yes is off.
fn flag(value: Option<&str>) -> bool {
    matches!(value, Some("1" | "true" | "on" | "yes"))
}

impl Filter {
    /// What the query of a request asks for. A value that makes no sense is the page's default:
    /// the first page, no filter.
    pub fn parse(params: &Params) -> Self {
        let cause = params.get("cause").unwrap_or_default();
        Self {
            search: params
                .get("search")
                .unwrap_or_default()
                .trim()
                .chars()
                .take(LONGEST_SEARCH)
                .collect(),
            category: params.get("category").unwrap_or_default().trim().to_owned(),
            failed: !cause.is_empty() || flag(params.get("failed")),
            cause: cause.to_owned(),
            archived: flag(params.get("archived")),
            page: params
                .get("page")
                .and_then(|page| page.parse().ok())
                .filter(|page| *page >= 1)
                .unwrap_or(1),
            size: params
                .get("size")
                .and_then(|size| size.parse().ok())
                .filter(|size| SIZES.contains(size))
                .unwrap_or(PAGE as u32),
        }
    }

    /// This list with `size` rows to a page, from its first page.
    pub fn sized(&self, size: u32) -> Self {
        Self {
            size,
            page: 1,
            ..self.clone()
        }
    }

    /// Whether anything but the archive narrows the list, which changes what an empty list says.
    pub fn narrows(&self) -> bool {
        !self.search.is_empty() || !self.category.is_empty() || self.failed
    }

    /// The store's query for `page`, or `None` when the category cannot be any job's (a name the
    /// store refuses matches nothing, and must not become no filter).
    pub fn query(&self, page: u32) -> Option<HistoryQuery> {
        let categories = if self.category.is_empty() {
            Vec::new()
        } else {
            vec![CategoryName::new(&self.category).ok()?]
        };
        let skipped = u64::from(page.saturating_sub(1)) * u64::from(self.size);
        Some(HistoryQuery {
            start: u32::try_from(skipped).unwrap_or(u32::MAX),
            limit: self.size,
            search: None,
            words: self.search.split_whitespace().map(str::to_owned).collect(),
            categories,
            nzo_ids: Vec::new(),
            failed_only: self.failed,
            failure: match self.cause.as_str() {
                "" => None,
                "pending" => Some(crate::store::FailureFilter::Pending),
                "dismissed" => Some(crate::store::FailureFilter::Dismissed),
                cause => Some(crate::store::FailureFilter::Kind(FailKind::parse(cause)?)),
            },
            completed_only: false,
            archived: self.archived,
        })
    }

    /// The address of `page` of this list, under `base`: only what differs from the default is in
    /// it.
    pub fn href(&self, base: &str, page: u32) -> String {
        let mut pairs = self.pairs();
        if self.size != PAGE as u32 {
            pairs.push(("size", self.size.to_string()));
        }
        if page > 1 {
            pairs.push(("page", page.to_string()));
        }
        address(&format!("{base}/history"), &pairs)
    }

    /// The address of the bulk act `path` on every page of this list, for the jobs `counted`.
    pub fn bulk_href(&self, base: &str, path: &str, counted: Counted) -> String {
        let mut pairs = self.pairs();
        pairs.push(("counted", counted.to_string()));
        address(&format!("{base}/history/bulk/{path}"), &pairs)
    }

    /// What decides which jobs the list has, as the address says it.
    fn pairs(&self) -> Vec<(&'static str, String)> {
        let mut pairs = Vec::new();
        if !self.search.is_empty() {
            pairs.push(("search", self.search.clone()));
        }
        if !self.category.is_empty() {
            pairs.push(("category", self.category.clone()));
        }
        if self.failed {
            pairs.push(("failed", "1".to_owned()));
        }
        if !self.cause.is_empty() {
            pairs.push(("cause", self.cause.clone()));
        }
        if self.archived {
            pairs.push(("archived", "1".to_owned()));
        }
        pairs
    }
}

fn address(path: &str, pairs: &[(&str, String)]) -> String {
    match serde_urlencoded::to_string(pairs) {
        Ok(query) if !query.is_empty() => format!("{path}?{query}"),
        _ => path.to_owned(),
    }
}

/// How a finished job ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum How {
    Completed,
    Failed,
}

/// What the row's own button does for a failed job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Redo {
    /// Retry: a new job downloads it again.
    Download,
    /// Retry with password…: the archive needs one, so a retry without one fails the same way.
    Password,
    /// Run script again: the files are whole in their folder, and only the script failed.
    Script,
}

impl Redo {
    pub fn for_failure(kind: FailKind, script_folder: bool) -> Self {
        if script_folder {
            Self::Script
        } else if matches!(kind, FailKind::PasswordRequired | FailKind::WrongPassword) {
            Self::Password
        } else {
            Self::Download
        }
    }

    /// The button's name for a screen reader, which tells the rows apart.
    pub fn name_for(self, job: &str) -> String {
        match self {
            Self::Download => format!("Retry {job}"),
            Self::Password => format!("Retry {job} with a password"),
            Self::Script => format!("Run script again for {job}"),
        }
    }

    /// Whether the button runs the script, and downloads nothing.
    pub fn runs_script(self) -> bool {
        self == Self::Script
    }

    /// Whether the button opens the password dialog rather than posting.
    pub fn asks_password(self) -> bool {
        self == Self::Password
    }
}

/// What a finished job left on the disk, which decides what removing it does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Left {
    /// A published folder: a completed job's, or the one a failed job's server step filled. It
    /// is the user's, so a removal keeps it, and Delete with files takes it.
    Folder(String),
    /// What a failed download left in the engine's work folder, which a removal deletes.
    Partial(String),
    /// Nothing: a fetch that failed.
    Nothing,
}

/// Why a job failed, as one sentence in the words the person uses (D24). The engine's message
/// stays as it is, for the API's `fail_message` and for the panel, where it shows once under this.
/// A count is said only where the failure carries it as data: the script's exit code, which its
/// line holds in the form `post::script::verdict` writes.
pub fn reason(kind: FailKind, message: &str) -> String {
    let fixed = match kind {
        FailKind::Incomplete => "Articles are missing and the repair data cannot cover them.",
        FailKind::Damaged => "Files are damaged and were not repaired.",
        FailKind::Unrepairable => "There is too little repair data to fix the damage.",
        FailKind::RepairFailed => "The repair failed.",
        FailKind::ExtractFailed => "The archive could not be unpacked.",
        FailKind::PasswordRequired => "The archive needs a password.",
        FailKind::WrongPassword => "The password does not open the archive.",
        FailKind::UnsupportedArchive => "The archive is of a kind fusenet cannot unpack.",
        FailKind::ServerFailure => "The news servers could not deliver the articles.",
        FailKind::DiskFull => "The disk is full.",
        FailKind::Io => "A file could not be read or written.",
        FailKind::Cancelled => "The job was cancelled.",
        FailKind::Internal => "fusenet hit an internal error.",
        FailKind::InvalidNzb => "The file is not a usable NZB.",
        FailKind::NothingToDownload => "The NZB lists only repair files.",
        FailKind::OutputExists => "The job's folder already holds files.",
        FailKind::WorkDirMismatch => "The work folder belongs to another job.",
        FailKind::AddressRefused => "fusenet does not fetch from the link's address.",
        FailKind::NzbLost => "The NZB file is gone.",
        FailKind::Duplicate => "A job with this NZB or name has already completed.",
        FailKind::FetchFailed => {
            let why = message.trim().trim_end_matches('.');
            return if why.is_empty() {
                "Could not fetch the NZB.".to_owned()
            } else {
                format!("Could not fetch the NZB: {why}.")
            };
        }
        FailKind::Script => return script_reason(message),
    };
    fixed.to_owned()
}

/// Why a script failed its job, from the line history keeps of it.
fn script_reason(line: &str) -> String {
    let code = line
        .strip_prefix("Exit(")
        .and_then(|rest| rest.split_once("):"))
        .map(|(code, _)| code)
        .or_else(|| line.strip_prefix("Script exit code is "))
        .and_then(|code| code.parse::<i32>().ok());
    match code {
        Some(code) => format!("The script ended with exit code {code}."),
        None if line.starts_with("Timed out after ") => {
            "The script ran out of time and was stopped.".to_owned()
        }
        None if line.starts_with("Killed by signal ") => "The script was killed.".to_owned(),
        None => "The script failed.".to_owned(),
    }
}

/// Where a job came from, as a phrase.
fn source_phrase(row: &JobRow) -> String {
    if let Some(release) = &row.release {
        return format!("From {}: {}", release.indexer, release.title);
    }
    match &row.source {
        Source::Upload { file_name } => format!("Uploaded: {file_name}"),
        Source::Url { url } => {
            let host = url
                .split_once("://")
                .map_or(url.as_str(), |(_, rest)| rest)
                .split(['/', '?'])
                .next()
                .unwrap_or_default();
            format!("From a link to {host}")
        }
        Source::Local { path } => format!("From a file on the server: {}", path.display()),
        Source::Watched { file_name } => format!("From the watched folder: {file_name}"),
        Source::Grab { .. } => "Grabbed from an indexer".to_owned(),
    }
}

/// One finished job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub id: NzoId,
    pub name: String,
    pub similar: Option<String>,
    pub has_password: bool,
    pub can_sample: bool,
    pub category: String,
    /// The show or the movie that grabbed the job, which its category links to. [`Entry::of`] knows
    /// none.
    pub watched: Option<Watched>,
    pub how: How,
    pub size: u64,
    /// When it ended, in seconds after the epoch.
    pub finished: i64,
    /// What it left on the disk.
    pub left: Left,
    /// Why it failed.
    pub message: String,
    /// Where it came from: the release, or the file or link.
    pub source: String,
    /// Seconds from the first submit to the end of its last step.
    pub took: Option<u64>,
    /// What the job's post-processing script left: the line history shows and the end of its
    /// output. Text from a script, which the page prints escaped.
    pub script: Option<ScriptOutput>,
    /// Why it failed, for a failed job.
    pub kind: Option<FailKind>,
    pub dismissed: bool,
    /// What each stage did, in order.
    pub stages: Vec<StageEntry>,
    /// The priority the job ran with.
    pub priority: &'static str,
    /// The bytes the servers sent for it.
    pub fetched: u64,
    /// The folder its failed script runs on again, while that folder is there: [`Entry::of`]
    /// takes it from the row, and the page drops it when the disk no longer has it.
    pub script_folder: Option<String>,
}

/// The name and search terms shared by History and Needs attention. A link
/// that never fetched an NZB has no known release title to send to an indexer.
pub fn failure_text(row: &JobRow) -> (String, String) {
    if row.release.is_none()
        && let Phase::Finished(Outcome::Failed {
            nzb: None,
            fetch_url: Some(url),
            ..
        }) = &row.phase
    {
        return (
            fmt::grab_title(&blank_url_keys(url.expose())),
            String::new(),
        );
    }
    let query = if matches!(row.source, Source::Url { .. })
        && row.release.is_none()
        && matches!(
            row.phase,
            Phase::Finished(Outcome::Failed { nzb: None, .. })
        ) {
        String::new()
    } else {
        let title = row
            .release
            .as_ref()
            .map_or(row.name.as_str(), |release| &release.title);
        crate::http::ui::search::similar(title)
    };
    (row.name.clone(), query)
}

impl Entry {
    /// The entry of a row, or nothing for a row that is not finished.
    pub fn of(row: &JobRow) -> Option<Self> {
        let Phase::Finished(outcome) = &row.phase else {
            return None;
        };
        let text = |path: &std::path::Path| path.to_string_lossy().into_owned();
        let (how, finished, left, message, report, kind) = match outcome {
            Outcome::Completed {
                finished,
                storage,
                report,
                ..
            } => (
                How::Completed,
                *finished,
                Left::Folder(text(storage)),
                String::new(),
                Some(report),
                None,
            ),
            Outcome::Failed {
                finished,
                storage,
                message,
                report,
                kind,
                ..
            } => (
                How::Failed,
                *finished,
                match storage {
                    Some(Storage::Published(folder)) => Left::Folder(text(folder)),
                    Some(Storage::Work(dir)) => Left::Partial(text(dir)),
                    None => Left::Nothing,
                },
                message.clone(),
                report.as_ref(),
                Some(*kind),
            ),
        };
        let source = source_phrase(row);
        let (name, similar) = match outcome {
            Outcome::Completed { .. } => (row.name.clone(), None),
            Outcome::Failed { .. } => {
                let (name, query) = failure_text(row);
                (name, Some(query))
            }
        };
        Some(Self {
            id: row.nzo_id.clone(),
            has_password: !row.passwords.is_empty(),
            can_sample: super::availability::content(outcome).is_some(),
            similar,
            name,
            category: row.category.as_str().to_owned(),
            watched: None,
            how,
            size: row.bytes_total,
            finished: finished.secs(),
            left,
            message,
            source,
            took: report
                .map(|report| report.download_secs.saturating_add(report.postproc_secs))
                .filter(|secs| *secs > 0),
            script: report.and_then(|report| report.script.clone()),
            kind,
            dismissed: false,
            stages: report.map_or_else(Vec::new, |report| report.stage_log.clone()),
            priority: priority_name(row.priority),
            fetched: report.map_or(0, |report| report.bytes_fetched),
            script_folder: row
                .script_folder()
                .map(|folder| folder.to_string_lossy().into_owned()),
        })
    }

    pub fn status(&self) -> &'static str {
        match self.how {
            How::Completed => "Completed",
            How::Failed => "Failed",
        }
    }

    /// The class that colours the row.
    pub fn look(&self) -> &'static str {
        match self.how {
            How::Completed => "done",
            How::Failed => "failed",
        }
    }

    pub fn set_watch(&mut self, watch: Option<Watched>) {
        if let (Some(query), Some(watched)) = (&mut self.similar, &watch) {
            crate::http::ui::search::compare_similar(query, watched);
        }
        self.watched = watch;
    }

    /// A failed script can run again only while its downloaded files are still there.
    pub async fn check_script_folder(&mut self) {
        if let Some(folder) = &self.script_folder
            && !tokio::fs::try_exists(folder).await.unwrap_or(false)
        {
            self.script_folder = None;
        }
    }

    /// What the row's button does: nothing for a completed job, the script again for a job
    /// whose files are whole, the password dialog for an archive that needs one, and a download
    /// again for any other failure.
    pub fn redo(&self) -> Option<Redo> {
        self.kind
            .map(|kind| Redo::for_failure(kind, self.script_folder.is_some()))
    }

    /// The folder Delete with files takes, for the question that names it.
    pub fn path(&self) -> &str {
        match &self.left {
            Left::Folder(folder) => folder,
            Left::Partial(_) | Left::Nothing => "",
        }
    }

    /// Which items the row's More button shows: what a removal does depends on what the job
    /// left, not on how it ended.
    pub fn kind(&self) -> &'static str {
        match self.left {
            Left::Folder(_) => "folder",
            Left::Partial(_) => "partial",
            Left::Nothing => "nothing",
        }
    }

    /// What went wrong, in a few words, for a failed job.
    pub fn headline(&self) -> Option<&'static str> {
        self.kind.map(FailKind::headline)
    }

    /// Why it failed, as a sentence, for a failed job.
    pub fn reason(&self) -> Option<String> {
        self.kind.map(|kind| reason(kind, &self.message))
    }

    /// The engine's message, for the panel to show once under the reason: not when the script's
    /// own row shows the same line.
    pub fn raw_message(&self) -> Option<&str> {
        let shown_by_script = self
            .script
            .as_ref()
            .is_some_and(|script| script.line == self.message);
        (!self.message.is_empty() && !shown_by_script).then_some(self.message.as_str())
    }

    /// The stage log as the panel shows it: no Source stage, which the facts above say, no line
    /// that repeats the failure's message, and no stage that is left with no line.
    pub fn shown_stages(&self) -> Vec<StageEntry> {
        self.stages
            .iter()
            .filter(|stage| stage.name != "Source")
            .map(|stage| StageEntry {
                name: stage.name.clone(),
                actions: stage
                    .actions
                    .iter()
                    .filter(|action| self.message.is_empty() || **action != self.message)
                    .cloned()
                    .collect(),
            })
            .filter(|stage| !stage.actions.is_empty())
            .collect()
    }

    /// The name as markup that may break after each `.`, `_` and `-`.
    pub fn name_breaks(&self) -> fmt::NameBreaks<'_> {
        fmt::name_breaks(&self.name)
    }

    /// The folder to offer: a published one, and a work folder only when the servers sent
    /// something, so that it holds files.
    pub fn folder(&self) -> Option<&str> {
        match &self.left {
            Left::Folder(folder) => Some(folder),
            Left::Partial(dir) if self.fetched > 0 => Some(dir),
            Left::Partial(_) | Left::Nothing => None,
        }
    }

    /// The folder as markup that may break after each `/`.
    pub fn folder_breaks(&self) -> fmt::PathBreaks<'_> {
        fmt::path_breaks(self.folder().unwrap_or_default())
    }

    pub fn category_label(&self) -> &str {
        fmt::category_label(&self.category)
    }

    pub fn size_text(&self) -> String {
        fmt::bytes(self.size)
    }

    /// How long it took, for a job that says.
    pub fn took_text(&self) -> Option<String> {
        self.took.map(fmt::duration)
    }

    /// The instant as `<time datetime>` writes it.
    pub fn iso(&self) -> String {
        iso8601(self.finished)
    }

    /// The instant in words for a browser that does not run the script: UTC to the minute. The
    /// script writes it in the visitor's own time.
    pub fn when_text(&self) -> String {
        let iso = self.iso();
        format!("{} {} UTC", &iso[..10], &iso[11..16])
    }
}

/// A page of the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    pub entries: Vec<Entry>,
    /// How many jobs match the filters in all.
    pub total: u64,
    /// The page shown, counted from 1.
    pub page: u32,
    /// How many pages there are, at least 1.
    pub pages: u32,
}

/// How many pages `total` rows make, and at least one.
pub fn pages_of(total: u64, size: u32) -> u32 {
    u32::try_from(total.div_ceil(u64::from(size)).max(1)).unwrap_or(u32::MAX)
}

impl Listing {
    /// The rows of page `page`, of `total` that match.
    pub fn new(rows: &[JobRow], total: u64, page: u32) -> Self {
        Self::sized(rows, total, page, PAGE as u32)
    }

    /// The same for pages of `size` rows.
    pub fn sized(rows: &[JobRow], total: u64, page: u32, size: u32) -> Self {
        Self {
            entries: rows.iter().filter_map(Entry::of).collect(),
            total,
            page,
            pages: pages_of(total, size),
        }
    }

    /// No job matches, and there is no page.
    pub fn none() -> Self {
        Self::new(&[], 0, 1)
    }

    pub fn has_previous(&self) -> bool {
        self.page > 1
    }

    pub fn has_next(&self) -> bool {
        self.page < self.pages
    }

    /// `1 job`, `12 jobs`.
    pub fn count_text(&self, archived: bool) -> String {
        let what = if archived { "archived job" } else { "job" };
        format!(
            "{} {what}{}",
            self.total,
            if self.total == 1 { "" } else { "s" }
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{FailKind, shapes};

    #[test]
    fn every_kind_of_failure_has_a_headline_that_says_what_went_wrong_and_names_no_path() {
        for kind in FailKind::ALL {
            let words = kind.headline();
            assert!(!words.is_empty(), "{kind:?}");
            assert!(
                !words.contains('/') && !words.contains('`') && words.len() < 40,
                "{kind:?}: {words}"
            );
        }
        for (kind, words) in [
            (FailKind::Incomplete, "Missing articles"),
            (FailKind::FetchFailed, "Could not fetch the NZB"),
            (FailKind::PasswordRequired, "Needs a password"),
            (FailKind::WrongPassword, "Wrong password"),
            (FailKind::Unrepairable, "Not enough repair data"),
            (FailKind::DiskFull, "Disk full"),
        ] {
            assert_eq!(kind.headline(), words);
        }
    }

    #[test]
    fn every_kind_of_failure_has_a_sentence_and_a_missing_article_names_no_folder() {
        for kind in FailKind::ALL {
            let said = reason(
                kind,
                "15 of 15 segments are missing; the partial files are in /w/x",
            );
            assert!(said.ends_with('.'), "{kind:?}: {said}");
            assert!(
                kind == FailKind::FetchFailed
                    || (!said.contains('/') && !said.contains("segments")),
                "the engine's words stay out of the sentence, but for a fetch's answer: {kind:?}: {said}"
            );
            let first = said.chars().next().unwrap();
            assert!(
                first.is_uppercase() || said.starts_with("fusenet "),
                "{kind:?}: {said}"
            );
        }
        for (kind, message, said) in [
            (
                FailKind::Incomplete,
                "76 of 76 segments are missing and no PAR2 data covers the loss, so it cannot be repaired; the partial files are in /home/u/work/5f22",
                "Articles are missing and the repair data cannot cover them.",
            ),
            (
                FailKind::FetchFailed,
                "the server answered 404 Not Found",
                "Could not fetch the NZB: the server answered 404 Not Found.",
            ),
            (FailKind::FetchFailed, "", "Could not fetch the NZB."),
            (
                FailKind::PasswordRequired,
                "a password is required",
                "The archive needs a password.",
            ),
            (
                FailKind::WrongPassword,
                "the password is wrong",
                "The password does not open the archive.",
            ),
            (
                FailKind::Script,
                "Exit(2): HTTP 401: the token was refused",
                "The script ended with exit code 2.",
            ),
            (
                FailKind::Script,
                "Script exit code is 255",
                "The script ended with exit code 255.",
            ),
            (
                FailKind::Script,
                "Timed out after 2 s: waiting",
                "The script ran out of time and was stopped.",
            ),
            (
                FailKind::Script,
                "Killed by signal 9: x",
                "The script was killed.",
            ),
            (
                FailKind::Script,
                "The script post.sh was stopped by a restart; it is not run again",
                "The script failed.",
            ),
        ] {
            assert_eq!(reason(kind, message), said, "{kind:?}: {message}");
        }
    }

    #[test]
    fn the_exit_code_is_read_from_the_line_the_script_runner_writes() {
        use crate::post::script::{Ended, Ran, verdict};
        use std::os::unix::process::ExitStatusExt;
        let name = crate::domain::ScriptName::new("post.sh").unwrap();
        for (code, output) in [(2, "the token was refused\n"), (7, "")] {
            let ran = Ran {
                ended: Ended::Exited(std::process::ExitStatus::from_raw(code << 8)),
                tail: output.as_bytes().to_vec(),
                dropped: 0,
            };
            let line = verdict(&name, Ok(ran)).output().line.clone();
            assert_eq!(
                reason(FailKind::Script, &line),
                format!("The script ended with exit code {code}."),
                "{line}"
            );
        }
    }

    #[test]
    fn the_panel_shows_the_engines_message_once_and_one_source() {
        let mut failed = Entry::of(&shapes::failed(1, FailKind::Incomplete)).unwrap();
        failed.stages = vec![
            StageEntry {
                name: "Source".into(),
                actions: vec!["Show.nzb".into()],
            },
            StageEntry {
                name: "Download".into(),
                actions: vec![failed.message.clone()],
            },
            StageEntry {
                name: "Servers".into(),
                actions: vec!["news: 1 KB".into(), failed.message.clone()],
            },
        ];
        assert_eq!(failed.raw_message(), Some("15 articles are missing"));
        assert_eq!(
            failed.shown_stages(),
            [StageEntry {
                name: "Servers".into(),
                actions: vec!["news: 1 KB".into()],
            }]
        );
        let mut script = failed.clone();
        script.script = Some(ScriptOutput {
            line: script.message.clone(),
            log: String::new(),
        });
        assert_eq!(
            script.raw_message(),
            None,
            "the script's row shows the line already"
        );
        let done = Entry::of(&shapes::completed(2)).unwrap();
        assert_eq!(done.raw_message(), None);
        assert_eq!(done.reason(), None);
    }

    #[test]
    fn a_failed_link_is_named_by_what_it_asks_for_and_where_from() {
        let fetch = Entry::of(&shapes::failed_fetch(4)).unwrap();
        assert_eq!(fetch.name, "7 from indexer.example");
        assert!(!fetch.name.contains("s3cret") && !fetch.name.contains("apikey"));
        let mut grabbed = shapes::failed_fetch(5);
        grabbed.name = "Some.Show.S01E01.1080p".into();
        grabbed.release = Some(crate::domain::ReleaseLink {
            id: None,
            indexer: "NZBgeek".into(),
            title: "Some.Show.S01E01.1080p".into(),
        });
        assert_eq!(
            Entry::of(&grabbed).unwrap().name,
            "Some.Show.S01E01.1080p",
            "a release keeps its title"
        );
        let done = Entry::of(&shapes::completed(6)).unwrap();
        assert_eq!(
            done.name_breaks().to_string(),
            done.name.replace('.', ".<wbr>")
        );
    }

    fn params(query: &str) -> Params {
        Params::from_query(Some(query))
    }

    #[test]
    fn a_filter_reads_what_the_address_says_and_the_default_for_what_it_does_not() {
        assert_eq!(
            Filter::parse(&params("")),
            Filter {
                page: 1,
                ..Filter::default()
            }
        );
        let all = Filter::parse(&params(
            "search=%20Alpha%20&category=tv&failed=1&archived=on&page=3",
        ));
        assert_eq!(
            all,
            Filter {
                search: "Alpha".into(),
                category: "tv".into(),
                failed: true,
                cause: String::new(),
                archived: true,
                page: 3,
                size: 50
            }
        );
        for odd in [
            "page=0",
            "page=-1",
            "page=abc",
            "page=99999999999999999999",
            "page=",
        ] {
            assert_eq!(Filter::parse(&params(odd)).page, 1, "{odd}");
        }
        for off in ["failed=maybe", "failed=0", "failed=", "failed=2"] {
            assert!(!Filter::parse(&params(off)).failed, "{off}");
        }
        let long = format!("search={}", "a".repeat(500));
        assert_eq!(Filter::parse(&params(&long)).search.len(), LONGEST_SEARCH);
        let wide = format!("search={}", "é".repeat(500));
        assert_eq!(
            Filter::parse(&params(&wide)).search.chars().count(),
            LONGEST_SEARCH,
            "counted in characters, so that a name is never cut in a letter"
        );
    }

    #[test]
    fn the_store_is_asked_for_the_page_and_the_filters() {
        let filter = Filter::parse(&params(
            "search=night+harbor&category=tv&failed=1&archived=1&page=3",
        ));
        let query = filter.query(3).unwrap();
        assert_eq!((query.start, query.limit), (100, 50));
        assert_eq!(query.words, ["night", "harbor"]);
        assert_eq!(query.search, None, "that is how the SABnzbd API searches");
        assert_eq!(query.categories, [CategoryName::new("tv").unwrap()]);
        assert!(query.failed_only && query.archived);
        let plain = Filter::parse(&params("")).query(1).unwrap();
        assert_eq!(
            (plain.start, plain.words.len(), plain.categories.len()),
            (0, 0, 0)
        );
        let hostile = Filter {
            category: "tv\n".into(),
            page: 1,
            ..Filter::default()
        };
        assert_eq!(
            hostile.query(1),
            None,
            "a name no job has matches nothing, not everything"
        );
        assert_eq!(
            Filter::default().query(u32::MAX).unwrap().start,
            u32::MAX,
            "a page that is too far is not a wrapped one"
        );
    }

    #[test]
    fn an_address_holds_only_what_differs_from_the_default_and_reads_back_as_the_filter() {
        assert_eq!(Filter::default().href("", 1), "/history");
        assert_eq!(
            Filter::default().href("/fusenet", 2),
            "/fusenet/history?page=2"
        );
        let filter = Filter::parse(&params(
            "search=a%26b%3Dc+d&category=m%C3%A9dia&failed=1&archived=1",
        ));
        let href = filter.href("", 4);
        let query = href.strip_prefix("/history?").unwrap();
        assert_eq!(
            Filter::parse(&params(query)),
            Filter { page: 4, ..filter },
            "{href}"
        );
        assert!(!href.contains(' ') && !href.contains('<'), "{href}");
    }

    #[test]
    fn a_completed_job_says_where_its_files_are_and_a_failed_one_says_why() {
        let done = Entry::of(&shapes::completed(1)).unwrap();
        assert_eq!(done.how, How::Completed);
        assert_eq!(done.status(), "Completed");
        assert_eq!(done.redo(), None);
        assert!(matches!(done.left, Left::Folder(_)) && done.message.is_empty());
        assert_eq!(done.kind(), "folder");
        let failed = Entry::of(&shapes::failed(2, FailKind::Incomplete)).unwrap();
        assert_eq!(failed.how, How::Failed);
        assert_eq!(failed.redo(), Some(Redo::Download));
        assert!(!failed.message.is_empty());
        assert_eq!(failed.headline(), Some("Missing articles"));
        assert_eq!(done.headline(), None);
        let mut nothing = failed.clone();
        nothing.fetched = 0;
        assert_eq!(
            nothing.folder(),
            None,
            "a failed job that fetched nothing has no files to offer"
        );
        let mut partial = failed.clone();
        partial.fetched = 1;
        assert_eq!(partial.folder(), Some("/data/incomplete/abc"));

        assert_eq!(done.folder(), Some(done.path()));
        assert_eq!(failed.kind(), "partial");
        assert_eq!(
            failed.path(),
            "",
            "Delete with files is no item of a partial download"
        );
        assert_eq!(failed.message, "15 articles are missing");
        assert_eq!(failed.look(), "failed");
        let fetch = Entry::of(&shapes::failed_fetch(4)).unwrap();
        assert_eq!(
            fetch.left,
            Left::Nothing,
            "a fetch that failed has no files"
        );
        assert_eq!(fetch.kind(), "nothing");
        assert!(
            !fetch.source.contains("s3cret"),
            "the link is shown as the row keeps it, with no key: {}",
            fetch.source
        );
        assert_eq!(done.look(), "done");
        assert_eq!(
            Entry::of(&shapes::waiting(3)),
            None,
            "a job that has not finished is no entry"
        );
    }

    #[test]
    fn each_failure_offers_the_retry_it_can_use_and_a_published_folder_its_delete() {
        let entry = |kind: FailKind| Entry::of(&shapes::failed(1, kind)).unwrap();
        for kind in FailKind::ALL {
            let redo = entry(kind).redo();
            match kind {
                FailKind::PasswordRequired | FailKind::WrongPassword => {
                    assert_eq!(redo, Some(Redo::Password), "{kind:?}");
                }
                _ => assert_eq!(redo, Some(Redo::Download), "{kind:?}"),
            }
        }
        let mut script = shapes::failed(2, FailKind::Script);
        script.script = crate::domain::ScriptName::new("post.sh");
        if let Phase::Finished(Outcome::Failed { storage, .. }) = &mut script.phase {
            *storage = Some(Storage::Published("/data/complete/tv/Show".into()));
        }
        let script = Entry::of(&script).unwrap();
        assert_eq!(script.redo(), Some(Redo::Script));
        assert_eq!(script.kind(), "folder");
        assert_eq!(script.path(), "/data/complete/tv/Show");
        assert_eq!(script.folder(), Some("/data/complete/tv/Show"));
        let gone = Entry {
            script_folder: None,
            ..script
        };
        assert_eq!(
            gone.redo(),
            Some(Redo::Download),
            "with its folder gone there is nothing to run the script on"
        );
        assert_eq!(
            Redo::Password.name_for("Show"),
            "Retry Show with a password"
        );
        assert!(Redo::Password.asks_password() && !Redo::Download.asks_password());
    }

    #[test]
    fn a_time_is_an_instant_and_words_to_the_minute_in_utc() {
        let mut entry = Entry::of(&shapes::completed(1)).unwrap();
        entry.finished = 1_700_000_000;
        assert_eq!(entry.iso(), "2023-11-14T22:13:20Z");
        assert_eq!(entry.when_text(), "2023-11-14 22:13 UTC");
        entry.took = Some(201);
        assert_eq!(entry.took_text().as_deref(), Some("0:03:21"));
        entry.took = None;
        assert_eq!(entry.took_text(), None);
    }

    #[test]
    fn pages_count_from_one_and_an_empty_list_has_one() {
        assert_eq!(pages_of(0, PAGE as u32), 1);
        assert_eq!(pages_of(1, PAGE as u32), 1);
        assert_eq!(pages_of(50, PAGE as u32), 1);
        assert_eq!(pages_of(51, PAGE as u32), 2);
        assert_eq!(pages_of(100, PAGE as u32), 2);
        assert_eq!(pages_of(101, PAGE as u32), 3);
        let listing = Listing::new(&[], 120, 2);
        assert_eq!(
            (listing.pages, listing.has_previous(), listing.has_next()),
            (3, true, true)
        );
        assert!(!Listing::new(&[], 120, 3).has_next());
        assert!(!Listing::none().has_previous());
        assert_eq!(Listing::new(&[], 1, 1).count_text(false), "1 job");
        assert_eq!(
            Listing::new(&[], 12, 1).count_text(true),
            "12 archived jobs"
        );
    }
}
