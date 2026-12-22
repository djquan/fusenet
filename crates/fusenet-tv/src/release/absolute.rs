//! The names of anime: one number that counts over the seasons, in the places groups write it.
//!
//! ```text
//!   [Group] Show - 05v2 (1080p) [ABCD1234].mkv        dashed
//!   [Group] Show S2 - 05 [1080p]                      a season and a number
//!   [Group][Show][05][1080p]                          bracketed
//!   Show.E05.1080p.WEB                                labelled
//!   [Group] Show 05 [1080p]                           bare: two digits, and only tags after it
//!   05 - Title.mkv                                    leading: a file of a batch
//! ```
//!
//! The show is every word before the numbering, so a number taken for the wrong one leaves a show
//! that is nobody's: `Mob Psycho 100 [1080p]` is episode 100 of `Mob Psycho`, which is not `Mob
//! Psycho 100`.

use super::{
    MAX_EPISODES, Numbering, Scan, cross_marked, dated, is_separator, number, season_alone,
    season_marked, season_word, skip_separators, with_season_word, word_starts,
};

/// What a name says, with the revision its number carries (`05v2`).
pub(super) struct Read {
    pub start: usize,
    pub end: usize,
    pub numbering: Numbering,
    pub also: Option<Numbering>,
    pub version: u8,
}

/// The words that say a release is no episode of the count.
const SPECIAL: [&[u8]; 14] = [
    b"ova",
    b"ovas",
    b"oad",
    b"oads",
    b"sp",
    b"special",
    b"specials",
    b"ncop",
    b"nced",
    b"movie",
    b"movies",
    b"pv",
    b"menu",
    b"extras",
];

/// The words that may follow a bare number: what a file is, and never what an episode is called.
const TAGS: [&[u8]; 44] = [
    b"480p", b"576p", b"720p", b"1080p", b"1080i", b"2160p", b"4k", b"uhd", b"web", b"webrip",
    b"webdl", b"hdtv", b"tvrip", b"bluray", b"blu", b"bd", b"bdrip", b"brrip", b"dvd", b"dvdrip",
    b"remux", b"bdremux", b"x264", b"x265", b"h264", b"h265", b"hevc", b"avc", b"xvid", b"10bit",
    b"8bit", b"hi10p", b"aac", b"flac", b"proper", b"repack", b"end", b"fin", b"multi", b"dual",
    b"mkv", b"mp4", b"avi", b"m4v",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Place {
    Labelled,
    Dashed,
    Bracketed,
    Bare,
    Leading,
}

/// A number of the name that may be its episode's.
struct Token {
    place: Place,
    start: usize,
    end: usize,
    numbers: Vec<u16>,
    version: u8,
}

/// The numbering of an anime's name. `None` when it has none or may have two.
pub(super) fn find(b: &[u8]) -> Option<Read> {
    let marker = match season_form(b) {
        Scan::Reject => return None,
        Scan::Miss => None,
        Scan::Found(found) => Some(with_season_word(b, found)),
    };
    let mut rest = b.to_vec();
    if let Some(found) = &marker {
        rest[found.start..found.end].fill(b' ');
    }
    let days: Vec<(usize, usize)> = word_starts(b)
        .filter_map(|i| match dated(b, i) {
            Scan::Found(found) => Some((found.start, found.end)),
            _ => None,
        })
        .collect();
    for (start, end) in days {
        rest[start..end].fill(b' ');
    }
    let tokens = tokens(&rest)?;
    let strong = |token: &&Token| token.place <= Place::Bracketed;
    let whole =
        matches!(&marker, Some(found) if matches!(found.numbering, Numbering::Episodes { .. }));
    let chosen = tokens
        .iter()
        .filter(|token| !whole || strong(token))
        .min_by_key(|token| (token.place, token.start));
    let Some(token) = chosen else {
        let found = marker?;
        let read = Read {
            start: found.start,
            end: found.end,
            numbering: found.numbering,
            also: None,
            version: version_after(b, found.end),
        };
        let pack = matches!(read.numbering, Numbering::Season { .. });
        return (!pack || !has_special(b, read.start, true)).then_some(read);
    };
    if tokens
        .iter()
        .filter(strong)
        .any(|other| other.numbers != token.numbers)
    {
        return None;
    }
    let (start, end) = match &marker {
        Some(found) => (found.start.min(token.start), found.end.min(token.end)),
        None => (token.start, token.end),
    };
    if has_number(&rest, start, token.start) || has_special(b, start, token.numbers.len() > 1) {
        return None;
    }
    let numbers = token.numbers.clone();
    let (numbering, also) = match marker.map(|found| found.numbering) {
        None => (Numbering::Absolute(numbers), None),
        Some(Numbering::Season { season }) => (Numbering::InSeason { season, numbers }, None),
        Some(episodes) => (episodes, Some(Numbering::Absolute(numbers))),
    };
    Some(Read {
        start,
        end,
        numbering,
        also,
        version: token.version.max(version_after(b, end)),
    })
}

/// The season an anime's name marks. `Final Season - 05` and `2nd Season - 05` are no season 5.
fn season_form(b: &[u8]) -> Scan {
    let matchers: [fn(&[u8], usize) -> Scan; 4] = [
        season_marked,
        ordinal_season,
        undashed_season_word,
        cross_marked,
    ];
    for matcher in matchers {
        for start in word_starts(b) {
            match matcher(b, start) {
                Scan::Miss => {}
                other => return other,
            }
        }
    }
    Scan::Miss
}

/// `2nd Season`.
fn ordinal_season(b: &[u8], i: usize) -> Scan {
    let Some((season, suffix)) = number(b, i, 2) else {
        return Scan::Miss;
    };
    if ![&b"st"[..], b"nd", b"rd", b"th"]
        .iter()
        .any(|s| b[suffix..].starts_with(s))
    {
        return Scan::Miss;
    }
    let word = skip_separators(b, suffix + 2);
    let end = word + "season".len();
    if word == suffix + 2 || !b[word..].starts_with(b"season") {
        return Scan::Miss;
    }
    if b.get(end).is_some_and(u8::is_ascii_alphanumeric) {
        return Scan::Miss;
    }
    season_alone(b, i, season, end)
}

fn undashed_season_word(b: &[u8], i: usize) -> Scan {
    if !b[i..].starts_with(b"season") {
        return Scan::Miss;
    }
    let after = i + "season".len();
    let between = after..skip_separators(b, after);
    if b[between].contains(&b'-') {
        return Scan::Miss;
    }
    season_word(b, i)
}

/// Every number that is in a place an episode's is in and is followed by what may follow one.
/// `None` when one of them cannot be read as whole episodes: a decimal, a range that runs
/// backwards, or a sum of two.
fn tokens(b: &[u8]) -> Option<Vec<Token>> {
    let first_group = if b.first() == Some(&b'[') {
        b.iter()
            .position(|&c| c == b']')
            .map_or(0, |close| close + 1)
    } else {
        0
    };
    let name_start = skip_groups(b);
    let first_tag = first_tag(b, name_start);
    let mut found = Vec::new();
    let mut from = first_group;
    for i in word_starts(b).chain((0..b.len()).filter(|&i| b[i] == b'#')) {
        if i < from {
            continue;
        }
        let labelled = label(b, i);
        let digits = labelled.unwrap_or(i);
        let Some((first, end)) = count(b, digits, labelled.is_some()) else {
            continue;
        };
        let place = if labelled.is_some() {
            Place::Labelled
        } else if is_dashed(b, i) {
            Place::Dashed
        } else if matches!(b.get(i.wrapping_sub(1)), Some(b'[' | b'(')) {
            Place::Bracketed
        } else if i == name_start {
            Place::Leading
        } else {
            Place::Bare
        };
        let (version, end) = version(b, end);
        let range = range_after(b, end);
        let (numbers, version, end) = match range {
            Some((last, after)) => {
                if last <= first || usize::from(last - first) >= MAX_EPISODES {
                    return None;
                }
                let (later, after) = self::version(b, after);
                ((first..=last).collect(), version.max(later), after)
            }
            None => (vec![first], version, end),
        };
        if place == Place::Bare && i > first_tag {
            continue;
        }
        if b.get(end) == Some(&b'.') && is_decimal(b, end + 1) {
            return None;
        }
        if adds(b, end) || (place != Place::Bracketed && adds_before(b, i)) {
            return None;
        }
        if !tail(b, end, place) {
            continue;
        }
        from = end;
        found.push(Token {
            place,
            start: i,
            end,
            numbers,
            version,
        });
    }
    Some(found)
}

/// Where the name starts after its leading `[Group]`s.
pub(super) fn skip_groups(b: &[u8]) -> usize {
    let mut at = skip_separators(b, 0);
    while b.get(at) == Some(&b'[') {
        let Some(close) = b[at..].iter().position(|&c| c == b']') else {
            break;
        };
        at = skip_separators(b, at + close + 1);
    }
    at
}

/// Where the number of a label at `i` starts: `E05`, `EP05`, `Ep.05`, `Episode 05`, `#05`.
fn label(b: &[u8], i: usize) -> Option<usize> {
    if b.get(i) == Some(&b'#') {
        return b
            .get(i + 1)
            .is_some_and(u8::is_ascii_digit)
            .then_some(i + 1);
    }
    super::episode_label(b, i)
}

/// A number of two to four digits, or of one after a label. A year is no number of an episode.
fn count(b: &[u8], at: usize, labelled: bool) -> Option<(u16, usize)> {
    let (value, end) = number(b, at, 4)?;
    let short = end - at < 2 && !labelled;
    let year = end - at == 4 && (1900..=2099).contains(&value);
    (!short && !year).then_some((value, end))
}

/// `v2` straight after a number.
fn version(b: &[u8], end: usize) -> (u8, usize) {
    if b.get(end) == Some(&b'v')
        && let Some((version, after)) = number(b, end + 1, 1)
        && !b.get(after).is_some_and(u8::is_ascii_alphanumeric)
    {
        return (u8::try_from(version).unwrap_or(1).max(1), after);
    }
    (1, end)
}

/// The version straight after the numbering, or `v2` as a word of its own later.
fn version_after(b: &[u8], end: usize) -> u8 {
    word_starts(b)
        .filter(|&i| i >= end && b[i] == b'v')
        .map(|i| version(b, i).0)
        .fold(version(b, end).0, u8::max)
}

/// The last number of `01-12`, `01~12` and `01 ~ 12`, when one follows, and where it ends.
fn range_after(b: &[u8], end: usize) -> Option<(u16, usize)> {
    let spaces = |mut at: usize| {
        while b.get(at) == Some(&b' ') {
            at += 1;
        }
        at
    };
    let at = match b.get(end) {
        Some(b'-') => end + 1,
        _ if b.get(spaces(end)) == Some(&b'~') => spaces(spaces(end) + 1),
        _ => return None,
    };
    let digits = label(b, at).unwrap_or(at);
    let (last, after) = number(b, digits, 4)?;
    let ends = !b.get(after).is_some_and(u8::is_ascii_alphanumeric) || version(b, after).1 != after;
    (after - digits >= 2 && ends).then_some((last, after))
}

/// Whether one digit that ends its word is at `at`, as in `13.5`. `88.05` is two numbers.
fn is_decimal(b: &[u8], at: usize) -> bool {
    number(b, at, 1).is_some_and(|(_, after)| !b.get(after).is_some_and(u8::is_ascii_alphanumeric))
}

fn skip_spaces(b: &[u8], mut at: usize) -> usize {
    while matches!(b.get(at), Some(b' ' | b'_' | b'.')) {
        at += 1;
    }
    at
}

/// Whether another number is added after the one that ends at `end`: `05+06`, `05 & 06`, `05, 06`.
fn adds(b: &[u8], end: usize) -> bool {
    let at = skip_spaces(b, end);
    matches!(b.get(at), Some(b'+' | b'&' | b','))
        && b.get(skip_spaces(b, at + 1))
            .is_some_and(u8::is_ascii_digit)
}

/// Whether the number at `i` is added to something before it: `S1 + 02`.
fn adds_before(b: &[u8], i: usize) -> bool {
    let before = b[..i]
        .iter()
        .rev()
        .find(|c| !matches!(c, b' ' | b'_' | b'.'));
    matches!(before, Some(b'+' | b'&' | b','))
}

/// Whether ` - ` stands before `i`.
fn is_dashed(b: &[u8], i: usize) -> bool {
    let space = |c: Option<&u8>| matches!(c, Some(b' ' | b'_' | b'.'));
    let before = b[..i]
        .iter()
        .rposition(|c| !matches!(c, b' ' | b'_' | b'.'));
    before.is_some_and(|dash| {
        dash + 1 < i
            && b[dash] == b'-'
            && dash > 0
            && (space(b.get(dash - 1)) || matches!(b[dash - 1], b']' | b')'))
    })
}

/// Whether what follows a number may follow an episode's.
fn tail(b: &[u8], end: usize, place: Place) -> bool {
    let at = skip_spaces(b, end);
    let word_end = |at: usize| {
        at + b[at..]
            .iter()
            .take_while(|c| c.is_ascii_alphanumeric())
            .count()
    };
    if place == Place::Bracketed {
        let word = &b[at..word_end(at)];
        let at = if matches!(word, b"end" | b"fin") {
            word_end(at)
        } else {
            at
        };
        return matches!(b.get(at), Some(b']' | b')'));
    }
    match b.get(at) {
        None | Some(b'[' | b'(' | b'{' | b']' | b')') => true,
        Some(b'+') => at > end,
        Some(b'-') => {
            place != Place::Bare
                && at > end
                && b.get(at + 1)
                    .is_none_or(|&c| matches!(c, b' ' | b'_' | b'.'))
        }
        Some(_) => at > end && TAGS.contains(&&b[at..word_end(at)]),
    }
}

/// Where the first word that says what the file is stands after the leading groups. A bare number
/// past it is a part of that: `1080p.H.264`.
fn first_tag(b: &[u8], name_start: usize) -> usize {
    word_starts(b)
        .find(|&at| {
            let len = b[at..]
                .iter()
                .take_while(|c| c.is_ascii_alphanumeric())
                .count();
            at > name_start && TAGS.contains(&&b[at..at + len])
        })
        .unwrap_or(b.len())
}

/// Whether another number that could be an episode's stands between `from` and `to`.
fn has_number(b: &[u8], from: usize, to: usize) -> bool {
    word_starts(b).filter(|i| (from..to).contains(i)).any(|i| {
        count(b, i, false).is_some_and(|(_, end)| {
            let end = version(b, end).1;
            !b.get(end).is_some_and(u8::is_ascii_alphanumeric)
        })
    })
}

/// Whether a word from `from` on says the release is no episode of the count. In a release of
/// several episodes one that is added (`01-12 + OVA`) says only that it has more.
fn has_special(b: &[u8], from: usize, several: bool) -> bool {
    word_starts(b).filter(|&i| i >= from).any(|i| {
        let run = b[i..]
            .iter()
            .take_while(|c| c.is_ascii_alphanumeric())
            .count();
        let word = &b[i..i + run];
        let letters = word.iter().take_while(|c| c.is_ascii_alphabetic()).count();
        let numbered = word[letters..].iter().all(u8::is_ascii_digit);
        numbered && SPECIAL.contains(&&word[..letters]) && !(several && adds_before(b, i))
    })
}

/// The show of a name whose words before the numbering are all in brackets: `[Group][Show][05]`.
pub(super) fn bracketed_show(before: &str) -> Option<&str> {
    let groups: Vec<&str> = before
        .split('[')
        .skip(1)
        .filter_map(|group| group.split_once(']').map(|(inside, _)| inside))
        .collect();
    match groups.as_slice() {
        [_, .., show] => Some(show.trim_matches(|c: char| c.is_ascii() && is_separator(c as u8))),
        _ => None,
    }
}

/// A word of an anime's name as the quality reader knows it.
pub(super) fn plain_word(word: &str) -> &str {
    match word {
        "bd" => "bluray",
        "848x480" | "640x480" | "720x480" => "480p",
        "1280x720" => "720p",
        "1920x1080" => "1080p",
        "3840x2160" => "2160p",
        word => word,
    }
}
