//! History: the finished rows, newest first, with the filters the SABnzbd API gives them, and
//! the counter that says whether history changed.

use std::collections::HashMap;
use std::fmt;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Mutex, PoisonError};

use rusqlite::Connection;
use rusqlite::types::Value;

use super::meta::{self, MetaKey};
use super::{StoreError, job};
use crate::domain::{CategoryName, FailKind, JobRow, NzoId, PhaseKind, Timestamp};

/// The most rows one history read returns, whatever the caller asked for. `limit=0`, which
/// means "all", gets this many.
pub const HISTORY_LIMIT: u32 = 1_000;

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
    /// Every active job, in dispatch order, whatever the filters. SABnzbd's history shows a job
    /// at its top while the server works on it, and reading these with the page means a job that
    /// finishes meanwhile is in one of the two.
    pub active: Vec<JobRow>,
}

fn filter(query: &HistoryQuery) -> (String, Vec<Value>) {
    let mut sql = String::from("phase = 'finished' AND archived = ?");
    let mut args = vec![Value::from(i64::from(query.archived))];
    if query.failed_only {
        sql.push_str(" AND outcome = 'failed'");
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
        kept: &Mutex<Self>,
        conn: &Connection,
        what: String,
        count: impl FnOnce() -> Result<Counted, StoreError>,
    ) -> Result<Counted, StoreError> {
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
        kept: &Mutex<Self>,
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
    let (conditions, args) = filter(query);
    let total = Kept::total(kept, &tx, &conditions, &args)?;
    let limit = match query.limit {
        0 => HISTORY_LIMIT,
        limit => limit.min(HISTORY_LIMIT),
    };
    let mut args = args;
    args.push(Value::from(i64::from(limit)));
    args.push(Value::from(i64::from(query.start)));
    let jobs = job::rows_where(
        &tx,
        &format!("{conditions} ORDER BY finished DESC, id DESC LIMIT ? OFFSET ?"),
        args,
    )?;
    let active = job::in_phases(&tx, &[PhaseKind::Active])?;
    Ok(HistoryPage {
        total,
        jobs,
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
    Kept::of(kept, &tx, what, || {
        let mut counted = Counted::default();
        let mut statement = tx.prepare(&format!(
            "SELECT id, finished FROM job INDEXED BY job_finished WHERE {conditions}{}",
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
        "SELECT id, finished, nzo_id FROM job INDEXED BY job_finished \
         WHERE {conditions}{} AND finished <= ? \
         ORDER BY finished DESC, id DESC",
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

/// How many jobs outside the archive failed at `since` or later.
pub(super) fn failed_since(conn: &Connection, since: Timestamp) -> Result<Failed, StoreError> {
    let seen = failed_seen(conn)?;
    let failed = failures(conn, since)?;
    Ok(Failed {
        total: failed.len() as u64,
        unseen: failed
            .iter()
            .filter(|failure| !seen.contains(*failure))
            .count() as u64,
    })
}

/// How many jobs outside the archive failed since a time, and how many of those the History page
/// has not shown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Failed {
    pub total: u64,
    pub unseen: u64,
}

/// Each failure of a job outside the archive at `since` or later, from `job_finished` alone, as
/// `id:finished`: its row id and when it failed. A retry makes a new row and Run script again
/// keeps the row with a new finish time, so a job that fails again is a new failure either way.
fn failures(conn: &Connection, since: Timestamp) -> Result<Vec<String>, StoreError> {
    let mut statement = conn.prepare(
        "SELECT id, finished FROM job WHERE phase = 'finished' AND archived = 0 \
         AND outcome = 'failed' AND finished >= ?1",
    )?;
    let failures = statement
        .query_map([since.secs()], |row| {
            Ok(format!(
                "{}:{}",
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?
            ))
        })?
        .collect::<Result<Vec<String>, _>>()?;
    Ok(failures)
}

/// The failures History has shown, as [`failures`] writes them.
fn failed_seen(conn: &Connection) -> Result<std::collections::HashSet<String>, StoreError> {
    Ok(meta::get(conn, MetaKey::FailedSeen)?
        .map(|bytes| {
            String::from_utf8_lossy(&bytes)
                .lines()
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default())
}

/// Marks every job outside the archive that failed at `since` or later as shown by History, in
/// place of the jobs marked before, which are older or gone, and says whether a job was not
/// marked before.
pub(super) fn see_failed(conn: &Connection, since: Timestamp) -> Result<bool, StoreError> {
    let failed = failures(conn, since)?;
    let seen = failed_seen(conn)?;
    if failed.len() == seen.len() && failed.iter().all(|failure| seen.contains(failure)) {
        return Ok(false);
    }
    meta::set(conn, MetaKey::FailedSeen, failed.join("\n").as_bytes())?;
    Ok(failed.iter().any(|failure| !seen.contains(failure)))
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
        let total = || Kept::total(&kept, &conn, "phase = 'finished'", &[]).unwrap();
        let counted = Kept::of(&kept, &conn, "phase = 'finished' []".into(), || {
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
    fn the_bulk_acts_and_the_failures_of_a_day_are_counted_past_any_page_from_an_index() {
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
            let since = |seconds_after_the_first: i64| {
                failed_since(
                    conn,
                    Timestamp::from_secs(1_700_000_000 + seconds_after_the_first),
                )
                .unwrap()
            };
            let all = |total| Failed {
                total,
                unseen: total,
            };
            assert_eq!(since(0), all(800), "every failure outside the archive");
            assert_eq!(since(9_000), all(80), "those of the last 1,000 seconds");
            assert_eq!(since(9_991), all(0), "the last failure was archived");
        });
        assert!(scans.is_empty(), "{scans:#?}");
    }

    #[test]
    fn a_failure_history_has_shown_is_counted_but_not_as_unseen_and_the_next_one_is() {
        let (conn, _dir) = with_history(10_000);
        let day = Timestamp::from_secs(1_700_000_000 + 9_000);
        assert_eq!(
            failed_since(&conn, day).unwrap(),
            Failed {
                total: 80,
                unseen: 80
            }
        );
        assert!(see_failed(&conn, day).unwrap(), "80 failures were new");
        assert_eq!(
            failed_since(&conn, day).unwrap(),
            Failed {
                total: 80,
                unseen: 0
            }
        );
        assert!(
            !see_failed(&conn, day).unwrap(),
            "a second look finds nothing new"
        );
        let stored = meta::get(&conn, MetaKey::FailedSeen).unwrap().unwrap();
        assert_eq!(String::from_utf8(stored).unwrap().lines().count(), 80);

        conn.execute(
            "UPDATE job SET outcome = 'failed', fail_kind = 'incomplete', fail_message = 'x' \
             WHERE nzo_id = (SELECT nzo_id FROM job WHERE phase = 'finished' AND archived = 0 \
             AND outcome = 'completed' ORDER BY finished DESC LIMIT 1)",
            [],
        )
        .unwrap();
        assert_eq!(
            failed_since(&conn, day).unwrap(),
            Failed {
                total: 81,
                unseen: 1
            },
            "a job that fails after the look counts"
        );
        assert!(see_failed(&conn, day).unwrap());
        conn.execute(
            "UPDATE job SET finished = finished + 1 WHERE id = (SELECT id FROM job \
             WHERE phase = 'finished' AND archived = 0 AND outcome = 'failed' \
             ORDER BY finished DESC LIMIT 1)",
            [],
        )
        .unwrap();
        assert_eq!(
            failed_since(&conn, day).unwrap(),
            Failed {
                total: 81,
                unseen: 1
            },
            "a job whose script failed again, in the same row, counts again"
        );
        let later = Timestamp::from_secs(1_700_000_000 + 9_990);
        assert!(see_failed(&conn, later).unwrap());
        let stored = meta::get(&conn, MetaKey::FailedSeen).unwrap().unwrap();
        assert!(
            String::from_utf8(stored).unwrap().lines().count() < 80,
            "the mark keeps only the failures of the day it is asked about"
        );
    }
}
