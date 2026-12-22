//! The dispatcher's decisions, one case for every row of HP1's dispatch table (its "From M4"
//! column, which replaces the M3 one), HP1's `SubmitError` table and HP20's outcome table in
//! `docs/web-server/plan.md`. They are pure functions of the queue's rows, the global pause, what
//! the engine's job is doing and an error, so nothing here starts an engine.
//!
//! The rows where the two columns agree ("Same") keep the cases they had; the five that differ are
//! the submit under a global pause, the preemption by a higher priority, the pause of the active
//! job, a `Force` job under a global pause, and the end of a job in `Suspended`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use fusenet::{
    ExtractFailure, FailureKind, JobError, JobId, RarUnsupported, RepairFailure, ServerFailure,
    ServerId, SubmitError,
};
use fusenet_server::domain::dispatch::downloading as downloading_row;
use fusenet_server::domain::dispatch::{
    Cause, DISK_FULL_TEXT, Ended, Failing, Next, Places, Preemption, Refused, Running, STRIKES,
    Settled, Stopped, Suspend, Wait, World, due, next, on_ended, on_refused, pause_over,
    paused_in_place, probe_article, settle, unwritten,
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
        running: &[],
        preemption: Preemption::default(),
        servers_changed: false,
    })
}

fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

/// The engine's job in its first pass, holding the download slot, 31 s old, with 120 s to go:
/// one that a higher priority may stop.
fn downloading() -> Running {
    Running {
        first_pass: true,
        holds_slot: true,
        waiting_to_post: false,
        age: secs(31),
        time_left: Some(secs(120)),
    }
}

fn is_active_row(row: &JobRow) -> bool {
    matches!(
        row.phase,
        Phase::Queued {
            state: QueueState::Active { .. },
            ..
        }
    )
}

/// What the rule says with the engine's job `running`, which is for the active rows of `rows`.
fn with_running(rows: &[JobRow], pause: &PauseState, running: Running) -> Next {
    let jobs: Vec<(NzoId, Running)> = rows
        .iter()
        .filter(|row| is_active_row(row))
        .map(|row| (row.nzo_id.clone(), running))
        .collect();
    with_jobs(rows, pause, &jobs)
}

/// What the rule says with the engine's jobs `running`, by row.
fn with_jobs(rows: &[JobRow], pause: &PauseState, running: &[(NzoId, Running)]) -> Next {
    let owned: Vec<JobId> = rows
        .iter()
        .filter(|row| is_active_row(row))
        .filter_map(|row| row.nzb().map(|nzb| nzb.content))
        .collect();
    next(World {
        rows,
        pause,
        engine: true,
        owned: &owned,
        running,
        preemption: Preemption::default(),
        servers_changed: false,
    })
}

fn prioritised(n: u32, priority: Priority) -> JobRow {
    row(n, priority, 0, QueueState::Active { post: None })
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
        url: fusenet_server::domain::FetchUrl::new(
            "https://x.test/get",
            fusenet_server::domain::Credential::Nzb,
        ),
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
fn under_the_global_pause_only_a_force_job_is_submitted() {
    let rows = [
        waiting(1, Priority::High, 0),
        waiting(2, Priority::Force, 5),
        waiting(3, Priority::Force, 1),
    ];
    for pause in [user_pause(), disk_pause()] {
        assert_eq!(
            pick(&rows, &pause, true, &[]),
            Next::Submit(nzo(3)),
            "the first force job in order, not the high one"
        );
        assert_eq!(
            pick(&rows[..1], &pause, true, &[]),
            Next::Wait(Wait::Paused),
            "a job that is not Force waits for the resume"
        );
        assert_eq!(pick(&[], &pause, true, &[]), Next::Wait(Wait::Paused));
    }
}

#[test]
fn under_the_global_pause_a_force_job_that_is_paused_or_owned_is_not_submitted() {
    let mut paused = waiting(1, Priority::Force, 0);
    paused.paused = true;
    assert_eq!(
        pick(&[paused], &user_pause(), true, &[]),
        Next::Wait(Wait::Paused)
    );
    let owned = [content(1)];
    assert_eq!(
        pick(
            &[waiting(1, Priority::Force, 0)],
            &user_pause(),
            true,
            &owned
        ),
        Next::Wait(Wait::Paused)
    );
    assert_eq!(
        pick(&[waiting(1, Priority::Force, 0)], &user_pause(), false, &[]),
        Next::Wait(Wait::NoEngine),
        "and nothing without an engine"
    );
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
fn a_job_that_downloads_blocks_every_other_whatever_its_priority_or_position() {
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
        Next::Submit(nzo(1)),
        "a job in its server step leaves the engine to the next (M13)"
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
fn the_active_job_is_paused_in_place_under_the_global_pause_unless_it_is_force() {
    let mut job = active(1);
    assert!(!paused_in_place(&job, &PauseState::running()));
    assert!(paused_in_place(&job, &user_pause()));
    assert!(paused_in_place(&job, &disk_pause()));
    job.priority = Priority::Force;
    assert!(
        !paused_in_place(&job, &user_pause()),
        "a force job downloads under the pause"
    );
    assert!(!paused_in_place(&job, &disk_pause()));
}

#[test]
fn a_users_pause_of_one_job_does_not_pause_it_in_place_because_it_is_suspended_or_runs_on() {
    let mut job = active(1);
    job.paused = true;
    assert!(!paused_in_place(&job, &PauseState::running()));
    assert!(
        paused_in_place(&job, &user_pause()),
        "the queue's pause still holds it"
    );
}

#[test]
fn resuming_the_queue_pause_that_is_the_users_leaves_the_disks_in_force() {
    let job = active(1);
    let mut both = user_pause();
    both.set_disk(true);
    both.resume_user();
    assert!(paused_in_place(&job, &both), "the disk's pause holds");
    both.set_disk(false);
    assert!(!paused_in_place(&job, &both));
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
// HP1, From M4 column: stopping the active job

#[test]
fn a_strictly_higher_priority_suspends_a_first_pass_job_that_has_run_over_30_s_with_over_60_s_left()
{
    for (active_priority, waiting_priority) in [
        (Priority::Low, Priority::Normal),
        (Priority::Normal, Priority::High),
        (Priority::High, Priority::Force),
        (Priority::Low, Priority::Force),
    ] {
        let rows = [
            prioritised(1, active_priority),
            waiting(2, waiting_priority, 0),
        ];
        assert_eq!(
            with_running(&rows, &PauseState::running(), downloading()),
            Next::Suspend(Suspend::Preempted),
            "{waiting_priority:?} over {active_priority:?}"
        );
    }
}

#[test]
fn a_job_with_no_speed_to_tell_its_time_by_is_taken_to_have_over_60_s_left() {
    let rows = [
        prioritised(1, Priority::Normal),
        waiting(2, Priority::High, 0),
    ];
    let running = Running {
        time_left: None,
        ..downloading()
    };
    assert_eq!(
        with_running(&rows, &PauseState::running(), running),
        Next::Suspend(Suspend::Preempted)
    );
}

#[test]
fn the_best_waiting_job_is_the_one_that_preempts_and_a_paused_owned_or_held_one_does_not() {
    let mut paused = waiting(3, Priority::Force, 0);
    paused.paused = true;
    let disk = Hold::Disk {
        needed: 5,
        path: "/data".into(),
        since: at(0),
    };
    let rows = [
        prioritised(1, Priority::Normal),
        paused,
        held(4, disk),
        waiting(2, Priority::Normal, 0),
    ];
    assert_eq!(
        with_running(&rows, &PauseState::running(), downloading()),
        Next::Wait(Wait::Active),
        "a Force job its user paused, a held one and an equal one leave the job alone"
    );
    let rows = [
        prioritised(1, Priority::Normal),
        waiting(2, Priority::High, 9),
        waiting(5, Priority::Low, 0),
    ];
    assert_eq!(
        with_running(&rows, &PauseState::running(), downloading()),
        Next::Suspend(Suspend::Preempted)
    );
}

#[test]
fn an_equal_or_lower_priority_never_preempts_and_a_reorder_changes_nothing() {
    for waiting_priority in [Priority::Low, Priority::Normal] {
        let rows = [
            prioritised(1, Priority::Normal),
            waiting(2, waiting_priority, -100),
        ];
        assert_eq!(
            with_running(&rows, &PauseState::running(), downloading()),
            Next::Wait(Wait::Active),
            "{waiting_priority:?}"
        );
    }
    let rows = [
        prioritised(1, Priority::High),
        waiting(2, Priority::High, -100),
    ];
    assert_eq!(
        with_running(&rows, &PauseState::running(), downloading()),
        Next::Wait(Wait::Active),
        "the first of equals keeps the slot, whatever the positions"
    );
}

#[test]
fn a_job_that_has_run_under_30_s_is_looked_at_again_when_it_has_run_30() {
    let rows = [
        prioritised(1, Priority::Normal),
        waiting(2, Priority::High, 0),
    ];
    for (age, left) in [(0, 30), (12, 18), (29, 1)] {
        let running = Running {
            age: secs(age),
            ..downloading()
        };
        assert_eq!(
            with_running(&rows, &PauseState::running(), running),
            Next::Wait(Wait::Preempting(secs(left))),
            "{age} s old"
        );
    }
    let at_the_mark = Running {
        age: secs(30),
        ..downloading()
    };
    assert_eq!(
        with_running(&rows, &PauseState::running(), at_the_mark),
        Next::Suspend(Suspend::Preempted),
        "30 s is long enough"
    );
}

#[test]
fn a_job_with_60_s_or_less_left_is_not_preempted_and_is_looked_at_again_every_5_s() {
    let rows = [
        prioritised(1, Priority::Normal),
        waiting(2, Priority::High, 0),
    ];
    for left in [0, 1, 59, 60] {
        let running = Running {
            time_left: Some(secs(left)),
            ..downloading()
        };
        assert_eq!(
            with_running(&rows, &PauseState::running(), running),
            Next::Wait(Wait::Preempting(secs(5))),
            "{left} s left"
        );
    }
    let running = Running {
        time_left: Some(Duration::from_millis(60_001)),
        ..downloading()
    };
    assert_eq!(
        with_running(&rows, &PauseState::running(), running),
        Next::Suspend(Suspend::Preempted),
        "over 60 s is enough"
    );
}

#[test]
fn the_timing_is_the_one_the_world_names() {
    let rows = [
        prioritised(1, Priority::Normal),
        waiting(2, Priority::High, 0),
    ];
    let running = Running {
        age: secs(2),
        time_left: Some(secs(3)),
        ..downloading()
    };
    let quick = Preemption {
        after: secs(1),
        unless_left: secs(2),
        recheck: secs(7),
    };
    let (pause, owned) = (PauseState::running(), [content(1)]);
    let jobs = [(nzo(1), running)];
    let world = |preemption| World {
        rows: &rows,
        pause: &pause,
        engine: true,
        owned: &owned,
        running: &jobs,
        preemption,
        servers_changed: false,
    };
    assert_eq!(next(world(quick)), Next::Suspend(Suspend::Preempted));
    let strict = Preemption {
        unless_left: secs(4),
        ..quick
    };
    assert_eq!(next(world(strict)), Next::Wait(Wait::Preempting(secs(7))));
    let later = Preemption {
        after: secs(5),
        ..quick
    };
    assert_eq!(next(world(later)), Next::Wait(Wait::Preempting(secs(3))));
}

#[test]
fn a_job_past_its_first_pass_is_never_suspended_whatever_waits_or_is_paused() {
    let past = Running {
        first_pass: false,
        ..downloading()
    };
    let rows = [
        prioritised(1, Priority::Low),
        waiting(2, Priority::Force, 0),
    ];
    for pause in [PauseState::running(), user_pause()] {
        assert_eq!(
            with_running(&rows, &pause, past),
            Next::Submit(nzo(2)),
            "verifying, repairing, extracting, a recovery fetch or a publish goes on, and the \
             next job downloads beside it (M13)"
        );
    }
    let mut paused = prioritised(1, Priority::Normal);
    paused.paused = true;
    assert_eq!(
        with_running(&[paused], &PauseState::running(), past),
        Next::Wait(Wait::NothingToRun),
        "its user's pause is only committed, and the job runs on"
    );
}

#[test]
fn a_job_the_engine_is_not_known_to_run_here_is_not_suspended() {
    let mut paused = prioritised(1, Priority::Normal);
    paused.paused = true;
    let rows = [paused, waiting(2, Priority::Force, 0)];
    assert_eq!(
        pick(&rows, &PauseState::running(), true, &[content(1)]),
        Next::Wait(Wait::Active)
    );
    let mut finishing = prioritised(1, Priority::Normal);
    finishing.paused = true;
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
        with_running(
            &[finishing, waiting(2, Priority::Force, 0)],
            &user_pause(),
            downloading()
        ),
        Next::Submit(nzo(2)),
        "a job in its server step has no engine job to stop, and leaves the engine to the head"
    );
}

#[test]
fn the_users_pause_of_the_active_job_in_its_first_pass_suspends_it_at_once() {
    let mut job = prioritised(1, Priority::Normal);
    job.paused = true;
    let fresh = Running {
        age: secs(0),
        time_left: Some(secs(1)),
        ..downloading()
    };
    for others in [
        vec![],
        vec![waiting(2, Priority::Normal, 0)],
        vec![waiting(2, Priority::Low, 0), waiting(3, Priority::High, 0)],
    ] {
        let mut rows = vec![job.clone()];
        rows.extend(others);
        for pause in [PauseState::running(), user_pause(), disk_pause()] {
            assert_eq!(
                with_running(&rows, &pause, fresh),
                Next::Suspend(Suspend::Paused),
                "the timing rule is for a higher priority, not for the user"
            );
        }
    }
}

#[test]
fn a_force_job_under_the_global_pause_suspends_the_active_job_in_its_first_pass() {
    let fresh = Running {
        age: secs(0),
        time_left: Some(secs(1)),
        ..downloading()
    };
    for pause in [user_pause(), disk_pause()] {
        for priority in [Priority::Low, Priority::Normal, Priority::High] {
            let rows = [prioritised(1, priority), waiting(2, Priority::Force, 0)];
            assert_eq!(
                with_running(&rows, &pause, fresh),
                Next::Suspend(Suspend::Forced),
                "no timing rule: the job is paused in place and loses nothing"
            );
        }
    }
}

/// The engine has one job for an NZB, so a job with the NZB of the one that downloads starts only
/// once that one is suspended. One that is past its download is not suspended for it.
#[test]
fn a_job_that_outranks_the_one_that_downloads_its_own_nzb_suspends_it() {
    let same_nzb = |priority| {
        let mut row = waiting(2, priority, 0);
        if let Phase::Queued { nzb, .. } = &mut row.phase {
            nzb.content = content(1);
        }
        row
    };
    let rows = [prioritised(1, Priority::Normal), same_nzb(Priority::Force)];
    assert_eq!(
        with_running(&rows, &user_pause(), downloading()),
        Next::Suspend(Suspend::Forced)
    );
    assert_eq!(
        with_running(&rows, &PauseState::running(), downloading()),
        Next::Suspend(Suspend::Preempted)
    );
    assert_eq!(
        with_running(&rows, &user_pause(), past()),
        Next::Wait(Wait::Paused),
        "the engine still has the NZB's job"
    );
    let equal = [prioritised(1, Priority::Normal), same_nzb(Priority::Normal)];
    assert_eq!(
        with_running(&equal, &PauseState::running(), downloading()),
        Next::Wait(Wait::Active)
    );
}

#[test]
fn under_the_global_pause_only_a_force_job_takes_the_slot_and_never_from_a_force_job() {
    let fresh = Running {
        age: secs(40),
        time_left: Some(secs(500)),
        ..downloading()
    };
    let rows = [prioritised(1, Priority::Low), waiting(2, Priority::High, 0)];
    assert_eq!(
        with_running(&rows, &user_pause(), fresh),
        Next::Wait(Wait::Active),
        "a high priority is not a candidate under the pause"
    );
    let rows = [
        prioritised(1, Priority::Force),
        waiting(2, Priority::Force, 0),
    ];
    assert_eq!(
        with_running(&rows, &user_pause(), fresh),
        Next::Wait(Wait::Active),
        "a force job already runs"
    );
    let mut forced = waiting(2, Priority::Force, 0);
    forced.paused = true;
    let rows = [prioritised(1, Priority::Normal), forced];
    assert_eq!(
        with_running(&rows, &user_pause(), fresh),
        Next::Wait(Wait::Active),
        "a force job its user paused is not a candidate either"
    );
}

#[test]
fn nothing_preempts_while_a_job_is_held_for_the_servers() {
    let rows = [
        prioritised(1, Priority::Normal),
        held(3, servers_hold()),
        waiting(2, Priority::Force, 0),
    ];
    assert_eq!(
        with_running(&rows, &PauseState::running(), downloading()),
        Next::Wait(Wait::Active),
        "no other job would be delivered either"
    );
}

#[test]
fn a_job_that_downloads_blocks_a_submit_and_one_past_its_download_does_not() {
    let rows = [
        prioritised(1, Priority::Normal),
        waiting(2, Priority::Normal, 0),
    ];
    assert_eq!(
        with_running(&rows, &PauseState::running(), downloading()),
        Next::Wait(Wait::Active)
    );
    let past = Running {
        first_pass: false,
        ..downloading()
    };
    assert_eq!(
        with_running(&rows, &PauseState::running(), past),
        Next::Submit(nzo(2)),
        "the engine downloads the next job while this one post-processes (M13)"
    );
}

/// Rows in the order the store gives them: two active, the first past its download.
fn post_and_download(second_paused: bool) -> [JobRow; 3] {
    let mut downloading = prioritised(2, Priority::Normal);
    downloading.paused = second_paused;
    [
        prioritised(1, Priority::Normal),
        downloading,
        waiting(3, Priority::High, 0),
    ]
}

fn past() -> Running {
    Running {
        first_pass: false,
        holds_slot: false,
        ..downloading()
    }
}

/// Downloaded, and waiting for the engine's post gate, which another job holds.
fn waiting_to_post() -> Running {
    Running {
        waiting_to_post: true,
        ..past()
    }
}

#[test]
fn while_a_job_waits_for_the_post_gate_the_next_is_not_submitted() {
    let rows = [
        prioritised(1, Priority::Normal),
        prioritised(2, Priority::Normal),
        waiting(3, Priority::High, 0),
    ];
    let jobs = [(nzo(1), past()), (nzo(2), waiting_to_post())];
    assert_eq!(
        with_jobs(&rows, &PauseState::running(), &jobs),
        Next::Wait(Wait::PostGate),
        "one job post-processes and one waits to: a third would only wait too"
    );
    let jobs = [(nzo(1), past()), (nzo(2), past())];
    assert_eq!(
        with_jobs(&rows, &PauseState::running(), &jobs),
        Next::Submit(nzo(3)),
        "once it takes the post gate the head goes to the engine"
    );
    let rows = [
        prioritised(2, Priority::Normal),
        waiting(3, Priority::Low, 0),
    ];
    let jobs = [(nzo(2), waiting_to_post())];
    assert_eq!(
        with_jobs(&rows, &PauseState::running(), &jobs),
        Next::Wait(Wait::PostGate),
        "the bound counts the jobs that wait, whatever post-processes"
    );
}

#[test]
fn a_job_that_waits_for_the_post_gate_is_past_its_download_and_never_suspended() {
    let mut rows = [
        prioritised(1, Priority::Low),
        waiting(2, Priority::Force, 0),
    ];
    rows[0].paused = true;
    let jobs = [(nzo(1), waiting_to_post())];
    for pause in [PauseState::running(), user_pause()] {
        assert_eq!(
            with_jobs(&rows, &pause, &jobs),
            Next::Wait(Wait::PostGate),
            "{pause:?}"
        );
    }
}

/// A restart gives both active rows engine jobs, the one with the least left first, so the second
/// in queue order holds the slot and the first waits for it. The rule is about the job that
/// holds it.
#[test]
fn of_two_jobs_in_their_first_pass_the_one_with_the_slot_is_the_one_that_downloads() {
    let rows = post_and_download(true);
    let waits_for_the_slot = Running {
        holds_slot: false,
        ..downloading()
    };
    let jobs = [(nzo(1), waits_for_the_slot), (nzo(2), downloading())];
    let (pause, owned) = (PauseState::running(), [content(1), content(2)]);
    let world = World {
        rows: &rows,
        pause: &pause,
        engine: true,
        owned: &owned,
        running: &jobs,
        preemption: Preemption::default(),
        servers_changed: false,
    };
    assert_eq!(
        downloading_row(&world).map(|(row, _)| row.nzo_id.clone()),
        Some(nzo(2))
    );
    assert_eq!(
        next(world),
        Next::Suspend(Suspend::Paused),
        "the user paused the job with the slot, not the one waiting for it"
    );
    let unpaused = post_and_download(false);
    let jobs = [(nzo(1), waits_for_the_slot), (nzo(2), waits_for_the_slot)];
    assert_eq!(
        with_jobs(&unpaused, &PauseState::running(), &jobs),
        Next::Suspend(Suspend::Preempted),
        "with neither holding it, the first in queue order counts"
    );
}

#[test]
fn with_one_job_downloading_and_another_post_processing_nothing_more_is_submitted() {
    let rows = post_and_download(false);
    let jobs = [
        (nzo(1), past()),
        (
            nzo(2),
            Running {
                age: secs(5),
                ..downloading()
            },
        ),
    ];
    assert_eq!(
        with_jobs(&rows, &PauseState::running(), &jobs),
        Next::Wait(Wait::Preempting(secs(25))),
        "the higher priority waits for the job that downloads, not the one that post-processes"
    );
    let jobs = [(nzo(1), past()), (nzo(2), past())];
    assert_eq!(
        with_jobs(&rows, &PauseState::running(), &jobs),
        Next::Submit(nzo(3)),
        "neither downloads: the head goes to the engine"
    );
}

#[test]
fn of_two_active_jobs_the_one_that_downloads_is_the_one_its_users_pause_suspends() {
    let rows = post_and_download(true);
    let jobs = [(nzo(1), past()), (nzo(2), downloading())];
    let (pause, owned) = (PauseState::running(), [content(1), content(2)]);
    let world = World {
        rows: &rows,
        pause: &pause,
        engine: true,
        owned: &owned,
        running: &jobs,
        preemption: Preemption::default(),
        servers_changed: false,
    };
    assert_eq!(
        downloading_row(&world).map(|(row, _)| row.nzo_id.clone()),
        Some(nzo(2))
    );
    assert_eq!(next(world), Next::Suspend(Suspend::Paused));
    let mut first_paused = post_and_download(false);
    first_paused[0].paused = true;
    assert_eq!(
        with_jobs(&first_paused, &PauseState::running(), &jobs),
        Next::Suspend(Suspend::Preempted),
        "the pause of the job past its download is only committed; the high priority still \
         preempts the one that downloads"
    );
}

#[test]
fn an_active_row_not_followed_here_counts_as_downloading_so_nothing_is_submitted_beside_it() {
    let rows = post_and_download(false);
    let jobs = [(nzo(1), past())];
    assert_eq!(
        with_jobs(&rows, &PauseState::running(), &jobs),
        Next::Wait(Wait::Active)
    );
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
        promised: 30,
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
    let Ended::Stop(stopped) = on_ended(&error, |_| 100) else {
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
    let Ended::AskServers(stopped) = on_ended(&error, |_| 100) else {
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
        needed: None,
    };
    let Ended::Stop(stopped) = on_ended(&error, |_| 7 << 20) else {
        panic!();
    };
    assert_eq!(
        stopped.cause,
        Cause::Disk {
            needed: 7 << 20,
            path: "/work/abc".into()
        }
    );
    assert!(stopped.strike && stopped.warn);
    assert_eq!(stopped.failing.message, DISK_FULL_TEXT);
}

/// Where a job whose own directory is `work` writes.
fn places(work: impl Into<PathBuf>, copies: bool) -> Places {
    Places {
        work: work.into(),
        copies,
    }
}

/// A job that was fetched whole has all of itself to write in its output, and next to nothing to
/// fetch: a hold for what is left to fetch would end at once, and the third fail the job.
#[test]
fn a_job_that_filled_the_disk_of_its_output_needs_room_there_for_all_of_it() {
    let row = active(1);
    let output = Path::new("/data/complete/tv/Job.1/film.mkv");
    let work = Path::new("/work/abc/file.bin");
    let copied = places("/work/abc", true);
    assert_eq!(unwritten(&row, 990, &copied, output), 1_000);
    assert_eq!(unwritten(&row, 990, &copied, work), 10);
    assert_eq!(unwritten(&row, 1_001, &copied, work), 0);
}

/// `complete_dir = "/downloads"` with `work_dir = "/downloads/incomplete"`: a job of no category has
/// its work folder below the folder its output goes in. What it fetched is on that disk already.
#[test]
fn a_job_that_filled_the_disk_of_its_work_folder_needs_what_is_left_wherever_that_folder_is() {
    let row = active(1);
    let output = row.nzb().unwrap().target.output_dir.clone();
    let own = output.join("incomplete/abc");
    let work = own.join("partial/file.bin");
    let at = |copies| unwritten(&row, 990, &places(&own, copies), &work);
    assert_eq!((at(true), at(false)), (10, 10));
}

/// Links take some blocks for their names, not the size of the job.
#[test]
fn a_job_whose_output_is_made_of_links_needs_no_room_there_for_its_size() {
    let output = Path::new("/data/complete/tv/Job.1/film.mkv");
    let linked = places("/data/work/abc", false);
    assert_eq!(unwritten(&active(1), 990, &linked, output), 10);
}

/// The archives' headers say what an unpack needs, and a post may write any number in them.
#[test]
fn a_disk_hold_asks_for_what_the_engine_says_the_step_needs_as_far_as_a_row_holds_it() {
    for (said, held) in [(5 << 30, 5 << 30), (u64::MAX, i64::MAX as u64)] {
        let error = JobError::DiskFull {
            path: "/work/abc/extracted".into(),
            needed: Some(said),
        };
        let Ended::Stop(stopped) = on_ended(&error, |_| 0) else {
            panic!();
        };
        let Cause::Disk { needed, .. } = stopped.cause else {
            panic!("{:?}", stopped.cause);
        };
        assert_eq!(needed, held);
    }
}

#[test]
fn a_disk_that_is_full_with_nothing_left_to_fetch_still_needs_a_mebibyte() {
    let error = JobError::DiskFull {
        path: "/work/abc/file.bin".into(),
        needed: None,
    };
    let Ended::Stop(stopped) = on_ended(&error, |_| 0) else {
        panic!();
    };
    assert_eq!(
        stopped.cause,
        Cause::Disk {
            needed: 1 << 20,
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
    let Ended::Stop(full) = on_ended(&io(28), |_| 5 << 20) else {
        panic!();
    };
    assert_eq!(
        full.cause,
        Cause::Disk {
            needed: 5 << 20,
            path: "/work/abc".into()
        }
    );
    let Ended::Stop(busy) = on_ended(&io(5), |_| 50) else {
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
        on_ended(&error, |_| 50),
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
    assert_eq!(on_ended(&error, |_| 50), Ended::Leave);
}

#[test]
fn a_job_that_ends_suspended_writes_nothing_because_its_row_was_committed_first() {
    let error = JobError::Suspended {
        work_dir: PathBuf::from("/work/abc"),
    };
    assert_eq!(on_ended(&error, |_| 50), Ended::Suspended);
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
            on_ended(&error, |_| 10),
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

#[test]
fn a_server_change_suspends_the_job_in_its_first_download_and_nothing_else() {
    let rows = [
        prioritised(1, Priority::Normal),
        row(2, Priority::Normal, 1, QueueState::Waiting),
    ];
    let owned: Vec<JobId> = rows[..1]
        .iter()
        .filter_map(|row| row.nzb().map(|nzb| nzb.content))
        .collect();
    let running = [(rows[0].nzo_id.clone(), downloading())];
    let world = |changed, running: &[(NzoId, Running)]| {
        next(World {
            rows: &rows,
            pause: &PauseState::running(),
            engine: true,
            owned: &owned,
            running,
            preemption: Preemption::default(),
            servers_changed: changed,
        })
    };
    assert_eq!(
        world(true, &running),
        Next::Suspend(Suspend::ServersChanged),
        "submitted again, with the servers the settings name now"
    );
    assert_eq!(world(false, &running), Next::Wait(Wait::Active));
    let past = [(
        rows[0].nzo_id.clone(),
        Running {
            first_pass: false,
            ..downloading()
        },
    )];
    assert_eq!(
        world(true, &past),
        Next::Submit(rows[1].nzo_id.clone()),
        "past its first download it keeps the slice hashes it made, and the next job starts"
    );
}
