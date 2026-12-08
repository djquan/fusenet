use std::path::PathBuf;

use super::*;
use crate::domain::row::shapes::{
    active, at, busy_hold, completed, disk_hold, failed, failed_fetch, fetched, grabbing, held,
    legal, moving, nzo, post_input, report, servers_hold, target, waiting,
};
use crate::domain::{Credential, FailKind, FetchUrl, ScriptName, Storage};

fn progress() -> Progress {
    Progress {
        bytes_done: 900_000,
        strikes: 1,
    }
}

fn facts() -> NzbFacts {
    NzbFacts {
        name: "From.The.Nzb".into(),
        bytes_total: 9_000_000,
        files_total: 12,
        password: None,
    }
}

fn completion() -> Completion {
    Completion {
        storage: PathBuf::from("/data/complete/tv/Some.Show.S01E01"),
        finished: at(500),
        report: report(),
    }
}

fn failure(kind: FailKind) -> Failure {
    Failure {
        kind,
        message: "it did not work".into(),
        storage: Some(Storage::Work(PathBuf::from("/data/incomplete/abc"))),
        finished: at(600),
        report: Some(report()),
    }
}

fn queued(row: &JobRow) -> bool {
    matches!(row.phase, Phase::Queued { .. })
}

fn active_no_post(row: &JobRow) -> bool {
    matches!(
        row.phase,
        Phase::Queued {
            state: QueueState::Active { post: None },
            ..
        }
    )
}

fn in_server_step(row: &JobRow) -> bool {
    matches!(
        row.phase,
        Phase::Queued {
            state: QueueState::Active { post: Some(_) },
            ..
        }
    )
}

fn failed_with_nzb(row: &JobRow) -> bool {
    matches!(
        row.phase,
        Phase::Finished(Outcome::Failed { nzb: Some(_), .. })
    )
}

struct Case {
    name: &'static str,
    run: fn(&mut JobRow) -> Move,
    /// The stages the plan's lifecycle lets the move start from.
    from: fn(&JobRow) -> bool,
}

fn every_move() -> Vec<Case> {
    vec![
        Case {
            name: "fetched",
            run: |row| row.fetched(fetched(), facts()),
            from: |row| row.kind() == PhaseKind::Grabbing,
        },
        Case {
            name: "fetch_again",
            run: |row| row.fetch_again(at(77)),
            from: |row| row.kind() == PhaseKind::Grabbing,
        },
        Case {
            name: "submit",
            run: |row| row.submit(at(10)),
            from: |row| row.kind() == PhaseKind::Waiting && !row.paused,
        },
        Case {
            name: "hold",
            run: |row| row.hold(servers_hold(), progress()),
            from: |row| {
                matches!(row.kind(), PhaseKind::Waiting | PhaseKind::Held) || active_no_post(row)
            },
        },
        Case {
            name: "suspend",
            run: |row| row.suspend(900_000),
            from: active_no_post,
        },
        Case {
            name: "release",
            run: JobRow::release,
            from: |row| row.kind() == PhaseKind::Held,
        },
        Case {
            name: "record_progress",
            run: |row| row.record_progress(progress()),
            from: queued,
        },
        Case {
            name: "begin_moving",
            run: |row| row.begin_moving(post_input()),
            from: active_no_post,
        },
        Case {
            name: "complete",
            run: |row| row.complete(completion()),
            from: in_server_step,
        },
        Case {
            name: "fail",
            run: |row| row.fail(failure(FailKind::Damaged)),
            from: |row| !row.is_finished(),
        },
        Case {
            name: "retarget",
            run: |row| {
                row.retarget(Target {
                    output_dir: "/data/complete/movies".into(),
                    folder: "Other.1".into(),
                })
            },
            from: |row| queued(row) && !in_server_step(row),
        },
        Case {
            name: "rename",
            run: |row| row.rename("Other.Name".into(), None),
            from: |row| !row.in_history(),
        },
        Case {
            name: "set_category",
            run: |row| row.set_category(CategoryName::new("movies").unwrap(), Pp::Repair, None),
            from: |row| !row.in_history(),
        },
        Case {
            name: "begin_running",
            run: |row| row.begin_running(at(40)),
            from: |row| {
                row.script.is_some()
                    && matches!(
                        row.phase,
                        Phase::Queued {
                            state: QueueState::Active {
                                post: Some(PostStep::Moving(_))
                            },
                            ..
                        }
                    )
            },
        },
        Case {
            name: "set_script",
            run: |row| row.set_script(ScriptName::new("other.sh")),
            from: |row| !row.in_history(),
        },
        Case {
            name: "set_pp",
            run: |row| row.set_pp(Pp::Repair),
            from: |row| !row.in_history(),
        },
        Case {
            name: "set_paused",
            run: |row| row.set_paused(true),
            from: |row| !row.is_finished(),
        },
        Case {
            name: "set_priority",
            run: |row| row.set_priority(Priority::High, -4),
            from: |row| !row.is_finished(),
        },
        Case {
            name: "move_to",
            run: |row| row.move_to(99),
            from: |row| !row.is_finished(),
        },
        Case {
            name: "distrust_journal",
            run: JobRow::distrust_journal,
            from: failed_with_nzb,
        },
        Case {
            name: "archive",
            run: JobRow::archive,
            from: JobRow::is_finished,
        },
        Case {
            name: "run_script_again",
            run: JobRow::run_script_again,
            from: |row| {
                row.script.is_some()
                    && matches!(
                        &row.phase,
                        Phase::Finished(Outcome::Failed {
                            nzb: Some(_),
                            kind: FailKind::Script,
                            storage: Some(Storage::Published(_)),
                            ..
                        })
                    )
            },
        },
    ]
}

#[test]
fn a_move_starts_from_the_stages_the_lifecycle_names_and_from_no_other() {
    for case in every_move() {
        for (what, row) in legal() {
            let mut moved = row.clone();
            let result = (case.run)(&mut moved);
            assert_eq!(
                result.is_ok(),
                (case.from)(&row),
                "{} on {what}: {result:?}",
                case.name
            );
        }
    }
}

#[test]
fn a_refused_move_changes_nothing_and_says_where_the_job_was() {
    for case in every_move() {
        for (what, row) in legal() {
            let mut moved = row.clone();
            if let Err(wrong) = (case.run)(&mut moved) {
                assert_eq!(moved, row, "{} on {what} changed the job", case.name);
                assert_eq!(wrong.found, row.kind(), "{} on {what}", case.name);
                assert!(!wrong.wanted.is_empty());
            }
        }
    }
}

#[test]
fn a_move_that_lands_leaves_a_job_the_table_can_hold() {
    for case in every_move() {
        for (what, row) in legal() {
            let mut moved = row.clone();
            if (case.run)(&mut moved).is_ok() {
                let columns = moved.columns().unwrap();
                assert_eq!(
                    JobRow::from_columns(columns).as_ref(),
                    Ok(&moved),
                    "{} on {what} left a job that is not a stage",
                    case.name
                );
            }
        }
    }
}

#[test]
fn a_rename_sets_the_name_and_the_passwords_only_when_it_has_some() {
    for row in [grabbing(1), waiting(2), active(3)] {
        let mut kept = row.clone();
        kept.rename("Other.Name".into(), None).unwrap();
        let mut expected = row.clone();
        expected.name = "Other.Name".into();
        assert_eq!(kept, expected, "no passwords given keeps the job's");

        let mut replaced = row.clone();
        replaced
            .rename("Other.Name".into(), Some(vec!["new".into()]))
            .unwrap();
        expected.passwords = vec!["new".into()];
        assert_eq!(replaced, expected);

        let mut cleared = row.clone();
        cleared
            .rename("Other.Name".into(), Some(Vec::new()))
            .unwrap();
        expected.passwords = Vec::new();
        assert_eq!(
            cleared, expected,
            "an empty list is a list: the passwords go"
        );
    }
}

#[test]
fn a_category_change_sets_the_category_the_pp_and_the_script_and_nothing_else() {
    for row in [grabbing(1), waiting(2), active(3)] {
        let mut changed = row.clone();
        changed
            .set_category(
                CategoryName::new("movies").unwrap(),
                Pp::Download,
                ScriptName::new("movies.sh"),
            )
            .unwrap();
        let mut expected = row.clone();
        expected.category = CategoryName::new("movies").unwrap();
        expected.pp = Pp::Download;
        expected.script = ScriptName::new("movies.sh");
        assert_eq!(changed, expected);
    }
}

#[test]
fn a_pp_change_sets_the_level_and_nothing_else() {
    for row in [grabbing(1), waiting(2), active(3)] {
        let mut changed = row.clone();
        changed.set_pp(Pp::Repair).unwrap();
        let mut expected = row.clone();
        expected.pp = Pp::Repair;
        assert_eq!(changed, expected);
    }
}

#[test]
fn a_fetched_nzb_makes_a_waiting_job_with_the_names_and_sizes_it_brought() {
    let mut row = grabbing(1);
    row.fetched(fetched(), facts()).unwrap();
    assert_eq!(row.kind(), PhaseKind::Waiting);
    assert_eq!(row.nzb(), Some(&fetched()));
    assert_eq!(
        (row.name.as_str(), row.bytes_total, row.files_total),
        ("From.The.Nzb", 9_000_000, 12)
    );
    assert_eq!(row.nzo_id, nzo(1));
}

#[test]
fn each_failed_try_to_fetch_counts_and_sets_the_next() {
    let mut row = grabbing(1);
    row.fetch_again(at(500)).unwrap();
    row.fetch_again(at(900)).unwrap();
    let Phase::Grabbing {
        attempts,
        next_try,
        url,
    } = &row.phase
    else {
        panic!("{row:?}");
    };
    assert_eq!((*attempts, *next_try), (4, at(900)), "it had 2 tries");
    assert_eq!(
        url.expose(),
        "https://indexer.example/get?id=7&apikey=s3cret"
    );
}

#[test]
fn submit_sets_the_first_submit_once() {
    let mut row = waiting(1);
    row.submit(at(10)).unwrap();
    assert_eq!(row.first_submit, Some(at(10)));
    row.hold(busy_hold(), progress()).unwrap();
    row.release().unwrap();
    row.submit(at(99)).unwrap();
    assert_eq!(row.first_submit, Some(at(10)), "the first one stays");
}

#[test]
fn a_paused_job_is_not_submitted_and_the_row_says_it_is_still_waiting() {
    let mut row = waiting(1);
    row.set_paused(true).unwrap();
    let wrong = row.submit(at(10)).unwrap_err();
    assert_eq!(wrong.found, PhaseKind::Waiting);
    assert_eq!(row.first_submit, None);
    row.set_paused(false).unwrap();
    row.submit(at(10)).unwrap();
}

#[test]
fn a_hold_keeps_the_progress_and_a_release_keeps_both_the_progress_and_the_place() {
    let mut row = active(3);
    let place = (row.priority, row.position);
    row.hold(disk_hold(), progress()).unwrap();
    assert_eq!(row.bytes_done, 900_000);
    assert_eq!(row.strikes, 1);
    assert!(matches!(
        row.phase,
        Phase::Queued {
            state: QueueState::Held(Hold::Disk { .. }),
            ..
        }
    ));
    row.release().unwrap();
    assert_eq!(row.kind(), PhaseKind::Waiting);
    assert_eq!((row.priority, row.position), place);
    assert_eq!((row.bytes_done, row.strikes), (900_000, 1));
}

#[test]
fn a_suspended_job_waits_again_with_its_bytes_its_strikes_its_place_and_its_pause() {
    let mut row = active(3);
    row.strikes = 2;
    row.bytes_done = 100;
    row.paused = true;
    row.first_submit = Some(at(5));
    let (priority, position) = (row.priority, row.position);
    row.suspend(900_000).unwrap();
    assert_eq!(row.kind(), PhaseKind::Waiting);
    assert_eq!(row.nzb(), Some(&fetched()));
    assert_eq!(row.bytes_done, 900_000);
    assert_eq!((row.strikes, row.paused), (2, true));
    assert_eq!((row.priority, row.position), (priority, position));
    assert_eq!(row.first_submit, Some(at(5)), "it has run, and says so");
    assert!(
        row.submit(at(10)).is_err(),
        "a suspended job its user paused waits until it is resumed"
    );
    row.set_paused(false).unwrap();
    row.submit(at(10)).unwrap();
}

#[test]
fn a_suspend_never_takes_bytes_off_the_row() {
    let mut row = active(3);
    row.bytes_done = 5_000;
    row.suspend(1_000).unwrap();
    assert_eq!(row.bytes_done, 5_000);
}

#[test]
fn a_held_job_is_held_again_for_a_new_probe_and_stays_held() {
    let mut row = held(1, servers_hold());
    let later = Hold::Servers {
        since: at(30),
        next_probe: at(900),
    };
    row.hold(later.clone(), progress()).unwrap();
    assert!(matches!(
        &row.phase,
        Phase::Queued { state: QueueState::Held(h), .. } if *h == later
    ));
}

#[test]
fn moving_stores_the_input_and_completing_keeps_the_nzb_and_ends_the_step() {
    let mut row = active(1);
    row.begin_moving(post_input()).unwrap();
    assert!(matches!(
        &row.phase,
        Phase::Queued { state: QueueState::Active { post: Some(PostStep::Moving(input)) }, .. }
            if *input == post_input()
    ));
    row.complete(completion()).unwrap();
    assert_eq!(
        row.phase,
        Phase::Finished(Outcome::Completed {
            nzb: fetched(),
            storage: completion().storage,
            finished: at(500),
            report: report(),
        })
    );
    assert!(row.in_history() && !row.archived);
}

#[test]
fn failing_a_fetching_job_keeps_its_url_and_failing_a_queued_one_keeps_its_nzb() {
    let mut fetch = grabbing(1);
    fetch.fail(failure(FailKind::FetchFailed)).unwrap();
    let Phase::Finished(Outcome::Failed {
        nzb,
        fetch_url,
        kind,
        ..
    }) = &fetch.phase
    else {
        panic!("{fetch:?}");
    };
    assert_eq!(*nzb, None);
    assert_eq!(
        fetch_url.as_ref().map(FetchUrl::expose),
        Some("https://indexer.example/get?id=7&apikey=s3cret")
    );
    assert_eq!(
        fetch_url.as_ref().map(FetchUrl::credential),
        Some(Credential::Nzb),
        "the key it came with is kept as the link is"
    );
    assert_eq!(*kind, FailKind::FetchFailed);

    for row in [waiting(2), held(3, disk_hold()), active(4), moving(5)] {
        let mut row = row;
        row.fail(failure(FailKind::Incomplete)).unwrap();
        let Phase::Finished(Outcome::Failed {
            nzb,
            fetch_url,
            journal_untrusted,
            storage,
            ..
        }) = &row.phase
        else {
            panic!("{row:?}");
        };
        assert_eq!(nzb.as_ref(), Some(&fetched()));
        assert_eq!(*fetch_url, None);
        assert!(!journal_untrusted);
        assert_eq!(
            storage.as_ref().map(Storage::path),
            Some(std::path::Path::new("/data/incomplete/abc"))
        );
    }
}

#[test]
fn retarget_changes_the_folder_and_nothing_else() {
    let mut row = held(1, busy_hold());
    let before = row.clone();
    row.retarget(Target {
        output_dir: "/data/complete/tv".into(),
        folder: "Some.Show.S01E01.1".into(),
    })
    .unwrap();
    let Phase::Queued { nzb, .. } = &row.phase else {
        panic!()
    };
    assert_eq!(nzb.target.folder, "Some.Show.S01E01.1");
    let mut again = row.clone();
    again.retarget(target()).unwrap();
    assert_eq!(again, before);
}

#[test]
fn a_priority_and_a_position_are_set_with_the_job_still_where_it_was() {
    let mut row = held(1, servers_hold());
    let phase = row.phase.clone();
    row.set_priority(Priority::Force, -3).unwrap();
    assert_eq!((row.priority, row.position), (Priority::Force, -3));
    row.move_to(12).unwrap();
    assert_eq!(row.position, 12);
    row.set_paused(true).unwrap();
    assert!(row.paused);
    assert_eq!(row.phase, phase);
}

#[test]
fn marking_a_journal_untrusted_twice_is_the_same_as_once() {
    let mut row = failed(1, FailKind::Incomplete);
    row.distrust_journal().unwrap();
    let once = row.clone();
    row.distrust_journal().unwrap();
    assert_eq!(row, once);
    assert!(matches!(
        row.phase,
        Phase::Finished(Outcome::Failed {
            journal_untrusted: true,
            ..
        })
    ));
    assert!(failed_fetch(2).distrust_journal().is_err());
}

#[test]
fn archiving_hides_a_finished_job_in_the_archive() {
    let mut row = completed(1);
    row.archive().unwrap();
    assert!(row.archived);
    assert!(waiting(2).archive().is_err());
}

#[test]
fn a_retry_makes_a_new_waiting_job_with_the_same_nzb_and_target() {
    let mut old = failed(1, FailKind::Incomplete);
    old.paused = true;
    old.strikes = 2;
    old.bytes_done = 500;
    old.first_submit = Some(at(3));
    old.archived = true;
    let fresh = old.retried(nzo(9), at(1_000)).unwrap();
    assert_eq!(fresh.nzo_id, nzo(9));
    assert_eq!(
        fresh.phase,
        Phase::Queued {
            nzb: fetched(),
            state: QueueState::Waiting
        }
    );
    assert_eq!(
        (
            fresh.paused,
            fresh.strikes,
            fresh.first_submit,
            fresh.archived
        ),
        (false, 0, None, false)
    );
    assert_eq!(fresh.added, at(1_000));
    assert_eq!(fresh.bytes_done, 500, "the journal resumes from here");
    for (a, b) in [
        (&fresh.name, &old.name),
        (&fresh.category.to_string(), &old.category.to_string()),
    ] {
        assert_eq!(a, b);
    }
    assert_eq!(
        (
            fresh.priority,
            fresh.pp,
            &fresh.passwords,
            &fresh.source,
            fresh.bytes_total,
            fresh.files_total
        ),
        (
            old.priority,
            old.pp,
            &old.passwords,
            &old.source,
            old.bytes_total,
            old.files_total
        )
    );
    assert!(old.is_finished(), "the old row is not touched");
}

#[test]
fn a_retry_of_a_job_whose_journal_is_untrusted_starts_from_nothing() {
    let mut old = failed(1, FailKind::Incomplete);
    old.bytes_done = 500;
    old.distrust_journal().unwrap();
    assert_eq!(old.retried(nzo(2), at(1)).unwrap().bytes_done, 0);
}

#[test]
fn a_retry_of_a_failed_fetch_fetches_again_from_the_start() {
    let old = failed_fetch(1);
    let fresh = old.retried(nzo(2), at(1_000)).unwrap();
    assert_eq!(
        fresh.phase,
        Phase::Grabbing {
            url: FetchUrl::new(
                "https://indexer.example/get?id=7&apikey=s3cret",
                Credential::Full
            ),
            attempts: 0,
            next_try: at(1_000),
        }
    );
    assert_eq!(fresh.bytes_done, 0);
}

#[test]
fn only_a_failed_job_is_retried() {
    for (what, row) in legal() {
        let failed_row = matches!(row.phase, Phase::Finished(Outcome::Failed { .. }));
        assert_eq!(row.retried(nzo(99), at(1)).is_ok(), failed_row, "{what}");
    }
}

#[test]
fn a_retry_is_a_job_the_table_can_hold() {
    for old in [failed(1, FailKind::Damaged), failed_fetch(2)] {
        let fresh = old.retried(nzo(9), at(1)).unwrap();
        assert_eq!(
            JobRow::from_columns(fresh.columns().unwrap()).as_ref(),
            Ok(&fresh)
        );
    }
}

#[test]
fn a_fetched_nzb_adds_the_password_of_its_name_after_the_ones_the_job_has() {
    for (had, brought, expected) in [
        (vec![], None, vec![]),
        (vec![], Some("pw"), vec!["pw"]),
        (vec!["first"], Some("pw"), vec!["first", "pw"]),
        (vec!["pw"], Some("pw"), vec!["pw"]),
        (vec!["first"], Some(""), vec!["first"]),
        (vec!["first"], None, vec!["first"]),
    ] {
        let mut row = grabbing(1);
        row.passwords = had.iter().map(|text| (*text).to_owned()).collect();
        let facts = NzbFacts {
            password: brought.map(str::to_owned),
            ..facts()
        };
        row.fetched(fetched(), facts).unwrap();
        assert_eq!(row.passwords, expected, "{had:?} {brought:?}");
    }
}

#[test]
fn running_keeps_what_moving_stored_and_says_when_the_script_began() {
    let mut row = moving(1);
    row.script = ScriptName::new("post.sh");
    row.begin_running(at(40)).unwrap();
    assert_eq!(
        row.phase,
        Phase::Queued {
            nzb: fetched(),
            state: QueueState::Active {
                post: Some(PostStep::Running {
                    input: post_input(),
                    started: at(40),
                }),
            },
        }
    );
    assert_eq!(
        JobRow::from_columns(row.columns().unwrap()).as_ref(),
        Ok(&row)
    );
    let mut again = row.clone();
    assert!(again.begin_running(at(41)).is_err(), "a script starts once");
    assert!(
        again.set_script(None).is_err(),
        "a running job keeps its script"
    );
}

#[test]
fn a_job_with_no_script_never_runs_one() {
    let mut row = moving(1);
    assert!(row.begin_running(at(40)).is_err());
    assert_eq!(row, moving(1));
}

#[test]
fn a_running_job_completes_or_fails_and_a_retry_keeps_its_script() {
    let mut running = moving(1);
    running.script = ScriptName::new("post.sh");
    running.begin_running(at(40)).unwrap();
    let mut done = running.clone();
    done.complete(completion()).unwrap();
    assert_eq!(done.kind(), PhaseKind::Finished);
    let mut broke = running;
    broke.fail(failure(FailKind::Script)).unwrap();
    let again = broke.retried(nzo(9), at(50)).unwrap();
    assert_eq!(again.script, ScriptName::new("post.sh"));
    assert_eq!(again.kind(), PhaseKind::Waiting);
}

#[test]
fn a_job_its_script_failed_goes_back_to_its_server_step_with_its_id_nzb_and_target() {
    let (_, row) = legal()
        .into_iter()
        .find(|(what, _)| *what == "a job whose script failed it in its published folder")
        .unwrap();
    assert_eq!(
        row.script_folder(),
        Some(std::path::Path::new("/data/complete/tv/Some.Show.S01E01"))
    );
    let Phase::Finished(Outcome::Failed {
        report: Some(report),
        ..
    }) = &row.phase
    else {
        panic!("the failed row has no report: {row:?}");
    };
    let mut again = row.clone();
    again.run_script_again().unwrap();
    assert_eq!(
        again,
        JobRow {
            archived: false,
            phase: Phase::Queued {
                nzb: fetched(),
                state: QueueState::Active {
                    post: Some(PostStep::Moving(PostInput::script_again(Some(report)))),
                },
            },
            ..row.clone()
        },
        "the same id, the same NZB and target, out of the archive, nothing to rename, and what \
         history had of the download"
    );
    assert!(again.in_history() && again.script.is_some());
    assert!(
        PostInput::script_again(None).is_script_again()
            && PostInput::script_again(Some(report)).is_script_again()
            && !post_input().is_script_again()
    );
    assert!(
        again.run_script_again().is_err(),
        "a job whose script runs again is not run again a second time"
    );

    let mut gone = row.clone();
    gone.script = None;
    assert_eq!(gone.script_folder(), None, "no script to run");
    assert!(gone.run_script_again().is_err());
    let in_work = failed(30, FailKind::Script);
    assert_eq!(
        in_work.script_folder(),
        None,
        "a script failure with no published folder has nothing to run again on"
    );
    let other = failed(31, FailKind::Incomplete);
    assert_eq!(other.script_folder(), None);
}
