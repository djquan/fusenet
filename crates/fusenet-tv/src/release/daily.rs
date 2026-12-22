//! The names of daily shows: a day, in the orders and with the separators that groups write one.

use super::{
    Found, Numbering, Scan, dated, is_part_word, number, numbered_by_season, skip_separators,
    word_starts,
};
use crate::AirDate;

const MONTHS: [&str; 12] = [
    "january",
    "february",
    "march",
    "april",
    "may",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
];

/// The words of a release that holds something about an episode, and not the episode.
const PIECES: [&[u8]; 8] = [
    b"highlights",
    b"preview",
    b"promo",
    b"trailer",
    b"clip",
    b"clips",
    b"aftershow",
    b"webisode",
];

/// The numbering of a daily show's name, and the day beside it when it has a season and an episode
/// too. `None` when it has neither, or cannot be one episode's.
pub(super) fn find(b: &[u8]) -> Option<(Found, Option<Numbering>)> {
    let season = match numbered_by_season(b) {
        Scan::Miss => None,
        Scan::Reject => return None,
        Scan::Found(found) => Some(found),
    };
    let day = day_of(b)?;
    match (season, day) {
        (season, None) => season.map(|found| (found, None)),
        (None, Some(day)) => Some((day, None)),
        (Some(season), Some(day)) => {
            if !matches!(season.numbering, Numbering::Episodes { .. }) {
                return None;
            }
            let start = season.start.min(day.start);
            let end = season.end.min(day.end);
            let both = Found {
                start,
                end,
                numbering: season.numbering,
            };
            Some((both, Some(day.numbering)))
        }
    }
}

/// The one day the name has. `Some(None)` when it has none, `None` when it has two, when its day
/// can be read as two, or when it is a part of a day's episode.
fn day_of(b: &[u8]) -> Option<Option<Found>> {
    let mut found: Option<(usize, usize, AirDate)> = None;
    let mut from = 0;
    for i in word_starts(b) {
        if i < from {
            continue;
        }
        let Some((days, end)) = day_at(b, i) else {
            continue;
        };
        let day = days?;
        if found.is_some_and(|(_, _, other)| other != day) || goes_on(b, end) {
            return None;
        }
        found.get_or_insert((i, end, day));
        from = end;
    }
    let Some((start, end, day)) = found else {
        return Some(None);
    };
    if is_piece(b, end) {
        return None;
    }
    Some(Some(Found {
        start,
        end,
        numbering: Numbering::Daily(day),
    }))
}

/// The day written at `i` and where it ends. The day is `None` when `05.04.2024` may be one of two.
fn day_at(b: &[u8], i: usize) -> Option<(Option<AirDate>, usize)> {
    if let Scan::Found(Found {
        end,
        numbering: Numbering::Daily(day),
        ..
    }) = dated(b, i)
    {
        return Some((Some(day), end));
    }
    let (day, end) = compact(b, i)
        .or_else(|| year_first(b, i))
        .or_else(|| year_last(b, i))
        .or_else(|| month_named(b, i))?;
    (!b.get(end).is_some_and(u8::is_ascii_alphanumeric)).then_some((day, end))
}

type Read = (Option<AirDate>, usize);

fn year(value: u16) -> Option<u16> {
    (1900..=2099).contains(&value).then_some(value)
}

fn date(year: u16, month: u16, day: u16) -> Option<AirDate> {
    AirDate::new(year, u8::try_from(month).ok()?, u8::try_from(day).ok()?)
}

/// `20240115`.
fn compact(b: &[u8], i: usize) -> Option<Read> {
    let digits = b.get(i..i + 8)?;
    if !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let (y, _) = number(&digits[..4], 0, 4)?;
    let (m, _) = number(&digits[4..6], 0, 2)?;
    let (d, _) = number(&digits[6..], 0, 2)?;
    Some((Some(date(year(y)?, m, d)?), i + 8))
}

/// The two separators of a date, which are the same: `2024.1.5`.
fn joined(b: &[u8], first: usize, second: usize) -> bool {
    let separator = b.get(first);
    separator == b.get(second) && separator.is_some_and(|c| matches!(c, b'.' | b'-' | b'_' | b' '))
}

/// `2024.1.5`: a year first, then the month and the day as everyone who puts the year first writes
/// them.
fn year_first(b: &[u8], i: usize) -> Option<Read> {
    let (y, first) = number(b, i, 4)?;
    let (m, second) = number(b, first + 1, 2)?;
    let (d, end) = number(b, second + 1, 2)?;
    if !joined(b, first, second) {
        return None;
    }
    Some((Some(date(year(y)?, m, d)?), end))
}

/// `15.01.2024` and `01.15.2024`. `05.04.2024` is April or May.
fn year_last(b: &[u8], i: usize) -> Option<Read> {
    let (one, first) = number(b, i, 2)?;
    let (two, second) = number(b, first + 1, 2)?;
    let (y, end) = number(b, second + 1, 4)?;
    if !joined(b, first, second) {
        return None;
    }
    let y = year(y)?;
    match (date(y, two, one), date(y, one, two)) {
        (Some(a), Some(b)) if a != b => Some((None, end)),
        (a, b) => Some((Some(a.or(b)?), end)),
    }
}

/// `15 Jan 2024`, `15th January 2024`, `January 15, 2024`, `2024 Jan 15`.
fn month_named(b: &[u8], i: usize) -> Option<Read> {
    let next = |at: usize| {
        let at = if b.get(at) == Some(&b',') { at + 1 } else { at };
        skip_separators(b, at)
    };
    if let Some((m, end)) = month(b, i) {
        let (d, end) = day_number(b, next(end))?;
        let (y, end) = number(b, next(end), 4)?;
        return Some((Some(date(year(y)?, m, d)?), end));
    }
    if let Some((d, end)) = day_number(b, i) {
        let (m, end) = month(b, next(end))?;
        let (y, end) = number(b, next(end), 4)?;
        return Some((Some(date(year(y)?, m, d)?), end));
    }
    let (y, end) = number(b, i, 4)?;
    let (m, end) = month(b, next(end))?;
    let (d, end) = day_number(b, next(end))?;
    Some((Some(date(year(y)?, m, d)?), end))
}

/// The month whose name, whole or its first three letters, is the word at `at`.
fn month(b: &[u8], at: usize) -> Option<(u16, usize)> {
    let rest = b.get(at..)?;
    let len = rest
        .iter()
        .take_while(|c| c.is_ascii_alphanumeric())
        .count();
    let word = &rest[..len];
    let is =
        |name: &&str| word == name.as_bytes() || (len == 3 && name.as_bytes().starts_with(word));
    let at_month = MONTHS
        .iter()
        .position(is)
        .or_else(|| (word == b"sept").then_some(8))?;
    Some((u16::try_from(at_month + 1).ok()?, at + len))
}

/// `15` and `15th`.
fn day_number(b: &[u8], at: usize) -> Option<(u16, usize)> {
    let (day, mut end) = number(b, at, 2)?;
    if [&b"st"[..], b"nd", b"rd", b"th"]
        .iter()
        .any(|suffix| b[end..].starts_with(suffix))
    {
        end += 2;
    }
    (!b.get(end).is_some_and(u8::is_ascii_alphanumeric)).then_some((day, end))
}

/// Whether a short number follows the day: a range of days, a part, or an hour.
fn goes_on(b: &[u8], end: usize) -> bool {
    let at = skip_separators(b, end);
    number(b, at, 2).is_some_and(|(_, after)| !b.get(after).is_some_and(u8::is_ascii_alphanumeric))
}

/// Whether what follows the day says the release is a part of an episode, or something about it.
fn is_piece(b: &[u8], end: usize) -> bool {
    let words = || {
        word_starts(b)
            .filter(move |&i| i >= end && b[i].is_ascii_alphanumeric())
            .map(|i| {
                let len = b[i..]
                    .iter()
                    .take_while(|c| c.is_ascii_alphanumeric())
                    .count();
                (i, i + len)
            })
    };
    let first = words().next();
    if first.is_some_and(|(i, _)| is_part_word(b, i)) {
        return true;
    }
    words().any(|(i, after)| {
        let word = &b[i..after];
        let counted = |label: &[u8]| {
            word.strip_prefix(label).is_some_and(|rest| {
                let at = if rest.is_empty() {
                    skip_separators(b, after)
                } else {
                    i + label.len()
                };
                b.get(at).is_some_and(u8::is_ascii_digit)
            })
        };
        PIECES.contains(&word)
            || [&b"part"[..], b"pt", b"hour", b"half"]
                .into_iter()
                .any(counted)
            || (Some((i, after)) == first
                && (counted(b"e") || counted(b"ep") || counted(b"episode")))
    })
}
