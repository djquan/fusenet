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

/// How long after a service was said to work it is said to have stopped again, in seconds: a
/// service that flaps is told of once an hour.
const FLAPS_SECS: i64 = 3_600;

/// How long after it was told of the same matter is news again, in seconds.
const REMIND_SECS: i64 = 6 * 3_600;

/// How long after a service was said to have stopped the same is news again, in seconds: a week.
/// One that was taken out of the settings meanwhile never said that it works.
const STILL_SECS: i64 = 7 * 86_400;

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
    let ages = |at: Timestamp| now.secs().saturating_sub(at.secs());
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
        (Event::Stopped { .. }, Some((ago, Event::Works { .. }))) if ago < FLAPS_SECS => {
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
    fn the_same_matter_is_told_of_again_after_six_hours_and_another_at_once() {
        let same = topic(&[(0, disk("Full."))], Some((-3_600, disk("Full."))));
        assert_eq!(judge(&same, at(30)), Verdict::NoNews);
        let later = topic(&[(0, disk("Full."))], Some((-6 * 3_600, disk("Full."))));
        assert!(matches!(judge(&later, at(30)), Verdict::Tell(_)));
        let other = topic(&[(0, disk("Gone."))], Some((-60, disk("Full."))));
        assert!(matches!(judge(&other, at(30)), Verdict::Tell(_)));
    }
}
