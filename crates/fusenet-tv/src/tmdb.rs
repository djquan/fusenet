//! Reading TMDB's JSON.

use serde::Deserialize;

use crate::AirDate;
use crate::json::Capped;

/// The largest answer read, in bytes.
pub const MAX_BYTES: usize = 8 << 20;

/// The most hits read from one page of a search, of which TMDB sends 20.
pub const MAX_HITS: usize = 200;

/// The most countries, and the most release dates of one country, that are read.
pub const MAX_RELEASES: usize = 1_000;

/// The longest title that is kept, in bytes.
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

/// A movie.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Movie {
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
    id: Option<u64>,
    title: Option<String>,
    release_date: Option<String>,
}

#[derive(Deserialize)]
struct RawMovie {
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
        .filter_map(|hit| {
            Some(MovieHit {
                id: id(hit.id)?,
                title: text(hit.title)?,
                year: day(hit.release_date.as_deref()).map(AirDate::year),
            })
        })
        .collect())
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
    Ok(Movie {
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

/// The number of an IMDb id such as `tt0133093`.
pub fn imdb_number(id: &str) -> Option<u32> {
    let digits = id.strip_prefix("tt")?;
    let plain = !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit());
    plain
        .then(|| digits.parse().ok())
        .flatten()
        .filter(|number| *number != 0)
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

/// A text on one line with no control character, cut to [`MAX_TITLE_BYTES`]. `None` for one that
/// is empty.
fn text(text: Option<String>) -> Option<String> {
    let line: String = text?
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let mut end = line.len().min(MAX_TITLE_BYTES);
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    let line = line[..end].trim();
    (!line.is_empty()).then(|| line.to_owned())
}
