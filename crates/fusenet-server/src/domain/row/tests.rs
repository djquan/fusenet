use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;

use super::shapes::{
    completed, disk_hold, failed_fetch, forbidden_by_the_parser_alone, forbidden_by_the_table,
    grabbing, held, legal, moving, waiting,
};
use super::*;
use crate::domain::{Hold, PhaseKind};

#[test]
fn every_stage_a_job_can_be_in_survives_its_columns() {
    for (what, row) in legal() {
        let columns = row.columns().unwrap_or_else(|e| panic!("{what}: {e}"));
        let back = JobRow::from_columns(columns).unwrap_or_else(|e| panic!("{what}: {e}"));
        assert_eq!(back, row, "{what}");
    }
}

#[test]
fn the_columns_of_each_stage_say_which_stage_it_is() {
    let kinds: Vec<_> = legal().into_iter().map(|(_, row)| row.kind()).collect();
    for kind in [
        PhaseKind::Grabbing,
        PhaseKind::Waiting,
        PhaseKind::Held,
        PhaseKind::Active,
        PhaseKind::Finished,
    ] {
        assert!(kinds.contains(&kind), "no legal row is {kind:?}");
    }
    for (what, row) in legal() {
        assert_eq!(row.columns().unwrap().phase, row.kind().as_str(), "{what}");
    }
}

#[test]
fn columns_the_table_refuses_are_no_job_either() {
    for shape in forbidden_by_the_table() {
        assert!(
            JobRow::from_columns(shape.columns).is_err(),
            "the parser took {}",
            shape.what
        );
    }
}

#[test]
fn columns_the_table_would_take_but_no_stage_writes_are_no_job() {
    for shape in forbidden_by_the_parser_alone() {
        assert!(
            JobRow::from_columns(shape.columns).is_err(),
            "the parser took {}",
            shape.what
        );
    }
}

#[test]
fn json_text_is_read_by_what_it_says_and_not_by_its_spacing() {
    let mut columns = moving(1).columns().unwrap();
    columns.post_input = Some(
        "{ \"files\" : [ \"/data/complete/tv/Some.Show.S01E01/a.mkv\" , \
         \"/data/complete/tv/Some.Show.S01E01/b.nfo\" ], \"renames\": [ { \"from\": \
         \"/data/complete/tv/Some.Show.S01E01/a1b2c3.mkv\", \"to\": \
         \"/data/complete/tv/Some.Show.S01E01/a.mkv\" } ] }"
            .into(),
    );
    columns.passwords = "[ \"hunter2\" ,\"päss \\\"quoted\\\"\" ]".into();
    assert_eq!(JobRow::from_columns(columns).unwrap(), moving(1));

    let mut columns = completed(1).columns().unwrap();
    columns.stage_log = columns
        .stage_log
        .map(|text| text.replace(',', " , ").replace(':', " : "));
    assert_eq!(JobRow::from_columns(columns).unwrap(), completed(1));
}

#[test]
fn a_failed_fetch_keeps_its_url_and_a_finished_job_with_an_nzb_does_not() {
    let fetch = failed_fetch(1).columns().unwrap();
    assert!(fetch.fetch_url.is_some() && fetch.content.is_none());
    let done = completed(1).columns().unwrap();
    assert!(done.fetch_url.is_none() && done.content.is_some());
    let grabbing = grabbing(1).columns().unwrap();
    assert!(grabbing.fetch_url.is_some() && grabbing.content.is_none());
}

#[test]
fn the_fetch_url_with_its_key_is_in_no_debug_print() {
    for row in [grabbing(1), failed_fetch(2)] {
        let printed = format!("{row:?}");
        assert!(!printed.contains("s3cret"), "{printed}");
        assert!(!printed.contains("apikey=s"), "{printed}");
    }
}

#[test]
fn what_the_table_cannot_hold_is_refused_when_a_job_is_written() {
    let mut huge = waiting(1);
    huge.bytes_total = u64::MAX;
    assert_eq!(huge.columns().unwrap_err(), Unrepresentable("bytes_total"));
    let mut huge = waiting(1);
    huge.bytes_done = i64::MAX as u64 + 1;
    assert!(huge.columns().is_err());

    let mut odd = waiting(1);
    if let Phase::Queued { nzb, .. } = &mut odd.phase {
        nzb.target.output_dir = OsStr::from_bytes(b"/data/\xff").into();
    }
    assert!(odd.columns().is_err());

    let mut odd = held(1, disk_hold());
    if let Phase::Queued {
        state: QueueState::Held(Hold::Disk { path, .. }),
        ..
    } = &mut odd.phase
    {
        *path = PathBuf::from(OsStr::from_bytes(b"/disk/\xfe"));
    }
    assert!(odd.columns().is_err());

    let mut odd = moving(1);
    if let Phase::Queued {
        state: QueueState::Active {
            post: Some(PostStep::Moving(input)),
        },
        ..
    } = &mut odd.phase
    {
        input
            .files
            .push(PathBuf::from(OsStr::from_bytes(b"/f/\xfd")));
    }
    assert!(odd.columns().is_err());
}

#[test]
fn history_shows_a_finished_job_and_one_the_server_is_moving_and_no_other() {
    for (what, row) in legal() {
        let server_step = what.contains("moving") || what.contains("running its script");
        assert_eq!(row.in_history(), row.is_finished() || server_step, "{what}");
    }
}

#[test]
fn a_job_names_its_nzb_once_it_has_one() {
    assert_eq!(grabbing(1).nzb(), None);
    assert_eq!(failed_fetch(1).nzb(), None);
    for row in [waiting(1), moving(1), completed(1)] {
        assert_eq!(row.nzb(), Some(&super::shapes::fetched()));
    }
}
