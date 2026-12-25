//! Watched movies: when one can be had, and the state of one, which is worked out and never stored
//! as an episode's is.

use fusenet_tv::Quality;

use super::{NzoId, Timestamp};

row_id! {
    /// A watched movie, the number of its row. Never reused: the link to a removed movie finds
    /// nothing.
    MovieId
}

/// How long after it came to cinemas a movie with no other date is looked for, in seconds: 90
/// days.
pub const HOME_AFTER_CINEMAS_SECS: i64 = 90 * 86_400;

/// When the watcher starts looking for a movie.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Availability {
    Announced,
    InCinemas,
    #[default]
    Released,
}

impl Availability {
    pub fn name(self) -> &'static str {
        match self {
            Self::Announced => "announced",
            Self::InCinemas => "inCinemas",
            Self::Released => "released",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        [Self::Released, Self::InCinemas, Self::Announced]
            .into_iter()
            .find(|choice| choice.name() == value)
    }
}

/// The days a movie comes out in the region of the settings, each the start of the day in UTC.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReleaseDates {
    pub availability: Availability,
    /// In cinemas.
    pub cinemas: Option<Timestamp>,
    /// To stream or to buy as a file.
    pub digital: Option<Timestamp>,
    /// On disc.
    pub physical: Option<Timestamp>,
}

/// How long a release day goes on in the Americas after it began in UTC, in seconds: 30 hours, which is
/// one in the morning in New York. A day has no time, and is told of as coming until it is over.
const DAY_LASTS_SECS: i64 = 30 * 3_600;

/// Whether the release day that begins at `day` in UTC is ahead at `now`, or is today.
pub fn is_day_ahead(day: Timestamp, now: Timestamp) -> bool {
    day.secs() + DAY_LASTS_SECS > now.secs()
}

impl ReleaseDates {
    /// The day it comes out at home: the earlier of the digital and the physical one.
    pub fn home(self) -> Option<Timestamp> {
        [self.digital, self.physical].into_iter().flatten().min()
    }

    /// Earliest day for automatic searches. With no home date the default waits 90 days
    /// after cinemas. A movie released straight to streaming can skip cinemas.
    pub fn sought_from(self) -> Option<Timestamp> {
        match self.availability {
            Availability::Announced => Some(Timestamp::from_secs(0)),
            Availability::InCinemas => [self.cinemas, self.home()].into_iter().flatten().min(),
            Availability::Released => self.released(),
        }
    }

    /// The expected home release, including the fallback for an unknown date.
    pub fn released(self) -> Option<Timestamp> {
        self.home().or_else(|| {
            self.cinemas
                .map(|at| Timestamp::from_secs(at.secs().saturating_add(HOME_AFTER_CINEMAS_SECS)))
        })
    }
}

/// What a movie is, now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MovieState {
    /// No date is known.
    Announced,
    /// It comes to cinemas on this day.
    ToCinemas(Timestamp),
    /// It is in cinemas, and no day is known for home.
    InCinemas,
    /// It comes out at home on this day.
    ToHome(Timestamp),
    /// It is out, is not looked for and has no file.
    Unmonitored,
    /// It is out, is looked for, has no file and no live grab: the watcher looks for it.
    Wanted,
    /// A grab that is not settled is of it, and this is its job.
    Grabbed(NzoId),
    /// A file is imported, of this quality.
    Have(Quality),
}

/// The state of a movie at `now`. The first of these that holds decides it: a file, a live grab,
/// a day it is [looked for from](ReleaseDates::sought_from) that is unknown or after `now` (then
/// it is where it can be seen: in cinemas, or on its way there or home), not looked for, else
/// wanted.
pub fn movie_state(
    dates: ReleaseDates,
    monitored: bool,
    have: Option<Quality>,
    live_grab: Option<&NzoId>,
    now: Timestamp,
) -> MovieState {
    if let Some(quality) = have {
        return MovieState::Have(quality);
    }
    if let Some(job) = live_grab {
        return MovieState::Grabbed(job.clone());
    }
    if dates.sought_from().is_some_and(|from| from <= now) {
        return if monitored {
            MovieState::Wanted
        } else {
            MovieState::Unmonitored
        };
    }
    match (dates.home(), dates.cinemas) {
        (home, Some(cinemas)) if cinemas > now && home.is_none_or(|home| home > cinemas) => {
            MovieState::ToCinemas(cinemas)
        }
        (Some(home), _) => MovieState::ToHome(home),
        (None, Some(_)) => MovieState::InCinemas,
        (None, None) => MovieState::Announced,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: i64 = 86_400;
    const NOW: Timestamp = Timestamp::from_secs(1_000 * DAY);

    fn day(day: i64) -> Option<Timestamp> {
        Some(Timestamp::from_secs((1_000 + day) * DAY))
    }

    fn dates(cinemas: Option<i64>, digital: Option<i64>, physical: Option<i64>) -> ReleaseDates {
        ReleaseDates {
            availability: Availability::default(),
            cinemas: cinemas.and_then(day),
            digital: digital.and_then(day),
            physical: physical.and_then(day),
        }
    }

    fn state(dates: ReleaseDates) -> MovieState {
        movie_state(dates, true, None, None, NOW)
    }

    #[test]
    fn a_movie_is_looked_for_from_its_first_day_at_home_or_ninety_days_after_cinemas() {
        for (dates, from) in [
            (dates(Some(-10), Some(5), Some(30)), day(5)),
            (dates(Some(-10), Some(50), Some(30)), day(30)),
            (dates(Some(-10), None, None), day(80)),
            (dates(None, None, Some(3)), day(3)),
            (dates(None, None, None), None),
        ] {
            assert_eq!(dates.sought_from(), from, "{dates:?}");
        }
    }

    #[test]
    fn a_movie_that_is_not_out_says_when_it_is() {
        for (dates, is) in [
            (dates(None, None, None), MovieState::Announced),
            (
                dates(Some(20), Some(60), None),
                MovieState::ToCinemas(day(20).unwrap()),
            ),
            (
                dates(Some(20), None, None),
                MovieState::ToCinemas(day(20).unwrap()),
            ),
            (dates(Some(-5), None, None), MovieState::InCinemas),
            (
                dates(Some(-5), Some(9), None),
                MovieState::ToHome(day(9).unwrap()),
            ),
            (
                dates(None, Some(9), None),
                MovieState::ToHome(day(9).unwrap()),
            ),
            (
                dates(Some(9), Some(9), None),
                MovieState::ToHome(day(9).unwrap()),
            ),
        ] {
            assert_eq!(state(dates), is, "{dates:?}");
        }
    }

    #[test]
    fn a_movie_that_is_out_is_wanted_from_the_day_itself_when_it_is_monitored() {
        for dates in [
            dates(None, Some(0), None),
            dates(Some(-90), None, None),
            dates(Some(20), Some(-1), None),
        ] {
            assert_eq!(state(dates), MovieState::Wanted, "{dates:?}");
            assert_eq!(
                movie_state(dates, false, None, None, NOW),
                MovieState::Unmonitored
            );
        }
    }

    #[test]
    fn a_file_comes_before_a_grab_and_a_grab_before_a_date() {
        let job = NzoId::parse("SABnzbd_nzo_abcdefgh").unwrap();
        let ahead = dates(Some(20), None, None);
        let quality = Quality::default();
        assert_eq!(
            movie_state(ahead, true, Some(quality), Some(&job), NOW),
            MovieState::Have(quality)
        );
        assert_eq!(
            movie_state(ahead, false, None, Some(&job), NOW),
            MovieState::Grabbed(job)
        );
    }
}
