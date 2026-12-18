//! Scoring one release, and picking one, for an episode and a quality profile.
//!
//! Nothing here reads the network or the store. A caller fills a [`ReleaseCandidate`]
//! from the release it already has.

use super::{Quality, QualityProfile};

/// A release reduced to the fields scoring reads.
///
/// The title and the size come from the release. `season` and `episode` are set when the
/// caller already parsed them. `quality` is set when the caller already knows it, and then
/// the title is not parsed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseCandidate {
    /// The release title.
    pub title: String,
    /// The season attribute, when the indexer sent one.
    pub season: Option<u32>,
    /// The episode attribute, when the indexer sent one.
    pub episode: Option<u32>,
    /// The size in bytes, when known.
    pub size: Option<u64>,
    /// A quality the caller already decided. The title is not parsed when this is set.
    pub quality: Option<Quality>,
}

/// Why [`score`] rejected a release.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RejectReason {
    /// The title has `sample` as its own word.
    Sample,
    /// The title names a different episode, or the hints do when the title names none.
    WrongEpisode,
    /// No quality was set, and the title does not name a source and a resolution.
    UnknownQuality,
    /// The quality is not an allowed item of the profile.
    NotAllowed,
}

/// What [`score`] decided for one release.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScoreOutcome {
    /// The release is not grabbed.
    Reject {
        /// Why it was rejected.
        reason: RejectReason,
    },
    /// The release may be grabbed.
    ///
    /// `score` is the index of the allowed item in [`QualityProfile::items`]. A higher
    /// index is a better slot. A slot below [`QualityProfile::cutoff`] is still an accept.
    Accept {
        /// The quality used, from the candidate or from the title.
        quality: Quality,
        /// The index of that quality's allowed item.
        score: i32,
    },
}

/// Accepts or rejects one release for `want_season` and `want_episode`.
///
/// A title with the word `sample` is rejected before anything else. A title that names a
/// different `SxxExx` is rejected, and so is a season or episode hint that disagrees when
/// the title names no episode. The quality is [`ReleaseCandidate::quality`] when it is set,
/// and otherwise [`Quality::from_title`]. A quality the profile does not allow is rejected.
pub fn score(
    profile: &QualityProfile,
    want_season: u32,
    want_episode: u32,
    release: &ReleaseCandidate,
) -> ScoreOutcome {
    if is_sample(&release.title) {
        return ScoreOutcome::Reject {
            reason: RejectReason::Sample,
        };
    }
    if wrong_episode(release, want_season, want_episode) {
        return ScoreOutcome::Reject {
            reason: RejectReason::WrongEpisode,
        };
    }
    let Some(quality) = release
        .quality
        .or_else(|| Quality::from_title(&release.title))
    else {
        return ScoreOutcome::Reject {
            reason: RejectReason::UnknownQuality,
        };
    };
    let Some(score) = allowed_score(profile, quality) else {
        return ScoreOutcome::Reject {
            reason: RejectReason::NotAllowed,
        };
    };
    ScoreOutcome::Accept { quality, score }
}

/// The best accepted release, as its index and outcome, or `None` when none are accepted.
///
/// The higher [`ScoreOutcome::Accept`] score wins. That score is the quality's index in
/// [`QualityProfile::items`], and [`QualityProfile::cutoff`] is one of those indexes when
/// the cutoff is in the list. A quality below the cutoff therefore scores lower, and it is
/// the winner only when every release on the cutoff or above it was rejected. The same
/// score keeps the larger size. A missing size counts as zero, so a known size wins the
/// tie. Equal size keeps the earlier release.
pub fn pick(
    profile: &QualityProfile,
    want_season: u32,
    want_episode: u32,
    releases: &[ReleaseCandidate],
) -> Option<(usize, ScoreOutcome)> {
    let mut best: Option<Ranked> = None;
    for (index, release) in releases.iter().enumerate() {
        let outcome = score(profile, want_season, want_episode, release);
        let ScoreOutcome::Accept { score, .. } = outcome else {
            continue;
        };
        let size = release.size.unwrap_or(0);
        let wins = best
            .as_ref()
            .is_none_or(|best| (score, size) > (best.score, best.size));
        if wins {
            best = Some(Ranked {
                index,
                outcome,
                score,
                size,
            });
        }
    }
    best.map(|ranked| (ranked.index, ranked.outcome))
}

struct Ranked {
    index: usize,
    outcome: ScoreOutcome,
    score: i32,
    size: u64,
}

fn allowed_score(profile: &QualityProfile, quality: Quality) -> Option<i32> {
    let index = profile
        .items
        .iter()
        .position(|item| item.allowed && item.quality == quality)?;
    i32::try_from(index).ok()
}

fn is_sample(title: &str) -> bool {
    title
        .as_bytes()
        .split(|byte| !byte.is_ascii_alphanumeric())
        .any(|word| word.eq_ignore_ascii_case(b"sample"))
}

fn wrong_episode(release: &ReleaseCandidate, want_season: u32, want_episode: u32) -> bool {
    if let Some((_, season, episodes)) = named_episodes(&release.title) {
        return season != want_season || !episodes.contains(&want_episode);
    }
    release.season.is_some_and(|season| season != want_season)
        || release
            .episode
            .is_some_and(|episode| episode != want_episode)
}

/// The first `SxxExx` that stands alone in `title`, including `S01E02E03` and `S01.E02`.
///
/// The season is 1 to 3 digits and each episode is 1 to 4, with one separator allowed
/// before `E`, which is how `series_key` reads a release name. A mark glued to a word
/// does not count. Further episodes (`E03`, `-E03`) are part of the same mark.
pub(crate) fn named_episodes(title: &str) -> Option<(&str, u32, Vec<u32>)> {
    let bytes = title.as_bytes();
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at].eq_ignore_ascii_case(&b's')
            && left_edge(bytes, at)
            && let Some((season, episodes)) = mark_at(bytes, at)
        {
            return Some((&title[..at], season, episodes));
        }
        at += 1;
    }
    None
}

fn left_edge(bytes: &[u8], at: usize) -> bool {
    at == 0 || !bytes[at - 1].is_ascii_alphanumeric()
}

fn mark_at(bytes: &[u8], start: usize) -> Option<(u32, Vec<u32>)> {
    let mut at = start + 1;
    let (season, used) = take_digits(bytes, at, 1, 3)?;
    at += used;
    if bytes.get(at).copied().is_some_and(is_separator) {
        at += 1;
    }
    if !bytes.get(at).copied().is_some_and(is_e) {
        return None;
    }
    at += 1;
    let (episode, used) = take_digits(bytes, at, 1, 4)?;
    at += used;
    let mut episodes = vec![episode];
    loop {
        let mut look = at;
        if bytes.get(look).copied().is_some_and(is_separator) {
            look += 1;
        }
        if !bytes.get(look).copied().is_some_and(is_e) {
            break;
        }
        let Some((extra, used)) = take_digits(bytes, look + 1, 1, 4) else {
            break;
        };
        episodes.push(extra);
        at = look + 1 + used;
    }
    if bytes.get(at).is_some_and(u8::is_ascii_alphanumeric) {
        return None;
    }
    Some((season, episodes))
}

fn is_e(byte: u8) -> bool {
    byte.eq_ignore_ascii_case(&b'e')
}

/// The separators `series_key` allows inside a release name.
fn is_separator(byte: u8) -> bool {
    matches!(byte, b' ' | b'.' | b'_' | b'-' | b'+')
}

fn take_digits(bytes: &[u8], at: usize, least: usize, most: usize) -> Option<(u32, usize)> {
    let rest = bytes.get(at..)?;
    let len = rest.iter().take_while(|byte| byte.is_ascii_digit()).count();
    if !(least..=most).contains(&len) {
        return None;
    }
    let value = std::str::from_utf8(&rest[..len]).ok()?.parse().ok()?;
    Some((value, len))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::media::QualityItem;

    fn ladder() -> QualityProfile {
        QualityProfile {
            id: 1,
            name: "ladder".to_owned(),
            cutoff: Quality::Web1080,
            items: [
                Quality::Hdtv720,
                Quality::Web720,
                Quality::Web1080,
                Quality::Bluray1080,
            ]
            .into_iter()
            .map(|quality| QualityItem {
                quality,
                allowed: true,
            })
            .collect(),
        }
    }

    fn release(title: &str) -> ReleaseCandidate {
        ReleaseCandidate {
            title: title.to_owned(),
            season: None,
            episode: None,
            size: None,
            quality: None,
        }
    }

    fn sized(title: &str, size: Option<u64>) -> ReleaseCandidate {
        let mut release = release(title);
        release.size = size;
        release
    }

    fn hinted(
        title: &str,
        season: Option<u32>,
        episode: Option<u32>,
        quality: Option<Quality>,
    ) -> ReleaseCandidate {
        ReleaseCandidate {
            title: title.to_owned(),
            season,
            episode,
            size: None,
            quality,
        }
    }

    fn accept(quality: Quality, score: i32) -> ScoreOutcome {
        ScoreOutcome::Accept { quality, score }
    }

    fn reject(reason: RejectReason) -> ScoreOutcome {
        ScoreOutcome::Reject { reason }
    }

    #[test]
    fn a_title_names_a_quality_only_when_it_has_a_source_and_a_resolution() {
        let table = [
            ("Show.S01E01.1080p.WEB-DL-GRP", Some(Quality::Web1080)),
            ("Show.S01E01.1080p.WEBRip-GRP", Some(Quality::Web1080)),
            ("Show.S01E01.1080p.WEBDL-GRP", Some(Quality::Web1080)),
            ("Show.S01E01.1080p.WEB-RIP-GRP", Some(Quality::Web1080)),
            ("Show.S01E01.720p.WEB-DL", Some(Quality::Web720)),
            ("Show.S01E01.2160p.WEB-DL", Some(Quality::Web2160)),
            ("Show.S01E01.4K.WEB-DL", Some(Quality::Web2160)),
            ("Show.S01E01.1080p.WEB.h264", Some(Quality::Web1080)),
            ("Show.S01E01.720p.HDTV.x264", Some(Quality::Hdtv720)),
            ("Show.S01E01.1080p.HDTV", Some(Quality::Hdtv1080)),
            ("Show.S01E01.720p.BDRip", Some(Quality::Bluray720)),
            ("Show.S01E01.1080p.BluRay", Some(Quality::Bluray1080)),
            ("Show.S01E01.1080p.Blu-Ray", Some(Quality::Bluray1080)),
            ("Show.S01E01.2160p.BluRay", Some(Quality::Bluray2160)),
            ("show.s01e01.1080p.web-dl", Some(Quality::Web1080)),
            (
                "Paper.Comets.S06E03.1080p.WEB-DL.DDP5.1.H.264-FUSE",
                Some(Quality::Web1080),
            ),
            (
                "Glass.Harbor.Part.Two.2024.2160p.UHD.BluRay.REMUX.HDR",
                Some(Quality::Bluray2160),
            ),
            (
                "Pioneer.One.S01E01.1080p.WEB.h264-FUSE",
                Some(Quality::Web1080),
            ),
            ("The.Web.S01E01.1080p.BluRay", Some(Quality::Bluray1080)),
            ("Show.S01E01.1080p", None),
            ("Show.S01E01.WEB-DL", None),
            ("Show.S01E01.2160p.HDTV", None),
            ("Show.S01E01.HDTV", None),
        ];
        for (title, expected) in table {
            assert_eq!(Quality::from_title(title), expected, "{title}");
        }
    }

    #[test]
    fn a_closer_source_and_resolution_beat_a_wider_pair() {
        // `HDTV` sits on `1080p`. `WEB-DL` is the wider pair, so the title is HDTV.
        let table = [
            ("Show.S01E01.720p.1080p.WEB-DL", Some(Quality::Web1080)),
            ("Show.S01E01.1080p.WEB-DL.HDTV", Some(Quality::Web1080)),
            ("Show.S01E01.1080p.HDTV.WEB-DL", Some(Quality::Hdtv1080)),
            (
                "Show.S01E01.2160p.HDTV.1080p.WEB-DL",
                Some(Quality::Web1080),
            ),
        ];
        for (title, expected) in table {
            assert_eq!(Quality::from_title(title), expected, "{title}");
        }
    }

    #[test]
    fn score_rejects_a_sample_a_wrong_episode_an_unnamed_quality_and_a_forbidden_one() {
        let profile = ladder();
        let want = |title: &str| score(&profile, 1, 3, &release(title));
        let table = [
            ("Show.S01E03.1080p.WEB-DL-GRP", accept(Quality::Web1080, 2)),
            ("Show.S01E03.720p.HDTV", accept(Quality::Hdtv720, 0)),
            ("Show.S01E03.720p.WEB-DL", accept(Quality::Web720, 1)),
            ("Show.S01E03.1080p.BluRay", accept(Quality::Bluray1080, 3)),
            ("show.s01.e03.720p.web-dl", accept(Quality::Web720, 1)),
            ("Show S01E03 1080p WEB-DL", accept(Quality::Web1080, 2)),
            ("Show.S01E02E03.1080p.WEB-DL", accept(Quality::Web1080, 2)),
            ("Show.S01E02-E03.1080p.WEB-DL", accept(Quality::Web1080, 2)),
            (
                "Show.S10E100.1080p.WEB-DL",
                reject(RejectReason::WrongEpisode),
            ),
            (
                "Show.S01E03.1080p.WEB-DL.sample",
                reject(RejectReason::Sample),
            ),
            (
                "Show.S01E03.SAMPLE.1080p.WEB-DL",
                reject(RejectReason::Sample),
            ),
            ("Show.S02E01.sample", reject(RejectReason::Sample)),
            (
                "My.Sample.Show.S01E03.1080p.WEB-DL",
                reject(RejectReason::Sample),
            ),
            (
                "Show.S01E03.samples.1080p.WEB-DL",
                accept(Quality::Web1080, 2),
            ),
            (
                "Show.S02E03.1080p.WEB-DL",
                reject(RejectReason::WrongEpisode),
            ),
            (
                "Show.S01E04.1080p.WEB-DL",
                reject(RejectReason::WrongEpisode),
            ),
            (
                "Show.S01E02E04.1080p.WEB-DL",
                reject(RejectReason::WrongEpisode),
            ),
            ("Show.S02E01", reject(RejectReason::WrongEpisode)),
            ("Show.S01E03.1080p", reject(RejectReason::UnknownQuality)),
            ("Show.S01E03.WEB-DL", reject(RejectReason::UnknownQuality)),
            (
                "Show.S01E03.2160p.HDTV",
                reject(RejectReason::UnknownQuality),
            ),
            ("", reject(RejectReason::UnknownQuality)),
            ("Show.S01E03.2160p.WEB-DL", reject(RejectReason::NotAllowed)),
            ("Show.S01E03.2160p.BluRay", reject(RejectReason::NotAllowed)),
            // Glued to a word, so it is not a different episode.
            ("Show.XS01E09.1080p.WEB-DL", accept(Quality::Web1080, 2)),
            ("Show.S01E03x.1080p.WEB-DL", accept(Quality::Web1080, 2)),
            ("Show.1x09.1080p.WEB-DL", accept(Quality::Web1080, 2)),
            (
                "Show.S01E02.Extra.1080p.WEB-DL",
                reject(RejectReason::WrongEpisode),
            ),
        ];
        for (title, expected) in table {
            assert_eq!(want(title), expected, "{title}");
        }

        let any = QualityProfile::any(4);
        assert_eq!(
            score(&any, 1, 3, &release("Show.S01E03.720p.HDTV")),
            accept(Quality::Hdtv720, 0)
        );
    }

    #[test]
    fn hints_name_the_episode_when_the_title_does_not_and_a_clear_title_wins() {
        let profile = ladder();
        let judge = |release: ReleaseCandidate| score(&profile, 1, 3, &release);
        assert_eq!(
            judge(hinted("Show.1080p.WEB-DL", Some(2), None, None)),
            reject(RejectReason::WrongEpisode)
        );
        assert_eq!(
            judge(hinted("Show.1080p.WEB-DL", None, Some(9), None)),
            reject(RejectReason::WrongEpisode)
        );
        assert_eq!(
            judge(hinted("Show.1080p.WEB-DL", Some(1), Some(3), None)),
            accept(Quality::Web1080, 2)
        );
        assert_eq!(
            judge(hinted("Show.1080p.WEB-DL", None, None, None)),
            accept(Quality::Web1080, 2),
            "no episode in the title or the hints is not a mismatch"
        );
        assert_eq!(
            judge(hinted("Show.S01E03.720p.HDTV", Some(2), Some(9), None,)),
            accept(Quality::Hdtv720, 0),
            "the title names the wanted episode"
        );
        assert_eq!(
            judge(hinted("Show.S01E09.1080p.WEB-DL", Some(1), Some(3), None,)),
            reject(RejectReason::WrongEpisode),
            "the title names a different episode"
        );
    }

    #[test]
    fn a_known_quality_is_used_and_the_title_is_not_parsed() {
        let profile = ladder();
        assert_eq!(
            score(
                &profile,
                1,
                3,
                &hinted("no tokens here", None, None, Some(Quality::Web720)),
            ),
            accept(Quality::Web720, 1)
        );
        assert_eq!(
            score(
                &profile,
                1,
                3,
                &hinted(
                    "Show.S01E03.1080p.BluRay",
                    None,
                    None,
                    Some(Quality::Web720),
                ),
            ),
            accept(Quality::Web720, 1)
        );
        assert_eq!(
            score(
                &profile,
                1,
                3,
                &hinted(
                    "Show.S01E03.1080p.WEB-DL",
                    None,
                    None,
                    Some(Quality::Bluray2160),
                ),
            ),
            reject(RejectReason::NotAllowed)
        );
        assert_eq!(
            score(
                &profile,
                1,
                3,
                &hinted(
                    "Show.S01E03.sample.1080p.WEB-DL",
                    None,
                    None,
                    Some(Quality::Web1080),
                ),
            ),
            reject(RejectReason::Sample)
        );
    }

    #[test]
    fn pick_prefers_a_higher_slot_and_keeps_one_below_the_cutoff_when_it_must() {
        let profile = ladder();
        let hdtv = sized("Show.S01E03.720p.HDTV", Some(9_000_000_000));
        let web720 = sized("Show.S01E03.720p.WEB-DL", Some(8_000_000_000));
        let web = sized("Show.S01E03.1080p.WEB-DL", Some(1_000));
        let bluray = sized("Show.S01E03.1080p.BluRay", Some(2_000));

        assert_eq!(pick(&profile, 1, 3, &[]), None);
        assert_eq!(
            pick(
                &profile,
                1,
                3,
                &[
                    release("Show.S01E03.1080p.WEB-DL.sample"),
                    release("Show.S02E03.1080p.WEB-DL"),
                ],
            ),
            None
        );
        assert_eq!(
            pick(&profile, 1, 3, std::slice::from_ref(&hdtv)),
            Some((0, accept(Quality::Hdtv720, 0))),
            "below the cutoff is grabbed when nothing meets it"
        );
        assert_eq!(
            pick(&profile, 1, 3, &[hdtv.clone(), web720.clone()]),
            Some((1, accept(Quality::Web720, 1))),
            "the higher slot wins inside the below-cutoff group"
        );
        assert_eq!(
            pick(&profile, 1, 3, &[hdtv.clone(), web.clone()]),
            Some((1, accept(Quality::Web1080, 2)))
        );
        assert_eq!(
            pick(&profile, 1, 3, &[web.clone(), bluray.clone()]),
            Some((1, accept(Quality::Bluray1080, 3))),
            "above the cutoff beats the cutoff"
        );
        assert_eq!(
            pick(
                &profile,
                1,
                3,
                &[release("Show.S01E03.SAMPLE.1080p.BluRay"), bluray.clone(),],
            ),
            Some((1, accept(Quality::Bluray1080, 3)))
        );

        let any = QualityProfile::any(1);
        let mut seeded = [
            sized("Show.S01E01.720p.HDTV", Some(9_000_000_000)),
            release("Show.S01E01.2160p.BluRay"),
            release("Show.S01E01.1080p.WEB-DL"),
        ];
        seeded[1].size = Some(1);
        assert_eq!(
            pick(&any, 1, 1, &seeded),
            Some((1, accept(Quality::Bluray2160, 7)))
        );

        // The cutoff is not an item. The higher slot still wins, and nothing is rejected
        // for sitting below a cutoff the profile does not list.
        let unlisted = QualityProfile {
            id: 1,
            name: "unlisted".to_owned(),
            cutoff: Quality::Hdtv720,
            items: [Quality::Web720, Quality::Web1080]
                .into_iter()
                .map(|quality| QualityItem {
                    quality,
                    allowed: true,
                })
                .collect(),
        };
        assert_eq!(
            pick(
                &unlisted,
                1,
                3,
                &[
                    release("Show.S01E03.720p.WEB-DL"),
                    release("Show.S01E03.1080p.WEB-DL"),
                ],
            ),
            Some((1, accept(Quality::Web1080, 1)))
        );
    }

    #[test]
    fn the_same_quality_prefers_the_larger_file() {
        let profile = ladder();
        let small = sized("Show.S01E03.1080p.BluRay", Some(100));
        let large = sized("Show.S01E03.1080p.BluRay", Some(500));
        let unknown = release("Show.S01E03.1080p.BluRay");
        let bluray = accept(Quality::Bluray1080, 3);

        assert_eq!(
            pick(&profile, 1, 3, &[small.clone(), large.clone()]),
            Some((1, bluray))
        );
        assert_eq!(
            pick(&profile, 1, 3, &[large.clone(), small.clone()]),
            Some((0, bluray))
        );
        assert_eq!(
            pick(
                &profile,
                1,
                3,
                &[small.clone(), sized("Show.S01E03.1080p.BluRay", Some(100))],
            ),
            Some((0, bluray)),
            "equal size keeps the earlier release"
        );
        assert_eq!(
            pick(&profile, 1, 3, &[unknown.clone(), unknown.clone()]),
            Some((0, bluray))
        );
        assert_eq!(
            pick(&profile, 1, 3, &[unknown.clone(), small.clone()]),
            Some((1, bluray)),
            "a missing size counts as zero"
        );
        assert_eq!(pick(&profile, 1, 3, &[small, unknown]), Some((0, bluray)));
    }

    #[test]
    fn a_quality_the_profile_turns_off_is_not_picked() {
        let profile = QualityProfile {
            id: 1,
            name: "web off".to_owned(),
            cutoff: Quality::Web1080,
            items: vec![
                QualityItem {
                    quality: Quality::Hdtv720,
                    allowed: true,
                },
                QualityItem {
                    quality: Quality::Web1080,
                    allowed: false,
                },
                QualityItem {
                    quality: Quality::Bluray1080,
                    allowed: true,
                },
            ],
        };
        let releases = [
            release("Show.S01E03.1080p.WEB-DL"),
            sized("Show.S01E03.720p.HDTV", Some(50)),
            release("Show.S01E03.1080p.BluRay"),
        ];
        assert_eq!(
            score(&profile, 1, 3, &releases[0]),
            reject(RejectReason::NotAllowed)
        );
        assert_eq!(
            pick(&profile, 1, 3, &releases[..2]),
            Some((1, accept(Quality::Hdtv720, 0)))
        );
        assert_eq!(
            pick(&profile, 1, 3, &releases),
            Some((2, accept(Quality::Bluray1080, 2)))
        );
    }

    #[test]
    fn a_better_slot_later_in_a_long_list_beats_a_larger_file() {
        let profile = QualityProfile::any(1);
        let mut releases = Vec::new();
        for n in 0..1_000u64 {
            releases.push(sized("Show.S01E03.720p.HDTV", Some(1_000_000 + n)));
        }
        releases[999] = sized("Show.S01E03.2160p.BluRay", Some(1));
        assert_eq!(
            pick(&profile, 1, 3, &releases),
            Some((999, accept(Quality::Bluray2160, 7)))
        );
    }
}
