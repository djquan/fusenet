//! Watched series: the numbers rows are known by, what a user asks of a show, and the state of an
//! episode, which is worked out and never stored (S-D5 of `docs/series/plan.md`).

use std::fmt;
use std::num::ParseIntError;
use std::str::FromStr;

use fusenet_tv::Quality;
use fusenet_tv::choose::ResolutionFilter;

use super::{NzoId, Timestamp};

macro_rules! row_id {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(i64);

        impl $name {
            /// The row `id` names. Nothing says a row has it.
            pub const fn new(id: i64) -> Self {
                Self(id)
            }

            /// The number.
            pub const fn get(self) -> i64 {
                self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.fmt(f)
            }
        }

        impl FromStr for $name {
            type Err = ParseIntError;

            fn from_str(text: &str) -> Result<Self, ParseIntError> {
                text.parse().map(Self)
            }
        }
    };
}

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

/// Which episodes of a new show are monitored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Monitor {
    /// Every episode, those that aired too, so the show is searched for as a whole.
    All,
    /// The episodes that have not aired yet, those with no date included. A new episode of the
    /// show is monitored too.
    Future,
    /// None. A new episode of the show is not monitored either. The show is watched, so an
    /// episode monitored later is wanted.
    None,
}

/// What a user chooses when adding a show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AddHow {
    /// The resolutions the show is wanted in.
    pub resolution: ResolutionFilter,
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

/// How a settled grab ended, as the watcher wrote it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GrabOutcome {
    /// Its job was imported.
    Imported,
    /// Its release was blocked, for this reason: `removed`, `failed: …`, `no video for S01E08`.
    Blocked(String),
}

impl GrabOutcome {
    /// The outcome `series_grab.outcome` holds: `imported`, or the reason.
    pub fn of(text: &str) -> Self {
        if text == "imported" {
            Self::Imported
        } else {
            Self::Blocked(text.to_owned())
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
/// as `had/aired`: it has a file, or it has aired and is looked for (see [`episode_state`]). An
/// episode with a file is always counted, so the aired are never fewer than the had.
pub fn counts_as_aired(
    aired: Option<Timestamp>,
    looked_for: bool,
    has_file: bool,
    now: Timestamp,
) -> bool {
    has_file || (looked_for && has_aired(aired, now))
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
    fn an_episode_counts_as_aired_when_it_has_a_file_or_aired_and_is_monitored() {
        for (aired, monitored, file, counts) in [
            (at(1), true, false, true),
            (at(1_000), true, false, true),
            (at(1), false, false, false),
            (at(1_001), true, false, false),
            (None, true, false, false),
            (at(1_001), false, true, true),
            (None, false, true, true),
        ] {
            assert_eq!(
                counts_as_aired(aired, monitored, file, NOW),
                counts,
                "aired {aired:?}, monitored {monitored}, file {file}"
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
