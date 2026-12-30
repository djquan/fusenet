//! History: the finished rows, newest first, with the filters the SABnzbd API gives them, and
//! the counter that says whether history changed.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Mutex, PoisonError};

use rusqlite::Connection;
use rusqlite::types::Value;

use super::meta::{self, MetaKey};
use super::{StoreError, job};
use crate::domain::{CategoryName, FailKind, JobRow, NzoId, PhaseKind};

/// The most rows one history read returns, whatever the caller asked for. `limit=0`, which
/// means "all", gets this many.
pub const HISTORY_LIMIT: u32 = 1_000;

/// A failed job can be selected by its recorded cause or whether it still needs attention.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureFilter {
    /// Jobs that failed for this reason.
    Kind(FailKind),
    /// The current failure is on the attention list.
    Pending,
    /// A person or a subsequent library import cleared this failure.
    Dismissed,
}

/// Which finished jobs to read. The default is the first page of every one that is not archived.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HistoryQuery {
    /// How many matching rows to skip.
    pub start: u32,
    /// How many rows to return. 0 and anything above [`HISTORY_LIMIT`] mean [`HISTORY_LIMIT`].
    pub limit: u32,
    /// Keeps the jobs whose name has this text in it, without regard to case (ASCII only).
    pub search: Option<String>,
    /// Keeps the jobs whose name has every one of these in it, in any order and without regard to
    /// case, which is what the page's Find asks. `search` is the SABnzbd API's.
    pub words: Vec<String>,
    /// Keeps the jobs of these categories. Empty keeps every category.
    pub categories: Vec<CategoryName>,
    /// Keeps these jobs. Empty keeps every job.
    pub nzo_ids: Vec<NzoId>,
    /// Keeps the failed jobs only.
    pub failed_only: bool,
    /// Narrows failures further. The SABnzbd API leaves this unset.
    pub failure: Option<FailureFilter>,
    /// Keeps the completed jobs only.
    pub completed_only: bool,
    /// Reads the archive instead of the jobs that are not archived.
    pub archived: bool,
}

/// A page of history, how many rows match the filters in all, and the active jobs as they were
/// when the page was read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryPage {
    /// The rows that match the query's filters, whatever its `start` and `limit`.
    pub total: u64,
    /// The page, newest first.
    pub jobs: Vec<JobRow>,
    /// Dismissed failures among these jobs, from the same read.
    pub(crate) dismissed: HashSet<NzoId>,
    /// Every active job, in dispatch order, whatever the filters. SABnzbd's history shows a job
    /// at its top while the server works on it, and reading these with the page means a job that
    /// finishes meanwhile is in one of the two.
    pub active: Vec<JobRow>,
}

impl HistoryQuery {
    // The partial index omits both successful jobs and dismissed failures.
    fn bulk_index(&self) -> &'static str {
        if self.failure == Some(FailureFilter::Pending) {
            "job_attention"
        } else {
            "job_finished"
        }
    }

    // Acknowledgements and replacement imports do not advance SABnzbd's
    // history counter. Counts involving them must use this transaction.
    fn cache<'a>(&self, kept: &'a Mutex<Kept>) -> Option<&'a Mutex<Kept>> {
        (!matches!(
            self.failure,
            Some(FailureFilter::Pending | FailureFilter::Dismissed)
        ))
        .then_some(kept)
    }
}

fn filter(query: &HistoryQuery) -> (String, Vec<Value>) {
    let mut sql = String::from("phase = 'finished' AND archived = ?");
    let mut args = vec![Value::from(i64::from(query.archived))];
    if query.failed_only || query.failure.is_some() {
        sql.push_str(" AND outcome = 'failed'");
    }
    match query.failure {
        Some(FailureFilter::Kind(kind)) => {
            sql.push_str(" AND fail_kind = ?");
            args.push(Value::from(kind.as_str().to_owned()));
        }
        Some(FailureFilter::Pending) => {
            sql.push_str(" AND archived = 0 AND dismissed_failure IS NOT finished")
        }
        Some(FailureFilter::Dismissed) => sql.push_str(" AND dismissed_failure IS finished"),
        None => {}
    }
    if query.completed_only {
        sql.push_str(" AND outcome = 'completed'");
    }
    if let Some(search) = &query.search {
        sql.push_str(" AND instr(lower(name), lower(?)) > 0");
        args.push(Value::from(search.clone()));
    }
    for word in &query.words {
        sql.push_str(" AND name GLOB ?");
        args.push(Value::from(glob_of(word)));
    }
    if !query.categories.is_empty() {
        sql.push_str(&format!(
            " AND category IN ({})",
            vec!["?"; query.categories.len()].join(", ")
        ));
        args.extend(
            query
                .categories
                .iter()
                .map(|category| Value::from(category.as_str().to_owned())),
        );
    }
    if !query.nzo_ids.is_empty() {
        sql.push_str(&format!(
            " AND nzo_id IN ({})",
            vec!["?"; query.nzo_ids.len()].join(", ")
        ));
        args.extend(
            query
                .nzo_ids
                .iter()
                .map(|id| Value::from(id.as_str().to_owned())),
        );
    }
    (sql, args)
}

/// The GLOB pattern of a text that has `word` in it in any case: SQLite's own `lower` knows the
/// ASCII letters only, and a set of a letter's cases holds any script's.
fn glob_of(word: &str) -> String {
    // A letter whose other case is more than one letter stands for itself.
    fn one(letter: char, mut cased: impl Iterator<Item = char>) -> char {
        match (cased.next(), cased.next()) {
            (Some(case), None) => case,
            _ => letter,
        }
    }
    let mut pattern = String::from("*");
    for letter in word.chars() {
        let lower = one(letter, letter.to_lowercase());
        let upper = one(letter, letter.to_uppercase());
        if lower != upper {
            pattern.extend(['[', lower, upper, ']']);
        } else if matches!(letter, '*' | '?' | '[') {
            pattern.extend(['[', letter, ']']);
        } else {
            pattern.push(letter);
        }
    }
    pattern.push('*');
    pattern
}

/// How many counts [`Kept`] keeps: the pages and the apps ask for a few, and a person who types in
/// Find for one after the other.
const COUNTS_KEPT: usize = 32;

/// The counts of the finished jobs, each of which reads every one of them, kept until history changes
/// ([`counter`]). An app that polls history, a scrape and the History page ask for the same ones
/// again and again.
#[derive(Debug, Default)]
pub(super) struct Kept {
    counter: u64,
    counts: HashMap<String, Counted>,
}

impl Kept {
    /// What `count` comes to, which reads `conn`, an open transaction. `what` names it with all that
    /// it depends on but history.
    fn of(
        kept: Option<&Mutex<Self>>,
        conn: &Connection,
        what: String,
        count: impl FnOnce() -> Result<Counted, StoreError>,
    ) -> Result<Counted, StoreError> {
        let Some(kept) = kept else { return count() };
        let lock = || kept.lock().unwrap_or_else(PoisonError::into_inner);
        let now = counter(conn)?;
        let known = Some(lock())
            .filter(|kept| kept.counter == now)
            .and_then(|kept| kept.counts.get(&what).copied());
        if let Some(known) = known {
            return Ok(known);
        }
        let counted = count()?;
        let mut kept = lock();
        if kept.counter < now || kept.counts.len() >= COUNTS_KEPT {
            kept.counts.clear();
        }
        kept.counter = kept.counter.max(now);
        // A reader that began before the last change has counted what is no more.
        if kept.counter == now {
            kept.counts.insert(what, counted);
        }
        Ok(counted)
    }

    /// How many finished jobs match `conditions`.
    pub(super) fn total(
        kept: Option<&Mutex<Self>>,
        conn: &Connection,
        conditions: &str,
        args: &[Value],
    ) -> Result<u64, StoreError> {
        let what = format!("{conditions} {args:?}");
        let counted = Self::of(kept, conn, what, || {
            let total: i64 = conn
                .prepare(&format!("SELECT COUNT(*) FROM job WHERE {conditions}"))?
                .query_row(rusqlite::params_from_iter(args), |row| row.get(0))?;
            Ok(Counted {
                jobs: u64::try_from(total).unwrap_or(0),
                ..Counted::default()
            })
        })?;
        Ok(counted.jobs)
    }
}

/// One page of history, its rows, their count and the active jobs read in one transaction.
pub(super) fn page(
    conn: &Connection,
    query: &HistoryQuery,
    kept: &Mutex<Kept>,
) -> Result<HistoryPage, StoreError> {
    let tx = conn.unchecked_transaction()?;
    read_page(&tx, query, kept)
}

/// Locate and read a job in one snapshot. Equal finish times have the same
/// tie-breaker here as in the listing, including on the archive tab.
pub(super) fn containing(
    conn: &Connection,
    id: &NzoId,
    limit: u32,
    kept: &Mutex<Kept>,
) -> Result<Option<(u32, bool, HistoryPage)>, StoreError> {
    use rusqlite::OptionalExtension;
    let tx = conn.unchecked_transaction()?;
    let rank = tx
        .query_row(
            "SELECT j.archived, (SELECT count(*) FROM job newer
         WHERE newer.phase = 'finished' AND newer.archived = j.archived
         AND (newer.finished, newer.id) > (j.finished, j.id))
         FROM job j WHERE j.nzo_id = ? AND j.phase = 'finished'",
            [id.as_str()],
            |row| Ok((row.get::<_, bool>(0)?, row.get::<_, u32>(1)?)),
        )
        .optional()?;
    let Some((archived, rank)) = rank else {
        return Ok(None);
    };
    let limit = limit.clamp(1, HISTORY_LIMIT);
    let query = HistoryQuery {
        archived,
        start: rank - rank % limit,
        limit,
        ..HistoryQuery::default()
    };
    let page = read_page(&tx, &query, kept)?;
    Ok(Some(((rank / limit).saturating_add(1), archived, page)))
}

fn read_page(
    conn: &Connection,
    query: &HistoryQuery,
    kept: &Mutex<Kept>,
) -> Result<HistoryPage, StoreError> {
    let (conditions, args) = filter(query);
    let total = Kept::total(query.cache(kept), conn, &conditions, &args)?;
    let limit = match query.limit {
        0 => HISTORY_LIMIT,
        limit => limit.min(HISTORY_LIMIT),
    };
    let mut args = args;
    args.push(Value::from(i64::from(limit)));
    args.push(Value::from(i64::from(query.start)));
    let mut dismissed = HashSet::new();
    let jobs = job::history_rows(
        conn,
        &format!("{conditions} ORDER BY finished DESC, id DESC LIMIT ? OFFSET ?"),
        args,
        &mut dismissed,
    )?;
    let active = job::in_phases(conn, &[PhaseKind::Active])?;
    Ok(HistoryPage {
        total,
        jobs,
        dismissed,
        active,
    })
}

/// The finished jobs that one of the History page's bulk acts takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Taking {
    /// The jobs that completed.
    Completed,
    /// The jobs that failed.
    Failed,
    /// The jobs that failed and do not need a password first.
    Retryable,
}

impl Taking {
    fn condition(self) -> String {
        match self {
            Self::Completed => " AND outcome = 'completed'".to_owned(),
            Self::Failed => " AND outcome = 'failed'".to_owned(),
            Self::Retryable => format!(
                " AND outcome = 'failed' AND fail_kind NOT IN ('{}', '{}')",
                FailKind::PasswordRequired.as_str(),
                FailKind::WrongPassword.as_str()
            ),
        }
    }
}

/// The jobs a bulk act counted: how many, when the last of them finished, and a digest that says
/// which. The page shows the number and sends the whole back with the act, which then takes these
/// jobs ([`counted`]) or none.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counted {
    pub jobs: u64,
    latest: i64,
    digest: u64,
}

impl Counted {
    /// Adds the job of row `id`, which finished at `finished`. The order does not matter. A row's
    /// id is never used again, and a script that ran again leaves its row a new finish time.
    fn add(&mut self, id: i64, finished: i64) {
        let mut hasher = DefaultHasher::new();
        (id, finished).hash(&mut hasher);
        self.jobs += 1;
        self.latest = self.latest.max(finished);
        self.digest = self.digest.wrapping_add(hasher.finish());
    }

    /// What [`Counted`] prints, read back.
    pub fn parse(text: &str) -> Option<Self> {
        let mut parts = text.split('.');
        let counted = Self {
            jobs: parts.next()?.parse().ok()?,
            latest: parts.next()?.parse().ok()?,
            digest: u64::from_str_radix(parts.next()?, 16).ok()?,
        };
        parts.next().is_none().then_some(counted)
    }
}

impl fmt::Display for Counted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{:016x}", self.jobs, self.latest, self.digest)
    }
}

/// What each bulk act takes of the jobs that match `query`, on whatever page they are.
pub(super) fn count(
    conn: &Connection,
    query: &HistoryQuery,
    taking: Taking,
    kept: &Mutex<Kept>,
) -> Result<Counted, StoreError> {
    let tx = conn.unchecked_transaction()?;
    let (conditions, args) = filter(query);
    let what = format!("{taking:?} {conditions} {args:?}");
    Kept::of(query.cache(kept), &tx, what, || {
        let mut counted = Counted::default();
        let mut statement = tx.prepare(&format!(
            "SELECT id, finished FROM job INDEXED BY {} WHERE {conditions}{}",
            query.bulk_index(),
            taking.condition()
        ))?;
        let mut rows = statement.query(rusqlite::params_from_iter(args.iter()))?;
        while let Some(row) = rows.next()? {
            counted.add(row.get(0)?, row.get(1)?);
        }
        Ok(counted)
    })
}

/// The jobs that [`count`] counted for `query` as `counted`, newest first, or nothing when one of
/// them has left the list or changed since, or another has joined them. A job that finished after
/// the count is not one of them, and does not make it wrong.
pub(super) fn counted(
    conn: &Connection,
    query: &HistoryQuery,
    taking: Taking,
    counted: Counted,
) -> Result<Option<Vec<NzoId>>, StoreError> {
    let (conditions, mut args) = filter(query);
    args.push(Value::from(counted.latest));
    let mut now = Counted::default();
    let mut ids = Vec::new();
    let mut statement = conn.prepare(&format!(
        "SELECT id, finished, nzo_id FROM job INDEXED BY {} \
         WHERE {conditions}{} AND finished <= ? \
         ORDER BY finished DESC, id DESC",
        query.bulk_index(),
        taking.condition()
    ))?;
    let mut rows = statement.query(rusqlite::params_from_iter(args))?;
    while let Some(row) = rows.next()? {
        now.add(row.get(0)?, row.get(1)?);
        ids.extend(NzoId::parse(&row.get::<_, String>(2)?));
    }
    Ok((now == counted && ids.len() as u64 == now.jobs).then_some(ids))
}

/// How many jobs the archive holds, counted from the index of finished jobs.
pub(super) fn archived(conn: &Connection) -> Result<u64, StoreError> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM job WHERE phase = 'finished' AND archived = 1",
        [],
        |row| row.get(0),
    )?;
    Ok(u64::try_from(count).unwrap_or(0))
}

/// The unresolved failures on a page and their total across pages.
#[derive(Debug, Default)]
pub struct PendingFailures {
    pub jobs: Vec<JobRow>,
    pub page: usize,
    pub total: usize,
}

pub(super) const PENDING: &str = "phase = 'finished' AND outcome = 'failed' AND archived = 0 \
                       AND dismissed_failure IS NOT finished";

/// A snapshot of exactly the occurrences selected on System. These checks
/// run on the writer, after NZB validation and before each replacement.
pub(crate) struct ReviewedFailures {
    pub kind: FailKind,
    pub shown: Vec<(NzoId, i64)>,
}

impl ReviewedFailures {
    pub(super) fn allows(&self, db: &Connection, old: &NzoId) -> Result<bool, StoreError> {
        let Some((_, at)) = self.shown.iter().find(|(id, _)| id == old) else {
            return Ok(false);
        };
        // A replacement download may already cover a movie or one episode
        // of a season pack. Do not start a competing download.
        let sql = format!("SELECT 1 FROM job j WHERE {PENDING}
            AND j.nzo_id=?1 AND j.finished=?2 AND j.fail_kind=?3
            AND NOT EXISTS (SELECT 1 FROM job q WHERE q.content=j.content AND q.phase<>'finished')
            AND (j.fetch_url IS NULL OR NOT EXISTS (SELECT 1 FROM job q
                WHERE q.phase='grabbing' AND q.fetch_url=j.fetch_url
                AND q.fetch_credential IS j.fetch_credential))
            AND NOT EXISTS (SELECT 1 FROM movie_grab old JOIN movie_grab other ON other.movie=old.movie
                WHERE old.nzo_id=?1 AND other.nzo_id<>?1 AND other.settled IS NULL)
            AND NOT EXISTS (SELECT 1 FROM series_grab_episode old
                JOIN series_grab_episode other ON other.episode=old.episode
                JOIN series_grab g ON g.nzo_id=other.nzo_id
                WHERE old.nzo_id=?1 AND other.nzo_id<>?1 AND g.settled IS NULL)");
        Ok(self.kind.shared_problem()
            && db
                .prepare(&sql)?
                .exists(rusqlite::params![old.as_str(), at, self.kind.as_str()])?)
    }
}

pub(super) fn pending(
    conn: &Connection,
    page: usize,
    size: usize,
) -> Result<PendingFailures, StoreError> {
    // Navigation needs one scalar. Only pages that fetch jobs need a snapshot
    // spanning both statements.
    let snapshot = (size > 0)
        .then(|| conn.unchecked_transaction())
        .transpose()?;
    let conn = snapshot.as_deref().unwrap_or(conn);
    let total = conn.query_row(
        &format!("SELECT count(*) FROM job WHERE {PENDING}"),
        [],
        |row| row.get::<_, i64>(0),
    )? as usize;
    if total == 0 || size == 0 {
        return Ok(PendingFailures {
            total,
            ..Default::default()
        });
    }
    let size = size.min(HISTORY_LIMIT as usize);
    let page = page.clamp(1, total.div_ceil(size));
    let jobs = job::rows_where(
        conn,
        &format!("{PENDING} ORDER BY finished DESC, id DESC LIMIT ? OFFSET ?"),
        vec![
            Value::from(size as i64),
            Value::from(((page - 1) * size) as i64),
        ],
    )?;
    Ok(PendingFailures { jobs, page, total })
}

pub(super) fn dismiss(conn: &Connection, shown: &[(NzoId, i64)]) -> Result<usize, StoreError> {
    if shown.is_empty() {
        return Ok(0);
    }
    let pairs = vec!["(?,?)"; shown.len()].join(",");
    let args = shown
        .iter()
        .flat_map(|(id, at)| [Value::from(id.to_string()), Value::from(*at)]);
    Ok(conn.execute(
        &format!(
            "WITH shown(job_id, finished_at) AS (VALUES {pairs})
             UPDATE job SET dismissed_failure = finished FROM shown
             WHERE nzo_id = job_id AND finished = finished_at AND {PENDING}"
        ),
        rusqlite::params_from_iter(args),
    )?)
}

/// SABnzbd's `last_history_update`: how many times history changed. A client that holds the
/// current value has seen the current history.
pub(super) fn counter(conn: &Connection) -> Result<u64, StoreError> {
    Ok(meta::get(conn, MetaKey::HistoryCounter)?
        .and_then(|text| String::from_utf8(text).ok())
        .and_then(|text| text.parse().ok())
        .unwrap_or(0))
}

/// Counts one change of history. Every move that adds a row to history, takes one out, or
/// changes one calls it in the transaction that makes the change.
pub(super) fn touch(conn: &Connection) -> Result<(), StoreError> {
    let next = counter(conn)?.saturating_add(1);
    meta::set(conn, MetaKey::HistoryCounter, next.to_string().as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::metrics;
    use crate::store::testing::{job_scans, steps_of, with_history};

    #[test]
    fn a_history_read_and_a_scrape_count_history_from_an_index_and_not_row_by_row() {
        let (mut conn, _dir) = with_history(10_000);
        let tv = CategoryName::new("tv").unwrap();
        let scans = job_scans(&mut conn, |conn| {
            let kept = Mutex::default();
            let read = |query: HistoryQuery| page(conn, &query, &kept).unwrap();
            let all = read(HistoryQuery {
                limit: 60,
                ..HistoryQuery::default()
            });
            assert_eq!((all.total, all.jobs.len()), (9_800, 60));
            let tv = read(HistoryQuery {
                limit: 60,
                categories: vec![tv.clone()],
                ..HistoryQuery::default()
            });
            assert_eq!(tv.total, 3_267);
            let failed = read(HistoryQuery {
                limit: 60,
                failed_only: true,
                ..HistoryQuery::default()
            });
            assert_eq!(failed.total, 800);
            let completed = read(HistoryQuery {
                limit: 1,
                completed_only: true,
                ..HistoryQuery::default()
            });
            assert_eq!(completed.total, 9_000);
            let archived = read(HistoryQuery {
                limit: 60,
                archived: true,
                ..HistoryQuery::default()
            });
            assert_eq!(archived.total, 200);
            let scrape = metrics::scrape(conn, &kept).unwrap();
            assert_eq!((scrape.completed, scrape.failed), (9_000, 1_000));
        });
        assert!(scans.is_empty(), "{scans:#?}");
    }

    /// Sonarr asks for a page of its category every minute, and Prometheus for the counts.
    #[test]
    fn a_poll_of_a_history_that_did_not_change_reads_the_jobs_it_lists_and_counts_none() {
        let (mut conn, _dir) = with_history(10_000);
        let kept = Mutex::default();
        let query = HistoryQuery {
            limit: 60,
            categories: vec![CategoryName::new("tv").unwrap()],
            ..HistoryQuery::default()
        };
        let poll = |conn: &mut Connection, tv, retryable, completed| {
            steps_of(conn, |conn| {
                let read = page(conn, &query, &kept).unwrap();
                assert_eq!((read.total, read.jobs.len()), (tv, 60));
                let retry = count(conn, &HistoryQuery::default(), Taking::Retryable, &kept);
                assert_eq!(retry.unwrap().jobs, retryable);
                let scrape = metrics::scrape(conn, &kept).unwrap();
                assert_eq!((scrape.completed, scrape.failed), (completed, 1_000));
            })
        };
        let first = poll(&mut conn, 3_267, 800, 9_000);
        let next = poll(&mut conn, 3_267, 800, 9_000);
        assert!(
            first > 50_000 && next < 30_000,
            "{first} steps, then {next}"
        );

        let id = NzoId::parse("SABnzbd_nzo_00009999").unwrap();
        crate::store::moves::delete_history(&conn, &[id], crate::store::Removal::Delete).unwrap();
        poll(&mut conn, 3_266, 800, 8_999);
    }

    #[test]
    fn what_a_reader_counted_before_the_last_change_is_not_kept() {
        let (conn, _dir) = with_history(100);
        let kept = Mutex::default();
        let total = || Kept::total(Some(&kept), &conn, "phase = 'finished'", &[]).unwrap();
        let counted = Kept::of(Some(&kept), &conn, "phase = 'finished' []".into(), || {
            // Another reader sees the next state first.
            touch(&conn)?;
            assert_eq!(total(), 100);
            Ok(Counted {
                jobs: 7,
                ..Counted::default()
            })
        });
        assert_eq!(counted.unwrap().jobs, 7);
        assert_eq!(total(), 100);
    }

    #[test]
    fn reviewing_one_pending_failure_skips_the_rest_of_history() {
        let (mut conn, _dir) = with_history(10_000);
        conn.execute(
            "UPDATE job SET dismissed_failure = finished WHERE outcome = 'failed'
             AND id <> (SELECT min(id) FROM job WHERE archived = 0 AND outcome = 'failed')",
            [],
        )
        .unwrap();
        let query = HistoryQuery {
            failure: Some(FailureFilter::Pending),
            ..HistoryQuery::default()
        };
        let steps = steps_of(&mut conn, |conn| {
            let kept = Mutex::default();
            let result = page(conn, &query, &kept).unwrap();
            assert_eq!((result.total, result.jobs.len()), (1, 1));
            let selected = count(conn, &query, Taking::Failed, &kept).unwrap();
            assert_eq!(selected.jobs, 1);
            let jobs = counted(conn, &query, Taking::Failed, selected)
                .unwrap()
                .unwrap();
            assert_eq!(jobs, std::slice::from_ref(&result.jobs[0].nzo_id));
        });
        assert!(steps < 5_000, "{steps} steps to review one pending failure");
    }

    #[test]
    fn the_bulk_acts_and_pending_failures_are_counted_past_any_page_from_an_index() {
        let (mut conn, _dir) = with_history(10_000);
        let scans = job_scans(&mut conn, |conn| {
            let kept = Mutex::default();
            let count = |taking| {
                count(conn, &HistoryQuery::default(), taking, &kept)
                    .unwrap()
                    .jobs
            };
            assert_eq!(count(Taking::Completed), 9_000);
            assert_eq!(count(Taking::Failed), 800);
            assert_eq!(count(Taking::Retryable), 800);
            assert_eq!(archived(conn).unwrap(), 200);
            assert_eq!(pending(conn, 0, 0).unwrap().total, 800);
            let page = pending(conn, 1, 20).unwrap();
            assert_eq!(page.jobs.len(), 20);
            assert_eq!(page.jobs[0].name, "Show.9990");
            assert_eq!(pending(conn, 999, 20).unwrap().page, 40);
        });
        assert!(scans.is_empty(), "{scans:#?}");
    }

    #[test]
    fn only_a_later_import_of_the_same_movie_or_every_episode_resolves_a_failure() {
        let (conn, _dir) = with_history(40);
        let count = || pending(&conn, 0, 0).unwrap().total;
        conn.execute_batch("
            INSERT INTO series (id,tvmaze,title,status,folder,resolution,monitored,added)
              VALUES (1,1,'Series','Running','Series','any',1,1);
            INSERT INTO episode (id,series,tvmaze,season,number,title,monitored)
              VALUES (1,1,1,1,1,'First',1),(2,1,2,1,2,'Next',1);
            INSERT INTO series_grab (nzo_id,series,indexer,guid,title,quality,grabbed,settled,outcome)
              VALUES ('SABnzbd_nzo_00000010',1,1,'a','Series','720p',1,2,'failed');
            INSERT INTO series_grab_episode VALUES ('SABnzbd_nzo_00000010',1),('SABnzbd_nzo_00000010',2);
            INSERT INTO movie (id,tmdb,title,status,folder,resolution,monitored,added)
              VALUES (1,1,'Film','Released','Film','any',1,1),(2,2,'Other','Released','Other','any',1,1);
            INSERT INTO movie_grab (nzo_id,movie,indexer,guid,title,quality,grabbed,settled,outcome)
              VALUES ('SABnzbd_nzo_00000020',1,1,'b','Film','720p',1,2,'failed');
        ").unwrap();
        assert_eq!(count(), 4);
        conn.execute_batch(
            "
            UPDATE episode SET file='first',file_at=1700000100,file_placed=1 WHERE id=1;
            UPDATE movie SET file='other',file_at=1700000100,file_placed=1 WHERE id=2;
            UPDATE movie SET file='old',file_at=1700000001,file_placed=1 WHERE id=1;
        ",
        )
        .unwrap();
        assert_eq!(count(), 4);
        conn.execute_batch("UPDATE movie SET file='new',file_at=1700000100 WHERE id=1;")
            .unwrap();
        assert_eq!(count(), 3);
        conn.execute_batch(
            "UPDATE episode SET file='second',file_at=1700000200,file_placed=1 WHERE id=2;",
        )
        .unwrap();
        assert_eq!(count(), 2);
        conn.execute_batch("UPDATE episode SET file=NULL; UPDATE movie SET file=NULL;")
            .unwrap();
        assert_eq!(count(), 2, "a resolved alert stays cleared");
        assert_eq!(count_history_failures(&conn), 4);
    }

    fn count_history_failures(conn: &Connection) -> u64 {
        count(
            conn,
            &HistoryQuery::default(),
            Taking::Failed,
            &Mutex::default(),
        )
        .unwrap()
        .jobs
    }
}
