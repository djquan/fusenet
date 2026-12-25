//! What the Series pages read: a show's summary, a show with the state of each episode, and what
//! a show wants now. All of it is worked out from the rows of the store and
//! the clock, in functions that read nothing else.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::PathBuf;

use fusenet_tv::choose::{SeasonFacts, Show, Wants};
use fusenet_tv::upgrade::{Held, Picture, Wish};
use fusenet_tv::{AirDate, Listed, Numbers, Scheme};

use super::titles::{self, Names, Titles};
use crate::domain::{
    EpisodeId, EpisodeState, NzoId, SeriesId, Timestamp, episode_state, has_aired,
};
use crate::store::{EpisodeRow, LastSearch, SeriesCounts, SeriesEpisodes, SeriesRow, SettledGrab};

/// One line of the list of shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShowSummary {
    /// The show's number, which the pages' links carry.
    pub id: SeriesId,
    /// TVmaze's id of the show: what a search hit is matched to a watched show by.
    pub tvmaze: u32,
    /// The title.
    pub title: String,
    /// The year of the first episode.
    pub year: Option<u16>,
    /// The network, or the web channel.
    pub network: Option<String>,
    /// TVmaze's status: `Running`, `Ended`, `To Be Determined` or `In Development`.
    pub status: String,
    /// Whether the show is watched: while it is not, none of its episodes is wanted.
    pub monitored: bool,
    /// The episodes that have a file.
    pub had: u32,
    /// The episodes that [count as aired](crate::domain::counts_as_aired).
    pub aired: u32,
    /// When the next episode airs, if one is dated after now.
    pub next_air: Option<Timestamp>,
    /// The day of that one, when TVmaze gives it no time of day.
    pub next_day: Option<AirDate>,
}

impl ShowSummary {
    pub(super) fn of(counts: SeriesCounts) -> Self {
        let SeriesCounts {
            series,
            had,
            aired,
            next_air,
            next_day,
        } = counts;
        Self {
            id: series.id,
            tvmaze: series.tvmaze,
            title: series.title,
            year: series.year,
            network: series.network,
            status: series.status,
            monitored: series.monitored,
            had,
            aired,
            next_air,
            next_day,
        }
    }
}

/// A show with its episodes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShowDetail {
    /// The release numbering exceptions.
    pub scene: fusenet_tv::Scene,
    /// The show as stored: its ids, status, folder, resolution, monitor flag and times.
    pub show: SeriesRow,
    /// Its episodes by season and number, each with what it is now.
    pub episodes: Vec<EpisodeView>,
    /// Its specials with no number, by air date, each with what it is now.
    pub specials: Vec<SpecialView>,
    /// The last search of the show as a whole that ended in the last week.
    pub search: Option<LastSearch>,
    /// The same of each season that was searched for by itself.
    pub season_searches: BTreeMap<u16, LastSearch>,
}

impl ShowDetail {
    pub(super) fn of(rows: SeriesEpisodes, now: Timestamp) -> Self {
        Self {
            episodes: views(&rows, now),
            specials: special_views(&rows, now),
            search: rows.search,
            season_searches: rows.season_searches,
            scene: rows.scene,
            show: rows.series,
        }
    }
}

/// The show that grabbed a job, for the pages that list the job.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ShowOfJob {
    /// The show.
    pub series: SeriesId,
    /// Its title.
    pub title: String,
    /// The first episode the grab holds.
    pub episode: EpisodeId,
}

impl ShowOfJob {
    /// The address of the episode's row on the page of the show, below the site's own base.
    pub fn path(&self) -> String {
        format!("/series/{}#episode-{}", self.series, self.episode)
    }
}

/// A page of the shows that want an episode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wanted {
    /// The shows of the page, each with the episodes it wants, or with all of them when it is
    /// numbered through its seasons.
    pub shows: Vec<ShowDetail>,
    /// How many shows want an episode.
    pub shows_in_all: u32,
    /// How many episodes they want.
    pub episodes: u32,
}

/// What the watcher needs to look for the episodes of one show, read together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hunt {
    /// The show.
    pub id: SeriesId,
    /// Its title as TVmaze last said it.
    pub title: String,
    /// Its other titles that the indexers are asked by, after its own, in order.
    pub other_titles: Vec<String>,
    /// Its folder of the library.
    pub folder: String,
    /// The show as the choice of a release reads it.
    pub show: Show,
    /// What the show wants now, with the files a better one may replace.
    pub wants: Wants,
    /// The episodes the indexers are asked for: those wanted, and those whose file is below what
    /// is wanted or that a person asked another file for. A feed is read for all of `wants`.
    pub sought: BTreeSet<(u16, u16)>,
    /// The row of every episode the show has, by season and number: what a pick of the choice,
    /// which names episodes by those, is recorded with.
    pub episodes: BTreeMap<(u16, u16), EpisodeId>,
    /// The titles no release may have: those that failed for the show, or, for an episode a
    /// person asked for, those another show has and those being fetched.
    pub blocked: HashSet<String>,
}

/// Whose rules say which episodes a look at a show is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Named {
    /// The show's: the episodes it wants, and those a person asked another file for.
    Wants,
    /// A person's who named a season: its aired episodes that are missing, the monitored ones of
    /// it when it has any and every one when it has none. Whether the show is watched does not
    /// matter.
    Season(u16),
    /// A person's who named an episode: that one, if it aired and is missing, or another file is
    /// asked for.
    Episode(EpisodeId),
}

impl Named {
    /// Whether the rules name the episode, whatever it is now.
    fn names(self, episode: &EpisodeView, all: &[EpisodeView]) -> bool {
        match self {
            Self::Wants => episode.monitored || episode.replacing(),
            Self::Season(season) => {
                let none_monitored = || {
                    all.iter()
                        .all(|other| other.season != season || !other.monitored)
                };
                episode.season == season && (episode.monitored || none_monitored())
            }
            Self::Episode(id) => episode.id == id,
        }
    }

    /// Whether an episode the rules name is looked for while it is in `state`.
    fn looks_for(self, state: &EpisodeState) -> bool {
        match self {
            Self::Wants => *state == EpisodeState::Wanted,
            Self::Season(_) | Self::Episode(_) => {
                matches!(state, EpisodeState::Wanted | EpisodeState::Unmonitored)
            }
        }
    }
}

impl Hunt {
    /// The episodes that are sought in `season`, in order.
    pub(super) fn sought_in(&self, season: u16) -> Vec<(u16, u16)> {
        self.sought
            .range((season, 0)..=(season, u16::MAX))
            .copied()
            .collect()
    }

    /// Whether no release could give the show anything.
    pub(super) fn is_content(&self) -> bool {
        self.wants.episodes.is_empty() && self.wants.held.is_empty()
    }

    /// Leaves the episodes `held` out of what is looked for.
    pub(super) fn leave_out(&mut self, held: &HashSet<EpisodeId>) {
        let ids = &self.episodes;
        let stays = |key: &(u16, u16)| ids.get(key).is_none_or(|id| !held.contains(id));
        self.wants.episodes.retain(stays);
        self.wants.held.retain(|key, _| stays(key));
        self.sought.retain(stays);
    }

    pub(super) fn of(
        rows: &SeriesEpisodes,
        names: &Names,
        blocked: HashSet<String>,
        now: Timestamp,
        named: Named,
    ) -> Self {
        let wants = Wants {
            numbers: numbers(rows, rows.series.numbering),
            ..wants(&rows.series, &views(rows, now), now, named)
        };
        let mut titles = titles::titles(&rows.series, &rows.titles, names);
        let wish = wish(&rows.series);
        let below = wants.held.iter();
        let below = below.filter(|(_, held)| wish.seeks(held, now.secs()));
        Self {
            id: rows.series.id,
            title: rows.series.title.clone(),
            other_titles: std::mem::take(&mut titles.asked_by),
            folder: rows.series.folder.clone(),
            show: choose_show(&rows.series, titles),
            sought: (wants.episodes.iter())
                .chain(below.map(|(key, _)| key))
                .copied()
                .collect(),
            wants,
            episodes: rows
                .episodes
                .iter()
                .map(|episode| ((episode.season, episode.number), episode.id))
                .collect(),
            blocked,
        }
    }
}

/// An episode, with what it is now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EpisodeView {
    /// The episode's number, which the pages' links carry.
    pub id: EpisodeId,
    /// The season.
    pub season: u16,
    /// The number in the season.
    pub number: u16,
    /// Its number over all the seasons, for a show whose releases are numbered so.
    pub absolute: Option<u16>,
    /// The title.
    pub title: String,
    /// When it airs or aired, if TVmaze says.
    pub aired: Option<Timestamp>,
    /// The day it airs where it airs, when TVmaze gives no time of day: `aired` is then a moment of
    /// it that TVmaze made up.
    pub only_day: Option<AirDate>,
    /// Whether it is monitored itself. The watcher looks for it when its show is watched too.
    pub monitored: bool,
    /// What it is now. See [`episode_state`].
    pub state: EpisodeState,
    /// The grab of it the watcher settled last, and how it ended.
    pub last: Option<SettledGrab>,
    /// Where its file is, below the library.
    pub file: Option<PathBuf>,
    /// The last search for it, of the episode, its season or its show, whoever asked.
    pub search: Option<LastSearch>,
    /// The file it has, as the choice of a release reads it.
    pub held: Option<Held>,
    /// The job that fetches another file, for an episode that has one.
    pub better: Option<NzoId>,
}

impl EpisodeView {
    /// Whether a person asked for another file in the place of the one it has.
    pub fn replacing(&self) -> bool {
        self.held.is_some_and(|held| held.replace)
    }
}

/// The file an episode has, as the choice of a release reads it.
pub(super) fn held_file(episode: &EpisodeRow) -> Option<Held> {
    let file = episode.file.as_ref()?;
    Some(Held {
        picture: Picture {
            quality: file.quality,
            revision: episode.age.revision,
        },
        score: episode.age.score,
        first: episode.age.first.map(Timestamp::secs),
        replace: episode.age.replace_asked.is_some(),
    })
}

/// A special with no number, with what it is now: never wanted, so `Unaired`, `Unmonitored` or
/// `Have`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpecialView {
    /// The episode's number, which the pages' links carry.
    pub id: EpisodeId,
    /// The season TVmaze lists it in.
    pub season: u16,
    /// The title.
    pub title: String,
    /// When it airs or aired, if TVmaze says.
    pub aired: Option<Timestamp>,
    /// The day it airs where it airs, when TVmaze gives no time of day.
    pub only_day: Option<AirDate>,
    /// What it is now. See [`episode_state`].
    pub state: EpisodeState,
}

/// The specials of a show with the state of each at `now`, in the order of the rows.
pub(super) fn special_views(rows: &SeriesEpisodes, now: Timestamp) -> Vec<SpecialView> {
    rows.specials
        .iter()
        .map(|special| SpecialView {
            id: special.id,
            season: special.season,
            title: special.title.clone(),
            aired: special.aired,
            only_day: special.airdate.filter(|_| !special.timed),
            state: episode_state(
                special.aired,
                false,
                special.file.as_ref().map(|file| file.quality),
                rows.grabs.get(&special.id),
                now,
            ),
        })
        .collect()
}

/// The episodes of a show with the state of each at `now`, in the order of the rows.
pub(super) fn views(rows: &SeriesEpisodes, now: Timestamp) -> Vec<EpisodeView> {
    let counted =
        (rows.series.numbering == Scheme::Absolute).then(|| numbers(rows, Scheme::Absolute));
    rows.episodes
        .iter()
        .map(|episode| EpisodeView {
            id: episode.id,
            season: episode.season,
            number: episode.number,
            absolute: (counted.as_ref())
                .and_then(|numbers| numbers.absolute_of((episode.season, episode.number))),
            title: episode.title.clone(),
            aired: episode.aired,
            only_day: episode.airdate.filter(|_| !episode.timed),
            monitored: episode.monitored,
            last: rows.settled.get(&episode.id).cloned(),
            file: episode.file.as_ref().map(|file| file.path.clone()),
            search: episode.search,
            held: held_file(episode),
            better: (rows.grabs.get(&episode.id))
                .filter(|_| episode.file.is_some())
                .cloned(),
            state: episode_state(
                episode.aired,
                rows.series.monitored && episode.monitored,
                episode.file.as_ref().map(|file| file.quality),
                rows.grabs.get(&episode.id),
                now,
            ),
        })
        .collect()
}

/// What is looked for by the rules of `named`: its episodes, and for each season how many a pack
/// of it must bring for the pack to be taken, and whether every episode of it has aired. A pack
/// must bring every episode the rules name, and one is never taken for a single episode of a
/// longer season that a person asked for. An episode that has a file is looked for while a better
/// one may replace it, by the watcher only while the show and it are monitored, or when a person
/// asked for another.
pub(super) fn wants(
    show: &SeriesRow,
    views: &[EpisodeView],
    now: Timestamp,
    named: Named,
) -> Wants {
    let wish = wish(show);
    let watched = named != Named::Wants || show.monitored;
    let mut held = BTreeMap::new();
    let mut seasons: BTreeMap<u16, SeasonFacts> = BTreeMap::new();
    let mut episodes = BTreeSet::new();
    for episode in views {
        let is_named = named.names(episode, views);
        if is_named && named.looks_for(&episode.state) {
            episodes.insert((episode.season, episode.number));
        }
        if let Some(file) = episode.held
            && is_named
            && episode.better.is_none()
            && (watched || file.replace)
            && wish.may_give_way(&file, now.secs())
        {
            held.insert((episode.season, episode.number), file);
        }
        let facts = seasons.entry(episode.season).or_insert(SeasonFacts {
            monitored: 0,
            aired: true,
        });
        facts.monitored += u32::from(is_named || matches!(named, Named::Episode(_)));
        facts.aired &= has_aired(episode.aired, now);
    }
    Wants {
        episodes,
        held,
        seasons,
        numbers: Numbers::default(),
    }
}

/// Which episodes of the show the numbers of its releases are, when they number them by `scheme`.
pub(super) fn numbers(rows: &SeriesEpisodes, scheme: Scheme) -> Numbers {
    mapped_numbers(rows, scheme, &rows.scene)
}

pub(super) fn mapped_numbers(
    rows: &SeriesEpisodes,
    scheme: Scheme,
    scene: &fusenet_tv::Scene,
) -> Numbers {
    let episodes = rows.episodes.iter().map(|episode| Listed {
        season: episode.season,
        number: Some(episode.number),
        airdate: episode.airdate,
        aired: episode.aired.map(Timestamp::secs),
    });
    let specials = rows.specials.iter().map(|special| Listed {
        season: special.season,
        number: None,
        airdate: special.airdate,
        aired: special.aired.map(Timestamp::secs),
    });
    Numbers::with_scene(scheme, episodes.chain(specials), scene.clone())
}

/// What the choice of a release needs of the show, whose titles are `titles`.
pub(super) fn choose_show(series: &SeriesRow, titles: Titles) -> Show {
    Show {
        keys: titles.keys,
        doubtful: titles.doubtful,
        tvdb: series.tvdb,
        tvmaze: Some(series.tvmaze),
        year: series.year,
        country: series.country.clone(),
        wish: wish(series),
    }
}

/// What the show is wanted in.
pub fn wish(series: &SeriesRow) -> Wish {
    Wish {
        resolution: series.resolution.clone(),
        upgrade: series.upgrade,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::PathBuf;

    use fusenet_tv::choose::ResolutionFilter;
    use fusenet_tv::{Quality, Resolution, Source};

    use super::*;
    use crate::domain::NzoId;
    use crate::store::{EpisodeFile, FileAge};

    const NOW: i64 = 1_000;

    fn series() -> SeriesRow {
        SeriesRow {
            id: SeriesId::new(1),
            tvmaze: 526,
            tvdb: Some(73244),
            imdb: None,
            title: "The Office (2005)".to_owned(),
            year: Some(2005),
            status: "Ended".to_owned(),
            network: Some("NBC".to_owned()),
            country: Some("US".to_owned()),
            folder: "The Office (2005)".to_owned(),
            resolution: ResolutionFilter::Only(Resolution::R1080),
            upgrade: false,
            monitored: true,
            monitor_new: true,
            by_season: false,
            tvdb_kept: false,
            numbering: Scheme::Seasons,
            added: Timestamp::from_secs(1),
            refreshed: None,
        }
    }

    fn episode(
        id: i64,
        season: u16,
        number: u16,
        aired: Option<i64>,
        monitored: bool,
    ) -> EpisodeRow {
        EpisodeRow {
            id: EpisodeId::new(id),
            series: SeriesId::new(1),
            tvmaze: u32::try_from(id).unwrap() + 100,
            season,
            number,
            title: format!("S{season}E{number}"),
            aired: aired.map(Timestamp::from_secs),
            airdate: None,
            timed: true,
            monitored,
            file: None,
            age: FileAge::default(),
            search: None,
        }
    }

    fn file() -> EpisodeFile {
        EpisodeFile {
            path: PathBuf::from("a.mkv"),
            size: 1,
            quality: Quality {
                resolution: Resolution::R720,
                source: Source::WebDl,
            },
        }
    }

    fn snapshot(episodes: Vec<EpisodeRow>, grabs: &[(i64, &str)]) -> SeriesEpisodes {
        SeriesEpisodes {
            scene: Default::default(),
            series: series(),
            titles: Vec::new(),
            episodes,
            specials: Vec::new(),
            settled: HashMap::new(),
            search: None,
            season_searches: BTreeMap::new(),
            grabs: grabs
                .iter()
                .map(|(episode, nzo)| (EpisodeId::new(*episode), NzoId::parse(nzo).unwrap()))
                .collect::<HashMap<_, _>>(),
        }
    }

    #[test]
    fn each_episode_has_the_state_its_row_and_its_grab_make_it() {
        let mut had = episode(1, 1, 1, Some(10), true);
        had.file = Some(file());
        let rows = snapshot(
            vec![
                had,
                episode(2, 1, 2, Some(10), true),
                episode(3, 1, 3, Some(10), true),
                episode(4, 1, 4, Some(10), false),
                episode(5, 1, 5, Some(2_000), true),
                episode(6, 1, 6, None, true),
            ],
            &[(3, "SABnzbd_nzo_aaaaaaaa")],
        );
        let states: Vec<EpisodeState> = views(&rows, Timestamp::from_secs(NOW))
            .into_iter()
            .map(|view| view.state)
            .collect();
        assert_eq!(
            states,
            [
                EpisodeState::Have(file().quality),
                EpisodeState::Wanted,
                EpisodeState::Grabbed(NzoId::parse("SABnzbd_nzo_aaaaaaaa").unwrap()),
                EpisodeState::Unmonitored,
                EpisodeState::Unaired,
                EpisodeState::Unaired,
            ]
        );
    }

    #[test]
    fn what_a_show_wants_is_its_wanted_episodes_and_the_facts_of_each_season() {
        let mut had = episode(1, 1, 1, Some(10), true);
        had.file = Some(file());
        let rows = snapshot(
            vec![
                had,
                episode(2, 1, 2, Some(10), true),
                episode(3, 1, 3, Some(10), true),
                episode(4, 2, 1, Some(10), true),
                episode(5, 2, 2, Some(2_000), true),
                episode(6, 3, 1, Some(10), false),
            ],
            &[(3, "SABnzbd_nzo_aaaaaaaa")],
        );
        let now = Timestamp::from_secs(NOW);
        let wants = wants(&rows.series, &views(&rows, now), now, Named::Wants);
        assert_eq!(
            wants.episodes.into_iter().collect::<Vec<_>>(),
            [(1, 2), (2, 1)],
            "the file and the grab take two out, the unaired and the unmonitored two more"
        );
        let facts = |season| wants.seasons[&season];
        assert_eq!(
            facts(1),
            SeasonFacts {
                monitored: 3,
                aired: true
            },
            "monitored counts the episode that has a file and the one being fetched"
        );
        assert_eq!(
            facts(2),
            SeasonFacts {
                monitored: 2,
                aired: false
            }
        );
        assert_eq!(
            facts(3),
            SeasonFacts {
                monitored: 0,
                aired: true
            }
        );
    }

    #[test]
    fn a_person_who_names_a_season_or_an_episode_is_given_it_whatever_is_monitored() {
        let mut had = episode(1, 1, 1, Some(10), false);
        had.file = Some(file());
        let mut rows = snapshot(
            vec![
                had,
                episode(2, 1, 2, Some(10), false),
                episode(3, 1, 3, Some(10), false),
                episode(4, 1, 4, Some(10), false),
                episode(5, 2, 1, Some(10), true),
                episode(6, 2, 2, Some(10), false),
                episode(7, 2, 3, Some(2_000), true),
            ],
            &[(4, "SABnzbd_nzo_aaaaaaaa")],
        );
        let now = Timestamp::from_secs(NOW);
        for watched in [true, false] {
            rows.series.monitored = watched;
            let look = |named| wants(&rows.series, &views(&rows, now), now, named);
            let named = |named| look(named).episodes.into_iter().collect::<Vec<_>>();
            assert_eq!(
                named(Named::Season(1)),
                [(1, 2), (1, 3)],
                "none is monitored: every one but the had and the grabbed"
            );
            assert_eq!(
                named(Named::Season(2)),
                [(2, 1)],
                "one is monitored: that one, and not the one to come"
            );
            assert_eq!(named(Named::Episode(EpisodeId::new(6))), [(2, 2)]);
            for (id, why) in [
                (1, "had"),
                (4, "grabbed"),
                (7, "to come"),
                (99, "not there"),
            ] {
                assert_eq!(named(Named::Episode(EpisodeId::new(id))), [], "{why}");
            }
            let monitored = |named, season| look(named).seasons[&season].monitored;
            assert_eq!(
                monitored(Named::Season(1), 1),
                4,
                "a pack must bring all four, and one is here"
            );
            assert_eq!(
                monitored(Named::Episode(EpisodeId::new(2)), 1),
                4,
                "a pack is not for one episode"
            );
        }
    }

    #[test]
    fn a_season_with_an_undated_episode_has_not_aired() {
        let rows = snapshot(
            vec![
                episode(1, 1, 1, Some(10), true),
                episode(2, 1, 2, None, true),
            ],
            &[],
        );
        let now = Timestamp::from_secs(NOW);
        assert!(!wants(&rows.series, &views(&rows, now), now, Named::Wants).seasons[&1].aired);
    }

    fn shown(series: &SeriesRow) -> Show {
        choose_show(series, titles::titles(series, &[], &Names::default()))
    }

    #[test]
    fn the_title_is_the_key_with_or_without_its_year() {
        let keys = |title: &str| {
            let mut series = series();
            series.title = title.to_owned();
            shown(&series).keys
        };
        assert_eq!(keys("The Office (2005)"), ["theoffice"]);
        assert_eq!(keys("The Office"), ["theoffice"]);
        assert_eq!(
            keys("Marvel's Agents of S.H.I.E.L.D."),
            ["marvelsagentsofshield"]
        );
        assert!(
            keys("...").is_empty(),
            "a title of nothing is no show's key"
        );
    }

    #[test]
    fn the_show_the_choice_reads_has_the_ids_the_keys_and_the_resolution() {
        let shown = shown(&series());
        assert_eq!(shown.keys, ["theoffice"]);
        assert_eq!(shown.tvdb, Some(73244));
        assert_eq!(shown.tvmaze, Some(526));
        assert_eq!(shown.year, Some(2005));
        assert_eq!(shown.country.as_deref(), Some("US"));
        assert_eq!(
            shown.wish.resolution,
            ResolutionFilter::Only(Resolution::R1080)
        );
    }
}
