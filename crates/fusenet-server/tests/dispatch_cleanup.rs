//! What removing a job leaves to do on the disk (HP4's `del_files` row, HP1's rows for deleting a
//! live job): a pure function of the removed row, how it stood with the engine, whether another row
//! shares its folder or its NZB, and whether the user asked for the files.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;

use fusenet::JobId;
use fusenet_server::domain::dispatch::{Cleanup, Files, Gone, Shared, cleanup, inside};
use fusenet_server::domain::{
    CategoryName, FailKind, Fetched, JobRow, NzoId, Outcome, Phase, Pp, Priority, QueueState,
    Report, Source, Storage, Target, Timestamp,
};

fn at(secs: i64) -> Timestamp {
    Timestamp::from_secs(1_800_000_000 + secs)
}

fn nzo(n: u32) -> NzoId {
    NzoId::parse(&format!("SABnzbd_nzo_{n:08}")).unwrap()
}

fn content(n: u32) -> JobId {
    JobId::from_nzb_bytes(format!("nzb {n}").as_bytes())
}

fn row(n: u32, state: QueueState) -> JobRow {
    JobRow {
        nzo_id: nzo(n),
        name: format!("Job.{n}"),
        category: CategoryName::new("tv").unwrap(),
        priority: Priority::Normal,
        paused: false,
        position: 0,
        pp: Pp::UnpackDelete,
        script: None,
        passwords: Vec::new(),
        source: Source::Upload {
            file_name: format!("Job.{n}.nzb"),
        },
        release: None,
        bytes_total: 1_000,
        bytes_done: 0,
        files_total: 1,
        strikes: 0,
        added: at(0),
        first_submit: None,
        archived: false,
        phase: Phase::Queued {
            nzb: Fetched {
                content: content(n),
                target: Target {
                    output_dir: "/data/complete/tv".into(),
                    folder: format!("Job.{n}"),
                },
            },
            state,
        },
        label: None,
    }
}

fn active(n: u32) -> JobRow {
    row(n, QueueState::Active { post: None })
}

const COMPLETE: &str = "/data/complete";

fn folder_of(n: u32) -> PathBuf {
    PathBuf::from(format!("{COMPLETE}/tv/Job.{n}"))
}

fn finished(n: u32, outcome: impl FnOnce(Fetched) -> Outcome) -> JobRow {
    let mut job = row(n, QueueState::Waiting);
    let Phase::Queued { nzb, .. } = job.phase.clone() else {
        unreachable!();
    };
    job.phase = Phase::Finished(outcome(nzb));
    job
}

fn completed(n: u32) -> JobRow {
    finished(n, |nzb| Outcome::Completed {
        nzb,
        storage: folder_of(n),
        finished: at(10),
        report: Report::default(),
    })
}

fn work(path: &str) -> Storage {
    Storage::Work(path.into())
}

fn failed(n: u32, storage: Storage) -> JobRow {
    finished(n, |nzb| Outcome::Failed {
        nzb: Some(nzb),
        fetch_url: None,
        kind: FailKind::Incomplete,
        message: "missing".into(),
        storage: Some(storage),
        journal_untrusted: false,
        finished: at(10),
        report: None,
    })
}

fn clean(row: &JobRow, gone: Gone, shared: Shared, files: Files) -> Cleanup {
    cleanup(row, gone, shared, files, &[std::path::Path::new(COMPLETE)])
}

const ALONE: Shared = Shared {
    target: false,
    content: false,
};

#[test]
fn a_folder_is_inside_complete_dir_only_when_it_is_below_it_with_no_parent_component() {
    let root = std::path::Path::new(COMPLETE);
    assert!(inside(root, std::path::Path::new("/data/complete/tv/X")));
    assert!(inside(root, std::path::Path::new("/data/complete/X")));
    for outside in [
        "/data/complete",
        "/data/complete2/X",
        "/data/other/X",
        "/",
        "/data/complete/../etc",
        "complete/tv/X",
        "",
    ] {
        assert!(!inside(root, std::path::Path::new(outside)), "{outside}");
    }
}

#[test]
fn deleting_a_queued_job_discards_its_work_dir_with_files_unless_another_job_has_the_nzb() {
    let row = row(1, QueueState::Waiting);
    let content = content(1);
    assert_eq!(
        clean(&row, Gone::Queued, ALONE, Files::Keep),
        Cleanup::default()
    );
    assert_eq!(
        clean(&row, Gone::Queued, ALONE, Files::Delete),
        Cleanup {
            discard: Some(content),
            ..Cleanup::default()
        }
    );
    let shared = Shared {
        content: true,
        ..ALONE
    };
    assert_eq!(
        clean(&row, Gone::Queued, shared, Files::Delete),
        Cleanup::default()
    );
}

#[test]
fn a_job_the_engine_cancelled_has_nothing_left_to_remove_whatever_the_user_asked() {
    let row = active(1);
    for files in [Files::Keep, Files::Delete] {
        assert_eq!(
            clean(&row, Gone::Cancelled, ALONE, files),
            Cleanup::default()
        );
    }
}

#[test]
fn a_job_the_engine_finished_while_it_was_deleted_is_acknowledged_and_its_folder_goes_with_files() {
    let row = active(1);
    let acknowledged = Cleanup {
        acknowledge: Some(content(1)),
        ..Cleanup::default()
    };
    assert_eq!(
        clean(&row, Gone::Completed, ALONE, Files::Keep),
        acknowledged
    );
    assert_eq!(
        clean(&row, Gone::Completed, ALONE, Files::Leftovers),
        acknowledged,
        "a delete that keeps published folders keeps the one the engine filled"
    );
    assert_eq!(
        clean(&row, Gone::Completed, ALONE, Files::Delete),
        Cleanup {
            folder: Some(folder_of(1)),
            ..acknowledged.clone()
        }
    );
    let shared = Shared {
        target: true,
        ..ALONE
    };
    assert_eq!(
        clean(&row, Gone::Completed, shared, Files::Delete),
        acknowledged,
        "a folder another row names stays, but the engine's record goes"
    );
}

#[test]
fn deleting_a_completed_job_with_files_removes_its_folder_when_it_is_inside_complete_dir_and_alone()
{
    let row = completed(1);
    assert_eq!(
        clean(&row, Gone::History, ALONE, Files::Keep),
        Cleanup::default()
    );
    assert_eq!(
        clean(&row, Gone::History, ALONE, Files::Delete),
        Cleanup {
            folder: Some(folder_of(1)),
            ..Cleanup::default()
        }
    );
    let shared = Shared {
        target: true,
        ..ALONE
    };
    assert_eq!(
        clean(&row, Gone::History, shared, Files::Delete),
        Cleanup::default()
    );
    let mut outside = completed(2);
    if let Phase::Finished(Outcome::Completed { storage, .. }) = &mut outside.phase {
        *storage = "/home/user".into();
    }
    assert_eq!(
        clean(&outside, Gone::History, ALONE, Files::Delete),
        Cleanup::default(),
        "a folder outside complete_dir is never removed"
    );
}

#[test]
fn a_folder_in_a_categorys_full_path_goes_as_one_in_complete_dir_does_and_only_while_a_category_has_that_path()
 {
    let books = std::path::Path::new("/media/books");
    let roots = [std::path::Path::new(COMPLETE), books];
    let landed = |storage: &str| {
        let mut row = completed(1);
        if let Phase::Finished(Outcome::Completed { storage: at, .. }) = &mut row.phase {
            *at = storage.into();
        }
        row
    };
    let gone = |row: &JobRow, roots: &[&std::path::Path], shared: Shared| {
        cleanup(row, Gone::History, shared, Files::Delete, roots).folder
    };
    let row = landed("/media/books/Job.1");
    assert_eq!(
        gone(&row, &roots, ALONE),
        Some(PathBuf::from("/media/books/Job.1"))
    );
    assert_eq!(
        gone(&row, &[std::path::Path::new(COMPLETE)], ALONE),
        None,
        "a category that no longer has the path does not make the folder the server's to delete"
    );
    let shared = Shared {
        target: true,
        ..ALONE
    };
    assert_eq!(
        gone(&row, &roots, shared),
        None,
        "a folder another row names stays"
    );
    for outside in [
        "/media/books",
        "/media/books2/Job.1",
        "/media/other/Job.1",
        "/media/books/../x",
    ] {
        assert_eq!(gone(&landed(outside), &roots, ALONE), None, "{outside}");
    }
    assert_eq!(
        gone(&landed("/data/complete/tv/Job.1"), &roots, ALONE),
        Some(PathBuf::from("/data/complete/tv/Job.1")),
        "complete_dir still holds"
    );
}

#[test]
fn a_categorys_folder_or_one_that_holds_it_is_never_a_jobs_folder_to_remove() {
    let roots = [
        std::path::Path::new(COMPLETE),
        std::path::Path::new("/data/complete/tv"),
        std::path::Path::new("/data/complete/media/films"),
    ];
    for storage in ["/data/complete/tv", "/data/complete/media"] {
        let row = finished(1, |nzb| Outcome::Completed {
            nzb,
            storage: storage.into(),
            finished: at(10),
            report: Report::default(),
        });
        assert_eq!(
            cleanup(&row, Gone::History, ALONE, Files::Delete, &roots).folder,
            None,
            "{storage}"
        );
    }
}

#[test]
fn deleting_a_failed_job_with_files_discards_its_work_dir_unless_another_job_has_the_nzb() {
    let row = failed(1, work("/data/incomplete/abc"));
    assert_eq!(
        clean(&row, Gone::History, ALONE, Files::Keep),
        Cleanup::default()
    );
    assert_eq!(
        clean(&row, Gone::History, ALONE, Files::Delete),
        Cleanup {
            discard: Some(content(1)),
            ..Cleanup::default()
        }
    );
    let shared = Shared {
        content: true,
        ..ALONE
    };
    assert_eq!(
        clean(&row, Gone::History, shared, Files::Delete),
        Cleanup::default()
    );
}

#[test]
fn a_job_that_failed_in_its_server_step_loses_the_folder_it_had_published_only_with_files() {
    let row = failed(1, Storage::Published(folder_of(1)));
    assert_eq!(
        clean(&row, Gone::History, ALONE, Files::Delete),
        Cleanup {
            discard: Some(content(1)),
            folder: Some(folder_of(1)),
            ..Cleanup::default()
        }
    );
    assert_eq!(
        clean(&row, Gone::History, ALONE, Files::Leftovers),
        Cleanup {
            discard: Some(content(1)),
            ..Cleanup::default()
        },
        "history keeping fewer jobs, and a delete that does not ask for the files, keep it"
    );
}

#[test]
fn a_failed_jobs_work_dir_is_never_a_folder_to_remove_even_inside_a_root() {
    let row = failed(1, work("/data/incomplete/abc"));
    let roots = [std::path::Path::new("/data")];
    for files in [Files::Delete, Files::Leftovers] {
        for content in [false, true] {
            let shared = Shared { content, ..ALONE };
            assert_eq!(
                cleanup(&row, Gone::History, shared, files, &roots).folder,
                None,
                "{files:?}, shared NZB: {content}"
            );
        }
    }
}

#[test]
fn a_job_with_no_nzb_has_nothing_on_the_disk() {
    let mut row = failed(1, work("/data/incomplete/abc"));
    row.phase = Phase::Finished(Outcome::Failed {
        nzb: None,
        fetch_url: Some(fusenet_server::domain::FetchUrl::new(
            "https://x.test/get",
            fusenet_server::domain::Credential::Nzb,
        )),
        kind: FailKind::FetchFailed,
        message: "no".into(),
        storage: None,
        journal_untrusted: false,
        finished: at(1),
        report: None,
    });
    assert_eq!(
        clean(&row, Gone::History, ALONE, Files::Delete),
        Cleanup::default()
    );
}

#[test]
fn history_keeping_fewer_jobs_leaves_a_completed_folder_and_clears_what_a_failed_job_left() {
    let done = completed(1);
    assert_eq!(
        clean(&done, Gone::History, ALONE, Files::Leftovers),
        Cleanup::default(),
        "a finished folder is the user's, alone or not"
    );
    let lost = failed(2, work("/data/incomplete/abc"));
    assert_eq!(
        clean(&lost, Gone::History, ALONE, Files::Leftovers),
        Cleanup {
            discard: Some(content(2)),
            ..Cleanup::default()
        },
        "the work directory goes"
    );
    let shared = Shared {
        content: true,
        target: false,
    };
    assert_eq!(
        clean(&lost, Gone::History, shared, Files::Leftovers),
        Cleanup::default(),
        "unless another job that is not finished has the same NZB"
    );
    assert_eq!(
        clean(&lost, Gone::History, ALONE, Files::Delete).discard,
        Some(content(2)),
        "a delete with files does the same for a failed job, and also the folder of a completed one"
    );
    assert_eq!(
        clean(&done, Gone::History, ALONE, Files::Delete).folder,
        Some(folder_of(1))
    );
}
