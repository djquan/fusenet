use super::*;

fn at(seconds: i64) -> Timestamp {
    Timestamp::from_secs(seconds)
}

#[test]
fn a_skipped_cutoff_fires_when_the_clock_jumps_and_a_repeated_cutoff_fires_only_once() {
    let zone = Zone::read("America/Los_Angeles");
    // 2026-03-08. At 10:00 UTC the clock jumps from 01:59 to 03:00.
    let spring = 1_772_964_000;
    for (seconds, cutoff) in [
        (spring - 1, spring - 86_400 + 1800),
        (spring, spring),
        (spring + 1800, spring),
        (spring + 86_400 - 1800, spring + 86_400 - 1800),
    ] {
        let today = zone.today(at(seconds)).unwrap();
        assert_eq!(today.latest(150), at(cutoff), "02:30 at {seconds}");
    }

    // 2026-11-01. The first 01:30 is at 08:30 UTC.
    let first = 1_793_521_800;
    for (seconds, cutoff) in [
        (first - 1, first - 86_400),
        (first, first),
        (first + 1800, first),
        (first + 3600, first),
        (first + 86_400, first),
        (first + 90_000, first + 90_000),
    ] {
        let today = zone.today(at(seconds)).unwrap();
        assert_eq!(today.latest(90), at(cutoff), "01:30 at {seconds}");
    }
}

#[test]
fn the_local_clock_handles_half_hour_jumps_and_future_rules_in_both_hemispheres() {
    let island = Zone::read("Australia/Lord_Howe");
    let jump = 1_791_041_400;
    assert_eq!(island.today(at(jump - 1)).unwrap().minute, 119);
    let now = island.today(at(jump)).unwrap();
    assert_eq!(now.minute, 150);
    assert_eq!(now.latest(135), at(jump));

    // January and July 2050, 10:00 UTC. These dates usually need the TZif footer.
    for (name, january, july) in [
        ("America/Los_Angeles", 120, 180),
        ("Pacific/Chatham", 1425, 1365),
        ("Asia/Kathmandu", 945, 945),
        ("Europe/Dublin", 600, 660),
    ] {
        let zone = Zone::read(name);
        for (instant, minute) in [(2_524_644_000, january), (2_540_282_400, july)] {
            let day = zone.today(at(instant)).unwrap();
            assert_eq!(day.minute, minute, "{name} at {instant}");
            assert_eq!(day.latest(minute), at(instant));
        }
    }
}

#[test]
fn a_truncated_or_oversized_table_never_becomes_a_schedule() {
    let file = std::fs::read("/usr/share/zoneinfo/America/Los_Angeles").unwrap();
    assert!(Table::parse(&file).is_some());
    for length in 0..file.len() {
        assert!(Table::parse(&file[..length]).is_none(), "{length}");
    }
    for start in (20..44).step_by(4) {
        let mut bad = file.clone();
        bad[start..start + 4].fill(255);
        assert!(Table::parse(&bad).is_none());
    }
    assert!(Zone::read("Europe/Unknown").today(at(0)).is_none());
}
