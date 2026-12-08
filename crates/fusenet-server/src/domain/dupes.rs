//! What `no_dupes` does with a job that is a duplicate (HP14), as a function of three facts, and
//! the key SABnzbd gives a name that names an episode.
//!
//! The store finds the facts in the transaction that adds the job and calls [`judge`], so the
//! rule is one place and a test holds each row of the plan's table.

use fusenet_config::NoDupes;

use super::Priority;

/// What a failed duplicate says in history, as SABnzbd words it.
pub const DUPLICATE_MESSAGE: &str = "Duplicate NZB";

/// The label SABnzbd shows on a duplicate in the queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Label {
    /// Another job with this content or name is in the queue: this one waits as an alternative,
    /// paused unless the policy is `tag`.
    Alternative,
    /// A job with this content or name completed.
    Duplicate,
}

impl Label {
    /// The text the queue shows and the `label` column holds.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Alternative => "ALTERNATIVE",
            Self::Duplicate => "DUPLICATE",
        }
    }

    /// The label a column text names.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "ALTERNATIVE" => Some(Self::Alternative),
            "DUPLICATE" => Some(Self::Duplicate),
            _ => None,
        }
    }
}

/// What the store found of the jobs that came before a new one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Found {
    /// No job has this content or this name, in any case.
    Nothing,
    /// A job that is not finished does, and is not itself marked as a duplicate. This wins over a
    /// completed job, as it does in SABnzbd.
    Queued,
    /// A completed job does, archived or not. A failed one never counts.
    Completed,
}

/// What to do with the new job.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Add it as it is.
    Add,
    /// Add it with `label`, and paused when `pause` says so.
    Label {
        /// What the queue shows.
        label: Label,
        /// Whether the job starts paused.
        pause: bool,
    },
    /// Add it to history as a failure that says [`DUPLICATE_MESSAGE`].
    Fail,
    /// Do not add it.
    Discard,
}

/// HP14's table, and SABnzbd's rule that a Force job is never a duplicate. `tag` adds a duplicate
/// as it is and labels it by what it duplicates, as 4.5.4's `labels` does: `ALTERNATIVE` for a
/// queued job, `DUPLICATE` for a completed one.
pub fn judge(policy: NoDupes, priority: Priority, found: Found) -> Verdict {
    if priority == Priority::Force {
        return Verdict::Add;
    }
    match (policy, found) {
        (NoDupes::Off, _) | (_, Found::Nothing) => Verdict::Add,
        (_, Found::Queued) => Verdict::Label {
            label: Label::Alternative,
            pause: policy != NoDupes::Tag,
        },
        (NoDupes::Tag, Found::Completed) => Verdict::Label {
            label: Label::Duplicate,
            pause: false,
        },
        (NoDupes::Discard, Found::Completed) => Verdict::Discard,
        (NoDupes::Pause, Found::Completed) => Verdict::Label {
            label: Label::Duplicate,
            pause: true,
        },
        (NoDupes::Fail, Found::Completed) => Verdict::Fail,
    }
}

const SEPARATORS: [char; 5] = [' ', '.', '_', '-', '+'];

/// The key SABnzbd keeps for a name that names an episode of a show or a day of a daily one:
/// `show name/season/episode` or `show name/year/month/day`, in lower case, with no leading zero
/// on a number. SABnzbd asks `guessit` for it, which this does not: it reads the markers that
/// release names use, `S01E02` and `2020.05.01`, and finds no key for a movie or for a name it
/// cannot place.
pub fn series_key(name: &str) -> Option<String> {
    let spaced: Vec<char> = name.chars().collect();
    for at in 1..spaced.len() {
        if !SEPARATORS.contains(&spaced[at - 1]) && !matches!(spaced[at - 1], '(' | '[') {
            continue;
        }
        let rest = &spaced[at..];
        let numbers = episode(rest).or_else(|| date(rest));
        if let Some(numbers) = numbers {
            let title = title_of(&spaced[..at])?;
            let numbers: Vec<String> = numbers.iter().map(u32::to_string).collect();
            return Some(format!("{title}/{}", numbers.join("/")).to_lowercase());
        }
    }
    None
}

/// `S01E02`, `s1e2` and `S01.E02` at the start of `rest`: the season and the episode.
fn episode(rest: &[char]) -> Option<Vec<u32>> {
    let mut at = 0;
    if !rest.first()?.eq_ignore_ascii_case(&'s') {
        return None;
    }
    at += 1;
    let (season, used) = number(&rest[at..], 1, 3)?;
    at += used;
    if rest.get(at).is_some_and(|c| SEPARATORS.contains(c)) {
        at += 1;
    }
    if !rest.get(at)?.eq_ignore_ascii_case(&'e') {
        return None;
    }
    at += 1;
    let (episode, _) = number(&rest[at..], 1, 4)?;
    Some(vec![season, episode])
}

/// `2020.05.01`, `2020-5-1` and `2020 05 01` at the start of `rest`.
fn date(rest: &[char]) -> Option<Vec<u32>> {
    let (year, used) = number(rest, 4, 4)?;
    if !(1900..=2099).contains(&year) {
        return None;
    }
    let mut at = used;
    let mut found = vec![year];
    for most in [12, 31] {
        if !rest.get(at).is_some_and(|c| SEPARATORS.contains(c)) {
            return None;
        }
        at += 1;
        let (value, used) = number(&rest[at..], 1, 2)?;
        if value == 0 || value > most {
            return None;
        }
        found.push(value);
        at += used;
    }
    Some(found)
}

/// The number of `least` to `most` digits at the start of `text`, and how many characters it
/// took. A digit after them makes it none, so a year is not read from a longer number.
fn number(text: &[char], least: usize, most: usize) -> Option<(u32, usize)> {
    let digits = text.iter().take_while(|c| c.is_ascii_digit()).count();
    if digits < least || digits > most {
        return None;
    }
    let value = text[..digits].iter().collect::<String>().parse().ok()?;
    Some((value, digits))
}

/// The title a name starts with: its words, with a year at their end dropped, as `guessit` reads
/// `The.Show.2019` as the show "The Show" of the year 2019.
fn title_of(before: &[char]) -> Option<String> {
    let words: String = before
        .iter()
        .map(|c| if matches!(c, '.' | '_') { ' ' } else { *c })
        .collect();
    let words: Vec<&str> = words
        .split([' ', '(', '['])
        .map(|word| word.trim_matches([')', ']', '-', '+']))
        .filter(|word| !word.is_empty())
        .collect();
    let is_year = |word: &str| {
        word.len() == 4 && word.starts_with(['1', '2']) && word.chars().all(|c| c.is_ascii_digit())
    };
    let kept = match words.split_last() {
        Some((last, rest)) if is_year(last) && !rest.is_empty() => rest,
        _ => &words[..],
    };
    (!kept.is_empty()).then(|| kept.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    const POLICIES: [NoDupes; 5] = [
        NoDupes::Off,
        NoDupes::Discard,
        NoDupes::Pause,
        NoDupes::Fail,
        NoDupes::Tag,
    ];

    fn label(label: Label, pause: bool) -> Verdict {
        Verdict::Label { label, pause }
    }

    #[test]
    fn each_row_of_hp14_s_table_has_its_verdict() {
        use Found::{Completed, Nothing, Queued};
        let alternative = label(Label::Alternative, true);
        let table = [
            // policy, a duplicate of a queued job, a duplicate of a completed job
            (NoDupes::Off, Verdict::Add, Verdict::Add),
            (NoDupes::Discard, alternative, Verdict::Discard),
            (NoDupes::Pause, alternative, label(Label::Duplicate, true)),
            (NoDupes::Fail, alternative, Verdict::Fail),
            (
                NoDupes::Tag,
                label(Label::Alternative, false),
                label(Label::Duplicate, false),
            ),
        ];
        for (policy, queued, completed) in table {
            assert_eq!(
                judge(policy, Priority::Normal, Queued),
                queued,
                "{policy:?}"
            );
            assert_eq!(
                judge(policy, Priority::Normal, Completed),
                completed,
                "{policy:?}"
            );
            assert_eq!(
                judge(policy, Priority::Normal, Nothing),
                Verdict::Add,
                "{policy:?}"
            );
        }
    }

    #[test]
    fn a_force_job_is_never_a_duplicate_and_every_other_priority_can_be() {
        for policy in POLICIES {
            for found in [Found::Nothing, Found::Queued, Found::Completed] {
                assert_eq!(judge(policy, Priority::Force, found), Verdict::Add);
            }
        }
        for priority in [Priority::Low, Priority::Normal, Priority::High] {
            assert_eq!(
                judge(NoDupes::Discard, priority, Found::Completed),
                Verdict::Discard
            );
        }
    }

    #[test]
    fn a_label_is_its_text_and_back() {
        for label in [Label::Alternative, Label::Duplicate] {
            assert_eq!(Label::parse(label.as_str()), Some(label));
        }
        assert_eq!(Label::parse("alternative"), None);
        assert_eq!(Label::parse(""), None);
    }

    #[test]
    fn an_episode_is_its_show_its_season_and_its_number() {
        for (name, key) in [
            ("Show.S01E01.720p", "show/1/1"),
            ("Show.S01E01", "show/1/1"),
            ("The.Show.2019.S02E10.1080p.WEB-DL-GRP", "the show/2/10"),
            ("The Show (2019) S02E10 1080p", "the show/2/10"),
            ("Some_Show_s3e04_HDTV", "some show/3/4"),
            ("Show S01.E02 720p", "show/1/2"),
            ("Mr.Lantern.S04E13.REPACK.1080p", "mr lantern/4/13"),
            ("Show.Name.S10E100.720p", "show name/10/100"),
            ("Show.S01E01E02.720p", "show/1/1"),
            ("Ünïcode.Show.S01E02.720p", "ünïcode show/1/2"),
        ] {
            assert_eq!(series_key(name).as_deref(), Some(key), "{name}");
        }
    }

    #[test]
    fn a_daily_show_is_its_show_and_its_date() {
        for (name, key) in [
            ("Daily.Show.2020.05.01.720p", "daily show/2020/5/1"),
            ("Daily Show 2020-12-31", "daily show/2020/12/31"),
            (
                "The.Night.Desk.2019.11.04.1080p.WEB",
                "the night desk/2019/11/4",
            ),
        ] {
            assert_eq!(series_key(name).as_deref(), Some(key), "{name}");
        }
    }

    #[test]
    fn a_name_that_names_no_episode_has_no_key() {
        for name in [
            "Dup.Test",
            "From.Url",
            "Form.Body.Add",
            "Movie.Name.2019.1080p.BluRay-GRP",
            "Show.S01.COMPLETE.720p",
            "Show.S01E.720p",
            "S01E01",
            "Show.2020.13.01",
            "Show.2020.05.32",
            "Show.2020.00.10",
            "Show.12345.05.01",
            "Release.Name.x264-GRP",
            "",
            ".",
            "-",
        ] {
            assert_eq!(series_key(name), None, "{name:?}");
        }
    }

    #[test]
    fn a_marker_in_the_middle_of_a_word_is_no_marker() {
        assert_eq!(series_key("Ghosts01E01"), None);
        assert_eq!(series_key("Ghost.S01E01").as_deref(), Some("ghost/1/1"));
    }

    #[test]
    fn a_key_never_panics_on_odd_text() {
        for name in [
            "\u{0}",
            "S99999E99999",
            "a S9E9",
            "a.2020.1.1",
            "日本語.S01E02",
            "ab.S1",
            "x S1 E",
            "x .S1E1",
        ] {
            let _ = series_key(name);
        }
    }
}
