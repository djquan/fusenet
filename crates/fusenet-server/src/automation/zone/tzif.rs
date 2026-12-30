//! TZif v2 and later, as installed by tzdata. Only UTC offsets matter here.
//! The 64-bit block has explicit transitions. Regular changes after the last
//! transition come from the POSIX month/week/weekday rules in the footer.

use fusenet_newznab::{civil_from_days, days_from_civil, weekday};

use super::DAY;

#[derive(Default, Debug, PartialEq, Eq)]
pub(super) struct Table {
    initial: i64,
    changes: Vec<(i64, i64)>,
    season: Option<Season>,
}

impl Table {
    pub fn parse(mut bytes: &[u8]) -> Option<Self> {
        block(&mut bytes, 4)?;
        let (times, kinds, records) = block(&mut bytes, 8)?;
        let offset = |index: u8| {
            let start = usize::from(index) * 6;
            let seconds = i32::from_be_bytes(records.get(start..start + 4)?.try_into().ok()?);
            let seconds = i64::from(seconds);
            (seconds.abs() < DAY).then_some(seconds)
        };
        let mut changes = Vec::with_capacity(kinds.len());
        for (time, kind) in times.as_chunks::<8>().0.iter().zip(kinds) {
            let at = i64::from_be_bytes(*time);
            if changes.last().is_some_and(|&(prev, _)| prev >= at) {
                return None;
            }
            changes.push((at, offset(*kind)?));
        }
        let tail = std::str::from_utf8(bytes)
            .ok()?
            .strip_prefix('\n')?
            .strip_suffix('\n')?;
        let season = if tail.contains(',') {
            Some(Season::parse(tail)?)
        } else {
            None
        };
        Some(Self {
            initial: offset(0)?,
            changes,
            season,
        })
    }

    pub fn offset(&self, utc: i64) -> i64 {
        self.span(utc).0
    }

    /// Walk the possible intervals in UTC order. The first occurrence wins
    /// when the clock goes back. A gap ends at the start of the next interval.
    pub fn first_at(&self, local: i64) -> i64 {
        let mut start = local.saturating_sub(DAY);
        loop {
            let (offset, end) = self.span(start);
            let candidate = local.saturating_sub(offset).max(start);
            if candidate < end || end == i64::MAX {
                return candidate;
            }
            start = end;
        }
    }

    /// UTC offset and the instant it expires.
    fn span(&self, utc: i64) -> (i64, i64) {
        let next = self.changes.partition_point(|&(at, _)| at <= utc);
        if next == self.changes.len()
            && let Some(season) = &self.season
        {
            return season.span(utc);
        }
        let offset = self.changes[..next]
            .last()
            .map_or(self.initial, |&(_, offset)| offset);
        let end = self.changes.get(next).map_or(i64::MAX, |&(at, _)| at);
        (offset, end)
    }
}

type Block<'a> = (&'a [u8], &'a [u8], &'a [u8]);

fn block<'a>(bytes: &mut &'a [u8], width: usize) -> Option<Block<'a>> {
    let header = bytes.split_off(..44)?;
    if &header[..4] != b"TZif" || !matches!(header[4], b'2'..=b'4') {
        return None;
    }
    let count = |start| {
        let n = u32::from_be_bytes(header.get(start..start + 4)?.try_into().ok()?);
        (n <= 65_536).then_some(n as usize)
    };
    let transitions = count(32)?;
    let types = count(36)?;
    if !(1..=256).contains(&types) || count(28)? != 0 {
        return None;
    }
    let times = bytes.split_off(..transitions * width)?;
    let indices = bytes.split_off(..transitions)?;
    let records = bytes.split_off(..types * 6)?;
    bytes.split_off(..count(40)? + count(20)? + count(24)?)?;
    Some((times, indices, records))
}

#[derive(Debug, PartialEq, Eq)]
struct Season {
    standard: i64,
    summer: i64,
    start: Rule,
    end: Rule,
}

impl Season {
    fn parse(text: &str) -> Option<Self> {
        let (names, dates) = text.split_once(',')?;
        let (first, last) = dates.split_once(',')?;
        let offsets = after_name(names)?;
        let split = offsets.find(|c: char| c == '<' || c.is_ascii_alphabetic())?;
        // POSIX offsets are added to local time to obtain UTC.
        let standard = -seconds(&offsets[..split])?;
        let summer = match after_name(&offsets[split..])? {
            "" => standard + 3600,
            offset => -seconds(offset)?,
        };
        if standard.abs() >= DAY || summer.abs() >= DAY {
            return None;
        }
        Some(Self {
            standard,
            summer,
            start: Rule::parse(first)?,
            end: Rule::parse(last)?,
        })
    }

    fn span(&self, utc: i64) -> (i64, i64) {
        let year = civil_from_days(utc.div_euclid(DAY)).0.clamp(1, 9998);
        let start = self.start.next(utc, year, self.standard);
        let end = self.end.next(utc, year, self.summer);
        if start < end {
            (self.standard, start)
        } else {
            (self.summer, end)
        }
    }
}

fn after_name(text: &str) -> Option<&str> {
    if let Some(rest) = text.strip_prefix('<') {
        return Some(rest.split_once('>')?.1);
    }
    let rest = text.trim_start_matches(|c: char| c.is_ascii_alphabetic());
    (text.len() - rest.len() >= 3).then_some(rest)
}

fn seconds(text: &str) -> Option<i64> {
    let mut parts = text.strip_prefix(['-', '+']).unwrap_or(text).split(':');
    let hours = parts.next()?.parse::<u8>().ok()?;
    let minutes = parts.next().unwrap_or("0").parse::<u8>().ok()?;
    let seconds = parts.next().unwrap_or("0").parse::<u8>().ok()?;
    if hours > 167 || minutes >= 60 || seconds >= 60 || parts.next().is_some() {
        return None;
    }
    let total = i64::from(hours) * 3600 + i64::from(minutes) * 60 + i64::from(seconds);
    Some(if text.starts_with('-') { -total } else { total })
}

#[derive(Debug, PartialEq, Eq)]
struct Rule {
    month: u32,
    week: u32,
    weekday: u32,
    time: i64,
}

impl Rule {
    fn parse(text: &str) -> Option<Self> {
        let (date, clock) = text.split_once('/').unwrap_or((text, "2"));
        let mut parts = date.strip_prefix('M')?.split('.');
        let month = parts.next()?.parse().ok()?;
        let week = parts.next()?.parse().ok()?;
        let weekday = parts.next()?.parse().ok()?;
        if !(1..=12).contains(&month)
            || !(1..=5).contains(&week)
            || weekday > 6
            || parts.next().is_some()
        {
            return None;
        }
        Some(Self {
            month,
            week,
            weekday,
            time: seconds(clock)?,
        })
    }

    fn next(&self, utc: i64, year: i32, offset: i64) -> i64 {
        // A transition can be outside its named day, even across New Year.
        for year in year - 1..=year + 2 {
            let first = days_from_civil(year, self.month, 1);
            let mut date =
                first + i64::from((self.weekday + 7 - weekday(first)) % 7 + 7 * (self.week - 1));
            if self.week == 5 && civil_from_days(date).1 != self.month {
                date -= 7;
            }
            let at = date * DAY + self.time - offset;
            if at > utc {
                return at;
            }
        }
        i64::MAX
    }
}
