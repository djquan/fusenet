//! The request a Newznab client sends: `t=tvsearch&tvdbid=81189&season=1&ep=2&cat=5000,5040`.

use std::fmt;

use crate::error::ApiError;
use crate::ids::{Ids, parse_imdb, parse_number};

/// The most categories one request may list. A client names a handful; the cap keeps a request
/// from making a search the size of its URL.
pub const MAX_CATEGORIES: usize = 256;

/// What `t=` asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Function {
    /// The indexer's capabilities.
    Caps,
    /// A free text search, or the latest releases when it has no text.
    Search,
    /// A search of TV releases, by title or ids and season and episode.
    TvSearch,
    /// A search of movie releases.
    Movie,
    /// A search of music releases.
    Music,
    /// A search of book releases.
    Book,
}

impl Function {
    /// Every function, `Caps` first.
    pub const ALL: [Self; 6] = [
        Self::Caps,
        Self::Search,
        Self::TvSearch,
        Self::Movie,
        Self::Music,
        Self::Book,
    ];

    /// The value of `t`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Caps => "caps",
            Self::Search => "search",
            Self::TvSearch => "tvsearch",
            Self::Movie => "movie",
            Self::Music => "music",
            Self::Book => "book",
        }
    }

    /// The function a value of `t` names, in any case.
    pub fn from_param(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|function| function.as_str().eq_ignore_ascii_case(value))
    }
}

/// An API key. It prints as `ApiKey(<redacted>)`, so a request that is logged with `{:?}`
/// never shows it; [`ApiKey::expose`] is the one way to read it.
#[derive(Clone, PartialEq, Eq)]
pub struct ApiKey(String);

impl ApiKey {
    /// Wraps a key.
    pub fn new(key: impl Into<String>) -> Self {
        Self(key.into())
    }

    /// The key itself.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ApiKey(<redacted>)")
    }
}

/// A season number. Season 0 is written `00`, because NNTmux reads `season=0` as no season at
/// all; Sonarr does the same.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Season(pub u32);

impl Season {
    /// Reads `0`, `00`, `1` or `2021` (a daily show's season is its year).
    pub fn parse(text: &str) -> Option<Self> {
        parse_number(text).map(Self)
    }
}

impl fmt::Display for Season {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0 == 0 {
            f.write_str("00")
        } else {
            write!(f, "{}", self.0)
        }
    }
}

/// An episode: a number, or for a daily show the air date as `MM/DD`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Episode {
    /// `ep=7`.
    Number(u32),
    /// `ep=12/25`.
    Daily {
        /// 1 to 12.
        month: u8,
        /// 1 to 31.
        day: u8,
    },
}

impl Episode {
    /// Reads `7` or `12/25`; the month and the day may have one digit.
    pub fn parse(text: &str) -> Option<Self> {
        let Some((month, day)) = text.split_once('/') else {
            return parse_number(text).map(Self::Number);
        };
        let month = u8::try_from(parse_number(month)?).ok()?;
        let day = u8::try_from(parse_number(day)?).ok()?;
        ((1..=12).contains(&month) && (1..=31).contains(&day)).then_some(Self::Daily { month, day })
    }
}

impl fmt::Display for Episode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Number(number) => write!(f, "{number}"),
            Self::Daily { month, day } => write!(f, "{month:02}/{day:02}"),
        }
    }
}

/// One Newznab request. Every field but `function` is optional, and a function uses the ones
/// that belong to it; nothing here checks that a `Movie` request carries no `season`.
///
/// The key is kept apart from the rest: [`Request::to_pairs`] leaves it out, so what it returns
/// can be logged and used as a cache key, and the caller adds `apikey` when it sends the request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    /// `t`.
    pub function: Function,
    /// `apikey`.
    pub apikey: Option<ApiKey>,
    /// `q`.
    pub query: Option<String>,
    /// `cat`, a comma list. Order is kept, repeats are dropped.
    pub categories: Vec<u32>,
    /// `imdbid`, `tmdbid`, `tvdbid`, `rid`, `tvmazeid`, `traktid` and `doubanid`.
    pub ids: Ids,
    /// `season`.
    pub season: Option<Season>,
    /// `ep`.
    pub episode: Option<Episode>,
    /// `year`.
    pub year: Option<u16>,
    /// `genre`.
    pub genre: Option<String>,
    /// `artist`.
    pub artist: Option<String>,
    /// `album`.
    pub album: Option<String>,
    /// `label`.
    pub label: Option<String>,
    /// `track`.
    pub track: Option<String>,
    /// `author`.
    pub author: Option<String>,
    /// `title`, for a book.
    pub title: Option<String>,
    /// `publisher`.
    pub publisher: Option<String>,
    /// `minage`, in days.
    pub min_age_days: Option<u32>,
    /// `maxage`, in days.
    pub max_age_days: Option<u32>,
    /// `minsize`, in bytes.
    pub min_size: Option<u64>,
    /// `maxsize`, in bytes.
    pub max_size: Option<u64>,
    /// `offset`, the number of releases to skip.
    pub offset: Option<u32>,
    /// `limit`, the page size.
    pub limit: Option<u32>,
    /// `extended=1`: every attribute of each release.
    pub extended: bool,
}

impl Request {
    /// A request for `function` with nothing else set.
    pub fn new(function: Function) -> Self {
        Self {
            function,
            apikey: None,
            query: None,
            categories: Vec::new(),
            ids: Ids::default(),
            season: None,
            episode: None,
            year: None,
            genre: None,
            artist: None,
            album: None,
            label: None,
            track: None,
            author: None,
            title: None,
            publisher: None,
            min_age_days: None,
            max_age_days: None,
            min_size: None,
            max_size: None,
            offset: None,
            limit: None,
            extended: false,
        }
    }

    /// Reads the decoded `name=value` pairs of a query string or a form.
    ///
    /// Names match in any case, a name that repeats takes its last value as PHP does, an empty
    /// value counts as no value, and a name this crate does not know is ignored. What goes
    /// wrong is what an indexer would answer: a missing `t` is error 200, a `t` that names no
    /// function is 202, and a number, a season, an episode or a category list that cannot be
    /// read is 201 with the parameter's name.
    pub fn from_pairs<K: AsRef<str>, V: AsRef<str>>(
        pairs: impl IntoIterator<Item = (K, V)>,
    ) -> Result<Self, ApiError> {
        let params = Params(
            pairs
                .into_iter()
                .map(|(name, value)| {
                    (
                        name.as_ref().to_ascii_lowercase(),
                        value.as_ref().to_owned(),
                    )
                })
                .collect(),
        );
        let t = params
            .get("t")
            .ok_or_else(|| ApiError::missing_parameter("t"))?;
        let function = Function::from_param(t).ok_or_else(|| ApiError::no_such_function(t))?;
        let mut request = Self::new(function);
        request.apikey = params.get("apikey").map(ApiKey::new);
        request.query = params.text("q");
        request.categories = params.categories()?;
        request.ids = Ids {
            imdb: params.parsed("imdbid", parse_imdb)?,
            tmdb: params.parsed("tmdbid", parse_number)?,
            tvdb: params.parsed("tvdbid", parse_number)?,
            tvmaze: params.parsed("tvmazeid", parse_number)?,
            tvrage: params.parsed("rid", parse_number)?,
            trakt: params.parsed("traktid", parse_number)?,
            douban: params.parsed("doubanid", parse_number)?,
        };
        request.season = params.parsed("season", Season::parse)?;
        request.episode = params.parsed("ep", Episode::parse)?;
        request.year = params.parsed("year", |text| u16::try_from(parse_number(text)?).ok())?;
        request.genre = params.text("genre");
        request.artist = params.text("artist");
        request.album = params.text("album");
        request.label = params.text("label");
        request.track = params.text("track");
        request.author = params.text("author");
        request.title = params.text("title");
        request.publisher = params.text("publisher");
        request.min_age_days = params.parsed("minage", parse_number)?;
        request.max_age_days = params.parsed("maxage", parse_number)?;
        request.min_size = params.parsed("minsize", parse_u64)?;
        request.max_size = params.parsed("maxsize", parse_u64)?;
        request.offset = params.parsed("offset", parse_number)?;
        request.limit = params.parsed("limit", parse_number)?;
        request.extended = matches!(params.get("extended"), Some("1" | "true"));
        Ok(request)
    }

    /// The request as `name=value` pairs, in a fixed order, without the key and without
    /// percent-encoding (the caller encodes). The same request always gives the same pairs, so
    /// they can key a cache.
    pub fn to_pairs(&self) -> Vec<(&'static str, String)> {
        let number = |value: Option<u32>| value.map(|value| value.to_string());
        let categories = (!self.categories.is_empty()).then(|| {
            let list: Vec<String> = self.categories.iter().map(u32::to_string).collect();
            list.join(",")
        });
        let optional = [
            ("q", self.query.clone()),
            ("cat", categories),
            ("imdbid", self.ids.imdb.map(|id| format!("{id:07}"))),
            ("tmdbid", number(self.ids.tmdb)),
            ("tvdbid", number(self.ids.tvdb)),
            ("rid", number(self.ids.tvrage)),
            ("tvmazeid", number(self.ids.tvmaze)),
            ("traktid", number(self.ids.trakt)),
            ("doubanid", number(self.ids.douban)),
            ("season", self.season.map(|season| season.to_string())),
            ("ep", self.episode.map(|episode| episode.to_string())),
            ("year", self.year.map(|year| year.to_string())),
            ("genre", self.genre.clone()),
            ("artist", self.artist.clone()),
            ("album", self.album.clone()),
            ("label", self.label.clone()),
            ("track", self.track.clone()),
            ("author", self.author.clone()),
            ("title", self.title.clone()),
            ("publisher", self.publisher.clone()),
            ("minage", number(self.min_age_days)),
            ("maxage", number(self.max_age_days)),
            ("minsize", self.min_size.map(|size| size.to_string())),
            ("maxsize", self.max_size.map(|size| size.to_string())),
            ("offset", number(self.offset)),
            ("limit", number(self.limit)),
            ("extended", self.extended.then(|| "1".to_owned())),
        ];
        let mut pairs = vec![("t", self.function.as_str().to_owned())];
        pairs.extend(
            optional
                .into_iter()
                .filter_map(|(name, value)| Some((name, value?))),
        );
        pairs
    }
}

fn parse_u64(text: &str) -> Option<u64> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// The request's parameters, names in lower case, in the order they came.
struct Params(Vec<(String, String)>);

impl Params {
    /// The value the name had the last time it was given, if it is not empty.
    fn get(&self, name: &str) -> Option<&str> {
        self.0
            .iter()
            .rev()
            .find(|(known, _)| known == name)
            .map(|(_, value)| value.trim())
            .filter(|value| !value.is_empty())
    }

    fn text(&self, name: &str) -> Option<String> {
        self.get(name).map(str::to_owned)
    }

    fn parsed<T>(
        &self,
        name: &str,
        parse: impl FnOnce(&str) -> Option<T>,
    ) -> Result<Option<T>, ApiError> {
        match self.get(name) {
            None => Ok(None),
            Some(value) => parse(value)
                .map(Some)
                .ok_or_else(|| ApiError::incorrect_parameter(name)),
        }
    }

    fn categories(&self) -> Result<Vec<u32>, ApiError> {
        let Some(list) = self.get("cat") else {
            return Ok(Vec::new());
        };
        let mut categories = Vec::new();
        for entry in list
            .split(',')
            .map(str::trim)
            .filter(|entry| !entry.is_empty())
        {
            let id = parse_number(entry).ok_or_else(|| ApiError::incorrect_parameter("cat"))?;
            if !categories.contains(&id) {
                categories.push(id);
            }
            if categories.len() > MAX_CATEGORIES {
                return Err(ApiError::incorrect_parameter("cat"));
            }
        }
        Ok(categories)
    }
}
