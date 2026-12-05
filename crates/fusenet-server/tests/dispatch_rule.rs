//! The dispatcher's decisions, one case for every row of HP1's M3 column, HP1's `SubmitError`
//! table and HP20's outcome table in `docs/web-server/plan.md`. They are pure functions of the
//! queue's rows, the global pause and an error, so nothing here starts an engine.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io;
use std::path::PathBuf;

use fusenet::{
    ExtractFailure, FailureKind, JobError, JobId, RarUnsupported, RepairFailure, ServerFailure,
    ServerId, SubmitError,
};
use fusenet_server::domain::dispatch::{
    Cause, DISK_FULL_TEXT, Ended, Failing, Next, Refused, STRIKES, Settled, Stopped, Wait, World,
    due, next, numbered_folder, on_ended, on_refused, pause_over, paused_in_place, probe_article,
    settle,
};
use fusenet_server::domain::{
    CategoryName, FailKind, Fetched, Hold, JobRow, NzoId, PauseState, Phase, PostInput, PostStep,
    Pp, Priority, Progress, QueueState, Source, Target, Timestamp,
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

fn row(n: u32, priority: Priority, position: i64, state: QueueState) -> JobRow {
    JobRow {
        nzo_id: nzo(n),
        name: format!("Job.{n}"),
        category: CategoryName::new("tv").unwrap(),
        priority,
        paused: false,
        position,
        pp: Pp::UnpackDelete,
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
    }
}

fn waiting(n: u32, priority: Priority, position: i64) -> JobRow {
    row(n, priority, position, QueueState::Waiting)
}

fn active(n: u32) -> JobRow {
    row(n, Priority::Normal, 0, QueueState::Active { post: None })
}

fn held(n: u32, hold: Hold) -> JobRow {
    row(n, Priority::Normal, 0, QueueState::Held(hold))
}

fn servers_hold() -> Hold {
    Hold::Servers {
        since: at(0),
        next_probe: at(30),
    }
}

fn pick(rows: &[JobRow], pause: &PauseState, engine: bool, owned: &[JobId]) -> Next {
    next(World {
        rows,
        pause,
        engine,
        owned,
    })
}

fn submits(rows: &[JobRow]) -> Next {
    pick(rows, &PauseState::running(), true, &[])
}

fn user_pause() -> PauseState {
    let mut pause = PauseState::running();
    pause.pause_user(None);
    pause
}

fn disk_pause() -> PauseState {
    let mut pause = PauseState::running();
    pause.set_disk(true);
    pause
}

// ---------------------------------------------------------------------------------------------
// HP1, M3 column: which job is submitted

#[test]
fn with_nothing_active_the_head_is_the_highest_priority_and_then_the_lowest_position() {
    let rows = [
        waiting(1, Priority::Normal, 2),
        waiting(2, Priority::High, 9),
        waiting(3, Priority::Normal, 1),
        waiting(4, Priority::Low, 0),
    ];
    assert_eq!(submits(&rows), Next::Submit(nzo(2)));
    assert_eq!(submits(&rows[..1]), Next::Submit(nzo(1)));
    assert_eq!(
        submits(&[rows[0].clone(), rows[2].clone(), rows[3].clone()]),
        Next::Submit(nzo(3)),
        "the lower position of two normals"
    );
    assert_eq!(
        submits(&[rows[0].clone(), rows[3].clone()]),
        Next::Submit(nzo(1)),
        "low priority goes last whatever its position"
    );
}

#[test]
fn equal_priority_and_position_keep_the_order_the_store_gave() {
    let rows = [
        waiting(7, Priority::Normal, 3),
        waiting(2, Priority::Normal, 3),
    ];
    assert_eq!(submits(&rows), Next::Submit(nzo(7)));
}

#[test]
fn a_paused_job_is_skipped_and_the_head_is_the_next_one() {
    let mut first = waiting(1, Priority::High, 0);
    first.paused = true;
    let rows = [first, waiting(2, Priority::Normal, 1)];
    assert_eq!(submits(&rows), Next::Submit(nzo(2)));
}

#[test]
fn only_paused_jobs_leave_nothing_to_run() {
    let mut only = waiting(1, Priority::Normal, 0);
    only.paused = true;
    assert_eq!(submits(&[only]), Next::Wait(Wait::NothingToRun));
    assert_eq!(submits(&[]), Next::Wait(Wait::NothingToRun));
}

#[test]
fn a_held_job_is_not_the_head_and_a_disk_or_busy_hold_does_not_stop_the_next_one() {
    let disk = Hold::Disk {
        needed: 5,
        path: "/data".into(),
        since: at(0),
    };
    let busy = Hold::Busy {
        since: at(0),
        next_try: at(30),
    };
    let rows = [held(1, disk), held(2, busy), waiting(3, Priority::Low, 9)];
    assert_eq!(submits(&rows), Next::Submit(nzo(3)));
}

#[test]
fn a_job_whose_nzb_the_engine_owns_is_not_submitted_but_another_is() {
    let rows = [
        waiting(1, Priority::High, 0),
        waiting(2, Priority::Normal, 1),
    ];
    let owned = [content(1)];
    assert_eq!(
        pick(&rows, &PauseState::running(), true, &owned),
        Next::Submit(nzo(2))
    );
    assert_eq!(
        pick(&rows[..1], &PauseState::running(), true, &owned),
        Next::Wait(Wait::NothingToRun)
    );
}

#[test]
fn a_job_that_is_still_fetching_its_nzb_is_not_a_candidate() {
    let mut grabbing = waiting(1, Priority::Force, 0);
    grabbing.phase = Phase::Grabbing {
        url: fusenet_server::domain::FetchUrl::new("https://x.test/get"),
        attempts: 0,
        next_try: at(0),
    };
    assert_eq!(
        submits(&[grabbing, waiting(2, Priority::Low, 5)]),
        Next::Submit(nzo(2))
    );
}

#[test]
fn nothing_is_submitted_without_an_engine() {
    let rows = [waiting(1, Priority::Normal, 0)];
    assert_eq!(
        pick(&rows, &PauseState::running(), false, &[]),
        Next::Wait(Wait::NoEngine)
    );
}

#[test]
fn under_the_global_pause_nothing_is_submitted_not_even_a_force_job() {
    let rows = [
        waiting(1, Priority::Force, 0),
        waiting(2, Priority::Normal, 1),
    ];
    for pause in [user_pause(), disk_pause()] {
        assert_eq!(pick(&rows, &pause, true, &[]), Next::Wait(Wait::Paused));
    }
}

#[test]
fn while_any_job_is_held_for_servers_nothing_is_submitted() {
    let rows = [
        waiting(1, Priority::Force, 0),
        held(2, servers_hold()),
        waiting(3, Priority::Normal, 1),
    ];
    assert_eq!(submits(&rows), Next::Wait(Wait::ServersHeld));
}

#[test]
fn a_job_with_the_engine_blocks_every_other_whatever_its_priority_or_position() {
    let rows = [
        waiting(1, Priority::Force, -5),
        active(2),
        waiting(3, Priority::High, 0),
    ];
    assert_eq!(submits(&rows), Next::Wait(Wait::Active));
    assert_eq!(
        pick(&rows, &user_pause(), true, &[]),
        Next::Wait(Wait::Active)
    );
    let mut finishing = active(2);
    finishing.phase = Phase::Queued {
        nzb: match &finishing.phase {
            Phase::Queued { nzb, .. } => nzb.clone(),
            _ => unreachable!(),
        },
        state: QueueState::Active {
            post: Some(PostStep::Moving(PostInput::default())),
        },
    };
    assert_eq!(
        submits(&[waiting(1, Priority::Normal, 0), finishing]),
        Next::Wait(Wait::Active),
        "a job in its server step still holds the slot"
    );
}

#[test]
fn reordering_inside_a_priority_changes_nothing_until_the_next_dispatch() {
    let before = [
        waiting(1, Priority::Normal, 1),
        waiting(2, Priority::Normal, 2),
    ];
    let after = [
        waiting(1, Priority::Normal, 3),
        waiting(2, Priority::Normal, 2),
    ];
    assert_eq!(submits(&before), Next::Submit(nzo(1)));
    assert_eq!(
        submits(&after),
        Next::Submit(nzo(2)),
        "the new order applies at dispatch"
    );
    let with_active = [active(9), after[0].clone(), after[1].clone()];
    assert_eq!(submits(&with_active), Next::Wait(Wait::Active));
}

// ---------------------------------------------------------------------------------------------
// HP1, M3 column: pause in place

#[test]
fn the_active_job_is_paused_in_place_when_its_user_or_the_whole_queue_paused() {
    let mut job = active(1);
    assert!(!paused_in_place(&job, &PauseState::running()));
    job.paused = true;
    assert!(paused_in_place(&job, &PauseState::running()));
    assert!(paused_in_place(&job, &user_pause()));
    job.paused = false;
    assert!(paused_in_place(&job, &user_pause()));
    assert!(paused_in_place(&job, &disk_pause()));
}

#[test]
fn resuming_one_of_two_pauses_leaves_the_job_paused_and_resuming_both_runs_it() {
    let mut job = active(1);
    job.paused = true;
    let mut pause = user_pause();
    pause.resume_user();
    assert!(paused_in_place(&job, &pause), "its own pause holds");
    job.paused = false;
    assert!(!paused_in_place(&job, &pause));
    let mut both = user_pause();
    both.set_disk(true);
    both.resume_user();
    assert!(paused_in_place(&job, &both), "the disk's pause holds");
}

#[test]
fn a_timed_pause_is_over_at_its_end_time_and_never_without_one() {
    let mut pause = PauseState::running();
    assert!(!pause_over(&pause, at(1_000_000)));
    pause.pause_user(None);
    assert!(!pause_over(&pause, at(1_000_000)), "a pause for good");
    pause.pause_user(Some(at(100)));
    assert!(!pause_over(&pause, at(99)));
    assert!(pause_over(&pause, at(100)));
    assert!(pause_over(&pause, at(101)));
}

// ---------------------------------------------------------------------------------------------
// HP1: what a refusal at submit does

fn stop(refused: Refused) -> Stopped {
    match refused {
        Refused::Stop(stopped) => stopped,
        other => panic!("{other:?}"),
    }
}

#[test]
fn disk_full_at_submit_holds_the_job_for_the_disk_with_the_bytes_the_engine_named() {
    let error = SubmitError::DiskFull {
        path: "/work".into(),
        needed: 42,
        available: 7,
    };
    let stopped = stop(on_refused(&error, false));
    assert_eq!(
        stopped.cause,
        Cause::Disk {
            needed: 42,
            path: "/work".into()
        }
    );
    assert!(stopped.strike && stopped.warn);
    assert_eq!(
        stopped.failing,
        Failing {
            kind: FailKind::DiskFull,
            message: DISK_FULL_TEXT.into()
        }
    );
    assert_eq!(
        on_refused(&error, true),
        Refused::Stop(stopped),
        "a work dir changes nothing"
    );
}

#[test]
fn already_running_and_a_work_dir_in_use_hold_the_job_as_busy_and_cost_no_strike() {
    let id = content(1);
    for error in [
        SubmitError::AlreadyRunning { job: id },
        SubmitError::WorkDirInUse {
            path: "/work/x".into(),
        },
    ] {
        for work_dir_exists in [false, true] {
            let stopped = stop(on_refused(&error, work_dir_exists));
            assert_eq!(stopped.cause, Cause::Busy, "{error}");
            assert!(!stopped.strike, "{error}");
            assert!(!stopped.warn, "{error}");
        }
    }
}

#[test]
fn an_io_error_at_submit_holds_the_job_as_busy_with_a_strike_and_a_warning() {
    let error = SubmitError::Io {
        path: "/work".into(),
        source: io::Error::from_raw_os_error(13),
    };
    let stopped = stop(on_refused(&error, false));
    assert_eq!(stopped.cause, Cause::Busy);
    assert!(stopped.strike && stopped.warn);
    assert_eq!(stopped.failing.kind, FailKind::Io);
    assert!(stopped.failing.message.contains("/work"));
}

#[test]
fn a_shut_down_engine_leaves_the_row_as_it_is() {
    assert_eq!(
        on_refused(&SubmitError::EngineShutDown, false),
        Refused::Leave
    );
    assert_eq!(
        on_refused(&SubmitError::EngineShutDown, true),
        Refused::Leave
    );
}

#[test]
fn an_occupied_folder_is_picked_again_when_the_engine_has_done_nothing_for_the_nzb() {
    let error = SubmitError::OutputExists {
        path: "/data/complete/tv/Job.1".into(),
    };
    assert_eq!(on_refused(&error, false), Refused::Repick);
}

#[test]
fn an_occupied_folder_with_a_work_dir_fails_the_job_naming_the_folder() {
    let error = SubmitError::OutputExists {
        path: "/data/complete/tv/Job.1".into(),
    };
    assert_eq!(
        on_refused(&error, true),
        Refused::Fail(Failing {
            kind: FailKind::OutputExists,
            message: "output folder occupied: /data/complete/tv/Job.1".into(),
        })
    );
}

#[test]
fn an_invalid_nzb_nothing_to_download_and_a_work_dir_of_another_job_fail_with_their_kind_and_text()
{
    let invalid = SubmitError::InvalidNzb(fusenet::nzb::parse(b"not xml at all").unwrap_err());
    let cases = [
        (invalid, FailKind::InvalidNzb),
        (SubmitError::NothingToDownload, FailKind::NothingToDownload),
        (
            SubmitError::WorkDirMismatch {
                path: "/work/x".into(),
                reason: "another NZB".into(),
            },
            FailKind::WorkDirMismatch,
        ),
    ];
    for (error, kind) in cases {
        for work_dir_exists in [false, true] {
            assert_eq!(
                on_refused(&error, work_dir_exists),
                Refused::Fail(Failing {
                    kind,
                    message: error.to_string()
                }),
                "{error}"
            );
        }
    }
}

// ---------------------------------------------------------------------------------------------
// HP20: what the end of a job does

fn refused_servers() -> Vec<(ServerId, ServerFailure)> {
    vec![(ServerId::new(0), ServerFailure::AuthFailed("481 no".into()))]
}

#[test]
fn all_servers_failed_holds_the_job_for_the_servers_with_a_strike_and_a_warning() {
    let error = JobError::AllServersFailed {
        failures: refused_servers(),
    };
    let Ended::Stop(stopped) = on_ended(&error, 100) else {
        panic!();
    };
    assert_eq!(stopped.cause, Cause::Servers);
    assert!(stopped.strike && stopped.warn);
    assert_eq!(stopped.failing.kind, FailKind::ServerFailure);
    assert_eq!(stopped.failing.message, error.to_string());
}

#[test]
fn servers_failed_asks_a_server_and_carries_the_verdicts_kind_and_text_for_the_third_strike() {
    let verdict = JobError::Incomplete {
        missing_segments: 9,
        total_segments: 10,
        work_dir: "/work/x".into(),
    };
    let text = verdict.to_string();
    let error = JobError::ServersFailed {
        lost_segments: 9,
        failures: refused_servers(),
        verdict: Box::new(verdict),
    };
    let Ended::AskServers(stopped) = on_ended(&error, 100) else {
        panic!();
    };
    assert_eq!(stopped.cause, Cause::Servers);
    assert!(stopped.strike);
    assert_eq!(
        stopped.failing,
        Failing {
            kind: FailKind::Incomplete,
            message: text
        },
        "the arrs see articles missing, and only after the servers answered three times"
    );
}

#[test]
fn a_full_disk_holds_the_job_for_the_disk_needing_what_is_left_in_the_files_directory() {
    let error = JobError::DiskFull {
        path: "/work/abc/file.bin".into(),
    };
    let Ended::Stop(stopped) = on_ended(&error, 777) else {
        panic!();
    };
    assert_eq!(
        stopped.cause,
        Cause::Disk {
            needed: 777,
            path: "/work/abc".into()
        }
    );
    assert!(stopped.strike && stopped.warn);
    assert_eq!(stopped.failing.message, DISK_FULL_TEXT);
}

#[test]
fn a_disk_that_is_full_with_nothing_left_to_fetch_still_needs_a_byte() {
    let error = JobError::DiskFull {
        path: "/work/abc/file.bin".into(),
    };
    let Ended::Stop(stopped) = on_ended(&error, 0) else {
        panic!();
    };
    assert_eq!(
        stopped.cause,
        Cause::Disk {
            needed: 1,
            path: "/work/abc".into()
        }
    );
}

#[test]
fn an_io_error_with_enospc_is_a_full_disk_and_one_with_eio_holds_the_job_as_busy() {
    let io = |errno| JobError::Io {
        path: "/work/abc/file.bin".into(),
        source: io::Error::from_raw_os_error(errno),
    };
    let Ended::Stop(full) = on_ended(&io(28), 50) else {
        panic!();
    };
    assert_eq!(
        full.cause,
        Cause::Disk {
            needed: 50,
            path: "/work/abc".into()
        }
    );
    let Ended::Stop(busy) = on_ended(&io(5), 50) else {
        panic!();
    };
    assert_eq!(busy.cause, Cause::Busy);
    assert!(busy.strike && busy.warn);
    assert_eq!(busy.failing.kind, FailKind::Io);
}

#[test]
fn any_other_io_error_ends_the_job_failed_with_its_text() {
    let error = JobError::Io {
        path: "/work/abc/file.bin".into(),
        source: io::Error::from_raw_os_error(13),
    };
    assert_eq!(
        on_ended(&error, 50),
        Ended::Fail(Failing {
            kind: FailKind::Io,
            message: error.to_string()
        })
    );
}

#[test]
fn an_interrupted_job_is_left_active_for_the_restart() {
    let error = JobError::Interrupted {
        work_dir: PathBuf::from("/work/abc"),
    };
    assert_eq!(on_ended(&error, 50), Ended::Leave);
}

#[test]
fn every_other_error_ends_the_job_failed_with_the_errors_kind_and_text() {
    let errors = [
        (
            JobError::Incomplete {
                missing_segments: 1,
                total_segments: 2,
                work_dir: "/w".into(),
            },
            FailureKind::Incomplete,
        ),
        (
            JobError::Damaged {
                files: 1,
                blocks_needed: 2,
                blocks_available: 1,
            },
            FailureKind::Damaged,
        ),
        (
            JobError::Unrepairable {
                needed: 3,
                available: 1,
            },
            FailureKind::Unrepairable,
        ),
        (
            JobError::RepairFailed {
                reason: RepairFailure::InconsistentRecoveryData,
            },
            FailureKind::RepairFailed,
        ),
        (JobError::PasswordRequired, FailureKind::PasswordRequired),
        (JobError::WrongPassword, FailureKind::WrongPassword),
        (
            JobError::UnsupportedArchive {
                reason: RarUnsupported::Symlink,
            },
            FailureKind::UnsupportedArchive,
        ),
        (
            JobError::ExtractFailed {
                archive: "a.rar".into(),
                reason: ExtractFailure::Truncated,
            },
            FailureKind::ExtractFailed,
        ),
        (JobError::Cancelled, FailureKind::Cancelled),
        (JobError::Internal("oops".into()), FailureKind::Internal),
    ];
    for (error, engine_kind) in errors {
        assert_eq!(error.kind(), engine_kind);
        assert_eq!(
            on_ended(&error, 10),
            Ended::Fail(Failing {
                kind: FailKind::parse(engine_kind.as_str()).unwrap(),
                message: error.to_string()
            }),
            "{error}"
        );
    }
}

// ---------------------------------------------------------------------------------------------
// HP20: strikes

fn stopped(strike: bool) -> Stopped {
    Stopped {
        cause: Cause::Servers,
        strike,
        warn: false,
        failing: Failing {
            kind: FailKind::ServerFailure,
            message: "no".into(),
        },
    }
}

fn progress(bytes_done: u64, strikes: u8) -> Progress {
    Progress {
        bytes_done,
        strikes,
    }
}

#[test]
fn ends_with_no_new_bytes_count_one_two_and_the_third_fails_the_job() {
    let mut before = progress(500, 0);
    let mut seen = Vec::new();
    for _ in 0..STRIKES {
        match settle(&stopped(true), before, 500) {
            Settled::Keep(next) => {
                seen.push(next.strikes);
                before = next;
            }
            Settled::Fail(last) => {
                seen.push(last.strikes);
                break;
            }
        }
    }
    assert_eq!(seen, [1, 2, 3]);
    assert_eq!(STRIKES, 3);
    assert!(
        matches!(settle(&stopped(true), progress(500, 2), 500), Settled::Fail(p) if p.strikes == 3)
    );
}

#[test]
fn a_job_that_made_progress_starts_the_count_again_at_this_end() {
    assert_eq!(
        settle(&stopped(true), progress(500, 2), 900),
        Settled::Keep(progress(900, 1))
    );
}

#[test]
fn a_job_that_never_gets_a_byte_fails_at_its_third_end_after_two_more_tries() {
    let mut before = progress(0, 0);
    let mut ends = 0;
    loop {
        ends += 1;
        match settle(&stopped(true), before, 0) {
            Settled::Keep(next) => before = next,
            Settled::Fail(_) => break,
        }
    }
    assert_eq!(ends, 3, "two resubmits, then failed");
}

#[test]
fn a_stop_that_is_no_strike_keeps_the_count_whatever_the_bytes() {
    assert_eq!(
        settle(&stopped(false), progress(500, 2), 500),
        Settled::Keep(progress(500, 2))
    );
    assert_eq!(
        settle(&stopped(false), progress(500, 2), 800),
        Settled::Keep(progress(800, 2))
    );
}

#[test]
fn the_bytes_kept_never_go_back() {
    assert_eq!(
        settle(&stopped(true), progress(500, 0), 100),
        Settled::Keep(progress(500, 1))
    );
}

// ---------------------------------------------------------------------------------------------
// Holds that are due, folders that are numbered, the article a probe asks for

#[test]
fn a_servers_hold_is_due_at_its_probe_and_a_busy_hold_at_its_next_try_and_a_disk_hold_never() {
    let servers = Hold::Servers {
        since: at(0),
        next_probe: at(30),
    };
    let busy = Hold::Busy {
        since: at(0),
        next_try: at(30),
    };
    let disk = Hold::Disk {
        needed: 1,
        path: "/d".into(),
        since: at(0),
    };
    for hold in [&servers, &busy] {
        assert!(!due(hold, at(29)));
        assert!(due(hold, at(30)));
        assert!(due(hold, at(31)));
    }
    assert!(!due(&disk, at(1_000_000)));
}

#[test]
fn a_cause_makes_the_hold_with_its_clock() {
    let now = at(100);
    assert_eq!(
        Cause::Servers.hold(now, 30, 99),
        Hold::Servers {
            since: now,
            next_probe: at(130)
        }
    );
    assert_eq!(
        Cause::Busy.hold(now, 99, 30),
        Hold::Busy {
            since: now,
            next_try: at(130)
        }
    );
    assert_eq!(
        Cause::Disk {
            needed: 9,
            path: "/d".into()
        }
        .hold(now, 99, 99),
        Hold::Disk {
            needed: 9,
            path: "/d".into(),
            since: now
        }
    );
}

#[test]
fn a_folder_is_numbered_by_a_dot_and_the_base_is_cut_so_the_whole_fits_the_engines_limit() {
    assert_eq!(numbered_folder("Show.S01E01", 1), "Show.S01E01.1");
    assert_eq!(numbered_folder("Show.S01E01", 12), "Show.S01E01.12");
    let long = "x".repeat(fusenet::MAX_FOLDER_BYTES);
    let numbered = numbered_folder(&long, 10);
    assert_eq!(numbered.len(), fusenet::MAX_FOLDER_BYTES);
    assert!(numbered.ends_with(".10"));
    assert_eq!(
        fusenet::folder_name(&numbered).as_deref(),
        Some(numbered.as_str())
    );
    let wide = "é".repeat(fusenet::MAX_FOLDER_BYTES);
    let numbered = numbered_folder(&wide, 2);
    assert!(
        numbered.len() <= fusenet::MAX_FOLDER_BYTES,
        "{}",
        numbered.len()
    );
    assert!(numbered.ends_with(".2"));
}

/// A file's subject and its segments: number, bytes, message id.
type File<'a> = (&'a str, &'a [(u32, u64, &'a str)]);

fn nzb(files: &[File<'_>]) -> fusenet::nzb::Nzb {
    let mut text =
        String::from("<?xml version=\"1.0\"?><nzb xmlns=\"http://www.newzbin.com/DTD/2003/nzb\">");
    for (subject, segments) in files {
        text.push_str(&format!(
            "<file poster=\"p@x\" date=\"1700000000\" subject=\"{subject}\"><groups><group>a.b</group></groups><segments>"
        ));
        for (number, bytes, id) in *segments {
            text.push_str(&format!(
                "<segment bytes=\"{bytes}\" number=\"{number}\">{id}</segment>"
            ));
        }
        text.push_str("</segments></file>");
    }
    text.push_str("</nzb>");
    fusenet::nzb::parse(text.as_bytes()).unwrap()
}

#[test]
fn the_probe_asks_for_the_first_segment_of_the_largest_file() {
    let parsed = nzb(&[
        ("small &quot;a.bin&quot; yEnc (1/1)", &[(1, 100, "a1@x")]),
        (
            "big &quot;b.bin&quot; yEnc (1/3)",
            &[(2, 700, "b2@x"), (1, 600, "b1@x"), (3, 50, "b3@x")],
        ),
        ("mid &quot;c.bin&quot; yEnc (1/1)", &[(1, 900, "c1@x")]),
    ]);
    assert_eq!(probe_article(&parsed).as_deref(), Some("b1@x"));
}

#[test]
fn the_probe_of_equal_files_is_the_first() {
    let parsed = nzb(&[
        ("one &quot;a.bin&quot; yEnc (1/1)", &[(1, 500, "a1@x")]),
        ("two &quot;b.bin&quot; yEnc (1/1)", &[(1, 500, "b1@x")]),
    ]);
    assert_eq!(probe_article(&parsed).as_deref(), Some("a1@x"));
}
