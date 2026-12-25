//! The copies a result of the Search page stands for, as the page's own links name them.
//!
//! A release that several indexers list is one result, and the result is named by its best
//! copy's `release` row. The links of the result carry the rows of the other copies in the order
//! a grab tries them (`?others=15,19`), because a grab and the state that follows it have to
//! find the job of any copy, and a request cannot ask the search again. A link that is made up
//! is no worse than a link to any release: every row is looked up, and a number that is no row
//! is left out. Pure, so that every way the list can be wrong has a test.

use fusenet_config::Settings;

use crate::domain::{MovieId, SeriesId};
use crate::http::body::Params;

/// The most copies one result lists and one link names: more than the indexers anyone has.
pub const MAX_COPIES: usize = 16;

/// What is watched that a release is grabbed for, as a link names it: `movie-12`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Whose {
    Movie(MovieId),
    Show(SeriesId),
}

impl std::fmt::Display for Whose {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Movie(id) => write!(f, "movie-{id}"),
            Self::Show(id) => write!(f, "show-{id}"),
        }
    }
}

impl Whose {
    /// Its page, below the site's own base.
    pub fn path(self) -> String {
        match self {
            Self::Movie(id) => format!("/movies/{id}"),
            Self::Show(id) => format!("/series/{id}"),
        }
    }

    /// The category whose folder it is filed in.
    pub fn category(self, settings: &Settings) -> &str {
        match self {
            Self::Movie(_) => settings.movies.category.as_str(),
            Self::Show(_) => settings.series.category.as_str(),
        }
    }

    pub(super) fn read(text: &str) -> Option<Self> {
        let (kind, id) = text.split_once('-')?;
        let id = release_number(id)?;
        match kind {
            "movie" => Some(Self::Movie(MovieId::new(id))),
            "show" => Some(Self::Show(SeriesId::new(id))),
            _ => None,
        }
    }
}

/// The `release` rows one result stands for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sources {
    /// The best copy, which names the result.
    pub best: i64,
    /// The other copies, in the order a grab falls back to them.
    pub others: Vec<i64>,
    /// What is watched that it is a release of.
    pub whose: Option<Whose>,
}

impl Sources {
    /// The copies a link to the result of `best` names, or a sentence that says they are wrong:
    /// `others` is a comma list of release numbers, none twice, at most [`MAX_COPIES`] - 1.
    pub fn read(best: i64, params: &Params) -> Result<Self, String> {
        let wrong = || "The link's copies are not a list of releases. Search again.".to_owned();
        let whose = match params.get("for") {
            Some(text) => Some(Whose::read(text).ok_or_else(wrong)?),
            None => None,
        };
        let list = params.get("others").filter(|list| !list.is_empty());
        let mut others = Vec::new();
        for text in list.into_iter().flat_map(|list| list.split(',')) {
            let id = release_number(text).ok_or_else(wrong)?;
            if id != best && !others.contains(&id) {
                others.push(id);
            }
        }
        if others.len() >= MAX_COPIES {
            return Err(wrong());
        }
        Ok(Self {
            best,
            others,
            whose,
        })
    }

    /// Every copy: the best, then the others.
    pub fn ids(&self) -> Vec<i64> {
        std::iter::once(self.best)
            .chain(self.others.iter().copied())
            .collect()
    }

    /// The query of a link to the result, which [`read`](Self::read) reads: `others=15,19&for=movie-3`,
    /// and empty for a result of one copy that nothing is watched for.
    pub fn query(&self) -> String {
        let others: Vec<String> = self.others.iter().map(i64::to_string).collect();
        let others = (!others.is_empty()).then(|| format!("others={}", others.join(",")));
        let whose = self.whose.map(|whose| format!("for={whose}"));
        let parts: Vec<String> = others.into_iter().chain(whose).collect();
        parts.join("&")
    }

    /// The copies a grab tries: the one that `only` picks, which has to be one of this result's,
    /// or all of them in order.
    pub fn to_try(&self, params: &Params) -> Result<Vec<i64>, String> {
        let Some(picked) = params.get("only") else {
            return Ok(self.ids());
        };
        release_number(picked)
            .filter(|id| *id == self.best || self.others.contains(id))
            .map(|id| vec![id])
            .ok_or_else(|| "That copy is not one of this release's. Search again.".to_owned())
    }
}

/// A release number: digits, at least 1.
fn release_number(text: &str) -> Option<i64> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok().filter(|id| *id > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alone(best: i64) -> Sources {
        Sources {
            best,
            others: Vec::new(),
            whose: None,
        }
    }

    fn read(best: i64, query: &str) -> Result<Sources, String> {
        Sources::read(best, &Params::from_query(Some(query)))
    }

    fn to_try(sources: &Sources, query: &str) -> Result<Vec<i64>, String> {
        sources.to_try(&Params::from_query(Some(query)))
    }

    #[test]
    fn a_link_with_no_copies_or_an_empty_list_is_a_result_of_one() {
        for query in ["", "q=x", "others="] {
            assert_eq!(read(7, query), Ok(alone(7)), "{query:?}");
        }
        assert_eq!(alone(7).query(), "");
        assert_eq!(alone(7).ids(), [7]);
    }

    #[test]
    fn the_copies_are_read_in_the_order_given_and_written_back_the_same() {
        let sources = read(7, "others=15,19,16").unwrap();
        assert_eq!(sources.others, [15, 19, 16]);
        assert_eq!(sources.ids(), [7, 15, 19, 16]);
        assert_eq!(sources.query(), "others=15,19,16");
        assert_eq!(read(7, &sources.query()), Ok(sources));
    }

    #[test]
    fn the_movie_it_is_of_is_read_with_the_copies_and_written_back_the_same() {
        let movie = Some(Whose::Movie(MovieId::new(3)));
        for (query, others) in [("for=movie-3", vec![]), ("others=15&for=movie-3", vec![15])] {
            let sources = read(7, query).unwrap();
            assert_eq!((sources.whose, &sources.others), (movie, &others));
            assert_eq!(sources.query(), query);
        }
        for query in ["for=", "for=movie", "for=movie-0", "for=film-3", "for=3"] {
            assert!(read(7, query).is_err(), "{query}");
        }
    }

    #[test]
    fn the_best_copy_and_a_copy_named_twice_are_named_once() {
        assert_eq!(read(7, "others=7,15,15,19").unwrap().others, [15, 19]);
    }

    #[test]
    fn anything_but_release_numbers_is_refused() {
        for query in [
            "others=x",
            "others=15,",
            "others=,15",
            "others=15,,19",
            "others=15,x",
            "others=0",
            "others=-3",
            "others=+3",
            "others=1.5",
            "others=%2015",
            "others=99999999999999999999",
        ] {
            let refused = read(7, query).unwrap_err();
            assert!(refused.contains("Search again"), "{query}: {refused}");
        }
    }

    #[test]
    fn a_result_stands_for_at_most_so_many_copies() {
        let list = |n: usize| {
            let numbers: Vec<String> = (100..100 + n).map(|n| n.to_string()).collect();
            format!("others={}", numbers.join(","))
        };
        assert_eq!(
            read(7, &list(MAX_COPIES - 1)).unwrap().others.len(),
            MAX_COPIES - 1
        );
        assert!(read(7, &list(MAX_COPIES)).is_err());
        assert!(read(7, &list(500)).is_err());
    }

    #[test]
    fn a_grab_tries_every_copy_in_order_or_only_the_one_the_link_picks() {
        let sources = read(7, "others=15,19").unwrap();
        assert_eq!(to_try(&sources, ""), Ok(vec![7, 15, 19]));
        assert_eq!(to_try(&sources, "only=7"), Ok(vec![7]));
        assert_eq!(to_try(&sources, "only=19"), Ok(vec![19]));
        for query in [
            "only=",
            "only=x",
            "only=20",
            "only=0",
            "only=-7",
            "only=7,15",
        ] {
            let refused = to_try(&sources, query).unwrap_err();
            assert!(
                refused.contains("not one of this release's"),
                "{query}: {refused}"
            );
        }
        assert_eq!(
            to_try(&alone(7), "only=7"),
            Ok(vec![7]),
            "a result of one copy picks its own"
        );
        assert!(to_try(&alone(7), "only=8").is_err());
    }
}
