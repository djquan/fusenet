//! How a show's releases number its episodes, and which episodes a release's numbers are.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use crate::quality::TextError;
use crate::release::{Numbering, Release};
use crate::{AirDate, Scene};

/// How long before its episode airs a release may be posted, in seconds: 7 days, which a premiere
/// that is streamed early needs. One posted before that is of another show or another count.
const EARLY_SECS: i64 = 7 * 86_400;

/// How long after an episode airs its first releases come, in seconds: 7 days.
const FRESH_SECS: i64 = 7 * 86_400;

/// How the releases of a show number its episodes. `S01E02` is read for every one of them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Scheme {
    /// By season and number: `S01E02`.
    #[default]
    Seasons,
    /// By the day the episode aired: `2024.01.15`.
    Daily,
    /// By one count over all the seasons, as anime is: `Show - 29`.
    Absolute,
}

impl Scheme {
    /// Every scheme.
    pub const ALL: [Scheme; 3] = [Scheme::Seasons, Scheme::Daily, Scheme::Absolute];

    fn word(self) -> &'static str {
        match self {
            Scheme::Seasons => "seasons",
            Scheme::Daily => "daily",
            Scheme::Absolute => "absolute",
        }
    }
}

impl fmt::Display for Scheme {
    /// `seasons`, `daily` or `absolute`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.word())
    }
}

impl FromStr for Scheme {
    type Err = TextError;

    /// What [`Display`](fmt::Display) writes, exactly.
    fn from_str(text: &str) -> Result<Self, TextError> {
        (Scheme::ALL.into_iter())
            .find(|scheme| scheme.word() == text)
            .ok_or_else(|| TextError::new("a numbering", text))
    }
}

/// An episode as TVmaze lists it, for [`Numbers::new`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Listed {
    /// The season, 0 for a special that has a number.
    pub season: u16,
    /// The number in the season. `None` for a special that has none.
    pub number: Option<u16>,
    /// The day it airs where it airs.
    pub airdate: Option<AirDate>,
    /// When it airs, in unix seconds.
    pub aired: Option<i64>,
}

/// An episode, by its season and its number in it.
type Key = (u16, u16);

/// Which episodes of a show the numbers of its releases are. The default is a show numbered by
/// seasons.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Numbers {
    scheme: Scheme,
    scene: Scene,
    /// Only the seasons touched by an exception. A pack covers exactly its listed episodes.
    packs: BTreeMap<u16, Vec<Key>>,
    /// The episodes of each day, a special with no number as `None`.
    days: BTreeMap<AirDate, Vec<Option<Key>>>,
    /// The episodes that have an absolute number: the first is number 1.
    counted: Vec<Key>,
    /// Every episode that has a number, with when it airs.
    listed: BTreeMap<Key, Option<i64>>,
}

impl Numbers {
    /// The numbers of a show that is numbered by `scheme` and has the episodes `listed`, in any
    /// order.
    ///
    /// The absolute count takes the numbered episodes of the seasons from 1 on, or from the first
    /// year when TVmaze names the seasons by year. An episode 0 is a prologue and is not counted.
    /// Each season has to run on without a hole, from 1 or from where the season before ended, and
    /// no season may be missing between two others. The count stops at the first that does not,
    /// since every number after it could be off by one.
    pub fn new(scheme: Scheme, listed: impl IntoIterator<Item = Listed>) -> Numbers {
        Self::with_scene(scheme, listed, Scene::default())
    }

    /// As [`Self::new`], with explicit release numbering exceptions.
    pub fn with_scene(
        scheme: Scheme,
        listed: impl IntoIterator<Item = Listed>,
        scene: Scene,
    ) -> Numbers {
        let mut numbers = Numbers {
            scheme,
            packs: scene
                .affected()
                .map(|season| (season, Vec::new()))
                .collect(),
            scene,
            ..Numbers::default()
        };
        if scheme == Scheme::Seasons && numbers.packs.is_empty() {
            return numbers;
        }
        let mut seasons: BTreeMap<u16, Vec<u16>> = BTreeMap::new();
        for episode in listed {
            let key = episode.number.map(|number| (episode.season, number));
            if let Some(key) = key
                && let Some((season, _)) = numbers.scene.source(key)
                && let Some(pack) = numbers.packs.get_mut(&season)
            {
                pack.push(key);
            }
            if scheme == Scheme::Seasons {
                continue;
            }
            if let Some(day) = episode.airdate {
                numbers.days.entry(day).or_default().push(key);
            }
            if let Some((season, number)) = key {
                seasons.entry(season).or_default().push(number);
                numbers.listed.insert((season, number), episode.aired);
            }
        }
        for pack in numbers.packs.values_mut() {
            pack.sort_unstable();
        }
        if scheme == Scheme::Absolute {
            numbers.counted = counted(seasons);
        }
        numbers
    }

    /// The show's scene exceptions.
    pub fn scene(&self) -> &Scene {
        &self.scene
    }

    /// The listed episodes of a pack whose season has been split or renumbered.
    pub fn mapped_pack(&self, season: u16) -> Option<&[Key]> {
        self.packs.get(&season).map(Vec::as_slice)
    }

    /// How the show is numbered.
    pub fn scheme(&self) -> Scheme {
        self.scheme
    }

    /// The absolute number of an episode. `None` for a special, and for every episode of a show
    /// that has none.
    pub fn absolute_of(&self, episode: Key) -> Option<u16> {
        if self.scheme != Scheme::Absolute {
            return None;
        }
        if let Some(&n) = self.scene.counts.get(&episode) {
            return Some(n);
        }
        let at = self.counted.binary_search(&episode).ok()?;
        let n = u16::try_from(at + 1).ok()?;
        (!self.scene.absolute.contains_key(&n)).then_some(n)
    }

    /// The day an episode of a daily show airs.
    pub fn day_of(&self, episode: Key) -> Option<AirDate> {
        let mut days = self.days.iter();
        days.find(|(_, of_day)| of_day.contains(&Some(episode)))
            .map(|(day, _)| *day)
    }

    /// The episodes `release`, posted at `posted` in unix seconds, is of, in the order it names
    /// them. `None` when that is not one answer:
    ///
    /// - a pack of a season, which says no episodes;
    /// - an SxxEyy range mapped to multiple seasons, which cannot share a video;
    /// - a day no episode airs on, or more than one does, specials included, as the name does not
    ///   say which of them the file is;
    /// - an absolute number past the count;
    /// - a season and a number (`S2 - 29`) that are an episode of that season and also the absolute
    ///   number of another one of it, or could be the next episode of the season, which TVmaze may
    ///   not list yet;
    /// - two numberings (`S02E05 (29)`) that are not the same episodes;
    /// - a number of a release that was posted before its episode aired, or in the days in which
    ///   an episode of a later season with the same number did, whose group may count from 1 again.
    ///
    /// Explicit exceptions take precedence over the usual SxxEyy and absolute numbers.
    pub fn episodes(&self, release: &Release, posted: Option<i64>) -> Option<Vec<Key>> {
        let named = self.named(&release.numbering, posted)?;
        if let Some(also) = &release.also {
            let mut again = self.named(also, None)?;
            let mut once = named.clone();
            once.sort_unstable();
            again.sort_unstable();
            if once != again {
                return None;
            }
        }
        Some(named)
    }

    fn named(&self, numbering: &Numbering, posted: Option<i64>) -> Option<Vec<Key>> {
        match numbering {
            Numbering::Episodes { season, episodes } => {
                let named = episodes
                    .iter()
                    .map(|&number| self.scene.target((*season, number)))
                    .collect::<Option<Vec<_>>>()?;
                // The importer places one video in a single season folder.
                named
                    .windows(2)
                    .all(|pair| pair[0].0 == pair[1].0)
                    .then_some(named)
            }
            Numbering::Season { .. } => None,
            Numbering::Daily(day) => match self.days.get(day)?.as_slice() {
                [Some(only)] => Some(vec![*only]),
                _ => None,
            },
            Numbering::Absolute(numbers) => {
                let named = self.by_count(numbers)?;
                let last = named.last()?.0;
                let restarted = posted.is_some_and(|at| self.restarted(numbers, last, at));
                (!self.too_early(&named, posted) && !restarted).then_some(named)
            }
            Numbering::InSeason { season, numbers } => {
                let named = self.in_season(*season, numbers)?;
                (!self.too_early(&named, posted)).then_some(named)
            }
        }
    }

    /// Whether a season after `season` has every one of `numbers`, and the last of them aired in the
    /// days before `posted`: the release may be of that season, by a group that counts from 1 again.
    fn restarted(&self, numbers: &[u16], season: u16, posted: i64) -> bool {
        let Some(&last) = numbers.last() else {
            return false;
        };
        let mut later = self.listed.range((season, u16::MAX)..);
        later.any(|(&(of, number), &aired)| {
            of > season
                && number == last
                && aired
                    .is_some_and(|aired| (0..FRESH_SECS).contains(&posted.saturating_sub(aired)))
                && numbers
                    .iter()
                    .all(|&number| self.listed.contains_key(&(of, number)))
        })
    }

    fn by_count(&self, numbers: &[u16]) -> Option<Vec<Key>> {
        let at = |&number: &u16| {
            if let Some(&key) = self.scene.absolute.get(&number) {
                return Some(key);
            }
            self.counted
                .get(usize::from(number).checked_sub(1)?)
                .copied()
                .filter(|key| !self.scene.counts.contains_key(key))
        };
        numbers.iter().map(at).collect()
    }

    /// The episodes of `season` that `numbers` are, by their numbers in it or by the count.
    fn in_season(&self, season: u16, numbers: &[u16]) -> Option<Vec<Key>> {
        let has = |key: &Key| self.listed.contains_key(key);
        let own: Vec<Key> = numbers.iter().map(|&number| (season, number)).collect();
        let counted = self
            .by_count(numbers)
            .filter(|named| named.iter().all(|key| key.0 == season));
        match (own.iter().all(has), counted) {
            (true, None) => Some(own),
            (true, Some(counted)) if counted == own => Some(own),
            (false, Some(counted)) if !own.iter().any(has) => {
                let of_season = self.listed.range((season, 1)..=(season, u16::MAX));
                let last = of_season.clone().next_back().map(|(key, _)| key.1)?;
                let next = numbers
                    .iter()
                    .any(|&number| Some(number) == last.checked_add(1));
                let whole = numbers.len() > 1 && of_season.count() == numbers.len();
                (!next || whole).then_some(counted)
            }
            _ => None,
        }
    }

    fn too_early(&self, named: &[Key], posted: Option<i64>) -> bool {
        posted.is_some_and(|at| {
            let mut aired = named.iter().filter_map(|key| *self.listed.get(key)?);
            aired.any(|aired| at < aired.saturating_sub(EARLY_SECS))
        })
    }
}

/// The episodes that have an absolute number, in its order.
fn counted(seasons: BTreeMap<u16, Vec<u16>>) -> Vec<Key> {
    let mut counted: Vec<Key> = Vec::new();
    let mut before = None;
    for (season, mut numbers) in seasons.into_iter().filter(|(season, _)| *season > 0) {
        let follows = match before {
            None => season == 1 || season >= 1900,
            Some(before) => season - 1 == before,
        };
        if !follows {
            break;
        }
        before = Some(season);
        numbers.retain(|&number| number > 0);
        numbers.sort_unstable();
        let first = numbers.first().map_or(1, |&first| usize::from(first));
        if first != 1 && first != counted.len() + 1 {
            break;
        }
        let whole = numbers.windows(2).all(|pair| pair[1] - 1 == pair[0]);
        let run = numbers
            .iter()
            .zip(usize::from(numbers.first().copied().unwrap_or(1))..);
        counted.extend(
            run.take_while(|&(&number, expected)| usize::from(number) == expected)
                .map(|(&number, _)| (season, number)),
        );
        if !whole {
            break;
        }
    }
    counted
}
