//! Reading a release name.

mod absolute;
mod daily;

use crate::{AirDate, Quality, Resolution, Scheme, Source};

/// The longest title [`parse`] reads, in bytes.
pub const MAX_TITLE_BYTES: usize = 1024;

/// The most episodes one release may name.
pub const MAX_EPISODES: usize = 50;

/// What a scene or P2P release name says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    /// The words before the numbering, as written.
    pub show: String,
    /// Which episodes the release holds.
    pub numbering: Numbering,
    /// The picture size and source.
    pub quality: Quality,
    /// 1, 2 for `PROPER` and `REPACK`, 3 for `REAL.PROPER`. An anime's `05v2` has the number of
    /// its version, up to 9.
    pub revision: u8,
    /// The second numbering of a name that has two: the day of `S29E48.2024.01.15`, the absolute
    /// number of `S02E05 (29)`. The two have to name the same episodes. Always `None` for a show
    /// numbered by seasons.
    pub also: Option<Numbering>,
}

/// Which episodes a release holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Numbering {
    /// `S01E02`, `S01E02E03`, `S01E02-E04`, `1x02`, `S01.E02`.
    Episodes {
        /// The season.
        season: u16,
        /// The episodes, in the order the name gives them.
        episodes: Vec<u16>,
    },
    /// `S01`, `Season 1`, `S01.COMPLETE`. Not `S01.Vol.1`, `S01.Part.1`, `S01.Extras` or any
    /// other part of a season.
    Season {
        /// The season.
        season: u16,
    },
    /// `2024.01.15`, `2024-01-15`: the day the episode aired where it airs.
    Daily(AirDate),
    /// `Show - 05`, `Show - 01-12`: the numbers of the episodes counted over the seasons.
    Absolute(Vec<u16>),
    /// `Show S2 - 05`, `Show S2 - 29`: a season, and numbers that count in it or over the seasons.
    InSeason {
        /// The season.
        season: u16,
        /// The numbers, in order.
        numbers: Vec<u16>,
    },
}

/// Reads a release name or a file name of a show that is numbered by `scheme`.
///
/// For [`Scheme::Seasons`] it is [`parse`], and says neither [`Numbering::Absolute`] nor
/// [`Numbering::InSeason`]. For the others:
///
/// - A **daily** show's name has a day: `2024.01.15` with any separator, `2024.1.5`, `20240115`,
///   `15.01.2024`, `01.15.2024`, `15 Jan 2024`, `January 15, 2024`, or `S29E48`, or both
///   ([`Release::also`]). `None` for a day that can be read as two (`05.04.2024`), for more than
///   one day, for a number after the day, and for a part of an episode or something about it.
/// - An **anime**'s name has a number: after ` - `, in brackets of its own, after `E`, `EP`,
///   `Episode` or `#`, or bare with two digits or more and nothing but what the file is after it.
///   `01-12` and `01~12` are ranges, `v2` is a revision, and a season beside it (`S2 - 05`,
///   `2nd Season - 05`) is [`Numbering::InSeason`]. `None` for a decimal (`13.5`), an OVA, a
///   special or a film, a year, and a name with two numbers that may both be the episode's.
///
/// What cannot be read one way is not read: a release that is missed can be found by hand, and one
/// that is taken for another episode is filed as it.
pub fn parse_as(title: &str, scheme: Scheme) -> Option<Release> {
    if scheme == Scheme::Seasons {
        return parse(title);
    }
    if title.len() > MAX_TITLE_BYTES {
        return None;
    }
    let lower = title.to_ascii_lowercase();
    if scheme == Scheme::Daily {
        let (found, also) = daily::find(lower.as_bytes())?;
        let words = words_of(&lower[found.end..]);
        return Some(Release {
            show: show_before(&title[..found.start]),
            numbering: found.numbering,
            quality: quality_of(&words),
            revision: revision_of(&words),
            also,
        });
    }
    let read = absolute::find(lower.as_bytes())?;
    let before = &title[..read.start];
    let mut show = show_before(before);
    if show.is_empty()
        && let Some(inside) = absolute::bracketed_show(before)
    {
        show = inside.to_owned();
    }
    let tags = &lower[..absolute::skip_groups(lower.as_bytes()).min(read.start)];
    let words: Vec<&str> = (words_of(&lower[read.end..]).into_iter())
        .chain(words_of(tags))
        .map(absolute::plain_word)
        .collect();
    Some(Release {
        show,
        numbering: read.numbering,
        quality: quality_of(&words),
        revision: revision_of(&words).max(read.version),
        also: read.also,
    })
}

/// Tags after the numbering, without the release group.
pub(crate) fn labels(name: &str) -> Option<&str> {
    if name.len() > MAX_TITLE_BYTES {
        return None;
    }
    let lower = name.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let end = find_numbering(bytes)
        .map(|found| found.end)
        .or_else(|| daily::find(bytes).map(|(found, _)| found.end))
        .or_else(|| absolute::find(bytes).map(|found| found.end))?;
    Some(without_group_tag(name.get(end..)?))
}

/// The trailing group used to aggregate local download results. Unlike an
/// explicit user-authored group rule, this requires an unambiguous name.
pub fn group(title: &str) -> Option<&str> {
    let (before, suffix) = split_group(title.trim())?;
    ((2..=24).contains(&suffix.len())
        && before.bytes().any(|b| b.is_ascii_digit())
        && suffix.is_ascii()
        && !crate::preferences::is_language(suffix))
    .then_some(suffix)
}

/// A final language code can be a group name. Exclude it from both
/// language scoring and history. Keep compound format tags such as E-AC-3.
pub(crate) fn without_group_tag(labels: &str) -> &str {
    split_group(labels).map_or(labels, |(before, _)| before)
}

fn split_group(name: &str) -> Option<(&str, &str)> {
    let (before, suffix) = name.rsplit_once('-')?;
    if !suffix.chars().any(char::is_alphabetic)
        || !suffix.chars().all(|c| c.is_alphanumeric() || c == '_')
        || crate::preferences::is_format(suffix)
    {
        return None;
    }
    const OTHER_TAGS: &[&str] = &[
        "dl", "rip", "hd", "web", "remux", "bluray", "ac3", "dd", "proper", "repack", "480p",
        "576p", "720p", "1080p", "2160p",
    ];
    (!OTHER_TAGS
        .iter()
        .any(|tag| tag.eq_ignore_ascii_case(suffix)))
    .then_some((before, suffix))
}

fn words_of(lower: &str) -> Vec<&str> {
    lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect()
}

/// Reads a release name or a file name of a show that is numbered by seasons.
///
/// The numbering is the first of these that the name holds, in this order: `S01E02` with its
/// lists and ranges, and `S01` for a season pack; then `Season 1` and `Season 1 Episode 2`, so
/// a show called `The Four Seasons` keeps its name; then `1x02`; then a date such as
/// `2024.01.15`. A `Season 3` just before an `S03` names the same season twice, and the
/// numbering starts at it. The picture and the revision are read from the words after the
/// numbering, so a show called `The Proper Show` has revision 1. The show is the text before
/// it, with a leading `[Group]` and the separators at either end taken off, and is empty for a
/// file named `S01E02.mkv`.
///
/// A season number is a pack of the whole season unless the word after it is `Vol`, `Volume`,
/// `Part`, `Pt`, `Disc`, `Disk`, `Extras`, `Bonus`, `Special`, `Specials` or `Featurettes`, with
/// or without a number, which is a part of a season. When it is `Episode`, `Ep` or `E` and a
/// number, as in `S01.EP01`, the name is that episode.
///
/// `None` when the name has no numbering; is longer than [`MAX_TITLE_BYTES`]; names more than
/// [`MAX_EPISODES`] episodes; names a range that runs backwards or into another season; is a
/// pack of several seasons, which is no one season's pack; is a part of a season; or numbers
/// an episode after a season by a label and then a list or a range of more, which cannot be
/// read as one release's episodes.
pub fn parse(title: &str) -> Option<Release> {
    if title.len() > MAX_TITLE_BYTES {
        return None;
    }
    let lower = title.to_ascii_lowercase();
    let found = find_numbering(lower.as_bytes())?;
    let words = words_of(&lower[found.end..]);
    Some(Release {
        show: show_before(&title[..found.start]),
        numbering: found.numbering,
        quality: quality_of(&words),
        revision: revision_of(&words),
        also: None,
    })
}

struct Found {
    start: usize,
    end: usize,
    numbering: Numbering,
}

enum Scan {
    /// Not numbering here; look further.
    Miss,
    /// Numbering that cannot be one release's; the name is not read.
    Reject,
    Found(Found),
}

/// The first numbering of the strongest kind the name has. `S01E02` and `S01` come before
/// `Season 1`, which comes before `1x02`, which comes before a date, so `Show.24x7.S01E01` is
/// season 1, `The.Four.Seasons.2025.S01E01` is not a pack of seasons, and a show called `9-1-1`
/// is not a date.
fn find_numbering(b: &[u8]) -> Option<Found> {
    let found = match numbered_by_season(b) {
        Scan::Miss => first(b, dated),
        found => found,
    };
    match found {
        Scan::Found(found) => Some(found),
        Scan::Miss | Scan::Reject => None,
    }
}

/// The first numbering of the strongest kind that names a season.
fn numbered_by_season(b: &[u8]) -> Scan {
    for matcher in [season_marked, season_word, cross_marked] {
        match first(b, matcher) {
            Scan::Miss => {}
            Scan::Reject => return Scan::Reject,
            Scan::Found(found) => return Scan::Found(with_season_word(b, found)),
        }
    }
    Scan::Miss
}

/// What `matcher` says at the first word where it says anything.
fn first(b: &[u8], matcher: fn(&[u8], usize) -> Scan) -> Scan {
    (word_starts(b).map(|start| matcher(b, start)))
        .find(|scan| !matches!(scan, Scan::Miss))
        .unwrap_or(Scan::Miss)
}

fn word_starts(b: &[u8]) -> impl Iterator<Item = usize> {
    (0..b.len()).filter(|&i| i == 0 || !b[i - 1].is_ascii_alphanumeric())
}

/// The numbering, begun at a `Season 3` just before it that names its season again, as in
/// `Show Season 3 S03` and `Show - Season 2 - S02E05`, so the show is the words before both.
fn with_season_word(b: &[u8], found: Found) -> Found {
    let season = match found.numbering {
        Numbering::Episodes { season, .. } | Numbering::Season { season } => season,
        _ => return found,
    };
    let repeated = word_starts(b).take_while(|&i| i < found.start).find(|&i| {
        match season_word(b, i) {
            Scan::Found(Found {
                end,
                numbering:
                    Numbering::Season { season: word } | Numbering::Episodes { season: word, .. },
                ..
            }) => word == season && !b[end..found.start].iter().any(u8::is_ascii_alphanumeric),
            _ => false,
        }
    });
    match repeated {
        Some(start) => Found { start, ..found },
        None => found,
    }
}

/// What stands between the numbers of one list.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Marker {
    /// `S01E02E03`, `S01E02-E04`, `S01.E02`.
    Episode,
    /// `1x02x03`, `1x02-03`. A separator is no part of it: `1x02.x264` is a codec.
    Cross,
}

impl Marker {
    fn byte(self) -> u8 {
        match self {
            Marker::Episode => b'e',
            Marker::Cross => b'x',
        }
    }
}

/// `S01E02` and its lists, `S01`, `S01.EP02`.
fn season_marked(b: &[u8], i: usize) -> Scan {
    if b[i] != b's' || !b.get(i + 1).is_some_and(u8::is_ascii_digit) {
        return Scan::Miss;
    }
    let Some((season, after_season)) = number(b, i + 1, 4) else {
        return Scan::Miss;
    };
    let marker_at = skip_one_separator(b, after_season);
    if b.get(marker_at) == Some(&b'e') && b.get(marker_at + 1).is_some_and(u8::is_ascii_digit) {
        let Some((first, end)) = number(b, marker_at + 1, 4) else {
            return Scan::Miss;
        };
        return episodes_from(b, i, season, first, end, Marker::Episode);
    }
    if b.get(after_season).is_some_and(u8::is_ascii_alphanumeric) {
        return Scan::Miss;
    }
    if names_another_season(b, after_season) {
        return Scan::Reject;
    }
    season_alone(b, i, season, after_season)
}

/// A season marker, a separator and a season marker again, or a dash and digits straight after
/// a season, is a pack of several seasons.
fn names_another_season(b: &[u8], at: usize) -> bool {
    let next = skip_one_separator(b, at);
    let another = b.get(next) == Some(&b's') && number(b, next + 1, 4).is_some();
    let dashed = b.get(at) == Some(&b'-') && b.get(at + 1).is_some_and(u8::is_ascii_digit);
    another || dashed
}

/// `Season 1`, `Season.01`, `Season 1 Episode 2`, and `Seasons 1-3` (refused).
fn season_word(b: &[u8], i: usize) -> Scan {
    if !b[i..].starts_with(b"season") {
        return Scan::Miss;
    }
    let mut at = i + "season".len();
    let plural = b.get(at) == Some(&b's');
    if plural {
        at += 1;
    }
    let Some((season, after_season)) = number(b, skip_separators(b, at), 4) else {
        return Scan::Miss;
    };
    if plural {
        return Scan::Reject;
    }
    if b.get(after_season).is_some_and(u8::is_ascii_alphanumeric) {
        return Scan::Miss;
    }
    if b.get(after_season) == Some(&b'-') && b.get(after_season + 1).is_some_and(u8::is_ascii_digit)
    {
        return Scan::Reject;
    }
    season_alone(b, i, season, after_season)
}

/// What a season number with no episode marker stands for, from the word after it. A pack of
/// the whole season, unless that word says it is a part of one (`S04.Vol.1`, `S01.Extras`,
/// `Season 2 Part 1`), which is refused. An episode label and a number (`S01.EP01`,
/// `Season 1 Episode 2`) make it that one episode; a list or range of them, or a number that
/// does not end where the episode does, is refused.
fn season_alone(b: &[u8], start: usize, season: u16, end: usize) -> Scan {
    let word = skip_separators(b, end);
    if let Some(scan) = labelled_episode(b, start, season, word) {
        return scan;
    }
    if is_part_word(b, word) {
        return Scan::Reject;
    }
    Scan::Found(Found {
        start,
        end,
        numbering: Numbering::Season { season },
    })
}

/// `Episode 2`, `Ep.02`, `EP02` and `E02` at `word`, as the episode of `season`. `None` when
/// the word is no episode label with a number after it.
fn labelled_episode(b: &[u8], start: usize, season: u16, word: usize) -> Option<Scan> {
    let digits = episode_label(b, word)?;
    let single = number(b, digits, 4)
        .filter(|&(_, end)| !b.get(end).is_some_and(u8::is_ascii_alphanumeric))
        .filter(|&(_, end)| episode_label(b, skip_one_separator(b, end)).is_none())
        .filter(|&(_, end)| !is_range(b, end));
    Some(match single {
        Some((episode, end)) => Scan::Found(Found {
            start,
            end,
            numbering: Numbering::Episodes {
                season,
                episodes: vec![episode],
            },
        }),
        None => Scan::Reject,
    })
}

/// Where the number of an episode label at `at` starts: `Episode 2` and `Ep.02` may have
/// separators before it, `EP02` and `E02` may not.
fn episode_label(b: &[u8], at: usize) -> Option<usize> {
    [(&b"episode"[..], true), (b"ep", true), (b"e", false)]
        .into_iter()
        .filter(|(label, _)| b[at..].starts_with(label))
        .map(|(label, spaced)| {
            let after = at + label.len();
            if spaced {
                skip_separators(b, after)
            } else {
                after
            }
        })
        .find(|&digits| b.get(digits).is_some_and(u8::is_ascii_digit))
}

/// Whether a dash and a number of up to three digits that ends the word follow `end`.
fn is_range(b: &[u8], end: usize) -> bool {
    b.get(end) == Some(&b'-')
        && number(b, end + 1, 3)
            .is_some_and(|(_, after)| !b.get(after).is_some_and(u8::is_ascii_alphanumeric))
}

/// The words that say a release holds a part of a season, not the whole of it.
const PART_WORDS: [&[u8]; 11] = [
    b"vol",
    b"volume",
    b"part",
    b"pt",
    b"disc",
    b"disk",
    b"extras",
    b"bonus",
    b"special",
    b"specials",
    b"featurettes",
];

/// Whether the word at `word` is one of [`PART_WORDS`], whole, with or without a number after
/// it (`Vol.1`, `Vol1`, `Extras`).
fn is_part_word(b: &[u8], word: usize) -> bool {
    let rest = &b[word..];
    let run = &rest[..rest
        .iter()
        .take_while(|c| c.is_ascii_alphanumeric())
        .count()];
    let (letters, number) =
        run.split_at(run.iter().take_while(|c| c.is_ascii_alphabetic()).count());
    PART_WORDS.contains(&letters) && number.iter().all(u8::is_ascii_digit)
}

/// `1x02` and its lists.
fn cross_marked(b: &[u8], i: usize) -> Scan {
    if !b[i].is_ascii_digit() {
        return Scan::Miss;
    }
    let Some((season, x)) = number(b, i, 2) else {
        return Scan::Miss;
    };
    if b.get(x) != Some(&b'x') {
        return Scan::Miss;
    }
    let Some((first, end)) = number(b, x + 1, 3) else {
        return Scan::Miss;
    };
    episodes_from(b, i, season, first, end, Marker::Cross)
}

/// The rest of an episode list after its first number: more numbers with the marker, and
/// ranges after a dash. A range that runs backwards, or into another season, or a list over the
/// limit, refuses the whole name.
fn episodes_from(
    b: &[u8],
    start: usize,
    season: u16,
    first: u16,
    mut end: usize,
    marker: Marker,
) -> Scan {
    let mut episodes = vec![first];
    let mut last = first;
    loop {
        let dash = b.get(end) == Some(&b'-');
        let mut at = match (dash, marker) {
            (true, _) => end + 1,
            (false, Marker::Episode) => skip_one_separator(b, end),
            (false, Marker::Cross) => end,
        };
        if dash && let Some((other, marker_at)) = season_prefix(b, at, marker) {
            if other != season {
                return Scan::Reject;
            }
            at = marker_at;
        }
        let (n, after) =
            if b.get(at) == Some(&marker.byte()) && b.get(at + 1).is_some_and(u8::is_ascii_digit) {
                match number(b, at + 1, 4) {
                    Some(found) => found,
                    None => break,
                }
            } else if dash && b.get(at).is_some_and(u8::is_ascii_digit) {
                match number(b, at, 3) {
                    Some((n, after)) if !b.get(after).is_some_and(u8::is_ascii_alphanumeric) => {
                        (n, after)
                    }
                    _ => break,
                }
            } else {
                break;
            };
        if dash {
            if n <= last {
                return Scan::Reject;
            }
            for episode in last + 1..=n {
                if !push(&mut episodes, episode) {
                    return Scan::Reject;
                }
            }
        } else if !push(&mut episodes, n) {
            return Scan::Reject;
        }
        last = n;
        end = after;
    }
    Scan::Found(Found {
        start,
        end,
        numbering: Numbering::Episodes { season, episodes },
    })
}

/// Adds an episode that the list does not have yet. `false` when the list is full.
fn push(episodes: &mut Vec<u16>, episode: u16) -> bool {
    if episodes.contains(&episode) {
        return true;
    }
    if episodes.len() == MAX_EPISODES {
        return false;
    }
    episodes.push(episode);
    true
}

/// The season a range repeats after its dash, as in `S01E01-S01E03` and `1x01-1x03`, and where
/// the episode marker that follows it is.
fn season_prefix(b: &[u8], at: usize, marker: Marker) -> Option<(u16, usize)> {
    let (season, marker_at) = match marker {
        Marker::Episode if b.get(at) == Some(&b's') => number(b, at + 1, 4)?,
        Marker::Cross => number(b, at, 2)?,
        Marker::Episode => return None,
    };
    (b.get(marker_at) == Some(&marker.byte())).then_some((season, marker_at))
}

/// `2024.01.15`, `2024-01-15`, `2024 01 15`, `2024_01_15`: a year from 1900 to 2099, then a
/// month and a day of two digits, with one separator used twice.
fn dated(b: &[u8], i: usize) -> Scan {
    let digits_at = |at: usize, count: usize| -> Option<u16> {
        let (value, end) = number(b, at, count)?;
        (end == at + count).then_some(value)
    };
    let date = (|| {
        let year = digits_at(i, 4).filter(|year| (1900..=2099).contains(year))?;
        let separator = *b
            .get(i + 4)
            .filter(|c| matches!(c, b'.' | b'-' | b'_' | b' '))?;
        let month = digits_at(i + 5, 2)?;
        if b.get(i + 7) != Some(&separator) {
            return None;
        }
        let day = digits_at(i + 8, 2)?;
        if b.get(i + 10).is_some_and(u8::is_ascii_alphanumeric) {
            return None;
        }
        AirDate::new(year, u8::try_from(month).ok()?, u8::try_from(day).ok()?)
    })();
    match date {
        Some(date) => Scan::Found(Found {
            start: i,
            end: i + 10,
            numbering: Numbering::Daily(date),
        }),
        None => Scan::Miss,
    }
}

/// The number of one to `max_digits` ASCII digits at `at`, and where it ends. `None` when there
/// is no digit, or one more digit than `max_digits` follows.
fn number(b: &[u8], at: usize, max_digits: usize) -> Option<(u16, usize)> {
    let mut end = at;
    let mut value: u16 = 0;
    while let Some(digit) = b.get(end).filter(|c| c.is_ascii_digit()) {
        if end - at == max_digits {
            return None;
        }
        value = value * 10 + u16::from(digit - b'0');
        end += 1;
    }
    (end > at).then_some((value, end))
}

fn is_separator(byte: u8) -> bool {
    matches!(byte, b'.' | b'_' | b' ' | b'-' | b'+')
}

fn skip_one_separator(b: &[u8], at: usize) -> usize {
    if b.get(at).copied().is_some_and(is_separator) {
        at + 1
    } else {
        at
    }
}

fn skip_separators(b: &[u8], mut at: usize) -> usize {
    while b.get(at).copied().is_some_and(is_separator) {
        at += 1;
    }
    at
}

/// The words before the numbering, without a leading `[Group]` and without the separators and
/// opening brackets that join the name to its numbering.
fn show_before(before: &str) -> String {
    let edge = |c: char| c.is_whitespace() || matches!(c, '.' | '_' | '-');
    let mut show = before.trim_start_matches(edge);
    while let Some(rest) = show.strip_prefix('[') {
        let Some(close) = rest.find(']') else { break };
        show = rest[close + 1..].trim_start_matches(edge);
    }
    show.trim_end_matches(|c: char| edge(c) || matches!(c, '(' | '[' | '{' | ','))
        .to_owned()
}

/// The first resolution and the first source the words state. A bare `WEB` is a source only
/// when no other word states one, since it is also a word of episode titles (`Web.of.Lies`).
fn quality_of(words: &[&str]) -> Quality {
    let mut quality = Quality::default();
    let mut remux = false;
    let mut bare_web = false;
    let mut i = 0;
    while i < words.len() {
        let word = words[i];
        if quality.resolution == Resolution::Unknown {
            quality.resolution = match word {
                "480p" => Resolution::R480,
                "576p" => Resolution::R576,
                "720p" => Resolution::R720,
                "1080p" | "1080i" => Resolution::R1080,
                "2160p" | "4k" | "uhd" => Resolution::R2160,
                _ => Resolution::Unknown,
            };
        }
        if word.ends_with("remux") {
            remux = true;
        } else if quality.source == Source::Unknown {
            let next = words.get(i + 1).copied();
            quality.source = match (word, next) {
                ("hdtv" | "pdtv" | "sdtv" | "dsr" | "tvrip", _) => Source::Tv,
                ("webrip", _) => Source::WebRip,
                ("web", Some("rip")) => {
                    i += 1;
                    Source::WebRip
                }
                ("web", Some("dl")) => {
                    i += 1;
                    Source::WebDl
                }
                ("webdl", _) => Source::WebDl,
                ("web", _) => {
                    bare_web = true;
                    Source::Unknown
                }
                ("blu", Some("ray")) => {
                    i += 1;
                    Source::Bluray
                }
                ("bluray" | "bdrip" | "brrip", _) => Source::Bluray,
                _ => Source::Unknown,
            };
        }
        i += 1;
    }
    if remux {
        quality.source = Source::Remux;
    } else if bare_web && quality.source == Source::Unknown {
        quality.source = Source::WebDl;
    }
    quality
}

fn revision_of(words: &[&str]) -> u8 {
    let mut revision = 1;
    for (i, word) in words.iter().enumerate() {
        match *word {
            "proper" | "repack" | "rerip" => revision = revision.max(2),
            "real" if matches!(words.get(i + 1), Some(&"proper" | &"repack")) => revision = 3,
            _ => {}
        }
    }
    revision
}
