//! Calendar dates and RFC 3339 times, held to known instants and to a day-by-day walk.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use fusenet_tv::{AirDate, parse_rfc3339};

fn date(year: u16, month: u8, day: u8) -> AirDate {
    AirDate::new(year, month, day).unwrap()
}

#[test]
fn a_date_that_exists_is_made() {
    for (y, m, d) in [
        (2024, 1, 15),
        (2024, 2, 29),
        (2000, 2, 29),
        (1, 1, 1),
        (9999, 12, 31),
        (2023, 4, 30),
        (2023, 12, 31),
    ] {
        let made = AirDate::new(y, m, d).unwrap();
        assert_eq!((made.year(), made.month(), made.day()), (y, m, d));
    }
}

#[test]
fn a_date_that_does_not_exist_is_not_made() {
    for (y, m, d) in [
        (2023, 2, 29),
        (1900, 2, 29),
        (2100, 2, 29),
        (2024, 2, 30),
        (2024, 4, 31),
        (2024, 6, 31),
        (2024, 13, 1),
        (2024, 0, 1),
        (2024, 1, 0),
        (2024, 1, 32),
        (0, 1, 1),
        (10_000, 1, 1),
        (2024, 255, 255),
    ] {
        assert_eq!(AirDate::new(y, m, d), None, "{y}-{m}-{d}");
    }
}

#[test]
fn iso_dates_are_read_when_they_are_exactly_year_month_day() {
    assert_eq!(AirDate::parse_iso("2005-03-24"), Some(date(2005, 3, 24)));
    assert_eq!(AirDate::parse_iso("2024-02-29"), Some(date(2024, 2, 29)));
    assert_eq!(AirDate::parse_iso("0001-01-01"), Some(date(1, 1, 1)));
    for bad in [
        "",
        "2005-3-24",
        "2005-03-4",
        "05-03-24",
        "2005/03/24",
        "2005.03.24",
        "20050324",
        "2005-03-24 ",
        " 2005-03-24",
        "2005-03-24T00:00:00Z",
        "2005-03-244",
        "2005-13-01",
        "2005-02-29",
        "0000-01-01",
        "+005-03-24",
        "2005-03-2x",
        "２００５-03-24",
    ] {
        assert_eq!(AirDate::parse_iso(bad), None, "{bad:?}");
    }
}

#[test]
fn a_date_is_the_unix_second_its_day_starts_at_in_utc() {
    for (d, unix) in [
        (date(1970, 1, 1), 0),
        (date(1969, 12, 31), -86_400),
        (date(2000, 2, 29), 951_782_400),
        (date(2005, 3, 26), 1_111_795_200),
        (date(2024, 1, 15), 1_705_276_800),
        (date(1, 1, 1), -62_135_596_800),
        (date(9999, 12, 31), 253_402_214_400),
    ] {
        assert_eq!(d.unix(), unix, "{d:?}");
    }
}

#[test]
fn every_day_from_year_one_to_year_9999_is_one_day_after_the_one_before() {
    let mut expected = date(1, 1, 1).unix();
    let (mut year, mut month, mut day) = (1u16, 1u8, 1u8);
    loop {
        let d = date(year, month, day);
        assert_eq!(d.unix(), expected, "{year}-{month}-{day}");
        let leap =
            (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400);
        let length = match month {
            2 if leap => 29,
            2 => 28,
            4 | 6 | 9 | 11 => 30,
            _ => 31,
        };
        if day < length {
            day += 1;
        } else if month < 12 {
            month += 1;
            day = 1;
        } else if year < 9999 {
            year += 1;
            month = 1;
            day = 1;
        } else {
            break;
        }
        expected += 86_400;
    }
    assert_eq!(expected, date(9999, 12, 31).unix());
}

#[test]
fn rfc3339_times_are_read_with_their_offset() {
    for (text, unix) in [
        ("1970-01-01T00:00:00Z", 0),
        ("1970-01-01T00:00:00+00:00", 0),
        ("2005-03-26T19:35:00+00:00", 1_111_865_700),
        ("2012-09-23T21:00:00-05:00", 1_348_452_000),
        ("2016-01-01T21:00:00+00:00", 1_451_682_000),
        ("2024-06-01T04:30:15+05:30", 1_717_196_415),
        ("2024-02-29T23:59:59Z", 1_709_251_199),
        ("9999-12-31T23:59:59Z", 253_402_300_799),
        ("0001-01-01T00:00:00+14:00", -62_135_647_200),
        ("2024-02-29t23:59:59z", 1_709_251_199),
        ("2024-02-29 23:59:59Z", 1_709_251_199),
        ("2024-02-29T23:59:59.123Z", 1_709_251_199),
        ("2024-02-29T23:59:59.123456789-00:00", 1_709_251_199),
        ("2023-12-31T23:59:60Z", 1_704_067_200),
    ] {
        assert_eq!(parse_rfc3339(text), Some(unix), "{text}");
    }
}

#[test]
fn a_time_with_the_wrong_shape_is_not_read() {
    for bad in [
        "",
        "2005-03-26",
        "2005-03-26T",
        "2005-03-26T19:35",
        "2005-03-26T19:35:00",
        "2005-03-26T19:35:00+00",
        "2005-03-26T19:35:00+0000",
        "2005-03-26T19:35:00 +00:00",
        "2005-03-26T19:35:00+00:00 ",
        "2005-03-26T19:35:00Zjunk",
        "2005-03-26T19:35:00.Z",
        "2005-03-26T24:00:00Z",
        "2005-03-26T23:60:00Z",
        "2005-03-26T23:59:61Z",
        "2005-03-26T23:59:59+24:00",
        "2005-03-26T23:59:59+00:60",
        "2005-02-30T00:00:00Z",
        "2005-13-01T00:00:00Z",
        "0000-01-01T00:00:00Z",
        "2005-03-26T1:35:00Z",
        "2005-3-26T19:35:00Z",
        "2005-03-26T19:35:00+0:00",
        "2005-03-26T19:35:00*00:00",
        "２００５-03-26T19:35:00Z",
    ] {
        assert_eq!(parse_rfc3339(bad), None, "{bad:?}");
    }
}

#[test]
fn a_time_at_midnight_utc_is_its_date() {
    for (y, m, d) in [(1970, 1, 1), (2000, 2, 29), (2024, 12, 31), (1999, 12, 31)] {
        let text = format!("{y:04}-{m:02}-{d:02}T00:00:00Z");
        assert_eq!(parse_rfc3339(&text), Some(date(y, m, d).unix()), "{text}");
    }
}

#[test]
fn text_that_is_not_ascii_or_is_very_long_does_not_panic() {
    let long = "9".repeat(100_000);
    for text in [
        "2024-01-15T00:00:00\u{1F600}",
        "\u{1F600}\u{1F600}\u{1F600}\u{1F600}\u{1F600}",
        "2024-01-15T00:00:00+\u{e9}:00",
        long.as_str(),
    ] {
        assert_eq!(parse_rfc3339(text), None);
        assert_eq!(AirDate::parse_iso(text), None);
    }
}

#[test]
fn a_day_is_written_as_it_is_read_and_found_again_from_any_moment_of_it() {
    let mut day = AirDate::new(1, 1, 1).unwrap();
    let last = AirDate::new(9999, 12, 31).unwrap();
    let mut walked = 0;
    while day != last {
        assert_eq!(AirDate::parse_iso(&day.to_string()), Some(day));
        assert_eq!(AirDate::of_unix(day.unix()), Some(day));
        assert_eq!(AirDate::of_unix(day.unix() + 86_399), Some(day));
        let next = day.plus_days(1).unwrap();
        assert_eq!(next.unix(), day.unix() + 86_400);
        assert_eq!(next.plus_days(-1), Some(day));
        day = next;
        walked += 1;
    }
    assert_eq!(walked, 3_652_058);
    assert_eq!(last.plus_days(1), None);
    assert_eq!(AirDate::of_unix(i64::MAX), None);
    assert_eq!(AirDate::of_unix(i64::MIN), None);
    assert_eq!(last.plus_days(i64::MAX), None);
}
