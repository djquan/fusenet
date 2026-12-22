use std::fmt;

const SECONDS_PER_DAY: i64 = 86_400;

/// A calendar date, in the proleptic Gregorian calendar, with no time of day or zone. The year
/// is 1 to 9999.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AirDate {
    year: u16,
    month: u8,
    day: u8,
}

impl AirDate {
    /// The date, or `None` when the year is not 1 to 9999 or the month or the day does not exist
    /// in that year.
    pub fn new(year: u16, month: u8, day: u8) -> Option<AirDate> {
        if !(1..=9999).contains(&year) || !(1..=days_in_month(year, month)?).contains(&day) {
            return None;
        }
        Some(AirDate { year, month, day })
    }

    /// Reads `YYYY-MM-DD`, exactly.
    pub fn parse_iso(text: &str) -> Option<AirDate> {
        AirDate::parse_iso_bytes(text.as_bytes())
    }

    fn parse_iso_bytes(b: &[u8]) -> Option<AirDate> {
        if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
            return None;
        }
        let year = digits(b, 0, 4)?;
        AirDate::new(
            u16::try_from(year).ok()?,
            u8::try_from(digits(b, 5, 2)?).ok()?,
            u8::try_from(digits(b, 8, 2)?).ok()?,
        )
    }

    /// The date `days` after this one, or before it when `days` is negative. `None` past the years 1
    /// to 9999.
    pub fn plus_days(self, days: i64) -> Option<AirDate> {
        AirDate::of_unix(
            self.unix()
                .checked_add(days.checked_mul(SECONDS_PER_DAY)?)?,
        )
    }

    /// The day in UTC that holds the moment `secs`, in unix seconds. `None` outside the years 1 to
    /// 9999.
    pub fn of_unix(secs: i64) -> Option<AirDate> {
        // Howard Hinnant's `civil_from_days`.
        let days = secs.div_euclid(SECONDS_PER_DAY) + 719_468;
        let era = days.div_euclid(146_097);
        let of_era = days.rem_euclid(146_097);
        let year_of_era = (of_era - of_era / 1_460 + of_era / 36_524 - of_era / 146_096) / 365;
        let of_year = of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
        let shifted = (5 * of_year + 2) / 153;
        let day = of_year - (153 * shifted + 2) / 5 + 1;
        let month = if shifted < 10 {
            shifted + 3
        } else {
            shifted - 9
        };
        let year = year_of_era + era * 400 + i64::from(month <= 2);
        AirDate::new(
            u16::try_from(year).ok()?,
            u8::try_from(month).ok()?,
            u8::try_from(day).ok()?,
        )
    }

    /// The year.
    pub fn year(self) -> u16 {
        self.year
    }

    /// The month, 1 to 12.
    pub fn month(self) -> u8 {
        self.month
    }

    /// The day of the month, 1 to 31.
    pub fn day(self) -> u8 {
        self.day
    }

    /// Unix seconds of the start of this date in UTC.
    pub fn unix(self) -> i64 {
        days_from_civil(
            i64::from(self.year),
            i64::from(self.month),
            i64::from(self.day),
        ) * SECONDS_PER_DAY
    }
}

impl fmt::Display for AirDate {
    /// `YYYY-MM-DD`, which [`AirDate::parse_iso`] reads.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

/// Reads an RFC 3339 time, such as `2005-03-26T19:35:00+00:00`, into unix seconds. The offset
/// is required; a fraction of a second is read and dropped, and the `T` may be `t` or a space.
pub fn parse_rfc3339(text: &str) -> Option<i64> {
    let b = text.as_bytes();
    let date = AirDate::parse_iso_bytes(b.get(..10)?)?;
    if !matches!(b.get(10)?, b'T' | b't' | b' ') || *b.get(13)? != b':' || *b.get(16)? != b':' {
        return None;
    }
    let hour = digits(b, 11, 2)?;
    let minute = digits(b, 14, 2)?;
    let second = digits(b, 17, 2)?;
    let mut at = 19;
    if b.get(at) == Some(&b'.') {
        at += 1;
        let start = at;
        while b.get(at).is_some_and(u8::is_ascii_digit) {
            at += 1;
        }
        if at == start {
            return None;
        }
    }
    let offset = match b.get(at)? {
        b'Z' | b'z' => {
            at += 1;
            0
        }
        sign @ (b'+' | b'-') => {
            if *b.get(at + 3)? != b':' {
                return None;
            }
            let hours = digits(b, at + 1, 2)?;
            let minutes = digits(b, at + 4, 2)?;
            if hours > 23 || minutes > 59 {
                return None;
            }
            at += 6;
            let seconds = hours * 3600 + minutes * 60;
            if *sign == b'-' { -seconds } else { seconds }
        }
        _ => return None,
    };
    if at != b.len() || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    Some(date.unix() + hour * 3600 + minute * 60 + second - offset)
}

/// The number written by `count` ASCII digits at `start`.
fn digits(b: &[u8], start: usize, count: usize) -> Option<i64> {
    let mut value = 0;
    for byte in b.get(start..start + count)? {
        if !byte.is_ascii_digit() {
            return None;
        }
        value = value * 10 + i64::from(byte - b'0');
    }
    Some(value)
}

fn days_in_month(year: u16, month: u8) -> Option<u8> {
    let leap = (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400);
    Some(match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return None,
    })
}

/// Days from 1970-01-01 to the date (Howard Hinnant's `days_from_civil`).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let day_of_year = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}
