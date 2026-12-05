//! RFC 822 dates and the civil calendar, in UTC and by hand.
//!
//! Newznab dates are RFC 822 (`Sat, 14 Mar 2015 17:10:42 +0000`). A time is a count of seconds
//! since 1970-01-01T00:00:00Z. The calendar is the proleptic Gregorian one, converted with
//! Howard Hinnant's `days_from_civil` and `civil_from_days`.

const SECONDS_PER_DAY: i64 = 86_400;

/// Far enough in both directions to hold every year an `i32` can name, and no further, so the
/// arithmetic below cannot overflow.
const MAX_DAYS: i64 = 760_000_000_000;

const DAY_NAMES: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTH_NAMES: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// The first second [`format_rfc822`] writes without clamping: 0000-01-01T00:00:00Z.
const FIRST_WRITABLE: i64 = days_from_civil(0, 1, 1) * SECONDS_PER_DAY;

/// The last one: 9999-12-31T23:59:59Z.
const LAST_WRITABLE: i64 = days_from_civil(9999, 12, 31) * SECONDS_PER_DAY + SECONDS_PER_DAY - 1;

/// Days from 1970-01-01 to the given date. `month` is 1 to 12 and `day` 1 to 31; nothing is
/// checked, so 31 February gives the day after 28 or 29 February.
pub const fn days_from_civil(year: i32, month: u32, day: u32) -> i64 {
    let year = year as i64 - if month <= 2 { 1 } else { 0 };
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let month_from_march = (month as i64 + 9) % 12;
    let day_of_year = (153 * month_from_march + 2) / 5 + day as i64 - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// The year, month (1 to 12) and day (1 to 31) of a day count from 1970-01-01. A count beyond
/// about 2 billion years either way is clamped.
pub const fn civil_from_days(days: i64) -> (i32, u32, u32) {
    let days = if days > MAX_DAYS {
        MAX_DAYS
    } else if days < -MAX_DAYS {
        -MAX_DAYS
    } else {
        days
    };
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_from_march = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * month_from_march + 2) / 5 + 1) as u32;
    let month = if month_from_march < 10 {
        month_from_march + 3
    } else {
        month_from_march - 9
    } as u32;
    let year = year_of_era + era * 400 + if month <= 2 { 1 } else { 0 };
    (year as i32, month, day)
}

/// The day of the week of a day count from 1970-01-01, with 0 for Sunday.
pub const fn weekday(days: i64) -> u32 {
    (days + 4).rem_euclid(7) as u32
}

/// Days in a month of a year, 28 to 31.
const fn days_in_month(year: i32, month: u32) -> u32 {
    match month {
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Writes a time as RFC 822 in UTC with the zone as `+0000`, which is what Prowlarr writes and
/// every Newznab client reads. A time outside the years 0000 to 9999 is clamped to the nearest
/// end, since RFC 822 has four digits for the year.
pub fn format_rfc822(unix: i64) -> String {
    let unix = unix.clamp(FIRST_WRITABLE, LAST_WRITABLE);
    let days = unix.div_euclid(SECONDS_PER_DAY);
    let seconds = unix.rem_euclid(SECONDS_PER_DAY);
    let (year, month, day) = civil_from_days(days);
    let name_of = |names: &[&'static str], index: usize| names.get(index).copied().unwrap_or("");
    format!(
        "{}, {day:02} {} {year:04} {:02}:{:02}:{:02} +0000",
        name_of(&DAY_NAMES, weekday(days) as usize),
        name_of(&MONTH_NAMES, month as usize - 1),
        seconds / 3600,
        seconds % 3600 / 60,
        seconds % 60,
    )
}

/// Reads an RFC 822 date into a time, or `None` when it is not one.
///
/// It is as forgiving as indexers need: the day name is optional and not checked, the month is
/// matched by its first three letters, a year has two, three or four digits (RFC 2822 reads
/// 00 to 49 as 2000 to 2049 and 50 to 99 as 1950 to 1999), the seconds are optional, the zone is
/// optional (UTC then), and what follows the zone is ignored. A zone is `+hhmm`, `-hhmm`, `+hh:mm`,
/// `GMT`, `UT`, `UTC`, `Z` or one of the US names `EST`, `EDT`, `CST`, `CDT`, `MST`, `MDT`,
/// `PST` and `PDT`. The date has to exist: 30 February is refused.
pub fn parse_rfc822(text: &str) -> Option<i64> {
    let mut parts = text.split_ascii_whitespace();
    let mut day = parts.next()?;
    if day.starts_with(|c: char| c.is_ascii_alphabetic()) {
        day = parts.next()?;
    }
    let day = number(day, 1..=2)?;
    let month = month_of(parts.next()?)?;
    let year = year_of(parts.next()?)?;
    let (hour, minute, second) = time_of(parts.next()?)?;
    let offset = parts.next().map_or(Some(0), zone_of)?;
    if day == 0 || day > days_in_month(year, month) {
        return None;
    }
    let days = days_from_civil(year, month, day);
    Some(days * SECONDS_PER_DAY + i64::from(hour * 3600 + minute * 60 + second) - offset)
}

/// A run of ASCII digits of an allowed length.
fn number(text: &str, digits: std::ops::RangeInclusive<usize>) -> Option<u32> {
    if !digits.contains(&text.len()) || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

fn month_of(text: &str) -> Option<u32> {
    let name = text.get(..3)?;
    let rest = text.get(3..)?;
    if !rest.bytes().all(|b| b.is_ascii_alphabetic()) {
        return None;
    }
    let month = MONTH_NAMES
        .iter()
        .position(|candidate| candidate.eq_ignore_ascii_case(name))?;
    u32::try_from(month + 1).ok()
}

fn year_of(text: &str) -> Option<i32> {
    let year = i32::try_from(number(text, 2..=4)?).ok()?;
    Some(match text.len() {
        2 if year < 50 => 2000 + year,
        2 => 1900 + year,
        3 => 1900 + year,
        _ => year,
    })
}

fn time_of(text: &str) -> Option<(u32, u32, u32)> {
    let mut fields = text.split(':');
    let hour = number(fields.next()?, 1..=2)?;
    let minute = number(fields.next()?, 2..=2)?;
    let second = fields.next().map_or(Some(0), |s| number(s, 2..=2))?;
    (fields.next().is_none() && hour < 24 && minute < 60 && second < 60)
        .then_some((hour, minute, second))
}

/// The zone as seconds east of UTC.
fn zone_of(text: &str) -> Option<i64> {
    let (sign, digits) = match text.as_bytes().first()? {
        b'+' => (1, text.get(1..)?),
        b'-' => (-1, text.get(1..)?),
        _ => return named_zone(text),
    };
    let (hours, minutes) = match digits.split_once(':') {
        Some(pair) => pair,
        None => (digits.get(..2)?, digits.get(2..)?),
    };
    let hours = number(hours, 2..=2)?;
    let minutes = number(minutes, 2..=2)?;
    (hours < 24 && minutes < 60).then(|| sign * i64::from(hours * 3600 + minutes * 60))
}

fn named_zone(text: &str) -> Option<i64> {
    let hours = match text.to_ascii_uppercase().as_str() {
        "GMT" | "UT" | "UTC" | "Z" => 0,
        "EST" => -5,
        "EDT" => -4,
        "CST" => -6,
        "CDT" => -5,
        "MST" => -7,
        "MDT" => -6,
        "PST" => -8,
        "PDT" => -7,
        _ => return None,
    };
    Some(hours * 3600)
}
