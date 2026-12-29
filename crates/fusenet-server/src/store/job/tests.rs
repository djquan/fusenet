use std::collections::BTreeSet;

use rusqlite::Connection;

use super::*;
use crate::domain::shapes::{
    completed, forbidden_by_the_parser_alone, forbidden_by_the_table, legal, waiting,
};
use crate::store::migrate::{MIGRATIONS, migrate};
use crate::store::testing::{TempDir, job_scans, with_history};

fn database(name: &str) -> (Connection, TempDir) {
    let dir = TempDir::new(name);
    let mut conn = Connection::open_in_memory().unwrap();
    conn.pragma_update(None, "foreign_keys", "ON").unwrap();
    migrate(&mut conn, MIGRATIONS, &dir.path().join("backups")).unwrap();
    (conn, dir)
}

#[test]
fn the_table_takes_every_stage_and_reads_it_back_as_the_same_job() {
    let (conn, _dir) = database("job-stages");
    for (what, row) in legal() {
        conn.execute("DELETE FROM job", []).unwrap();
        let columns = row.columns().unwrap();
        insert_columns(&conn, &columns).unwrap_or_else(|error| panic!("{what}: {error}"));
        assert_eq!(by_nzo_id(&conn, &row.nzo_id).unwrap(), Some(row), "{what}");
    }
}

#[test]
fn the_table_refuses_every_shape_the_parser_refuses_that_the_plan_gives_a_check() {
    let (conn, _dir) = database("job-checks");
    for shape in forbidden_by_the_table() {
        conn.execute("DELETE FROM job", []).unwrap();
        assert!(
            insert_columns(&conn, &shape.columns).is_err(),
            "the table took {}",
            shape.what
        );
    }
}

#[test]
fn a_row_the_table_took_and_no_stage_writes_is_an_error_to_read_not_a_job() {
    let (conn, _dir) = database("job-corrupt");
    let mut taken = 0;
    for shape in forbidden_by_the_parser_alone() {
        conn.execute("DELETE FROM job", []).unwrap();
        if insert_columns(&conn, &shape.columns).is_err() {
            continue;
        }
        taken += 1;
        let id = shape.columns.nzo_id.clone();
        let error = rows(&conn, "", Vec::new()).unwrap_err();
        assert!(
            matches!(&error, StoreError::CorruptRow { nzo_id, .. } if *nzo_id == id),
            "{}: {error:?}",
            shape.what
        );
        let looked_up = NzoId::parse(&id).map(|id| by_nzo_id(&conn, &id));
        if let Some(result) = looked_up {
            assert!(
                matches!(result, Err(StoreError::CorruptRow { .. })),
                "{}",
                shape.what
            );
        }
    }
    assert!(taken > 30, "the table refused all but {taken} of them");
}

#[test]
fn the_names_list_every_column_owned_by_the_job_model() {
    let (conn, _dir) = database("job-names");
    let table: BTreeSet<String> = conn
        .prepare("SELECT name FROM pragma_table_info('job')")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let ours: BTreeSet<String> = NAMES.iter().map(|name| (*name).to_owned()).collect();
    assert!(ours.is_subset(&table), "{:?}", ours.difference(&table));
    // History owns dismissal. Updating a job must never overwrite it from a stale JobRow.
    let outside: Vec<_> = table.difference(&ours).map(String::as_str).collect();
    assert_eq!(
        outside,
        ["dismissed_failure", "id", "started"],
        "a column the table has and the job does not: decide whether the job needs it"
    );
}

#[test]
fn a_write_leaves_the_column_the_server_does_not_use_as_it_was() {
    let (conn, _dir) = database("job-unused");
    let row = waiting(1);
    insert(&conn, &row).unwrap();
    conn.execute("UPDATE job SET started = 7", []).unwrap();
    apply(&conn, &row.nzo_id, |job| job.set_paused(true)).unwrap();
    let kept: i64 = conn
        .query_row("SELECT started FROM job", [], |r| r.get(0))
        .unwrap();
    assert_eq!(kept, 7);
    assert!(by_nzo_id(&conn, &row.nzo_id).unwrap().unwrap().paused);
}

#[test]
fn an_insert_puts_the_job_after_every_unfinished_job_and_not_after_a_finished_one() {
    let (conn, _dir) = database("job-last");
    let mut done = completed(1);
    done.position = 50;
    insert_columns(&conn, &done.columns().unwrap()).unwrap();
    for n in 2..5 {
        insert(&conn, &waiting(n)).unwrap();
    }
    let positions: Vec<i64> = queue(&conn, 0, 10)
        .unwrap()
        .into_iter()
        .map(|job| job.position)
        .collect();
    assert_eq!(positions, [1, 2, 3], "a finished row does not count");
}

#[test]
fn the_sql_the_names_build_binds_every_column_once() {
    assert_eq!(
        NAMES.iter().collect::<BTreeSet<_>>().len(),
        NAMES.len(),
        "a column is listed twice"
    );
    assert_eq!(
        UPDATE.matches(" = :").count(),
        NAMES.len(),
        "every column but the id is set, and the id picks the row"
    );
    assert_eq!(
        INSERT.matches(':').count(),
        NAMES.len() - 1,
        "position is a subselect"
    );
}

#[test]
fn a_taken_id_is_a_duplicate_and_the_first_row_is_untouched() {
    let (conn, _dir) = database("job-duplicate");
    insert(&conn, &waiting(1)).unwrap();
    let mut other = waiting(1);
    other.name = "another".into();
    let error = insert(&conn, &other).unwrap_err();
    assert!(matches!(error, StoreError::DuplicateNzoId(id) if id == other.nzo_id));
    assert_eq!(
        by_nzo_id(&conn, &other.nzo_id).unwrap().unwrap().name,
        waiting(1).name
    );
}

#[test]
fn the_reads_of_jobs_by_phase_walk_the_queue_and_never_history() {
    let (mut conn, _dir) = with_history(10_000);
    let scans = job_scans(&mut conn, |conn| {
        let every = [
            PhaseKind::Grabbing,
            PhaseKind::Waiting,
            PhaseKind::Held,
            PhaseKind::Active,
        ];
        assert_eq!(in_phases(conn, &every).unwrap().len(), 30);
        assert_eq!(in_phases(conn, &[PhaseKind::Active]).unwrap().len(), 10);
        assert_eq!(held_for(conn, HoldKind::Disk).unwrap().len(), 10);
    });
    assert!(scans.is_empty(), "{scans:#?}");
}

#[test]
fn which_nzbs_jobs_have_is_one_search_of_the_index_of_nzbs_for_each() {
    let (mut conn, _dir) = with_history(10_000);
    let stored: Vec<u8> = conn
        .query_row(
            "SELECT content FROM job WHERE nzo_id = 'SABnzbd_nzo_00000043'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let hex: String = stored.iter().map(|byte| format!("{byte:02x}")).collect();
    let held = fusenet::JobId::from_hex(&hex).unwrap();
    let nobody = fusenet::JobId::from_nzb_bytes(b"no job has this");
    let scans = job_scans(&mut conn, |conn| {
        assert_eq!(
            held_contents(conn, &[nobody, held, held]).unwrap(),
            [held].into()
        );
        assert!(held_contents(conn, &[]).unwrap().is_empty());
    });
    assert!(scans.is_empty(), "{scans:#?}");
}

fn aimed_at(n: u32, output_dir: &str, folder: &str) -> JobRow {
    let mut row = waiting(n);
    let Phase::Queued { nzb, .. } = &mut row.phase else {
        unreachable!()
    };
    nzb.target = Target {
        output_dir: output_dir.into(),
        folder: folder.into(),
    };
    row
}

#[test]
fn a_target_is_shared_by_another_job_of_its_folder_in_any_case_or_one_publishing_inside_it() {
    let (conn, _dir) = database("job-target-shared");
    let tv = "/data/complete/tv";
    let path = "/data/complete/tv/Show_%.1";
    let cases = [
        (tv, "Show_%.1", true),
        (tv, "SHOW_%.1", true),
        (path, "Inner", true),
        ("/data/complete/tv/Show_%.1/", "Inner", true),
        ("/data/complete/tv/Show_%.1/deeper", "Inner", true),
        (tv, "Show_%.2", false),
        (tv, "ShowXY.1", false),
        ("/data/complete/tv/SHOW_%.1/deeper", "Inner", false),
        ("/data/complete/tv/Show_%.1-2", "Inner", false),
        ("/data/complete/tv/Show_%.1 2/deeper", "Inner", false),
        ("/data/complete/tv/Show_%.10/deeper", "Inner", false),
        ("/data/complete/tv/Show_%.1\u{e9}/deeper", "Inner", false),
        ("/data/complete/tv/ShowXY.1/deeper", "Inner", false),
        ("/data/complete", "tv", false),
    ];
    let mine = aimed_at(1, tv, "Show_%.1");
    insert(&conn, &mine).unwrap();
    assert!(!target_shared(&conn, &mine).unwrap(), "a job alone");
    for (output_dir, folder, shared) in cases {
        conn.execute("DELETE FROM job WHERE nzo_id != ?1", [mine.nzo_id.as_str()])
            .unwrap();
        insert(&conn, &aimed_at(2, output_dir, folder)).unwrap();
        assert_eq!(
            target_shared(&conn, &mine).unwrap(),
            shared,
            "another job in {output_dir} as {folder}"
        );
    }
}

#[test]
fn the_check_for_a_shared_target_searches_the_target_index_and_never_scans_the_jobs() {
    let (conn, _dir) = database("job-target-plan");
    for n in 1..=3_000 {
        let output_dir = if n % 10 == 0 {
            "/data/complete/movies"
        } else {
            "/data/complete/tv"
        };
        insert(&conn, &aimed_at(n, output_dir, &format!("Show.{n}"))).unwrap();
    }
    let plan = |conn: &Connection| -> Vec<String> {
        conn.prepare(&format!("EXPLAIN QUERY PLAN {TARGET_SHARED}"))
            .unwrap()
            .query_map(
                (
                    "SABnzbd_nzo_00000007",
                    "/data/complete/tv",
                    "Show.7",
                    "/data/complete/tv/Show.7",
                ),
                |row| row.get(3),
            )
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    for analyzed in [false, true] {
        if analyzed {
            conn.execute_batch("ANALYZE").unwrap();
        }
        let steps = plan(&conn);
        assert!(
            steps
                .iter()
                .any(|step| step.contains("USING INDEX job_target"))
                && !steps.iter().any(|step| step.starts_with("SCAN job")),
            "analyzed: {analyzed}, plan: {steps:?}"
        );
    }
}

#[test]
fn an_old_link_is_safe_to_display_without_changing_what_a_retry_fetches() {
    use crate::domain::{Outcome, Report, shapes};
    let mut job = shapes::failed_fetch(1);
    let shown = "https://indexer.example/get?id=7&access_token=old-secret";
    job.source = Source::Url { url: shown.into() };
    job.name = shown.into();
    let Phase::Finished(Outcome::Failed { report, .. }) = &mut job.phase else {
        panic!()
    };
    *report = Some(Report::failed(&job.source, "could not fetch", 0));
    let read = parse(job.columns().unwrap()).unwrap();
    let safe = "https://indexer.example/get?id=7&access_token=";
    assert_eq!(read.source.line(), safe);
    assert_eq!(read.name, safe);
    let Phase::Finished(Outcome::Failed {
        report: Some(report),
        fetch_url: Some(url),
        ..
    }) = read.phase
    else {
        panic!()
    };
    assert_eq!(report.stage_log[0].actions, [safe]);
    assert!(url.expose().ends_with("apikey=s3cret"));
}
