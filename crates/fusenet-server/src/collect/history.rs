//! A small tie-break from this installation's recent downloads.
//! The selection and comparison paths share these counts. An indexer error,
//! a failed login or a full disk says nothing about the post itself.

use std::collections::HashMap;

use fusenet_tv::choose::Offer;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Results {
    pub completed: u32,
    pub total: u32,
}

impl Results {
    fn add(&mut self, completed: bool) {
        self.completed += u32::from(completed);
        self.total += 1;
    }

    /// Require five distinct results. The middle band is inconclusive.
    fn vote(self) -> i8 {
        if self.total < 5 {
            0
        } else if self.completed * 10 >= self.total * 9 {
            1
        } else if self.completed * 2 <= self.total {
            -1
        } else {
            0
        }
    }
}

/// Only an unambiguous trailing group tag. Do not turn "WEB-DL" or a
/// resolution, codec, source or year into an uploader.
fn group(title: &str) -> Option<&str> {
    let (before, suffix) = title.trim().rsplit_once('-')?;
    let plausible = (2..=24).contains(&suffix.len())
        && before.bytes().any(|b| b.is_ascii_digit())
        && suffix.bytes().any(|b| b.is_ascii_alphabetic())
        && suffix
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_');
    const TAGS: &[&str] = &[
        "dl", "rip", "hd", "hdr", "sdr", "web", "remux", "bluray", "h264", "h265", "x264", "x265",
        "hevc", "av1", "aac", "dts", "480p", "576p", "720p", "1080p", "2160p",
    ];
    if !plausible || TAGS.iter().any(|tag| tag.eq_ignore_ascii_case(suffix)) {
        return None;
    }
    Some(suffix)
}

#[derive(Default)]
pub(crate) struct History {
    pub indexers: HashMap<u16, Results>,
    groups: HashMap<String, Results>,
    titles: HashMap<String, bool>,
}

impl History {
    /// Newest first. A retry or a second report of the same title is one vote.
    pub fn record(&mut self, indexer: Option<u16>, title: &str, completed: bool) {
        let title = title.trim().to_ascii_lowercase();
        if title.is_empty() || self.titles.contains_key(&title) {
            return;
        }
        if let Some(id) = indexer {
            self.indexers.entry(id).or_default().add(completed);
        }
        if let Some(name) = group(&title) {
            self.groups
                .entry(name.to_owned())
                .or_default()
                .add(completed);
        }
        self.titles.insert(title, completed);
    }

    pub fn score(&self, offer: &Offer) -> i8 {
        self.assess(offer, |_, _| {})
    }

    pub fn explain(&self, offer: &Offer, reasons: &mut Vec<String>) -> i8 {
        self.assess(offer, |label, results| {
            reasons.push(match results {
                Some(Results { completed, total }) => {
                    format!("{label} · {completed} of {total} completed")
                }
                None => label.to_owned(),
            });
        })
    }

    fn assess(&self, offer: &Offer, mut note: impl FnMut(&str, Option<Results>)) -> i8 {
        if self.titles.is_empty() || offer.title.len() > 512 {
            return 0;
        }
        // A known bad title weighs more than both favorable aggregates combined.
        // The group identifies this release more closely than the indexer does.
        let mut score = 0;
        if self.titles.get(&offer.title.trim().to_ascii_lowercase()) == Some(&false) {
            note("Previous download failed", None);
            score -= 7;
        }
        if let Some(name) = group(&offer.title)
            && let Some(results) = self.groups.get(&name.to_ascii_lowercase())
            && results.vote() != 0
        {
            note(name, Some(*results));
            score += 2 * results.vote();
        }
        if let Some(results) = self.indexers.get(&offer.indexer)
            && results.vote() != 0
        {
            note("Indexer", Some(*results));
            score += results.vote();
        }
        score
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offer(title: &str, indexer: u16) -> Offer {
        Offer {
            indexer,
            priority: 10,
            guid: "episode".into(),
            title: title.to_owned(),
            size: 10,
            posted: None,
            tvdb: None,
            tvmaze: None,
            tmdb: None,
            imdb: None,
            blocked: false,
        }
    }

    #[test]
    fn four_results_and_retries_cannot_tilt_a_group_or_an_indexer() {
        let mut history = History::default();
        for n in 1..=4 {
            history.record(Some(1), &format!("Show.S01E{n:02}.1080p-STEADY"), true);
        }
        for _ in 0..10 {
            history.record(Some(1), "show.s01e01.1080p-Steady", false);
        }
        let next = offer("Show.S01E07.1080p-steady", 1);
        assert_eq!(history.score(&next), 0);
        history.record(Some(1), "Show.S01E05.1080p-Steady", true);
        assert_eq!(history.score(&next), 3);
        assert_eq!(history.score(&offer("Movie.2019.1080p-OTHER", 1)), 1);
        assert_eq!(history.score(&offer("Movie.2019.1080p-STEADY", 2)), 2);
        let mut why = Vec::new();
        history.explain(&next, &mut why);
        assert_eq!(
            why,
            ["steady · 5 of 5 completed", "Indexer · 5 of 5 completed"]
        );
    }

    #[test]
    fn a_known_bad_title_loses_even_when_group_and_indexer_otherwise_do_well() {
        let mut history = History::default();
        let bad = offer("Show.S01E01.1080p-GOOD", 1);
        history.record(Some(1), &bad.title, false);
        for i in 2..=10 {
            history.record(Some(1), &format!("Show.S01E{i:02}.1080p-GOOD"), true);
            history.record(Some(2), &format!("Show.S01E{i:02}.1080p-POOR"), false);
        }
        let weaker = offer("Show.S01E01.1080p-POOR", 2);
        assert!(history.score(&bad) < history.score(&weaker));
        assert!(history.score(&weaker) < 0);
        let mut why = Vec::new();
        history.explain(&bad, &mut why);
        assert_eq!(why[0], "Previous download failed");
    }

    #[test]
    fn source_tags_years_and_untrusted_text_are_not_groups() {
        for title in [
            "A.2025.WEB-DL",
            "A-2024",
            "A.2024-2160p",
            "Show-Something",
            "A.2024-x265",
            "A.2024-<script>",
            "A.2024-TRICK.EXTRA",
            "A.2024-DTS",
        ] {
            assert_eq!(group(title), None, "{title}");
        }
    }

    #[test]
    fn terminal_metadata_never_builds_a_group_reputation() {
        for suffix in [
            "hdr10",
            "HDR10Plus",
            "MULTI",
            "Atmos",
            "DoVi",
            "AC3",
            "E-AC3",
            "TrueHD",
            "French",
            "ENG",
            "PROPER",
            "REPACK",
            "AVC",
            "DDP5",
            "WEB-DL",
        ] {
            let name = format!("Paper.Moons.2025.1080p-{suffix}");
            assert_eq!(group(&name), None, "{name}");
        }
        assert_eq!(group("Paper.Moons.2025.1080p.HDR10-Name_2"), Some("Name_2"));
    }
}
