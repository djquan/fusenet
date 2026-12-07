//! The two ways the SABnzbd API reorders the queue as a whole, as pure functions of the jobs it
//! lists: `queue` `sort` (`NzbQueue.sort_queue`) and `switch` (`NzbQueue.switch`) of 4.5.4.
//! `tests/job_edit.rs` runs them through the store, and `fusenet-cli/tests/serve_job_edit.rs`
//! through the binary.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use fusenet::JobId;
use fusenet_server::domain::order::{Direction, SortKey, SwitchTo, sort, switch};
use fusenet_server::domain::{
    CategoryName, Fetched, JobRow, NzoId, Phase, Pp, Priority, QueueState, Source, Target,
    Timestamp,
};

fn nzo(n: u32) -> NzoId {
    NzoId::parse(&format!("SABnzbd_nzo_{n:08}")).unwrap()
}

/// The job `n`, which is at position `n` of the queue.
fn job(n: u32, name: &str, priority: Priority, bytes_total: u64, bytes_done: u64) -> JobRow {
    JobRow {
        nzo_id: nzo(n),
        name: name.into(),
        category: CategoryName::new("tv").unwrap(),
        priority,
        paused: false,
        position: i64::from(n),
        pp: Pp::UnpackDelete,
        script: None,
        passwords: Vec::new(),
        source: Source::Upload {
            file_name: format!("{name}.nzb"),
        },
        release: None,
        bytes_total,
        bytes_done,
        files_total: 1,
        strikes: 0,
        added: Timestamp::from_secs(1_800_000_000),
        first_submit: None,
        archived: false,
        phase: Phase::Queued {
            nzb: Fetched {
                content: JobId::from_nzb_bytes(format!("nzb {n}").as_bytes()),
                target: Target {
                    output_dir: "/data/complete/tv".into(),
                    folder: name.into(),
                },
            },
            state: QueueState::Waiting,
        },
        label: None,
    }
}

fn named(names: &[&str]) -> Vec<JobRow> {
    (1..)
        .zip(names)
        .map(|(n, name)| job(n, name, Priority::Normal, 1_000, 0))
        .collect()
}

/// The numbers of the jobs, in the order given.
fn numbers(order: &[(NzoId, Priority)]) -> Vec<u32> {
    order
        .iter()
        .map(|(id, _)| {
            id.as_str()
                .trim_start_matches("SABnzbd_nzo_")
                .parse()
                .unwrap()
        })
        .collect()
}

fn sorted(rows: &[JobRow], key: SortKey, direction: Direction) -> Vec<u32> {
    numbers(&sort(rows, key, direction))
}

#[test]
fn the_keys_and_directions_are_read_as_sabnzbd_reads_them() {
    for (text, key) in [
        ("name", SortKey::Name),
        ("NAME", SortKey::Name),
        ("size", SortKey::Size),
        ("Size", SortKey::Size),
        ("bytes", SortKey::Size),
        ("avg_age", SortKey::AvgAge),
        ("AVG_AGE", SortKey::AvgAge),
        ("remaining", SortKey::Remaining),
    ] {
        assert_eq!(SortKey::parse(text), Some(key), "{text}");
    }
    for text in ["", "names", " name", "age", "priority", "cat"] {
        assert_eq!(SortKey::parse(text), None, "{text:?}");
    }
    for text in ["desc", "DESC", "Desc"] {
        assert_eq!(Direction::parse(text), Direction::Descending, "{text}");
    }
    for text in ["asc", "", "descending", "d", " desc", "up"] {
        assert_eq!(Direction::parse(text), Direction::Ascending, "{text:?}");
    }
}

#[test]
fn names_sort_without_regard_to_case_and_descending_is_the_reverse() {
    let rows = named(&["banana", "Apple", "cherry", "apple2"]);
    assert_eq!(
        sorted(&rows, SortKey::Name, Direction::Ascending),
        [2, 4, 1, 3]
    );
    assert_eq!(
        sorted(&rows, SortKey::Name, Direction::Descending),
        [3, 1, 4, 2]
    );
}

#[test]
fn jobs_that_tie_keep_the_order_they_had_in_both_directions() {
    let rows = named(&["same", "Same", "alpha", "SAME", "zulu"]);
    assert_eq!(
        sorted(&rows, SortKey::Name, Direction::Ascending),
        [3, 1, 2, 4, 5]
    );
    assert_eq!(
        sorted(&rows, SortKey::Name, Direction::Descending),
        [5, 1, 2, 4, 3],
        "Python's reverse sort keeps equal keys in their order, so 1, 2 and 4 stay"
    );
}

#[test]
fn sizes_sort_by_the_bytes_of_the_nzb() {
    let rows: Vec<JobRow> = [300, 100, 200, 100]
        .iter()
        .zip(1..)
        .map(|(size, n)| job(n, "job", Priority::Normal, *size, 0))
        .collect();
    assert_eq!(
        sorted(&rows, SortKey::Size, Direction::Ascending),
        [2, 4, 3, 1]
    );
    assert_eq!(
        sorted(&rows, SortKey::Size, Direction::Descending),
        [1, 3, 2, 4]
    );
}

#[test]
fn remaining_sorts_by_the_share_of_the_bytes_that_is_left_and_a_job_of_no_bytes_has_all() {
    let rows = vec![
        job(1, "a", Priority::Normal, 1_000, 900),
        job(2, "b", Priority::Normal, 100, 0),
        job(3, "c", Priority::Normal, 0, 0),
        job(4, "d", Priority::Normal, 400, 100),
        job(5, "e", Priority::Normal, 500, 500),
        job(6, "f", Priority::Normal, 100, 9_000),
    ];
    assert_eq!(
        sorted(&rows, SortKey::Remaining, Direction::Ascending),
        [5, 6, 1, 4, 2, 3],
        "nothing left first (more done than the size counts as all done), then 0.1, 0.75, and two jobs with all left, in their order"
    );
    assert_eq!(
        sorted(&rows, SortKey::Remaining, Direction::Descending),
        [2, 3, 4, 1, 5, 6]
    );
}

#[test]
fn the_age_of_the_posts_is_not_kept_so_it_leaves_the_order_as_it_is() {
    let rows = named(&["c", "a", "b"]);
    for direction in [Direction::Ascending, Direction::Descending] {
        assert_eq!(sorted(&rows, SortKey::AvgAge, direction), [1, 2, 3]);
    }
}

#[test]
fn a_sort_keeps_the_priorities_in_their_order_and_sorts_within_each() {
    let rows = vec![
        job(1, "zeta", Priority::Force, 1, 0),
        job(2, "beta", Priority::Force, 1, 0),
        job(3, "omega", Priority::High, 1, 0),
        job(4, "delta", Priority::Normal, 1, 0),
        job(5, "alpha", Priority::Normal, 1, 0),
        job(6, "gamma", Priority::Low, 1, 0),
        job(7, "able", Priority::Low, 1, 0),
    ];
    let order = sort(&rows, SortKey::Name, Direction::Ascending);
    assert_eq!(numbers(&order), [2, 1, 3, 5, 4, 7, 6]);
    assert_eq!(
        order
            .iter()
            .map(|(_, priority)| *priority)
            .collect::<Vec<_>>(),
        [
            Priority::Force,
            Priority::Force,
            Priority::High,
            Priority::Normal,
            Priority::Normal,
            Priority::Low,
            Priority::Low
        ],
        "a sort changes no job's priority"
    );
    assert_eq!(
        sorted(&rows, SortKey::Name, Direction::Descending),
        [1, 2, 3, 4, 5, 6, 7]
    );
}

#[test]
fn sorting_no_job_is_no_order() {
    assert!(sort(&[], SortKey::Name, Direction::Ascending).is_empty());
}

fn mixed() -> Vec<JobRow> {
    vec![
        job(1, "force.a", Priority::Force, 1, 0),
        job(2, "force.b", Priority::Force, 1, 0),
        job(3, "high", Priority::High, 1, 0),
        job(4, "normal.a", Priority::Normal, 1, 0),
        job(5, "normal.b", Priority::Normal, 1, 0),
        job(6, "low", Priority::Low, 1, 0),
    ]
}

fn moved(rows: &[JobRow], n: u32, to: &SwitchTo) -> (Vec<u32>, usize, Priority) {
    let done = switch(rows, &nzo(n), to).expect("a switch");
    (numbers(&done.order), done.position, done.priority)
}

#[test]
fn a_job_takes_the_place_of_the_job_it_is_switched_to_and_the_priority_of_that_place() {
    let rows = mixed();
    assert_eq!(
        moved(&rows, 5, &SwitchTo::Job(nzo(4))),
        (vec![1, 2, 3, 5, 4, 6], 3, Priority::Normal),
        "up one place in its own priority"
    );
    assert_eq!(
        moved(&rows, 4, &SwitchTo::Job(nzo(5))),
        (vec![1, 2, 3, 5, 4, 6], 4, Priority::Normal),
        "down: it goes after the job it is switched to"
    );
    assert_eq!(
        moved(&rows, 5, &SwitchTo::Job(nzo(1))),
        (vec![5, 1, 2, 3, 4, 6], 0, Priority::Force),
        "to the front, and it is a Force job there"
    );
    assert_eq!(
        moved(&rows, 1, &SwitchTo::Job(nzo(6))),
        (vec![2, 3, 4, 5, 6, 1], 5, Priority::Low),
        "to the back, and it is a Low job there"
    );
}

#[test]
fn the_job_that_is_switched_is_the_only_one_that_changes_priority() {
    let done = switch(&mixed(), &nzo(5), &SwitchTo::Job(nzo(1))).unwrap();
    assert_eq!(numbers(&done.order), [5, 1, 2, 3, 4, 6]);
    assert_eq!(
        done.order
            .iter()
            .map(|(_, priority)| *priority)
            .collect::<Vec<_>>(),
        [
            Priority::Force,
            Priority::Force,
            Priority::Force,
            Priority::High,
            Priority::Normal,
            Priority::Low
        ]
    );
}

#[test]
fn an_index_is_a_place_in_the_queue_as_the_recorded_switch_to_index_has_it() {
    let rows = mixed();
    assert_eq!(
        moved(&rows, 4, &SwitchTo::Index(0)),
        (vec![4, 1, 2, 3, 5, 6], 0, Priority::Force),
        "fixtures/sabnzbd-api/switch_to_index: position 0, priority 2"
    );
    assert_eq!(
        moved(&rows, 1, &SwitchTo::Index(5)),
        (vec![2, 3, 4, 5, 6, 1], 5, Priority::Low)
    );
    assert_eq!(
        moved(&rows, 6, &SwitchTo::Index(2)),
        (vec![1, 2, 6, 3, 4, 5], 2, Priority::High)
    );
}

#[test]
fn a_switch_that_has_no_place_to_go_changes_nothing() {
    let rows = mixed();
    for to in [
        SwitchTo::Index(6),
        SwitchTo::Index(-1),
        SwitchTo::Index(-6),
        SwitchTo::Index(i64::MAX),
        SwitchTo::Index(i64::MIN),
        SwitchTo::Job(nzo(99)),
        SwitchTo::Job(nzo(4)),
        SwitchTo::Index(3),
    ] {
        assert_eq!(
            switch(&rows, &nzo(4), &to),
            None,
            "{to:?}: past the queue, before its start, or the job itself"
        );
    }
    assert_eq!(switch(&rows, &nzo(99), &SwitchTo::Job(nzo(1))), None);
    assert_eq!(switch(&rows, &nzo(99), &SwitchTo::Index(0)), None);
    assert_eq!(switch(&[], &nzo(1), &SwitchTo::Index(0)), None);
}

#[test]
fn whatever_job_goes_wherever_the_queue_stays_in_priority_order_and_only_that_job_moves() {
    let rows = mixed();
    for moving in 1..=6 {
        let to_each = (1..=6)
            .map(|n| SwitchTo::Job(nzo(n)))
            .chain((-6..6).map(SwitchTo::Index));
        for to in to_each {
            let Some(done) = switch(&rows, &nzo(moving), &to) else {
                continue;
            };
            let context = format!("job {moving} to {to:?}");
            let mut seen = numbers(&done.order);
            assert_eq!(done.order[done.position].0, nzo(moving), "{context}");
            assert_eq!(done.order[done.position].1, done.priority, "{context}");
            assert!(
                done.order.windows(2).all(|pair| pair[0].1 >= pair[1].1),
                "{context}: {:?}",
                done.order
            );
            seen.retain(|n| *n != moving);
            let others: Vec<u32> = (1..=6).filter(|n| *n != moving).collect();
            assert_eq!(seen, others, "{context}: the others keep their order");
            for (id, priority) in &done.order {
                let had = rows.iter().find(|row| row.nzo_id == *id).unwrap().priority;
                if *id != nzo(moving) {
                    assert_eq!(*priority, had, "{context}");
                }
            }
        }
    }
}
