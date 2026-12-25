//! Reading TMDB's JSON.

use serde::Deserialize;

use crate::AirDate;
use crate::json::{Capped, line};

/// The largest answer read, in bytes.
pub const MAX_BYTES: usize = 8 << 20;

/// The most hits read from one page of a search, of which TMDB sends 20.
pub const MAX_HITS: usize = 200;

/// The most countries, and the most release dates of one country, that are read.
pub const MAX_RELEASES: usize = 1_000;

/// The longest text that is kept, a title or a status, in bytes. A longer one is cut.
pub const MAX_TITLE_BYTES: usize = 500;

/// An answer that could not be read.
#[derive(Debug, thiserror::Error)]
pub enum ReadError {
    /// The answer is longer than [`MAX_BYTES`].
    #[error("the answer is {len} bytes, more than the {MAX_BYTES} that are read")]
    TooLarge {
        /// Its length.
        len: usize,
    },
    /// The answer lists more than the limit of one thing.
    #[error("the answer lists more than {limit} {what}")]
    TooMany {
        /// What it lists.
        what: &'static str,
        /// The limit.
        limit: usize,
    },
    /// The movie has no id or no title.
    #[error("the answer names no movie")]
    Nameless,
    /// The answer is not the JSON TMDB sends.
    #[error("the answer is not TMDB's JSON: {0}")]
    Json(#[from] serde_json::Error),
}

/// One hit of a search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MovieHit {
    /// TMDB's id.
    pub id: u32,
    /// The title.
    pub title: String,
    /// The year of its first release.
    pub year: Option<u16>,
}

/// A link to a collection or a person on TMDB.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, Deserialize)]
pub struct Named {
    pub id: u32,
    pub name: String,
}

/// What a movie page shows without having to ask TMDB again.
#[derive(Default, Debug, Clone, PartialEq, Eq, serde::Serialize, Deserialize)]
pub struct Details {
    pub collection: Option<Named>,
    pub cast: Vec<Named>,
    #[serde(default)]
    pub directors: Vec<Named>,
    pub overview: Option<String>,
    pub poster: Option<String>,
}

#[derive(Deserialize)]
struct RawNamed {
    job: Option<String>,
    id: Option<u64>,
    name: Option<String>,
}

impl RawNamed {
    fn named(self) -> Option<Named> {
        Some(Named {
            id: id(self.id)?,
            name: text(self.name)?,
        })
    }
}

#[derive(Deserialize)]
struct Credits {
    crew: Option<Capped<RawNamed, 1000>>,
    cast: Capped<RawNamed, 12>,
}

/// A movie.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Movie {
    pub details: Details,
    /// TMDB's id.
    pub id: u32,
    /// IMDb's id, with its `tt`.
    pub imdb: Option<String>,
    /// The title.
    pub title: String,
    /// The title in its own language, when that language is not English or the title is another.
    pub original: Option<String>,
    /// The year of its first release.
    pub year: Option<u16>,
    /// `Rumored`, `Planned`, `In Production`, `Post Production`, `Released` or `Canceled`.
    pub status: Option<String>,
    /// How long it is, in minutes.
    pub runtime: Option<u16>,
    /// The day it comes to cinemas in the region: the first of its theatrical releases, else of
    /// its limited ones, else of its first release anywhere.
    pub cinemas: Option<AirDate>,
    /// The first day it can be streamed there, bought as a file or seen on TV.
    pub digital: Option<AirDate>,
    /// The first day it is on disc there.
    pub physical: Option<AirDate>,
}

#[derive(Deserialize)]
struct RawSearch {
    results: Capped<RawHit, MAX_HITS>,
}

#[derive(Deserialize)]
struct RawHit {
    job: Option<String>,
    media_type: Option<String>,
    id: Option<u64>,
    title: Option<String>,
    release_date: Option<String>,
}

#[derive(Deserialize)]
struct RawMovie {
    belongs_to_collection: Option<RawNamed>,
    credits: Option<Credits>,
    overview: Option<String>,
    poster_path: Option<String>,
    id: Option<u64>,
    imdb_id: Option<String>,
    title: Option<String>,
    original_title: Option<String>,
    original_language: Option<String>,
    status: Option<String>,
    runtime: Option<i64>,
    release_date: Option<String>,
    release_dates: Option<RawCountries>,
}

#[derive(Deserialize)]
struct RawCountries {
    results: Capped<RawCountry, MAX_RELEASES>,
}

#[derive(Deserialize)]
struct RawCountry {
    iso_3166_1: Option<String>,
    release_dates: Option<Capped<RawRelease, MAX_RELEASES>>,
}

#[derive(Deserialize)]
struct RawRelease {
    release_date: Option<String>,
    #[serde(rename = "type")]
    kind: Option<i64>,
}

/// Reads the answer of `GET /3/search/movie`, best first. A hit with no id or no title is left out.
///
/// Fails when the answer is over [`MAX_BYTES`], lists more than [`MAX_HITS`] hits, or is no search.
pub fn read_search(bytes: &[u8]) -> Result<Vec<MovieHit>, ReadError> {
    check_size(bytes)?;
    let raw: RawSearch = serde_json::from_slice(bytes)?;
    Ok(items(raw.results, "hits")?
        .into_iter()
        .filter_map(RawHit::movie)
        .collect())
}

impl RawHit {
    fn movie(self) -> Option<MovieHit> {
        Some(MovieHit {
            id: id(self.id)?,
            title: text(self.title)?,
            year: day(self.release_date.as_deref()).map(AirDate::year),
        })
    }
}

/// Reads the answer of `GET /3/movie/{id}?append_to_response=release_dates`, with the days it comes
/// out in `region`, a country as ISO 3166 writes it. A premiere counts as no release.
///
/// Fails when the answer is over [`MAX_BYTES`], lists more than [`MAX_RELEASES`] countries or dates
/// of the region, or names no movie.
pub fn read_movie(bytes: &[u8], region: &str) -> Result<Movie, ReadError> {
    check_size(bytes)?;
    let raw: RawMovie = serde_json::from_slice(bytes)?;
    let (Some(id), Some(title)) = (id(raw.id), text(raw.title)) else {
        return Err(ReadError::Nameless);
    };
    let mut releases: Vec<(i64, AirDate)> = Vec::new();
    if let Some(countries) = raw.release_dates {
        for country in items(countries.results, "countries")? {
            let here = country
                .iso_3166_1
                .is_some_and(|code| code.eq_ignore_ascii_case(region));
            if let Some(dates) = country.release_dates.filter(|_| here) {
                let dates = items(dates, "release dates")?;
                releases.extend(dates.into_iter().filter_map(|release| {
                    Some((release.kind?, day(release.release_date.as_deref())?))
                }));
            }
        }
    }
    let first = |kinds: &[i64]| {
        releases
            .iter()
            .filter(|(kind, _)| kinds.contains(kind))
            .map(|(_, day)| *day)
            .min()
    };
    let released = day(raw.release_date.as_deref());
    let english = raw.original_language.is_none_or(|code| code == "en");
    let original = text(raw.original_title).filter(|original| !english || *original != title);
    let (cast, directors) = match raw.credits {
        Some(credits) => (
            credits
                .cast
                .items
                .into_iter()
                .filter_map(RawNamed::named)
                .collect(),
            credits
                .crew
                .into_iter()
                .flat_map(|crew| crew.items)
                .filter(|credit| credit.job.as_deref() == Some("Director"))
                .filter_map(RawNamed::named)
                .take(12)
                .collect(),
        ),
        None => (Vec::new(), Vec::new()),
    };
    Ok(Movie {
        details: Details {
            collection: raw.belongs_to_collection.and_then(RawNamed::named),
            cast,
            directors,
            overview: raw.overview.and_then(|overview| line(&overview, 1500)),
            poster: raw.poster_path.filter(|path| poster_name(path).is_some()),
        },
        id,
        imdb: raw.imdb_id.filter(|id| imdb_number(id).is_some()),
        original,
        title,
        year: released.map(AirDate::year),
        status: text(raw.status),
        runtime: raw
            .runtime
            .and_then(|minutes| u16::try_from(minutes).ok())
            .filter(|minutes| *minutes > 0),
        cinemas: first(&[3]).or_else(|| first(&[2])).or(released),
        digital: first(&[4, 6]),
        physical: first(&[5]),
    })
}

/// The name of a JPEG on TMDB's image host. Never a URL or another path.
pub fn poster_name(path: &str) -> Option<&str> {
    let name = path.strip_prefix('/')?;
    let stem = name.strip_suffix(".jpg")?;
    (!stem.is_empty()
        && stem.len() <= 100
        && stem
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')))
    .then_some(name)
}

#[derive(Deserialize)]
struct RawGroup {
    id: u32,
    name: String,
    parts: Option<Capped<RawHit, 1000>>,
    items: Option<Capped<RawHit, 1000>>,
    item_count: Option<usize>,
    movie_credits: Option<Filmography>,
}

#[derive(Deserialize)]
struct Filmography {
    crew: Option<Capped<RawHit, 1000>>,
    cast: Capped<RawHit, 1000>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    Collection(u32),
    List(u32),
    Person(u32),
    Director(u32),
}

impl Group {
    pub fn kind(self) -> &'static str {
        match self {
            Self::Collection(_) => "collection",
            Self::List(_) => "list",
            Self::Person(_) => "person",
            Self::Director(_) => "director",
        }
    }

    pub fn of(kind: &str, id: u32) -> Option<Self> {
        match kind {
            "collection" => Some(Self::Collection(id)),
            "list" => Some(Self::List(id)),
            "person" => Some(Self::Person(id)),
            "director" => Some(Self::Director(id)),
            _ => None,
        }
    }

    pub fn id(self) -> u32 {
        match self {
            Self::Collection(id) | Self::List(id) | Self::Person(id) | Self::Director(id) => id,
        }
    }
}

/// A collection, a page of a public list or a person's acting or directing credits.
pub struct Selection {
    pub name: String,
    pub movies: Vec<MovieHit>,
    pub more: bool,
}

pub fn read_group(bytes: &[u8], group: Group, page: u32) -> Result<Selection, ReadError> {
    check_size(bytes)?;
    let raw: RawGroup = serde_json::from_slice(bytes)?;
    if raw.id != group.id() {
        return Err(ReadError::Nameless);
    }
    let hits = match group {
        Group::Collection(_) => raw.parts,
        Group::List(_) => raw.items,
        Group::Person(_) => raw.movie_credits.map(|credits| credits.cast),
        Group::Director(_) => raw.movie_credits.and_then(|credits| credits.crew),
    }
    .ok_or(ReadError::Nameless)?;
    let mut seen = std::collections::HashSet::new();
    let movies = items(hits, "movies")?
        .into_iter()
        .filter(|hit| {
            !matches!(group, Group::Director(_)) || hit.job.as_deref() == Some("Director")
        })
        .filter(|hit| hit.media_type.as_deref().is_none_or(|kind| kind == "movie"))
        .filter_map(RawHit::movie)
        .filter(|hit| seen.insert(hit.id))
        .collect();
    let name = text(Some(raw.name)).ok_or(ReadError::Nameless)?;
    Ok(Selection {
        name: match group {
            Group::Director(_) => format!("{name} · Director"),
            Group::Person(_) => format!("{name} · Actor"),
            _ => name,
        },
        more: matches!(group, Group::List(_))
            && raw
                .item_count
                .is_some_and(|count| count as u64 > u64::from(page) * 20),
        movies,
    })
}

/// The most digits an IMDb id has. The number of the longest is still a `u32`'s.
const IMDB_DIGITS: usize = 10;

/// The number of an IMDb id such as `tt0133093`.
pub fn imdb_number(id: &str) -> Option<u32> {
    let digits = id.strip_prefix("tt")?;
    let plain =
        (1..=IMDB_DIGITS).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit());
    plain
        .then(|| digits.parse().ok())
        .flatten()
        .filter(|number| *number != 0)
}

/// A text on one line, cut to [`MAX_TITLE_BYTES`].
fn text(text: Option<String>) -> Option<String> {
    line(&text?, MAX_TITLE_BYTES)
}

fn check_size(bytes: &[u8]) -> Result<(), ReadError> {
    if bytes.len() > MAX_BYTES {
        return Err(ReadError::TooLarge { len: bytes.len() });
    }
    Ok(())
}

fn items<T, const LIMIT: usize>(
    list: Capped<T, LIMIT>,
    what: &'static str,
) -> Result<Vec<T>, ReadError> {
    if list.overflow {
        return Err(ReadError::TooMany { what, limit: LIMIT });
    }
    Ok(list.items)
}

fn id(id: Option<u64>) -> Option<u32> {
    u32::try_from(id?).ok().filter(|id| *id != 0)
}

/// The day a date or a moment begins with: TMDB writes `1999-03-31` and
/// `1999-03-31T00:00:00.000Z`, and an empty text for none.
fn day(text: Option<&str>) -> Option<AirDate> {
    AirDate::parse_iso(text?.get(..10)?)
}

/// Only one unambiguous movie match can be used for an IMDb lookup.
pub fn read_find_movie(bytes: &[u8]) -> Result<Option<u32>, ReadError> {
    #[derive(Deserialize)]
    struct Matches {
        movie_results: Capped<RawHit, 1>,
    }
    check_size(bytes)?;
    let found: Matches = serde_json::from_slice(bytes)?;
    let mut hits = found.movie_results;
    Ok(if hits.overflow {
        None
    } else {
        hits.items.pop().and_then(|hit| id(hit.id))
    })
}

#[cfg(test)]
mod discovery_tests {
    use super::*;

    #[test]
    fn a_list_has_only_unique_movies_and_must_be_the_one_requested() {
        let reply = br#"{"id":3,"name":"test","items":[
            {"id":1,"title":"Keep"}, {"id":1,"title":"Again"},
            {"id":2,"title":"Skip","media_type":"tv"}, {"id":0,"title":"Skip"}
        ],"item_count":21}"#;
        let selected = read_group(reply, Group::List(3), 1).unwrap();
        assert_eq!(selected.movies.len(), 1);
        assert_eq!(selected.movies[0].title, "Keep");
        assert!(selected.more);
        assert!(read_group(reply, Group::List(4), 1).is_err());
        assert!(read_group(reply, Group::Collection(3), 1).is_err());
    }

    #[test]
    fn a_director_has_only_directing_credits() {
        let reply = br#"{"id":8,"name":"Ada","movie_credits":{"cast":[],"crew":[
            {"id":1,"title":"Keep","job":"Director"},
            {"id":2,"title":"Skip","job":"Assistant Director"},
            {"id":3,"title":"Skip","job":"Writer"}
        ]}}"#;
        let group = Group::of("director", 8).unwrap();
        let works = read_group(reply, group, 1).unwrap();
        assert_eq!(works.movies.len(), 1);
        assert_eq!(works.movies[0].id, 1);
    }

    #[test]
    fn poster_names_are_one_component_of_the_image_path() {
        assert_eq!(poster_name("/one_2.jpg"), Some("one_2.jpg"));
        for path in [
            "/.jpg",
            "/a/b.jpg",
            "/a?b.jpg",
            "https://elsewhere/one.jpg",
            "/%2F.jpg",
        ] {
            assert!(poster_name(path).is_none());
        }
    }
}
