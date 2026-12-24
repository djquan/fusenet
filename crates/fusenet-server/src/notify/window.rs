//! When the events of a topic are told of, and whether they are news. Pure: it reads the events
//! and the time.

use crate::domain::Timestamp;
use crate::domain::notice::Event;
use crate::store::NoticeTopic;

/// How long after the last event of a topic it is told of, in seconds, so that episodes that land
/// one after the other are one message.
const QUIET_SECS: i64 = 30;

/// The same of a service that stopped or works again, which often is over at once.
pub(super) const SETTLED_SECS: i64 = 120;

/// How long the events of a topic wait for more at most, in seconds.
const MOST_SECS: i64 = 300;

/// How long after a service was said to work it is said to have stopped again, in seconds, by how many
/// stops of it were told of in a week: an hour after the first, then two, four, eight, sixteen, and a
/// day. A service that flaps is told of less and less.
const FLAPS_SECS: [i64; 6] = [3_600, 7_200, 14_400, 28_800, 57_600, 86_400];

/// How long the stops that make a service one that flaps are counted, in seconds: a week.
const FLAPS_WITHIN_SECS: i64 = 7 * 86_400;

/// A stop that lasts this long is told of however often the service flapped, in seconds: six hours.
const LASTS_SECS: i64 = 6 * 3_600;

/// How long after it was told of the same matter is news again, in seconds.
const REMIND_SECS: i64 = 6 * 3_600;

/// How long after a service was said to have stopped the same is news again, in seconds: a week.
/// One that was taken out of the settings meanwhile never said that it works.
pub(super) const STILL_SECS: i64 = 7 * 86_400;

/// What to do with the events of a topic now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Their window is open: more may come.
    Wait,
    /// They come to what was told already, or to nothing.
    NoNews,
    /// They come to this.
    Tell(Event),
}

/// Judges the events of a topic at `now`.
pub fn judge(topic: &NoticeTopic, now: Timestamp) -> Verdict {
    // A time after now was written by a clock that was ahead: it is long ago.
    let ages = |at: Timestamp| match now.secs().saturating_sub(at.secs()) {
        ago if ago < 0 => i64::MAX,
        ago => ago,
    };
    let (Some(first), Some(last)) = (topic.waiting.first(), topic.waiting.last()) else {
        return Verdict::NoNews;
    };
    let quiet = match last.event {
        Event::Stopped { .. } | Event::Works { .. } => SETTLED_SECS,
        _ => QUIET_SECS,
    };
    if ages(last.at) < quiet && ages(first.at) < MOST_SECS {
        return Verdict::Wait;
    }
    let events = topic.waiting.iter().map(|waiting| waiting.event.clone());
    let Some(joined) = events.reduce(Event::join) else {
        return Verdict::NoNews;
    };
    let told = topic.told.as_ref().map(|(at, event)| (ages(*at), event));
    match (&joined, told) {
        (Event::Stopped { .. }, Some((ago, Event::Stopped { .. }))) if ago < STILL_SECS => {
            Verdict::NoNews
        }
        (Event::Stopped { .. }, Some((ago, Event::Works { .. })))
            if ago < flaps(topic, now) && ages(last.at) < LASTS_SECS =>
        {
            Verdict::Wait
        }
        (Event::Works { .. }, Some((_, Event::Stopped { .. }))) => Verdict::Tell(joined),
        (Event::Works { .. }, _) => Verdict::NoNews,
        (Event::Attention { .. }, Some((ago, event))) if ago < REMIND_SECS && *event == joined => {
            Verdict::NoNews
        }
        _ => Verdict::Tell(joined),
    }
}

/// How long after the service of `topic` was said to work it is said to have stopped again.
fn flaps(topic: &NoticeTopic, now: Timestamp) -> i64 {
    let since = now.secs().saturating_sub(FLAPS_WITHIN_SECS);
    let lately = topic
        .stops
        .iter()
        .filter(|at| at.secs() > since && at.secs() <= now.secs())
        .count();
    FLAPS_SECS[lately.saturating_sub(1).min(FLAPS_SECS.len() - 1)]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::notice::{Matter, Service};
    use crate::domain::{EpisodeId, SeriesId};
    use crate::store::WaitingEvent;

    const T0: i64 = 1_700_000_000;

    fn at(secs: i64) -> Timestamp {
        Timestamp::from_secs(T0 + secs)
    }

    fn ready(number: u16) -> Event {
        Event::episodes_ready(
            SeriesId::new(1),
            "Show",
            [(EpisodeId::new(i64::from(number)), 1, number, "E".to_owned())],
        )
    }

    fn stopped() -> Event {
        Event::Stopped {
            service: Service::NewsServer("News".into()),
            why: "No answer.".into(),
        }
    }

    fn works() -> Event {
        Event::Works {
            service: Service::NewsServer("News".into()),
        }
    }

    fn disk(text: &str) -> Event {
        Event::Attention {
            about: Matter::Disk,
            text: text.into(),
        }
    }

    fn topic(events: &[(i64, Event)], told: Option<(i64, Event)>) -> NoticeTopic {
        NoticeTopic {
            waiting: events
                .iter()
                .zip(1..)
                .map(|((secs, event), id)| WaitingEvent {
                    id,
                    at: at(*secs),
                    event: event.clone(),
                })
                .collect(),
            told: told.map(|(secs, event)| (at(secs), event)),
            stops: Vec::new(),
        }
    }

    #[test]
    fn episodes_that_come_close_together_are_told_of_once_thirty_seconds_after_the_last() {
        let topic = topic(&[(0, ready(1)), (20, ready(2)), (45, ready(3))], None);
        assert_eq!(judge(&topic, at(74)), Verdict::Wait);
        let Verdict::Tell(event) = judge(&topic, at(75)) else {
            panic!("the window is over");
        };
        assert_eq!(event.told().body, "3 episodes of season 1 are ready");
    }

    #[test]
    fn what_a_clock_that_was_ahead_wrote_down_holds_nothing_back() {
        const YEAR: i64 = 365 * 86_400;
        let late = topic(&[(YEAR, ready(1))], None);
        assert_eq!(judge(&late, at(0)), Verdict::Tell(ready(1)));
        let down = topic(&[(0, stopped())], Some((YEAR, works())));
        assert_eq!(judge(&down, at(120)), Verdict::Tell(stopped()));
        let full = topic(&[(0, disk("Full."))], Some((YEAR, disk("Full."))));
        assert_eq!(judge(&full, at(30)), Verdict::Tell(disk("Full.")));
    }

    #[test]
    fn events_that_keep_coming_are_told_of_after_five_minutes() {
        let events: Vec<(i64, Event)> = (0u16..16)
            .map(|n| (i64::from(n) * 20, ready(n + 1)))
            .collect();
        let topic = topic(&events, None);
        assert!(matches!(judge(&topic, at(301)), Verdict::Tell(_)));
    }

    #[test]
    fn an_episode_is_news_whatever_was_told_of_its_show() {
        let topic = topic(&[(0, ready(2))], Some((-60, ready(1))));
        assert_eq!(judge(&topic, at(30)), Verdict::Tell(ready(2)));
    }

    #[test]
    fn a_server_that_works_again_within_two_minutes_is_no_news() {
        let blip = topic(&[(0, stopped()), (90, works())], None);
        assert_eq!(judge(&blip, at(100)), Verdict::Wait);
        assert_eq!(judge(&blip, at(210)), Verdict::NoNews);
        let down = topic(&[(0, stopped())], None);
        assert_eq!(judge(&down, at(119)), Verdict::Wait);
        assert_eq!(judge(&down, at(120)), Verdict::Tell(stopped()));
    }

    #[test]
    fn a_server_is_said_to_work_only_when_it_was_said_to_have_stopped() {
        let again = topic(&[(0, works())], Some((-600, stopped())));
        assert_eq!(judge(&again, at(120)), Verdict::Tell(works()));
        assert_eq!(
            judge(&topic(&[(0, works())], None), at(120)),
            Verdict::NoNews
        );
        let still = topic(&[(0, stopped())], Some((-600, stopped())));
        assert_eq!(judge(&still, at(120)), Verdict::NoNews);
        let month = topic(&[(0, stopped())], Some((-30 * 86_400, stopped())));
        assert_eq!(judge(&month, at(120)), Verdict::Tell(stopped()));
    }

    #[test]
    fn a_server_that_flaps_is_told_of_once_an_hour_and_one_that_stays_down_is_told_of() {
        let flaps = topic(&[(0, stopped())], Some((-600, works())));
        assert_eq!(judge(&flaps, at(120)), Verdict::Wait);
        assert_eq!(
            judge(&flaps, at(3_000)),
            Verdict::Tell(stopped()),
            "it is still down an hour after it was said to work"
        );
        let back = topic(&[(0, stopped()), (500, works())], Some((-600, works())));
        assert_eq!(judge(&back, at(620)), Verdict::NoNews);
    }

    #[test]
    fn each_stop_of_a_week_that_was_told_of_doubles_the_wait_for_the_next_up_to_a_day() {
        let waits = |stops: usize, age: i64| {
            let mut topic = topic(&[(0, stopped())], Some((0, works())));
            topic.stops = vec![at(-age); stops];
            // It stops again and again, so that no stop lasts.
            let after = (600..200_000).step_by(600).find(|secs| {
                topic.waiting[0].at = at(secs - 600);
                judge(&topic, at(*secs)) != Verdict::Wait
            });
            after.unwrap() / 3_600
        };
        let by_stops: Vec<i64> = (0..8).map(|stops| waits(stops, 60)).collect();
        assert_eq!(by_stops, [1, 1, 2, 4, 8, 16, 24, 24]);
        assert_eq!(waits(8, 7 * 86_400), 1, "a week ago is forgotten");
        let mut lasts = topic(&[(0, stopped())], Some((-600, works())));
        lasts.stops = vec![at(-600); 8];
        assert_eq!(judge(&lasts, at(6 * 3_600 - 1)), Verdict::Wait);
        assert_eq!(judge(&lasts, at(6 * 3_600)), Verdict::Tell(stopped()));
    }

    #[test]
    fn the_same_matter_is_told_of_again_after_six_hours_and_another_at_once() {
        let same = topic(&[(0, disk("Full."))], Some((-3_600, disk("Full."))));
        assert_eq!(judge(&same, at(30)), Verdict::NoNews);
        let later = topic(&[(0, disk("Full."))], Some((-6 * 3_600, disk("Full."))));
        assert!(matches!(judge(&later, at(30)), Verdict::Tell(_)));
        let other = topic(&[(0, disk("Gone."))], Some((-60, disk("Full."))));
        assert!(matches!(judge(&other, at(30)), Verdict::Tell(_)));
    }
}
