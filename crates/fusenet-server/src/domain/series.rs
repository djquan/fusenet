//! Watched series: the numbers rows are known by, what a user asks of a show, and the state of an
//! episode, which is worked out and never stored (S-D5 of `docs/series/plan.md`).

use std::collections::BTreeSet;

use std::fmt;

use fusenet_tv::Quality;
use fusenet_tv::upgrade::Wish;

use super::{FailKind, NzoId, Timestamp};

row_id! {
    /// A watched show, the number of its row. Never reused: the link to a removed show finds
    /// nothing.
    SeriesId
}

row_id! {
    /// An episode of a watched show, the number of its row. Never reused.
    EpisodeId
}

row_id! {
    /// A search that waits in the queue, the number of its row.
    SearchId
}

row_id! {
    /// Another title of a watched show, the number of its row. Never reused.
    TitleId
}

/// Who says that a show has a title.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TitleSource {
    /// TVmaze lists it.
    Tvmaze,
    /// A person added it.
    Person,
}

/// Which episodes of a new show are monitored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Monitor {
    /// Every episode, those that aired too, so the show is searched for as a whole.
    All,
    /// The episodes that have not aired yet, those with no date included. A new episode of the
    /// show is monitored too.
    Future,
    /// None. A new episode of the show is not monitored either. The show is watched, so an
    /// episode monitored later is wanted.
    None,
    /// Those of the seasons an app asked for.
    Seasons(SeasonsAsked),
}

impl Monitor {
    /// Whether the show is searched for when it is added.
    pub fn searches(&self) -> bool {
        match self {
            Self::All => true,
            Self::Future | Self::None => false,
            Self::Seasons(asked) => asked.search,
        }
    }
}

/// The seasons of a show that an app asks for on somebody's behalf. A new episode of the show goes
/// as its season does: it is monitored when the last one before it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SeasonsAsked {
    /// The seasons whose episodes are monitored.
    pub seasons: BTreeSet<u16>,
    /// Whether a season that starts later is monitored.
    pub new_seasons: bool,
    /// Whether they are searched for now.
    pub search: bool,
}

/// What a user chooses when adding a show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddHow {
    /// What the show is wanted in, and whether a lower resolution will do until it is found.
    pub wish: Wish,
    /// Which episodes are monitored.
    pub monitor: Monitor,
}

/// What a button of the Series pages is about: a show, or a season or an episode of it. An
/// episode that is not the show's names nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SeriesTarget {
    /// A show, every episode of it.
    Show(SeriesId),
    /// A season of a show, as its number says: 0 is the specials.
    Season(SeriesId, u16),
    /// One episode of a show.
    Episode(SeriesId, EpisodeId),
}

impl SeriesTarget {
    /// The show the target is, or is part of.
    pub fn series(self) -> SeriesId {
        match self {
            Self::Show(series) | Self::Season(series, _) | Self::Episode(series, _) => series,
        }
    }
}

/// Who asked for a search.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Asker {
    /// A person, with a Search button. The search is run before those of the watcher, and it
    /// always ends, also when no indexer answers.
    Person,
    /// The watcher itself, or the add of a show. The search waits for an indexer that answers.
    Watcher,
}

/// Why a search grabbed nothing, or not all it looked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchNote {
    /// The show wanted nothing the search names.
    NothingWanted,
    /// The indexers answered, and nothing they listed was grabbed.
    NothingFound,
    /// A release passes the other rules and has a follow-up search scheduled.
    MinimumAge,
    /// The same, and each release of the movie that they listed is a cam or another leak.
    OnlyLeaks,
    /// The same, and they listed the movie in resolutions that are not wanted.
    OtherResolutions,
    /// No indexer answered.
    NoIndexerAnswered,
    /// The library's folder was not there, so nothing was asked for.
    NoLibrary,
}

impl SearchNote {
    const ALL: [Self; 7] = [
        Self::NothingWanted,
        Self::NothingFound,
        Self::MinimumAge,
        Self::OnlyLeaks,
        Self::OtherResolutions,
        Self::NoIndexerAnswered,
        Self::NoLibrary,
    ];

    /// The words of the note, which are also the text the store holds.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NothingWanted => "nothing wanted",
            Self::NothingFound => "nothing found",
            Self::MinimumAge => "waiting for minimum age",
            Self::OnlyLeaks => "only a cam found",
            Self::OtherResolutions => "found only in other resolutions",
            Self::NoIndexerAnswered => "no indexer answered",
            Self::NoLibrary => "the library is not there",
        }
    }

    /// The words a page has for it beside what is looked for. `None` when nothing was looked for.
    pub const fn said(self) -> Option<&'static str> {
        match self {
            Self::NothingWanted => None,
            Self::NothingFound => Some("Not found"),
            Self::MinimumAge => Some("Waiting for minimum age"),
            Self::OnlyLeaks => Some("Only a cam"),
            Self::OtherResolutions => Some("Only other resolutions"),
            Self::NoIndexerAnswered => Some("No indexer answered"),
            Self::NoLibrary => Some("Library not there"),
        }
    }

    /// Whether the search could not be made: the indexers were not reached.
    pub const fn is_failure(self) -> bool {
        matches!(self, Self::NoIndexerAnswered | Self::NoLibrary)
    }

    /// The note a text of the store says. `None` for the notes an earlier version wrote of a
    /// search that became others (`by season`, `by episode`).
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|note| note.as_str() == text)
    }
}

/// How a settled grab ended, as the watcher wrote it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GrabOutcome {
    /// Its job was imported.
    Imported,
    /// Its release was blocked, for this reason.
    Blocked(BlockReason),
}

impl GrabOutcome {
    /// The outcome `series_grab.outcome` holds: `imported`, or the reason.
    pub fn of(text: &str) -> Self {
        if text == "imported" {
            Self::Imported
        } else {
            Self::Blocked(BlockReason::of(text))
        }
    }
}

/// Why the release of a grab is blocked. Its text is what the store holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlockReason {
    /// The user took its job away: `removed`.
    Removed,
    /// Its job failed, in this way: `failed: incomplete`. The kind is `None` for a grab that an
    /// earlier version settled, which kept the engine's message and not the kind.
    Failed(Option<FailKind>),
    /// Its job had no video for these episodes: `no video for S01E08, S01E09`.
    NoVideo(String),
}

impl BlockReason {
    const REMOVED: &str = "removed";
    const FAILED: &str = "failed";
    const NO_VIDEO: &str = "no video for ";

    /// The reason a text of the store says.
    fn of(text: &str) -> Self {
        if text == Self::REMOVED {
            Self::Removed
        } else if let Some(episodes) = text.strip_prefix(Self::NO_VIDEO) {
            Self::NoVideo(episodes.to_owned())
        } else {
            let kind = text
                .strip_prefix(Self::FAILED)
                .and_then(|rest| rest.strip_prefix(": "))
                .and_then(FailKind::parse);
            Self::Failed(kind)
        }
    }
}

impl fmt::Display for BlockReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Removed => f.write_str(Self::REMOVED),
            Self::Failed(None) => f.write_str(Self::FAILED),
            Self::Failed(Some(kind)) => write!(f, "{}: {}", Self::FAILED, kind.as_str()),
            Self::NoVideo(episodes) => write!(f, "{}{episodes}", Self::NO_VIDEO),
        }
    }
}

/// What an episode is, now. It is worked out from the air date, whether it is looked for (its
/// show is watched and it is monitored), the file and a live grab, so it cannot disagree with the
/// job or the clock.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EpisodeState {
    /// It has not aired: its air date is unknown or later than now.
    Unaired,
    /// It aired, is not looked for and has no file.
    Unmonitored,
    /// It aired, is looked for, has no file and no live grab: the watcher looks for it.
    Wanted,
    /// A grab that is not settled holds it, and this is its job.
    Grabbed(NzoId),
    /// A file is imported, of this quality.
    Have(Quality),
}

/// The state of an episode at `now`. The first of these that holds decides it:
///
/// 1. It has a file: [`EpisodeState::Have`].
/// 2. A live grab holds it: [`EpisodeState::Grabbed`], though it has not aired by the clock
///    (a release posted before the air time of a time zone is still being fetched).
/// 3. Its air date is unknown or after `now`: [`EpisodeState::Unaired`].
/// 4. It is not looked for: [`EpisodeState::Unmonitored`]. An episode is looked for when its show
///    is watched and it is monitored itself, and a special with no number never is.
/// 5. [`EpisodeState::Wanted`].
pub fn episode_state(
    aired: Option<Timestamp>,
    looked_for: bool,
    have: Option<Quality>,
    live_grab: Option<&NzoId>,
    now: Timestamp,
) -> EpisodeState {
    if let Some(quality) = have {
        return EpisodeState::Have(quality);
    }
    if let Some(nzo_id) = live_grab {
        return EpisodeState::Grabbed(nzo_id.clone());
    }
    if !has_aired(aired, now) {
        return EpisodeState::Unaired;
    }
    if looked_for {
        EpisodeState::Wanted
    } else {
        EpisodeState::Unmonitored
    }
}

/// Whether an episode with this air date has aired at `now`: the date is known and not after it.
pub fn has_aired(aired: Option<Timestamp>, now: Timestamp) -> bool {
    aired.is_some_and(|at| at <= now)
}

/// Whether an episode counts among the aired of its show and its season, which the pages show
/// as `had/aired`: it has a file, or it has aired and has a number, monitored or not. An episode
/// with a file is always counted, so the aired are never fewer than the had.
pub fn counts_as_aired(
    aired: Option<Timestamp>,
    numbered: bool,
    has_file: bool,
    now: Timestamp,
) -> bool {
    has_file || (numbered && has_aired(aired, now))
}

#[cfg(test)]
mod tests {
    use fusenet_tv::{Resolution, Source};

    use super::*;

    fn at(secs: i64) -> Option<Timestamp> {
        Some(Timestamp::from_secs(secs))
    }

    fn quality() -> Quality {
        Quality {
            resolution: Resolution::R1080,
            source: Source::WebDl,
        }
    }

    fn job() -> NzoId {
        NzoId::parse("SABnzbd_nzo_abcdefgh").unwrap()
    }

    const NOW: Timestamp = Timestamp::from_secs(1_000);

    /// One row of the table: what an episode is made of, and what it is.
    struct Case {
        aired: Option<Timestamp>,
        monitored: bool,
        have: bool,
        grabbed: bool,
        state: EpisodeState,
    }

    fn case(
        aired: Option<Timestamp>,
        monitored: bool,
        have: bool,
        grabbed: bool,
        state: EpisodeState,
    ) -> Case {
        Case {
            aired,
            monitored,
            have,
            grabbed,
            state,
        }
    }

    #[test]
    fn an_episode_is_what_its_date_flag_file_and_grab_make_it() {
        let grab = job();
        let table = [
            case(None, true, false, false, EpisodeState::Unaired),
            case(None, false, false, false, EpisodeState::Unaired),
            case(at(1_001), true, false, false, EpisodeState::Unaired),
            case(at(1_001), false, false, false, EpisodeState::Unaired),
            case(at(1_000), true, false, false, EpisodeState::Wanted),
            case(at(1), true, false, false, EpisodeState::Wanted),
            case(at(1), false, false, false, EpisodeState::Unmonitored),
            case(at(1_000), false, false, false, EpisodeState::Unmonitored),
            case(
                at(1),
                true,
                false,
                true,
                EpisodeState::Grabbed(grab.clone()),
            ),
            case(
                at(1),
                false,
                false,
                true,
                EpisodeState::Grabbed(grab.clone()),
            ),
            case(
                at(1_001),
                true,
                false,
                true,
                EpisodeState::Grabbed(grab.clone()),
            ),
            case(None, true, false, true, EpisodeState::Grabbed(grab.clone())),
            case(at(1), true, true, false, EpisodeState::Have(quality())),
            case(at(1), false, true, false, EpisodeState::Have(quality())),
            case(at(1), true, true, true, EpisodeState::Have(quality())),
            case(None, false, true, false, EpisodeState::Have(quality())),
        ];
        for Case {
            aired,
            monitored,
            have,
            grabbed,
            state,
        } in table
        {
            assert_eq!(
                episode_state(
                    aired,
                    monitored,
                    have.then(quality),
                    grabbed.then_some(&grab),
                    NOW
                ),
                state,
                "aired {aired:?}, monitored {monitored}, file {have}, grab {grabbed}"
            );
        }
    }

    #[test]
    fn an_episode_that_airs_this_second_has_aired() {
        assert!(has_aired(at(1_000), NOW));
        assert!(!has_aired(at(1_001), NOW));
        assert!(!has_aired(None, NOW));
    }

    #[test]
    fn an_episode_counts_as_aired_when_it_has_a_file_or_aired_and_has_a_number() {
        for (aired, numbered, file, counts) in [
            (at(1), true, false, true),
            (at(1_000), true, false, true),
            (at(1), false, false, false),
            (at(1_001), true, false, false),
            (None, true, false, false),
            (at(1_001), false, true, true),
            (None, false, true, true),
        ] {
            assert_eq!(
                counts_as_aired(aired, numbered, file, NOW),
                counts,
                "aired {aired:?}, numbered {numbered}, file {file}"
            );
        }
    }

    #[test]
    fn a_grabs_end_is_read_back_from_the_text_it_is_stored_as() {
        let failures = FailKind::ALL.map(|kind| BlockReason::Failed(Some(kind)));
        let others = [
            BlockReason::Removed,
            BlockReason::Failed(None),
            BlockReason::NoVideo("S01E08, S01E09".to_owned()),
        ];
        for reason in failures.into_iter().chain(others) {
            assert_eq!(
                GrabOutcome::of(&reason.to_string()),
                GrabOutcome::Blocked(reason)
            );
        }
        assert_eq!(GrabOutcome::of("imported"), GrabOutcome::Imported);
        assert_eq!(
            BlockReason::Failed(Some(FailKind::Incomplete)).to_string(),
            "failed: incomplete"
        );
    }

    #[test]
    fn a_failure_an_earlier_version_stored_has_no_kind_and_none_of_its_message() {
        for text in [
            "failed: 5 of 5 segments are missing; the partial files are in /home/dan/work",
            "failed: ",
            "gone",
        ] {
            assert_eq!(
                GrabOutcome::of(text),
                GrabOutcome::Blocked(BlockReason::Failed(None)),
                "{text}"
            );
        }
    }

    #[test]
    fn an_id_is_shown_and_read_as_its_number() {
        assert_eq!(SeriesId::new(7).to_string(), "7");
        assert_eq!("42".parse::<EpisodeId>().unwrap().get(), 42);
        assert!("x".parse::<SeriesId>().is_err());
        assert!("".parse::<SeriesId>().is_err());
        assert!("4 2".parse::<SeriesId>().is_err());
    }
}
