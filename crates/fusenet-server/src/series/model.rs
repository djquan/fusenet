//! What the Series pages read: a show's summary, a show with the state of each episode, and what
//! a show wants now. All of it is worked out from the rows of the store and
//! the clock, in functions that read nothing else.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::PathBuf;

use fusenet_tv::choose::{SeasonFacts, Show, Wants};
use fusenet_tv::title::key;

use crate::domain::{EpisodeId, EpisodeState, SeriesId, Timestamp, episode_state, has_aired};
use crate::store::{SeriesCounts, SeriesEpisodes, SeriesRow, SettledGrab};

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
}

impl ShowSummary {
    pub(super) fn of(counts: SeriesCounts) -> Self {
        let SeriesCounts {
            series,
            had,
            aired,
            next_air,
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
        }
    }
}

/// A show with its episodes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShowDetail {
    /// The show as stored: its ids, status, folder, resolution, monitor flag and times.
    pub show: SeriesRow,
    /// Its episodes by season and number, each with what it is now.
    pub episodes: Vec<EpisodeView>,
    /// Its specials with no number, by air date, each with what it is now.
    pub specials: Vec<SpecialView>,
}

/// What the watcher needs to look for the episodes of one show, read together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hunt {
    /// The show.
    pub id: SeriesId,
    /// Its title as TVmaze last said it.
    pub title: String,
    /// Its folder of the library.
    pub folder: String,
    /// The show as the choice of a release reads it.
    pub show: Show,
    /// What the show wants now.
    pub wants: Wants,
    /// The row of every episode the show has, by season and number: what a pick of the choice,
    /// which names episodes by those, is recorded with.
    pub episodes: BTreeMap<(u16, u16), EpisodeId>,
    /// The release titles that failed for the show, which no release may have again.
    pub blocked: HashSet<String>,
}

impl Hunt {
    pub(super) fn of(rows: &SeriesEpisodes, blocked: HashSet<String>, now: Timestamp) -> Self {
        Self {
            id: rows.series.id,
            title: rows.series.title.clone(),
            folder: rows.series.folder.clone(),
            show: choose_show(&rows.series),
            wants: wants(&views(rows, now), now),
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
    /// The title.
    pub title: String,
    /// When it airs or aired, if TVmaze says.
    pub aired: Option<Timestamp>,
    /// Whether it is monitored itself. The watcher looks for it when its show is watched too.
    pub monitored: bool,
    /// What it is now. See [`episode_state`].
    pub state: EpisodeState,
    /// The grab of it the watcher settled last, and how it ended.
    pub last: Option<SettledGrab>,
    /// Where its file is, below the library.
    pub file: Option<PathBuf>,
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
    rows.episodes
        .iter()
        .map(|episode| EpisodeView {
            id: episode.id,
            season: episode.season,
            number: episode.number,
            title: episode.title.clone(),
            aired: episode.aired,
            monitored: episode.monitored,
            last: rows.settled.get(&episode.id).cloned(),
            file: episode.file.as_ref().map(|file| file.path.clone()),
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

/// What the show wants: the episodes that are [`EpisodeState::Wanted`], and for each season how
/// many of its episodes are monitored and whether every one of them has aired.
pub(super) fn wants(views: &[EpisodeView], now: Timestamp) -> Wants {
    let mut seasons: BTreeMap<u16, SeasonFacts> = BTreeMap::new();
    let mut episodes = BTreeSet::new();
    for episode in views {
        if episode.state == EpisodeState::Wanted {
            episodes.insert((episode.season, episode.number));
        }
        let facts = seasons.entry(episode.season).or_insert(SeasonFacts {
            monitored: 0,
            aired: true,
        });
        facts.monitored += u32::from(episode.monitored);
        facts.aired &= has_aired(episode.aired, now);
    }
    Wants { episodes, seasons }
}

/// What a release must say to be this show: the key of its title. `title::key` leaves out a year
/// that ends a title, so the title with and without it has one key. A title with nothing in it
/// that a key keeps has none.
pub(super) fn keys(title: &str) -> Vec<String> {
    Some(key(title))
        .filter(|key| !key.is_empty())
        .into_iter()
        .collect()
}

/// What the choice of a release needs of the show.
pub(super) fn choose_show(series: &SeriesRow) -> Show {
    Show {
        keys: keys(&series.title),
        tvdb: series.tvdb,
        tvmaze: Some(series.tvmaze),
        year: series.year,
        country: series.country.clone(),
        resolution: series.resolution,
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
    use crate::store::{EpisodeFile, EpisodeRow};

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
            monitored: true,
            monitor_new: true,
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
            monitored,
            file: None,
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
            series: series(),
            episodes,
            specials: Vec::new(),
            settled: HashMap::new(),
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
        let wants = wants(&views(&rows, now), now);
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
    fn a_season_with_an_undated_episode_has_not_aired() {
        let rows = snapshot(
            vec![
                episode(1, 1, 1, Some(10), true),
                episode(2, 1, 2, None, true),
            ],
            &[],
        );
        let now = Timestamp::from_secs(NOW);
        assert!(!wants(&views(&rows, now), now).seasons[&1].aired);
    }

    #[test]
    fn the_title_is_the_key_with_or_without_its_year() {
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
        let shown = choose_show(&series());
        assert_eq!(shown.keys, ["theoffice"]);
        assert_eq!(shown.tvdb, Some(73244));
        assert_eq!(shown.tvmaze, Some(526));
        assert_eq!(shown.year, Some(2005));
        assert_eq!(shown.country.as_deref(), Some("US"));
        assert_eq!(shown.resolution, ResolutionFilter::Only(Resolution::R1080));
    }
}
