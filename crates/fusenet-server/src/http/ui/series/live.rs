//! The names a page's one poller asks by. A page of Series holds no state on the server: its poller
//! names what the page shows that can change by itself, and the answer is what differs now.
//!
//! ```text
//!   rows=12.9f3a01c2,13.0b77e410    an episode, and the digest of the state the page shows it in
//!   searches=5.7,6.7s2,8.7e12       a search the page shows waiting, and the Search it is of: of the
//!                                   show 7, of its season 2, of its episode 12
//!   asked=8.7e12                    the searches that were asked for on the page since it was drawn,
//!                                   which may be over before its poller hears of them
//!   show7=12.9f3a01c2&coming=7      Wanted names every row it has, under its show, and the shows
//!                                   with a row that a job fetches
//! ```

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};

use super::model::Searching;
use super::{episode_id, number, row, show_id};
use crate::domain::{EpisodeId, SearchId, SeriesId, SeriesTarget};
use crate::http::body::Params;

/// What a page shows of a row, as its poller names it: another number once it would be drawn
/// another way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Digest(u32);

impl Digest {
    pub fn of(shown: &impl Hash) -> Self {
        let mut hasher = DefaultHasher::new();
        shown.hash(&mut hasher);
        let [a, b, c, d, ..] = hasher.finish().to_be_bytes();
        Self(u32::from_be_bytes([a, b, c, d]))
    }
}

/// The rows, as `rows=` names them.
pub fn name_rows(rows: impl IntoIterator<Item = (EpisodeId, Digest)>) -> String {
    let names: Vec<String> = rows
        .into_iter()
        .map(|(id, Digest(shown))| format!("{id}.{shown:08x}"))
        .collect();
    names.join(",")
}

/// The row a part of `rows=` names.
pub fn read_row(text: &str) -> Option<(EpisodeId, Digest)> {
    let (id, shown) = text.split_once('.')?;
    let shown = u32::from_str_radix(shown, 16).ok()?;
    Some((episode_id(id)?, Digest(shown)))
}

/// The searches that wait, as `searches=` names them, in the order they were asked for.
pub fn name_searches(searching: &Searching) -> String {
    let mut waiting: Vec<(SearchId, SeriesTarget)> = searching
        .iter()
        .map(|(target, id)| (*id, *target))
        .collect();
    waiting.sort_by_key(|(id, _)| *id);
    let names: Vec<String> = waiting
        .into_iter()
        .map(|(id, target)| name_search(id, target))
        .collect();
    names.join(",")
}

/// One search, as `searches=` and `asked=` name it.
pub fn name_search(id: SearchId, target: SeriesTarget) -> String {
    match target {
        SeriesTarget::Show(show) => format!("{id}.{show}"),
        SeriesTarget::Season(show, season) => format!("{id}.{show}s{season}"),
        SeriesTarget::Episode(show, episode) => format!("{id}.{show}e{episode}"),
    }
}

/// The search a part of `searches=` names.
pub fn read_search(text: &str) -> Option<(SearchId, SeriesTarget)> {
    let (id, target) = text.split_once('.')?;
    let target = if let Some((show, season)) = target.split_once('s') {
        SeriesTarget::Season(show_id(show)?, u16::try_from(number(season)?).ok()?)
    } else if let Some((show, episode)) = target.split_once('e') {
        SeriesTarget::Episode(show_id(show)?, episode_id(episode)?)
    } else {
        SeriesTarget::Show(show_id(target)?)
    };
    Some((SearchId::new(row(id)?), target))
}

/// The searches a page shows waiting.
#[derive(Debug, Default)]
pub struct Named {
    /// Those it was drawn with, which its poller asks about.
    pub drawn: HashMap<SearchId, SeriesTarget>,
    /// Those that were asked for on it since.
    pub asked: HashMap<SearchId, SeriesTarget>,
}

impl Named {
    /// The searches the address of a poller names.
    pub fn read(params: &Params) -> Self {
        let named = |name| params.list(name).filter_map(read_search).collect();
        Self {
            drawn: named("searches"),
            asked: named("asked"),
        }
    }

    fn has(&self, id: SearchId, target: SeriesTarget) -> bool {
        [&self.drawn, &self.asked]
            .iter()
            .any(|named| named.get(&id) == Some(&target))
    }
}

/// The rows of Wanted, as its poller names them: only a row that is on the page can be drawn again,
/// and what is wanted now does not say which those are.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Listed {
    /// Each show of the page, with its rows.
    pub shows: Vec<(SeriesId, Vec<(EpisodeId, Digest)>)>,
    /// The shows with a row that a job fetches.
    pub coming: Vec<SeriesId>,
}

impl Listed {
    /// The rows the address of a poller names.
    pub fn read(params: &Params) -> Self {
        Self {
            shows: params
                .iter()
                .filter_map(|(key, rows)| {
                    let show = show_id(key.strip_prefix("show")?)?;
                    Some((show, rows.split(',').filter_map(read_row).collect()))
                })
                .collect(),
            coming: params.list("coming").filter_map(show_id).collect(),
        }
    }

    /// Whether the page has the show.
    pub fn has(&self, show: SeriesId) -> bool {
        self.shows.iter().any(|(id, _)| *id == show)
    }

    /// Where the poller of a page with these rows asks, while the searches of `searching` wait.
    pub fn poll(&self, searching: &Searching) -> String {
        let coming: Vec<String> = self.coming.iter().map(SeriesId::to_string).collect();
        let shows: String = self
            .shows
            .iter()
            .map(|(show, rows)| format!("&show{show}={}", name_rows(rows.iter().copied())))
            .collect();
        format!(
            "/series/wanted/live?coming={}&searches={}{shows}",
            coming.join(","),
            name_searches(searching)
        )
    }
}

/// The searches whose buttons a page shows otherwise than they are: those it `named` that are over,
/// and those that wait and it does not know of.
pub struct Turned {
    pub over: Vec<(SearchId, SeriesTarget)>,
    pub begun: Vec<SeriesTarget>,
    /// Whether one that was asked for on the page waits: its button is as it is, and the poller has
    /// to ask about it from now on.
    pub waits: bool,
}

impl Turned {
    pub fn of(named: &Named, waiting: &Searching) -> Self {
        let is_waiting = |(id, target): (&SearchId, &SeriesTarget)| waiting.get(target) == Some(id);
        let mut over: Vec<(SearchId, SeriesTarget)> = (named.drawn.iter())
            .chain(&named.asked)
            .filter(|(id, target)| !is_waiting((*id, *target)))
            .map(|(id, target)| (*id, *target))
            .collect();
        over.sort_by_key(|(id, _)| *id);
        over.dedup();
        let begun = waiting
            .iter()
            .filter(|(target, id)| !named.has(**id, **target))
            .map(|(target, _)| *target)
            .collect();
        let waits = named.asked.iter().any(is_waiting);
        Self { over, begun, waits }
    }

    /// Whether the page is right about its searches, and its poller too.
    pub fn is_none(&self) -> bool {
        self.over.is_empty() && self.begun.is_empty() && !self.waits
    }

    /// What each button that is to be drawn again searches for, each once.
    pub fn targets(&self) -> Vec<SeriesTarget> {
        let mut targets: Vec<SeriesTarget> = Vec::new();
        let over = self.over.iter().map(|(_, target)| target);
        for target in over.chain(&self.begun) {
            if !targets.contains(target) {
                targets.push(*target);
            }
        }
        targets
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::SeriesId;

    #[test]
    fn a_row_is_read_as_it_is_named_and_nothing_else_is() {
        let rows = [
            (EpisodeId::new(12), Digest(0x9f3a_01c2)),
            (EpisodeId::new(13), Digest(7)),
        ];
        let named = name_rows(rows);
        assert_eq!(named, "12.9f3a01c2,13.00000007");
        let read: Vec<_> = named.split(',').filter_map(read_row).collect();
        assert_eq!(read, rows);
        for wrong in ["", "12", "12.", "x.1", "0.1", "12.zz", "12.123456789"] {
            assert_eq!(read_row(wrong), None, "{wrong:?}");
        }
    }

    #[test]
    fn a_search_is_read_as_it_is_named_and_nothing_else_is() {
        let show = SeriesId::new(7);
        let searching = HashMap::from([
            (
                SeriesTarget::Episode(show, EpisodeId::new(12)),
                SearchId::new(8),
            ),
            (SeriesTarget::Show(show), SearchId::new(5)),
            (SeriesTarget::Season(show, 0), SearchId::new(6)),
        ]);
        let named = name_searches(&searching);
        assert_eq!(named, "5.7,6.7s0,8.7e12");
        let read: Searching = named
            .split(',')
            .filter_map(read_search)
            .map(|(id, target)| (target, id))
            .collect();
        assert_eq!(read, searching);
        for wrong in ["", "5", "5.", "x.7", "5.7s", "5.7e0", "5.7s70000", "5.s1"] {
            assert_eq!(read_search(wrong), None, "{wrong:?}");
        }
    }

    #[test]
    fn the_buttons_drawn_again_are_of_the_searches_that_are_over_or_that_the_page_does_not_know() {
        let target = |season| SeriesTarget::Season(SeriesId::new(7), season);
        let named = HashMap::from([
            (SearchId::new(1), target(1)),
            (SearchId::new(2), target(2)),
            (SearchId::new(3), target(3)),
        ]);
        // The first waits still, the second is over, the third is over and was asked for again.
        let waiting = HashMap::from([
            (target(1), SearchId::new(1)),
            (target(3), SearchId::new(4)),
            (target(5), SearchId::new(5)),
        ]);
        let turned = Turned::of(
            &Named {
                drawn: named,
                asked: HashMap::new(),
            },
            &waiting,
        );
        assert!(!turned.waits);
        assert_eq!(
            turned.over,
            [(SearchId::new(2), target(2)), (SearchId::new(3), target(3))]
        );
        let mut targets = turned.targets();
        targets.sort_by_key(|target| match target {
            SeriesTarget::Season(_, season) => *season,
            _ => 0,
        });
        assert_eq!(targets, [target(2), target(3), target(5)]);
    }

    #[test]
    fn a_search_asked_for_on_the_page_is_over_or_is_asked_about_from_then_on() {
        let target = SeriesTarget::Show(SeriesId::new(7));
        let named = Named {
            drawn: HashMap::new(),
            asked: HashMap::from([(SearchId::new(1), target)]),
        };
        let waits = Turned::of(&named, &HashMap::from([(target, SearchId::new(1))]));
        assert!(waits.waits && !waits.is_none());
        assert_eq!(waits.targets(), [], "its button is busy already");
        let over = Turned::of(&named, &HashMap::new());
        assert!(!over.waits);
        assert_eq!(over.targets(), [target]);
    }
}
