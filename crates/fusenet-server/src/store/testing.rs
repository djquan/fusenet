//! Scratch directories for the unit tests in this module tree, a database with a history, and
//! the plans of the statements a read runs.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use rusqlite::Connection;
use rusqlite::trace::{TraceEvent, TraceEventCodes};

/// A fresh directory, removed when it drops unless the test failed.
pub(crate) struct TempDir(PathBuf);

impl TempDir {
    pub(crate) fn new(name: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "fusenet-server-unit-{}-{}-{name}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

/// A database at the latest schema, in memory, with `finished` jobs in its history (a tenth of
/// them failed, a fiftieth archived, in three categories, one finished a second) and a queue of
/// 30 waiting, held and active jobs: a history large enough for the planner to choose by.
pub(crate) fn with_history(finished: u32) -> (Connection, TempDir) {
    let dir = TempDir::new("with-history");
    let mut conn = Connection::open_in_memory().unwrap();
    conn.pragma_update(None, "foreign_keys", "ON").unwrap();
    super::migrate::migrate(
        &mut conn,
        super::migrate::MIGRATIONS,
        &dir.path().join("backups"),
    )
    .unwrap();
    conn.execute(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < ?1) \
         INSERT INTO job (nzo_id, content, name, output_dir, folder, category, priority, \
         position, pp, source, source_name, added, phase, outcome, storage, fail_kind, \
         fail_message, finished, archived, download_secs, postproc_secs, bytes_fetched, \
         stage_log) \
         SELECT printf('SABnzbd_nzo_%08d', i), randomblob(32), 'Show.' || i, '/o', 'f' || i, \
         CASE i % 3 WHEN 0 THEN 'tv' WHEN 1 THEN 'movies' ELSE '*' END, 0, i, 3, 'upload', \
         'x.nzb', i, 'finished', \
         CASE WHEN i % 10 = 0 THEN 'failed' ELSE 'completed' END, \
         CASE WHEN i % 10 = 0 THEN NULL ELSE '/o/f' || i END, \
         CASE WHEN i % 10 = 0 THEN 'damaged' END, CASE WHEN i % 10 = 0 THEN 'gone' END, \
         1700000000 + i, i % 50 = 0, 1, 1, 1, '[]' FROM n",
        [finished],
    )
    .unwrap();
    conn.execute_batch(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 30) \
         INSERT INTO job (nzo_id, content, name, output_dir, folder, priority, position, pp, \
         source, source_name, added, phase, hold, hold_needed, hold_path, hold_since) \
         SELECT printf('SABnzbd_nzo_q%07d', i), randomblob(32), 'Queued.' || i, '/o', \
         'q' || i, 0, i, 3, 'upload', 'x.nzb', i, \
         CASE i % 3 WHEN 0 THEN 'waiting' WHEN 1 THEN 'held' ELSE 'active' END, \
         CASE i % 3 WHEN 1 THEN 'disk' END, CASE i % 3 WHEN 1 THEN 1 END, \
         CASE i % 3 WHEN 1 THEN '/o' END, CASE i % 3 WHEN 1 THEN 1 END FROM n",
    )
    .unwrap();
    (conn, dir)
}

/// The steps of the plans of the statements `run` runs on `conn` that read the rows of `job` one
/// by one, whatever they hold: a scan of the table, or of one of its indexes that is neither the
/// queue's (which holds no finished job) nor one that holds every column the statement reads. A
/// search reads the rows its key picks, and a scan of what the statement made itself (a CTE it
/// materializes or runs as a co-routine) reads those, so both pass.
///
/// Each statement is judged as it ran, with its values written in, once as the database is and
/// once more after `ANALYZE`, which the server never runs but a user may.
pub(crate) fn job_scans(conn: &mut Connection, run: impl Fn(&Connection)) -> Vec<String> {
    let mut found = Vec::new();
    for analyzed in [false, true] {
        if analyzed {
            conn.execute_batch("ANALYZE").unwrap();
        }
        let ran: Vec<String> = statements(conn, &run)
            .into_iter()
            .filter(|sql| sql.contains("FROM job") || sql.contains("JOIN job"))
            .collect();
        assert!(!ran.is_empty(), "no statement read job");
        for sql in ran {
            let mut plan = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
            let steps: Vec<String> = plan
                .query_map([], |row| row.get(3))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            let made: Vec<&str> = steps
                .iter()
                .filter_map(|step| {
                    step.strip_prefix("CO-ROUTINE ")
                        .or_else(|| step.strip_prefix("MATERIALIZE "))
                })
                .collect();
            let scans: Vec<String> = steps
                .iter()
                .filter(|step| reads_every_row(step))
                .filter(|step| !made.iter().any(|name| **step == format!("SCAN {name}")))
                .cloned()
                .collect();
            found.extend(
                scans
                    .into_iter()
                    .map(|step| format!("{step} (analyzed: {analyzed}) in {}", short(&sql))),
            );
        }
    }
    found
}

/// `sql` with the columns of its first SELECT left out.
fn short(sql: &str) -> String {
    match (sql.find("SELECT "), sql.find(" FROM ")) {
        (Some(select), Some(from)) if select < from => {
            format!("{}SELECT ..{}", &sql[..select], &sql[from..])
        }
        _ => sql.to_owned(),
    }
}

fn reads_every_row(step: &str) -> bool {
    step.starts_with("SCAN ")
        && !step.starts_with("SCAN json_each")
        && step != "SCAN CONSTANT ROW"
        && !step.contains("COVERING INDEX")
        && !step.contains("INDEX job_queue")
}

/// Every statement `run` ran on `conn`, with the values it was bound to written in.
fn statements(conn: &mut Connection, run: &impl Fn(&Connection)) -> Vec<String> {
    let ran = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&ran);
    conn.trace_v2(
        TraceEventCodes::SQLITE_TRACE_STMT,
        Some(move |event: TraceEvent<'_>| {
            if let TraceEvent::Stmt(statement, _) = event {
                let mut seen = seen.lock().unwrap();
                let sql = statement.expanded_sql().unwrap();
                if seen.last() != Some(&sql) {
                    seen.push(sql);
                }
            }
        }),
    )
    .unwrap();
    run(conn);
    conn.trace_v2(
        TraceEventCodes::SQLITE_TRACE_STMT,
        None::<fn(TraceEvent<'_>)>,
    )
    .unwrap();
    ran.lock().unwrap().clone()
}
