//! The History page as it shows: a page of finished jobs, read through the filters the form and
//! the address hold. Everything here is a pure function of the rows, so the page, the stream's
//! refresh and the tests all say the same thing.
//!
//! ```text
//!   ?search=&category=&failed=1&archived=1&page=2 ──► Filter ──► HistoryQuery ──► the store
//!   the rows of the page, how many match in all ───────────────► Listing { entries, page, pages }
//! ```

use crate::domain::{CategoryName, JobRow, NzoId, Outcome, Phase, ScriptOutput};
use crate::http::body::Params;
use crate::http::date::iso8601;
use crate::http::ui::fmt;
use crate::store::HistoryQuery;

/// The most rows a page shows.
pub const PAGE: usize = 50;

/// The most characters of a search that the page reads: what a person types fits.
const LONGEST_SEARCH: usize = 200;

/// What the form and the address ask to see.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filter {
    /// Part of a name, in any case.
    pub search: String,
    /// One category's name, or nothing for every category.
    pub category: String,
    pub failed: bool,
    /// The archive instead of the jobs that are not archived.
    pub archived: bool,
    /// The page asked for, counted from 1.
    pub page: u32,
}

/// A check box is on when it says so: a value that is no word for yes is off.
fn flag(value: Option<&str>) -> bool {
    matches!(value, Some("1" | "true" | "on" | "yes"))
}

impl Filter {
    /// What the query of a request asks for. A value that makes no sense is the page's default:
    /// the first page, no filter.
    pub fn parse(params: &Params) -> Self {
        Self {
            search: params
                .get("search")
                .unwrap_or_default()
                .trim()
                .chars()
                .take(LONGEST_SEARCH)
                .collect(),
            category: params.get("category").unwrap_or_default().trim().to_owned(),
            failed: flag(params.get("failed")),
            archived: flag(params.get("archived")),
            page: params
                .get("page")
                .and_then(|page| page.parse().ok())
                .filter(|page| *page >= 1)
                .unwrap_or(1),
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
        let skipped = u64::from(page.saturating_sub(1)) * PAGE as u64;
        Some(HistoryQuery {
            start: u32::try_from(skipped).unwrap_or(u32::MAX),
            limit: PAGE as u32,
            search: (!self.search.is_empty()).then(|| self.search.clone()),
            categories,
            nzo_ids: Vec::new(),
            failed_only: self.failed,
            completed_only: false,
            archived: self.archived,
        })
    }

    /// The address of `page` of this list, under `base`: only what differs from the default is in
    /// it.
    pub fn href(&self, base: &str, page: u32) -> String {
        let mut pairs: Vec<(&str, String)> = Vec::new();
        if !self.search.is_empty() {
            pairs.push(("search", self.search.clone()));
        }
        if !self.category.is_empty() {
            pairs.push(("category", self.category.clone()));
        }
        if self.failed {
            pairs.push(("failed", "1".to_owned()));
        }
        if self.archived {
            pairs.push(("archived", "1".to_owned()));
        }
        if page > 1 {
            pairs.push(("page", page.to_string()));
        }
        match serde_urlencoded::to_string(&pairs) {
            Ok(query) if !query.is_empty() => format!("{base}/history?{query}"),
            _ => format!("{base}/history"),
        }
    }
}

/// How a finished job ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum How {
    Completed,
    Failed,
}

/// One finished job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub id: NzoId,
    pub name: String,
    pub category: String,
    pub how: How,
    pub size: u64,
    /// When it ended, in seconds after the epoch.
    pub finished: i64,
    /// Where its files are: the finished folder, or what a failed job left.
    pub storage: Option<String>,
    /// Why it failed.
    pub message: String,
    /// Where it came from: the release, or the file or link.
    pub source: String,
    /// Seconds from the first submit to the end of its last step.
    pub took: Option<u64>,
    /// What the job's post-processing script left: the line history shows and the end of its
    /// output. Text from a script, which the page prints escaped.
    pub script: Option<ScriptOutput>,
}

impl Entry {
    /// The entry of a row, or nothing for a row that is not finished.
    pub fn of(row: &JobRow) -> Option<Self> {
        let Phase::Finished(outcome) = &row.phase else {
            return None;
        };
        let (how, finished, storage, message, report) = match outcome {
            Outcome::Completed {
                finished,
                storage,
                report,
                ..
            } => (
                How::Completed,
                *finished,
                Some(storage),
                String::new(),
                Some(report),
            ),
            Outcome::Failed {
                finished,
                storage,
                message,
                report,
                ..
            } => (
                How::Failed,
                *finished,
                storage.as_ref(),
                message.clone(),
                report.as_ref(),
            ),
        };
        let source = match &row.release {
            Some(release) => format!("{}: {}", release.indexer, release.title),
            None => row.source.line(),
        };
        Some(Self {
            id: row.nzo_id.clone(),
            name: row.name.clone(),
            category: row.category.as_str().to_owned(),
            how,
            size: row.bytes_total,
            finished: finished.secs(),
            storage: storage.map(|path| path.to_string_lossy().into_owned()),
            message,
            source,
            took: report
                .map(|report| report.download_secs.saturating_add(report.postproc_secs))
                .filter(|secs| *secs > 0),
            script: report.and_then(|report| report.script.clone()),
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

    /// Whether Retry is offered: only a failed job has anything to try again.
    pub fn can_retry(&self) -> bool {
        self.how == How::Failed
    }

    /// The folder to show under the message: not when the message already says where the files are,
    /// as a failed job's does.
    /// Where the job's files are, for the sentence that names the folder a delete takes.
    pub fn path(&self) -> &str {
        self.storage.as_deref().unwrap_or_default()
    }

    /// Which menu the row's More button opens: what a delete does depends on how it ended.
    pub fn kind(&self) -> &'static str {
        match self.how {
            How::Completed => "completed",
            How::Failed => "failed",
        }
    }

    pub fn storage_line(&self) -> Option<&str> {
        self.storage
            .as_deref()
            .filter(|storage| !self.message.contains(storage))
    }

    pub fn size_text(&self) -> String {
        fmt::bytes(self.size)
    }

    pub fn took_text(&self) -> String {
        self.took
            .map_or_else(String::new, |secs| format!("took {}", fmt::duration(secs)))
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
pub fn pages_of(total: u64) -> u32 {
    u32::try_from(total.div_ceil(PAGE as u64).max(1)).unwrap_or(u32::MAX)
}

impl Listing {
    /// The rows of page `page`, of `total` that match.
    pub fn new(rows: &[JobRow], total: u64, page: u32) -> Self {
        Self {
            entries: rows.iter().filter_map(Entry::of).collect(),
            total,
            page,
            pages: pages_of(total),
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
            let words = headline(kind);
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
            assert_eq!(headline(kind), words);
        }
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
                archived: true,
                page: 3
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
        let filter = Filter::parse(&params("search=x&category=tv&failed=1&archived=1&page=3"));
        let query = filter.query(3).unwrap();
        assert_eq!((query.start, query.limit), (100, 50));
        assert_eq!(query.search.as_deref(), Some("x"));
        assert_eq!(query.categories, [CategoryName::new("tv").unwrap()]);
        assert!(query.failed_only && query.archived);
        let plain = Filter::parse(&params("")).query(1).unwrap();
        assert_eq!(
            (plain.start, plain.search, plain.categories.len()),
            (0, None, 0)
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
        assert!(!done.can_retry());
        assert!(done.storage.is_some() && done.message.is_empty());
        let failed = Entry::of(&shapes::failed(2, FailKind::Incomplete)).unwrap();
        assert_eq!(failed.how, How::Failed);
        assert!(failed.can_retry());
        assert!(!failed.message.is_empty());
        assert_eq!(
            failed.storage_line(),
            Some("/data/incomplete/abc"),
            "a message that does not say where the files are is followed by where they are"
        );
        let mut told = failed.clone();
        told.message = "cannot be repaired; the partial files are in /data/incomplete/abc".into();
        assert_eq!(
            told.storage_line(),
            None,
            "and one that does is not repeated"
        );
        assert_eq!(done.storage_line(), done.storage.as_deref());
        assert_eq!(failed.message, "15 articles are missing");
        assert_eq!(failed.look(), "failed");
        let fetch = Entry::of(&shapes::failed_fetch(4)).unwrap();
        assert_eq!(fetch.storage, None, "a fetch that failed has no files");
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
    fn a_time_is_an_instant_and_words_to_the_minute_in_utc() {
        let mut entry = Entry::of(&shapes::completed(1)).unwrap();
        entry.finished = 1_700_000_000;
        assert_eq!(entry.iso(), "2023-11-14T22:13:20Z");
        assert_eq!(entry.when_text(), "2023-11-14 22:13 UTC");
        entry.took = Some(201);
        assert_eq!(entry.took_text(), "took 0:03:21");
        entry.took = None;
        assert_eq!(entry.took_text(), "");
    }

    #[test]
    fn pages_count_from_one_and_an_empty_list_has_one() {
        assert_eq!(pages_of(0), 1);
        assert_eq!(pages_of(1), 1);
        assert_eq!(pages_of(50), 1);
        assert_eq!(pages_of(51), 2);
        assert_eq!(pages_of(100), 2);
        assert_eq!(pages_of(101), 3);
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
