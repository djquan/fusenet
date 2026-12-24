//! RFC 822 dates and the civil calendar, held to the answers of known dates and to each other.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use fusenet_newznab::{civil_from_days, days_from_civil, format_rfc822, parse_rfc822, weekday};

#[test]
fn known_instants_have_the_dates_a_calendar_gives() {
    for (unix, text) in [
        (0, "Thu, 01 Jan 1970 00:00:00 +0000"),
        (1_426_353_042, "Sat, 14 Mar 2015 17:10:42 +0000"),
        (951_782_400, "Tue, 29 Feb 2000 00:00:00 +0000"),
        (1_234_567_890, "Fri, 13 Feb 2009 23:31:30 +0000"),
        (1_700_000_000, "Tue, 14 Nov 2023 22:13:20 +0000"),
        (253_402_300_799, "Fri, 31 Dec 9999 23:59:59 +0000"),
        (-1, "Wed, 31 Dec 1969 23:59:59 +0000"),
        (-62_167_219_200, "Sat, 01 Jan 0000 00:00:00 +0000"),
    ] {
        assert_eq!(format_rfc822(unix), text);
        assert_eq!(parse_rfc822(text), Some(unix), "{text}");
    }
}

#[test]
fn the_calendar_agrees_with_known_days() {
    for (days, ymd) in [
        (0, (1970, 1, 1)),
        (-1, (1969, 12, 31)),
        (11_016, (2000, 2, 29)),
        (11_017, (2000, 3, 1)),
        (-25_508, (1900, 3, 1)),
        (-25_509, (1900, 2, 28)),
        (2_932_896, (9999, 12, 31)),
        (-719_528, (0, 1, 1)),
        (19_675, (2023, 11, 14)),
    ] {
        assert_eq!(civil_from_days(days), ymd, "{days}");
        assert_eq!(days_from_civil(ymd.0, ymd.1, ymd.2), days, "{ymd:?}");
    }
}

#[test]
fn every_day_from_year_0_to_year_9999_round_trips_and_steps_by_one() {
    let first = days_from_civil(0, 1, 1);
    let last = days_from_civil(9999, 12, 31);
    let mut previous = civil_from_days(first - 1);
    for days in first..=last {
        let (year, month, day) = civil_from_days(days);
        assert_eq!(days_from_civil(year, month, day), days);
        let next_day = (year, month, day) > previous;
        assert!(
            next_day,
            "{days}: {previous:?} then {:?}",
            (year, month, day)
        );
        previous = (year, month, day);
    }
}

#[test]
fn the_weekday_counts_from_sunday_on_the_right_days() {
    assert_eq!(weekday(0), 4, "1970-01-01 was a Thursday");
    assert_eq!(weekday(days_from_civil(2015, 3, 14)), 6, "a Saturday");
    assert_eq!(weekday(days_from_civil(2000, 1, 2)), 0, "a Sunday");
    assert_eq!(weekday(-1), 3, "1969-12-31 was a Wednesday");
}

#[test]
fn a_time_written_and_read_back_is_the_same_time() {
    let mut unix: i64 = -62_167_219_200;
    while unix <= 253_402_300_799 {
        assert_eq!(parse_rfc822(&format_rfc822(unix)), Some(unix));
        unix += 86_399 * 7 + 13;
    }
}

#[test]
fn a_time_outside_years_0_to_9999_is_written_at_the_nearest_end() {
    assert_eq!(format_rfc822(i64::MAX), "Fri, 31 Dec 9999 23:59:59 +0000");
    assert_eq!(
        format_rfc822(253_402_300_800),
        "Fri, 31 Dec 9999 23:59:59 +0000"
    );
    assert_eq!(format_rfc822(i64::MIN), "Sat, 01 Jan 0000 00:00:00 +0000");
    assert_eq!(
        format_rfc822(-62_167_219_201),
        "Sat, 01 Jan 0000 00:00:00 +0000"
    );
}

#[test]
fn the_calendar_keeps_every_year_it_can_represent() {
    for (year, month, day) in [(i32::MIN, 1, 1), (i32::MAX, 12, 31)] {
        assert_eq!(
            civil_from_days(days_from_civil(year, month, day)),
            (year, month, day)
        );
    }
    assert_eq!(civil_from_days(i64::MIN), (i32::MIN, 1, 1));
    assert_eq!(civil_from_days(i64::MAX), (i32::MAX, 12, 31));
}

#[test]
fn the_weekday_repeats_even_at_the_ends_of_the_day_count() {
    assert_eq!(weekday(i64::MAX), weekday(i64::MAX - 7));
    assert_eq!(weekday(i64::MIN), weekday(i64::MIN + 7));
}

#[test]
fn the_calendar_clamps_a_day_count_that_would_overflow() {
    for days in [i64::MIN, i64::MAX, i64::MAX - 1, 1 << 60, -(1 << 60)] {
        let (_, month, day) = civil_from_days(days);
        assert!(
            (1..=12).contains(&month) && (1..=31).contains(&day),
            "{days}"
        );
    }
}

#[test]
fn every_zone_names_the_same_instant_as_its_local_time_says() {
    let utc = 1_426_353_042;
    for text in [
        "Sat, 14 Mar 2015 17:10:42 +0000",
        "Sat, 14 Mar 2015 17:10:42 -0000",
        "Sat, 14 Mar 2015 17:10:42 GMT",
        "Sat, 14 Mar 2015 17:10:42 UT",
        "Sat, 14 Mar 2015 17:10:42 UTC",
        "Sat, 14 Mar 2015 17:10:42 Z",
        "Sat, 14 Mar 2015 17:10:42 gmt",
        "Sat, 14 Mar 2015 13:10:42 -0400",
        "Sat, 14 Mar 2015 13:10:42 EDT",
        "Sat, 14 Mar 2015 12:10:42 EST",
        "Sat, 14 Mar 2015 12:10:42 CDT",
        "Sat, 14 Mar 2015 11:10:42 CST",
        "Sat, 14 Mar 2015 11:10:42 MDT",
        "Sat, 14 Mar 2015 10:10:42 MST",
        "Sat, 14 Mar 2015 10:10:42 PDT",
        "Sat, 14 Mar 2015 09:10:42 PST",
        "Sat, 14 Mar 2015 22:40:42 +0530",
        "Sat, 14 Mar 2015 22:40:42 +05:30",
        "Sat, 14 Mar 2015 07:10:42 -10:00",
        "Sun, 15 Mar 2015 07:10:42 +1400",
        "Sat, 14 Mar 2015 17:10:42 +0000",
    ] {
        assert_eq!(parse_rfc822(text), Some(utc), "{text}");
    }
}

#[test]
fn a_zone_moves_the_local_time_to_utc() {
    let local = parse_rfc822("Sat, 14 Mar 2015 17:10:42 +0000").unwrap();
    assert_eq!(
        parse_rfc822("Sat, 14 Mar 2015 17:10:42 -0400"),
        Some(local + 4 * 3600)
    );
    assert_eq!(
        parse_rfc822("Sat, 14 Mar 2015 17:10:42 +0100"),
        Some(local - 3600)
    );
    assert_eq!(
        parse_rfc822("Sat, 14 Mar 2015 17:10:42 EST"),
        Some(local + 5 * 3600)
    );
    assert_eq!(
        parse_rfc822("Sat, 14 Mar 2015 17:10:42 +0530"),
        Some(local - 19_800)
    );
}

#[test]
fn the_forms_indexers_write_are_read() {
    let want = Some(1_426_349_400);
    for text in [
        "Sat, 14 Mar 2015 16:10 +0000",
        "14 Mar 2015 16:10:00 +0000",
        "Sat 14 Mar 2015 16:10:00 +0000",
        "sat, 14 mar 2015 16:10:00 +0000",
        "SAT, 14 MAR 2015 16:10:00 +0000",
        "Sat, 14 March 2015 16:10:00 +0000",
        "Sat, 14 Mar 15 16:10:00 +0000",
        "Sat, 14 Mar 115 16:10:00 +0000",
        "Sat, 14 Mar 2015 16:10:00",
        "  Sat,   14  Mar  2015   16:10:00   +0000  ",
        "Sat, 14 Mar 2015 16:10:00 +0000 (UTC)",
        "Sat, 14 Mar 2015 9:10:00 -0700",
    ] {
        assert_eq!(parse_rfc822(text), want, "{text}");
    }
}

#[test]
fn two_digit_years_are_read_as_rfc_2822_says() {
    assert_eq!(parse_rfc822("01 Jan 00 00:00 +0000"), Some(946_684_800));
    assert_eq!(parse_rfc822("01 Jan 49 00:00 +0000"), Some(2_493_072_000));
    assert_eq!(parse_rfc822("01 Jan 50 00:00 +0000"), Some(-631_152_000));
    assert_eq!(parse_rfc822("01 Jan 99 00:00 +0000"), Some(915_148_800));
}

#[test]
fn what_is_not_a_date_is_none() {
    for text in [
        "",
        " ",
        "yesterday",
        "Sat,",
        "Sat, 14",
        "Sat, 14 Mar",
        "Sat, 14 Mar 2015",
        "Sat, 14 Mar 2015 17",
        "Sat, 14 Mar 2015 17:10:42:01 +0000",
        "Sat, 32 Mar 2015 17:10:42 +0000",
        "Sat, 00 Mar 2015 17:10:42 +0000",
        "Sat, 30 Feb 2015 17:10:42 +0000",
        "Sat, 29 Feb 2015 17:10:42 +0000",
        "Sat, 29 Feb 1900 17:10:42 +0000",
        "Sat, 14 Mxr 2015 17:10:42 +0000",
        "Sat, 14 Ma 2015 17:10:42 +0000",
        "Sat, 14 Mar2 2015 17:10:42 +0000",
        "Sat, 14 Mar 20155 17:10:42 +0000",
        "Sat, 14 Mar 2 17:10:42 +0000",
        "Sat, 14 Mar 2015 24:00:00 +0000",
        "Sat, 14 Mar 2015 17:60:00 +0000",
        "Sat, 14 Mar 2015 17:10:60 +0000",
        "Sat, 14 Mar 2015 17:1:00 +0000",
        "Sat, 14 Mar 2015 17:10:42 +2400",
        "Sat, 14 Mar 2015 17:10:42 +0060",
        "Sat, 14 Mar 2015 17:10:42 +00",
        "Sat, 14 Mar 2015 17:10:42 +0:00",
        "Sat, 14 Mar 2015 17:10:42 XYZ",
        "Sat, 14 Mar 2015 -17:10:42 +0000",
        "2015-03-14T17:10:42Z",
        "1426353042",
        "Sat, ١٤ Mar 2015 17:10:42 +0000",
        "Sat, 14 Mär 2015 17:10:42 +0000",
    ] {
        assert_eq!(parse_rfc822(text), None, "{text:?}");
    }
}

#[test]
fn leap_days_exist_only_in_leap_years() {
    assert!(parse_rfc822("29 Feb 2000 00:00 +0000").is_some());
    assert!(parse_rfc822("29 Feb 2024 00:00 +0000").is_some());
    assert!(parse_rfc822("29 Feb 1900 00:00 +0000").is_none());
    assert!(parse_rfc822("29 Feb 2100 00:00 +0000").is_none());
    assert!(parse_rfc822("29 Feb 2023 00:00 +0000").is_none());
}
