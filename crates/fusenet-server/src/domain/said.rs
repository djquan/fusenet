//! What a task that looks again and again has said of a trouble, so that it says it once.

use std::collections::HashMap;

use super::Timestamp;

/// How long a trouble that is not met any more is remembered: a week, which is longer than any wait
/// between two looks. Met again after it, it is news.
const REMEMBERED_SECS: i64 = 7 * 86_400;

/// The troubles that were said, each with when it was last met. It holds those of the last week and
/// no others, however long the server runs.
#[derive(Debug, Default)]
pub struct Said(HashMap<String, Timestamp>);

impl Said {
    /// Notes that `text` is met at `now`, and whether it is to be said: it was not met in the week
    /// before. A time after `now` was written by a clock that was ahead, and counts as now.
    pub fn is_news(&mut self, text: &str, now: Timestamp) -> bool {
        self.0
            .retain(|_, met| now.secs().saturating_sub(met.secs()) < REMEMBERED_SECS);
        for met in self.0.values_mut() {
            *met = (*met).min(now);
        }
        self.0.insert(text.to_owned(), now).is_none()
    }

    /// Forgets `text`: the trouble is over, and is said when it comes back.
    pub fn is_over(&mut self, text: &str) {
        self.0.remove(text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(day: i64) -> Timestamp {
        Timestamp::from_secs(1_700_000_000 + day * 86_400)
    }

    #[test]
    fn a_trouble_is_said_once_while_it_is_met_and_again_a_week_after_it_was_last_met() {
        let mut said = Said::default();
        let news: Vec<i64> = [0, 1, 7, 13, 19, 26, 27]
            .into_iter()
            .filter(|day| said.is_news("the disk is away", at(*day)))
            .collect();
        assert_eq!(news, [0, 26]);
        assert!(said.is_news("another", at(27)));
        said.is_over("another");
        assert!(said.is_news("another", at(27)));
    }

    #[test]
    fn a_year_of_new_troubles_holds_those_of_a_week() {
        let mut said = Said::default();
        for day in 0..365 {
            for n in 0..10 {
                assert!(said.is_news(&format!("release {n} of day {day}"), at(day)));
            }
        }
        assert_eq!(said.0.len(), 70);
    }

    #[test]
    fn a_clock_that_was_ahead_keeps_nothing_for_good() {
        let mut said = Said::default();
        assert!(said.is_news("away", at(900)));
        assert!(!said.is_news("away", at(0)));
        assert!(said.is_news("another", at(8)));
        assert_eq!(said.0.len(), 1);
    }
}
