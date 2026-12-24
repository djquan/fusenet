//! What a watched show is called, and what each of its titles is good for: which a release may have
//! and be the show, which need an id beside them, and which the indexers are asked by.
//!
//! ```text
//!   the shows and their titles ──► Names ──► who else has a title
//!                                    │
//!   a show and its titles ───────────┴─────► keys, doubtful ──► choose
//!                                    └─────► asked_by ────────► the searches by text
//! ```

use std::collections::HashMap;

use fusenet_tv::Scheme;
use fusenet_tv::choose::{Doubtful, Namesake};
use fusenet_tv::title::{Worth, key, worth};

use crate::domain::{SeriesId, TitleId, TitleSource};
use crate::store::{NamedShow, SeriesRow, TitleRow};

/// How many of its other titles a show is searched for by, after its own. A search asks by each until
/// one has what it looks for, and then by season and number: with the pages each may take, this is
/// the most that one step has the asks for.
pub(super) const OTHERS_ASKED: usize = 2;

/// Who has each title: the watched shows by the keys of the titles that could be theirs.
#[derive(Debug, Default)]
pub(super) struct Names(HashMap<String, Vec<(SeriesId, Namesake)>>);

impl Names {
    pub(super) fn of(shows: &[NamedShow]) -> Self {
        let mut names: HashMap<String, Vec<(SeriesId, Namesake)>> = HashMap::new();
        for show in shows {
            let others = (show.others.iter())
                .map(|other| other.title.as_str())
                .zip(worths(&show.title, show.year, &show.others))
                .filter(|(_, worth)| *worth == Worth::Title)
                .map(|(title, _)| title);
            let mut keys: Vec<String> = [show.title.as_str()]
                .into_iter()
                .chain(others)
                .map(key)
                .collect();
            keys.sort_unstable();
            keys.dedup();
            for key in keys.into_iter().filter(|key| !key.is_empty()) {
                let namesake = Namesake {
                    year: show.year,
                    country: show.country.clone(),
                };
                names.entry(key).or_default().push((show.id, namesake));
            }
        }
        Self(names)
    }

    /// The other shows that have the title `key`.
    fn namesakes(&self, key: &str, of: SeriesId) -> Vec<Namesake> {
        let holders = self.0.get(key).into_iter().flatten();
        holders
            .filter(|(show, _)| *show != of)
            .map(|(_, namesake)| namesake.clone())
            .collect()
    }
}

/// What each of `others` is good for, in their order.
fn worths(own: &str, year: Option<u16>, others: &[TitleRow]) -> Vec<Worth> {
    let titles: Vec<&str> = [own]
        .into_iter()
        .chain(others.iter().map(|other| other.title.as_str()))
        .collect();
    (others.iter())
        .map(|other| worth(&other.title, &titles, year))
        .collect()
}

/// When a release that has a title is the show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    /// Whenever it has it.
    Alone,
    /// When an id says so too: another watched show has the title, or it is too short or common.
    WithId,
    /// Never: the title is of a season or a part of the show.
    Never,
}

/// Another title of a show, as its page lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TitleView {
    /// The title's number, which the page's buttons carry.
    pub id: TitleId,
    /// The title.
    pub title: String,
    /// Who says it.
    pub source: TitleSource,
    /// When a release that has it is the show.
    pub standing: Standing,
}

/// A show's titles as the choice of a release and the searches read them.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Titles {
    pub keys: Vec<String>,
    pub doubtful: Vec<Doubtful>,
    /// The other titles the indexers are asked by, in order.
    pub asked_by: Vec<String>,
}

/// Each other title of the show but one that is its own by now, with what it is good for and the
/// other shows that have it.
fn judged<'a>(
    show: &SeriesRow,
    others: &'a [TitleRow],
    names: &Names,
) -> Vec<(&'a TitleRow, String, Worth, Vec<Namesake>)> {
    let own = key(&show.title);
    others
        .iter()
        .zip(worths(&show.title, show.year, others))
        .map(|(other, worth)| {
            let key = key(&other.title);
            let namesakes = names.namesakes(&key, show.id);
            (other, key, worth, namesakes)
        })
        .filter(|(_, key, _, _)| *key != own)
        .collect()
}

pub(super) fn views(show: &SeriesRow, others: &[TitleRow], names: &Names) -> Vec<TitleView> {
    let judged = judged(show, others, names).into_iter();
    judged
        .map(|(other, _, worth, namesakes)| TitleView {
            id: other.id,
            title: other.title.clone(),
            source: other.source,
            standing: match worth {
                Worth::Title if namesakes.is_empty() => Standing::Alone,
                Worth::Title | Worth::Vague => Standing::WithId,
                Worth::None => Standing::Never,
            },
        })
        .collect()
}

pub(super) fn titles(show: &SeriesRow, others: &[TitleRow], names: &Names) -> Titles {
    let mut titles = Titles::default();
    let mut put = |key: String, namesakes: Vec<Namesake>, alone: bool| {
        if alone && namesakes.is_empty() {
            titles.keys.push(key);
        } else {
            titles.doubtful.push(Doubtful { key, namesakes });
        }
    };
    let own = key(&show.title);
    if !own.is_empty() {
        let namesakes = names.namesakes(&own, show.id);
        put(own, namesakes, true);
    }
    let mut asked: Vec<(u8, &str)> = Vec::new();
    for (other, key, worth, namesakes) in judged(show, others, names) {
        if worth == Worth::Title
            && namesakes.is_empty()
            && let Some(rank) = rank(show, other, &key)
        {
            asked.push((rank, &other.title));
        }
        match worth {
            Worth::Title => put(key, namesakes, true),
            Worth::Vague => put(key, Vec::new(), false),
            Worth::None => {}
        }
    }
    asked.sort_by_key(|(rank, _)| *rank);
    titles.asked_by = (asked.into_iter().take(OTHERS_ASKED))
        .map(|(_, title)| title.to_owned())
        .collect();
    titles
}

/// The titles a file of the show may have in its name: all but those of a part of it.
pub(super) fn of_files(show: &SeriesRow, others: &[TitleRow]) -> Vec<String> {
    let titles = titles(show, others, &Names::default());
    let doubtful = titles.doubtful.into_iter().map(|doubtful| doubtful.key);
    titles.keys.into_iter().chain(doubtful).collect()
}

/// Which of its titles a show is asked for by first, the lowest: a person's, then the one of the
/// country the show is from, which for an anime is the Japanese title in Latin letters that most of
/// its releases have, then those TVmaze gives no country, then the English ones. `None` for one that
/// no indexer is asked by: in letters no release is named in, or of a country that translates it.
fn rank(show: &SeriesRow, other: &TitleRow, key: &str) -> Option<u8> {
    if !key.is_ascii() {
        return None;
    }
    let is_from_asia = |country: &str| {
        show.numbering == Scheme::Absolute && ["JP", "CN", "KR", "TW"].contains(&country)
    };
    match (other.source, other.country.as_deref()) {
        (TitleSource::Person, _) => Some(0),
        (TitleSource::Tvmaze, Some(country))
            if show.country.as_deref() == Some(country) || is_from_asia(country) =>
        {
            Some(1)
        }
        (TitleSource::Tvmaze, None) => Some(2),
        (TitleSource::Tvmaze, Some("US" | "GB" | "CA" | "AU" | "NZ" | "IE")) => Some(3),
        (TitleSource::Tvmaze, Some(_)) => None,
    }
}

#[cfg(test)]
mod tests {
    use fusenet_tv::choose::ResolutionFilter;

    use super::*;
    use crate::domain::Timestamp;

    fn show(id: i64, title: &str, year: u16, country: &str, numbering: Scheme) -> SeriesRow {
        SeriesRow {
            id: SeriesId::new(id),
            tvmaze: 1,
            tvdb: None,
            imdb: None,
            title: title.to_owned(),
            year: Some(year),
            status: "Running".to_owned(),
            network: None,
            country: Some(country.to_owned()),
            folder: title.to_owned(),
            resolution: ResolutionFilter::Any,
            upgrade: false,
            monitored: true,
            monitor_new: true,
            by_season: false,
            tvdb_kept: false,
            numbering,
            added: Timestamp::from_secs(1),
            refreshed: None,
        }
    }

    /// Titles as TVmaze lists them, or a person's for the country `me`.
    fn others(titles: &[(&str, &str)]) -> Vec<TitleRow> {
        (1..)
            .zip(titles)
            .map(|(id, &(title, country))| TitleRow {
                id: TitleId::new(id),
                title: title.to_owned(),
                country: (!["", "me"].contains(&country)).then(|| country.to_owned()),
                source: if country == "me" {
                    TitleSource::Person
                } else {
                    TitleSource::Tvmaze
                },
            })
            .collect()
    }

    fn asked(show: &SeriesRow, titles: &[(&str, &str)]) -> Vec<String> {
        super::titles(show, &others(titles), &Names::default()).asked_by
    }

    #[test]
    fn the_titles_an_indexer_is_asked_by_are_two_that_releases_are_likeliest_to_have() {
        let anime = |country| {
            show(
                1,
                "Frieren: Beyond Journey's End",
                2023,
                country,
                Scheme::Absolute,
            )
        };
        for country in ["JP", "US"] {
            assert_eq!(
                asked(
                    &anime(country),
                    &[
                        ("Frieren: Nach dem Ende der Reise", "DE"),
                        ("葬送のフリーレン", "JP"),
                        ("Фрірен", "UA"),
                        ("SnF", ""),
                        ("Frieren the Slayer", "GB"),
                        ("Frieren Remembers", ""),
                        ("Sousou no Frieren", "JP"),
                        ("Sousou no Frieren 2nd Season", "JP"),
                    ]
                ),
                ["Sousou no Frieren", "Frieren Remembers"],
                "{country}"
            );
        }
        assert_eq!(
            asked(
                &anime("JP"),
                &[
                    ("One of Four", ""),
                    ("Two of Four", "JP"),
                    ("Three of Four", "me")
                ]
            ),
            ["Three of Four", "Two of Four"],
            "a person knows best"
        );
        assert_eq!(
            asked(
                &anime("JP"),
                &[("Фрірен", "me"), ("Frieren Beyond Journeys End", "")]
            ),
            [""; 0]
        );
    }

    #[test]
    fn a_title_that_two_shows_have_is_neithers_without_more_and_is_not_asked_by() {
        let near = show(1, "Star Kitchen", 2023, "JP", Scheme::Absolute);
        let far = show(2, "Kitchen of Stars", 2019, "US", Scheme::Absolute);
        let (of_near, of_far) = (
            others(&[
                ("Hoshi no Daidokoro", "JP"),
                ("StKn", ""),
                ("Star Kitchen II", "JP"),
            ]),
            others(&[
                ("Hoshi no Daidokoro", "JP"),
                ("Star Kitchen", ""),
                ("Dish Tale", ""),
            ]),
        );
        let named = |show: &SeriesRow, others: &[TitleRow]| NamedShow {
            id: show.id,
            title: show.title.clone(),
            year: show.year,
            country: show.country.clone(),
            others: others.to_vec(),
        };
        let names = Names::of(&[named(&near, &of_near), named(&far, &of_far)]);
        let read = titles(&near, &of_near, &names);
        assert_eq!(read.keys, [""; 0], "its own title is another's too");
        assert_eq!(read.asked_by, [""; 0]);
        let of_2019 = [Namesake {
            year: Some(2019),
            country: Some("US".to_owned()),
        }];
        let doubtful: Vec<_> = (read.doubtful.iter())
            .map(|doubtful| (doubtful.key.as_str(), &doubtful.namesakes[..]))
            .collect();
        assert_eq!(
            doubtful,
            [
                ("starkitchen", &of_2019[..]),
                ("hoshinodaidokoro", &of_2019[..]),
                ("stkn", &[][..]),
            ],
            "and the title of its second season is none"
        );
        let read = titles(&far, &of_far, &names);
        assert_eq!(read.keys, ["kitchenofstars", "dishtale"]);
        assert_eq!(read.asked_by, ["Dish Tale"]);
        let standings = |show, others| {
            let views = views(show, others, &names).into_iter();
            views.map(|view| view.standing).collect::<Vec<_>>()
        };
        assert_eq!(
            standings(&near, &of_near),
            [Standing::WithId, Standing::WithId, Standing::Never]
        );
        assert_eq!(
            standings(&far, &of_far),
            [Standing::WithId, Standing::WithId, Standing::Alone]
        );
        assert_eq!(
            of_files(&near, &of_near),
            ["starkitchen", "hoshinodaidokoro", "stkn"],
            "a file of a job of the show may have any but the season's"
        );
    }

    /// A title that could never be the show's does not cost another show its own.
    #[test]
    fn a_vague_title_of_one_show_leaves_the_show_of_that_name_alone() {
        let monster = show(1, "Monster", 2004, "JP", Scheme::Absolute);
        let other = NamedShow {
            id: SeriesId::new(2),
            title: "Beast".to_owned(),
            year: None,
            country: None,
            others: others(&[("Monster", "")]),
        };
        let names = Names::of(&[other]);
        assert_eq!(titles(&monster, &[], &names).keys, ["monster"]);
    }
}
