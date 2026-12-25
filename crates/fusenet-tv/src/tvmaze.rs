//! Reading TVmaze's JSON.

use std::collections::HashSet;

use serde::Deserialize;
use serde::de::IgnoredAny;

use crate::json::{Capped, line};
use crate::tmdb::imdb_number;
use crate::{AirDate, Scheme, parse_rfc3339};

/// The largest answer read, in bytes.
pub const MAX_BYTES: usize = 8 << 20;

/// The most episodes read from one show: twice Days of Our Lives, the longest show TVmaze lists
/// (10,307 in 2026). [`MAX_BYTES`] is what bounds the memory an answer takes.
pub const MAX_EPISODES: usize = 20_000;

/// The most hits read from one search.
pub const MAX_HITS: usize = 1_000;

/// The most other titles kept of one show, the first ones. Game of Thrones has 18.
pub const MAX_TITLES: usize = 100;

/// The most genres read of one show.
const MAX_GENRES: usize = 100;

/// The longest text kept of a show or an episode, in bytes. A longer one is cut, and a longer
/// address is left out.
pub const MAX_TEXT_BYTES: usize = 500;

/// The longest other title kept, in bytes. A longer one is left out: a part of it is no title.
pub const MAX_TITLE_BYTES: usize = 300;

/// An answer that could not be read.
#[derive(Debug, thiserror::Error)]
pub enum ReadError {
    /// The answer is longer than [`MAX_BYTES`].
    #[error("the answer is {len} bytes, more than the {limit} that are read")]
    TooLarge {
        /// Its length.
        len: usize,
        /// The limit.
        limit: usize,
    },
    /// The answer lists more than the limit of one thing.
    #[error("the answer lists more than {limit} {what}")]
    TooMany {
        /// What it lists.
        what: &'static str,
        /// The limit.
        limit: usize,
    },
    /// The answer is not the JSON TVmaze sends.
    #[error("the answer is not TVmaze's JSON: {0}")]
    Json(#[from] serde_json::Error),
}

/// One show hit of a search.
#[derive(Debug, Clone, PartialEq)]
pub struct ShowHit {
    /// TVmaze's score, higher is closer.
    pub score: f64,
    /// The show. A search embeds no episodes.
    pub show: Show,
}

/// What the show page and metadata export read from the last refresh.
#[derive(Debug, Default, Clone, PartialEq, Eq, serde::Serialize, Deserialize)]
pub struct Details {
    pub cast: Vec<String>,
    pub poster: Option<String>,
    pub overview: Option<String>,
}

/// A show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Show {
    pub details: Details,
    /// TVmaze's id.
    pub id: u32,
    /// The title.
    pub name: String,
    /// The show's page on TVmaze.
    pub url: Option<String>,
    /// The day of the first episode.
    pub premiered: Option<AirDate>,
    /// `Running`, `Ended`, `To Be Determined` or `In Development`.
    pub status: Option<String>,
    /// The network, or the web channel when it has no network.
    pub network: Option<String>,
    /// The country of the network, else of the web channel, as ISO 3166 writes it (`US`, `GB`).
    /// `None` when neither has one that is two letters.
    pub country: Option<String>,
    /// TheTVDB id. An id of 0 is none.
    pub tvdb: Option<u32>,
    /// IMDb id, with its `tt`.
    pub imdb: Option<String>,
    /// How its releases number its episodes, as far as TVmaze tells: an anime, which has `Anime`
    /// among its genres, by the count; a `Talk Show`, `News` or what airs on four days a week or
    /// more by the day; everything else by seasons.
    pub numbering: Scheme,
    /// The episodes, in TVmaze's order, with the specials TVmaze gives no number that count
    /// (`significant_special`). TVmaze embeds no special in a show: only [`read_episodes`] reads
    /// them.
    pub episodes: Vec<Episode>,
    /// The other titles, which only [`read_titles`] reads. `None` when they were not read.
    pub titles: Option<Vec<OtherTitle>>,
}

/// Another title of a show, as people of some country know it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OtherTitle {
    /// The title.
    pub name: String,
    /// The country, as ISO 3166 writes it. `None` for the country the show is from.
    pub country: Option<String>,
}

/// An episode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Episode {
    /// TVmaze's id.
    pub id: u32,
    /// The season.
    pub season: u16,
    /// The number in the season. `None` for a special TVmaze gives no number.
    pub number: Option<u16>,
    /// The title.
    pub name: String,
    /// When it airs or aired, in unix seconds. Without a time, the start of its day in UTC.
    pub aired: Option<i64>,
    /// The day it airs where it airs, which is another than that of `aired` in UTC for an evening
    /// in America.
    pub airdate: Option<AirDate>,
    /// Whether TVmaze gives the time of day. When not, as for a show that is streamed, `aired` is
    /// a moment of the day that TVmaze or [`read_episodes`] chose.
    pub timed: bool,
}

/// Reads the answer of `GET /search/shows?q=`.
///
/// Fails when the answer is over [`MAX_BYTES`], lists more than [`MAX_HITS`] hits, or is not a
/// list of `{"score", "show"}`. A hit needs its show's `id` and `name`; everything else is
/// optional.
pub fn read_search(bytes: &[u8]) -> Result<Vec<ShowHit>, ReadError> {
    check_size(bytes)?;
    let hits: Capped<RawHit, MAX_HITS> = serde_json::from_slice(bytes)?;
    if hits.overflow {
        return Err(ReadError::TooMany {
            what: "hits",
            limit: MAX_HITS,
        });
    }
    Ok(hits
        .items
        .into_iter()
        .map(|hit| ShowHit {
            score: hit.score,
            show: hit.show.into_show(Vec::new()),
        })
        .collect())
}

/// Reads the answer of `GET /shows/{id}`, with the episodes of `?embed=episodes` when it has them.
///
/// Fails when the answer is over [`MAX_BYTES`], lists more than [`MAX_EPISODES`] episodes, or has
/// no show `id` and `name`. The episodes are kept as [`read_episodes`] keeps them.
pub fn read_show(bytes: &[u8]) -> Result<Show, ReadError> {
    check_size(bytes)?;
    let mut raw: RawShow = serde_json::from_slice(bytes)?;
    let embedded = raw.embedded.take();
    let cast = embedded
        .as_ref()
        .and_then(|e| e.cast.as_ref())
        .into_iter()
        .flat_map(|list| &list.items)
        .filter_map(|entry| line(entry.person.as_ref()?.name.as_deref()?, MAX_TEXT_BYTES))
        .collect();
    let episodes = match embedded.and_then(|e| e.episodes) {
        Some(capped) if capped.overflow => {
            return Err(ReadError::TooMany {
                what: "episodes",
                limit: MAX_EPISODES,
            });
        }
        Some(capped) => capped.items,
        None => Vec::new(),
    };
    let mut show = raw.into_show(episodes);
    show.details.cast = cast;
    Ok(show)
}

/// Reads the answer of `GET /shows/{id}/episodes?specials=1`: the show's episodes and its
/// specials, which no other answer lists.
///
/// Fails when the answer is over [`MAX_BYTES`], lists more than [`MAX_EPISODES`] episodes
/// (counting the specials), or is not a list of episodes with an `id`. An episode with no season,
/// a season or number outside 0 to 65535, no number unless TVmaze calls it a
/// `significant_special`, or an id or a season and number an earlier one has, is left out. An
/// episode's `aired` is its `airstamp`, else the start of its `airdate` in UTC.
pub fn read_episodes(bytes: &[u8]) -> Result<Vec<Episode>, ReadError> {
    check_size(bytes)?;
    let raw: Capped<RawEpisode, MAX_EPISODES> = serde_json::from_slice(bytes)?;
    if raw.overflow {
        return Err(ReadError::TooMany {
            what: "episodes",
            limit: MAX_EPISODES,
        });
    }
    Ok(episodes(raw.items))
}

/// Reads the answer of `GET /shows/{id}/akas`: the other titles of a show, in TVmaze's order.
///
/// Fails when the answer is over [`MAX_BYTES`] or is not a list of `{"name", "country"}`. A title
/// that is empty or over [`MAX_TITLE_BYTES`] is left out, and those after the first [`MAX_TITLES`]
/// are.
pub fn read_titles(bytes: &[u8]) -> Result<Vec<OtherTitle>, ReadError> {
    check_size(bytes)?;
    let raw: Capped<RawNamed, MAX_TITLES> = serde_json::from_slice(bytes)?;
    let titles = raw.items.into_iter().filter_map(|raw| {
        let country = raw.country();
        let name = line(&raw.name?, MAX_TITLE_BYTES + 1)?;
        (name.len() <= MAX_TITLE_BYTES).then_some(OtherTitle { name, country })
    });
    Ok(titles.collect())
}

fn check_size(bytes: &[u8]) -> Result<(), ReadError> {
    if bytes.len() > MAX_BYTES {
        return Err(ReadError::TooLarge {
            len: bytes.len(),
            limit: MAX_BYTES,
        });
    }
    Ok(())
}

/// A search embeds no episodes, so whatever a hit's show embeds is skipped unread.
#[derive(Deserialize)]
struct RawHit {
    #[serde(default)]
    score: f64,
    show: RawShow<IgnoredAny>,
}

#[derive(Deserialize)]
struct RawShow<Embedded = RawEmbedded> {
    image: Option<Image>,
    summary: Option<String>,
    id: u32,
    name: String,
    url: Option<String>,
    premiered: Option<String>,
    status: Option<String>,
    #[serde(rename = "type")]
    kind: Option<String>,
    genres: Option<Capped<String, MAX_GENRES>>,
    schedule: Option<RawSchedule>,
    network: Option<RawNamed>,
    #[serde(rename = "webChannel")]
    web_channel: Option<RawNamed>,
    externals: Option<RawExternals>,
    #[serde(rename = "_embedded")]
    embedded: Option<Embedded>,
}

#[derive(Deserialize)]
struct RawSchedule {
    days: Option<Vec<IgnoredAny>>,
}

#[derive(Deserialize)]
struct RawNamed {
    name: Option<String>,
    country: Option<RawCountry>,
}

#[derive(Deserialize)]
struct RawCountry {
    code: Option<String>,
}

impl RawNamed {
    /// The channel's country code, when it is two ASCII letters, in capitals.
    fn country(&self) -> Option<String> {
        let code = self.country.as_ref()?.code.as_deref()?;
        (code.len() == 2 && code.bytes().all(|byte| byte.is_ascii_alphabetic()))
            .then(|| code.to_ascii_uppercase())
    }
}

#[derive(Deserialize)]
struct RawExternals {
    thetvdb: Option<u64>,
    imdb: Option<String>,
}

#[derive(Deserialize)]
struct Image {
    medium: Option<String>,
}

#[derive(Deserialize)]
struct Credit {
    person: Option<RawNamed>,
}

#[derive(Deserialize)]
struct RawEmbedded {
    cast: Option<Capped<Credit, 12>>,
    episodes: Option<Capped<RawEpisode, MAX_EPISODES>>,
}

#[derive(Deserialize)]
struct RawEpisode {
    id: u32,
    season: Option<i64>,
    number: Option<i64>,
    #[serde(rename = "type")]
    kind: Option<String>,
    name: Option<String>,
    airdate: Option<String>,
    airtime: Option<String>,
    airstamp: Option<String>,
}

impl<Embedded> RawShow<Embedded> {
    fn numbering(&self) -> Scheme {
        let mut genres = self.genres.iter().flat_map(|genres| &genres.items);
        let days = self.schedule.as_ref().and_then(|on| on.days.as_ref());
        if genres.any(|genre| genre == "Anime") {
            Scheme::Absolute
        } else if matches!(self.kind.as_deref(), Some("Talk Show" | "News"))
            || days.is_some_and(|days| days.len() >= 4)
        {
            Scheme::Daily
        } else {
            Scheme::Seasons
        }
    }

    fn into_show(self, raw_episodes: Vec<RawEpisode>) -> Show {
        let numbering = self.numbering();
        let country = self
            .network
            .as_ref()
            .and_then(RawNamed::country)
            .or_else(|| self.web_channel.as_ref().and_then(RawNamed::country));
        let text = |text: Option<String>| line(&text?, MAX_TEXT_BYTES);
        let named = |named: Option<RawNamed>| text(named?.name);
        let (tvdb, imdb) = match self.externals {
            Some(e) => (
                e.thetvdb
                    .and_then(|id| u32::try_from(id).ok())
                    .filter(|&id| id != 0),
                e.imdb.filter(|id| imdb_number(id).is_some()),
            ),
            None => (None, None),
        };
        Show {
            details: Details {
                overview: self.summary.as_deref().and_then(summary),
                cast: Vec::new(),
                poster: self
                    .image
                    .and_then(|image| image.medium)
                    .and_then(|url| poster_path(&url).map(str::to_owned)),
            },
            id: self.id,
            name: text(Some(self.name)).unwrap_or_default(),
            url: self
                .url
                .filter(|url| line(url, MAX_TEXT_BYTES).as_ref() == Some(url)),
            premiered: self.premiered.as_deref().and_then(AirDate::parse_iso),
            status: text(self.status),
            network: named(self.network).or_else(|| named(self.web_channel)),
            country,
            tvdb,
            imdb,
            numbering,
            episodes: episodes(raw_episodes),
            titles: None,
        }
    }
}

/// Only a path below TVmaze's portrait directory survives into the store.
pub fn poster_path(url: &str) -> Option<&str> {
    let path = url.strip_prefix("https://static.tvmaze.com/uploads/images/medium_portrait/")?;
    let (folder, image) = path.strip_suffix(".jpg")?.split_once('/')?;
    let digits = |text: &str| {
        !text.is_empty() && text.len() <= 12 && text.bytes().all(|b| b.is_ascii_digit())
    };
    (digits(folder) && digits(image)).then_some(path)
}

fn summary(html: &str) -> Option<String> {
    let mut in_tag = false;
    let mut plain = String::new();
    for c in html.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => {
                in_tag = false;
                plain.push(' ');
            }
            _ if !in_tag => plain.push(c),
            _ => {}
        }
        if plain.len() >= 1500 {
            break;
        }
    }
    line(
        &plain
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .replace("&amp;", "&")
            .replace("&quot;", "\"")
            .replace("&#39;", "'"),
        1500,
    )
}

fn episodes(raw: Vec<RawEpisode>) -> Vec<Episode> {
    let mut ids = HashSet::new();
    let mut numbers = HashSet::new();
    let mut kept = Vec::with_capacity(raw.len());
    for e in raw {
        let Some(Ok(season)) = e.season.map(u16::try_from) else {
            continue;
        };
        let number = match e.number.map(u16::try_from) {
            Some(Ok(number)) => Some(number),
            None if e.kind.as_deref() == Some("significant_special") => None,
            _ => continue,
        };
        if !ids.insert(e.id) || number.is_some_and(|number| !numbers.insert((season, number))) {
            continue;
        }
        let airdate = e.airdate.as_deref().and_then(AirDate::parse_iso);
        let stamp = e.airstamp.as_deref().and_then(parse_rfc3339);
        let aired = stamp.or_else(|| airdate.map(AirDate::unix));
        kept.push(Episode {
            id: e.id,
            season,
            number,
            name: (e.name.and_then(|name| line(&name, MAX_TEXT_BYTES))).unwrap_or_default(),
            aired,
            airdate,
            timed: stamp.is_some() && e.airtime.is_some_and(|time| !time.is_empty()),
        });
    }
    kept
}
