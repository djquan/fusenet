use std::sync::Arc;

use fusenet_newznab::{
    Caps, CapsCategory, Episode, Function, Item, Limits, Request, SearchCap, SearchParam,
    category_matches,
};

use crate::source::GROUP;

/// One release the fake indexer lists: the item as an indexer would describe it, and the NZB a
/// download of it returns.
///
/// The item's `download_url` and `comments` are ignored, since the indexer writes its own. A
/// guid is used in links as it is, so keep it to letters, digits, `-`, `_` and `.`.
#[derive(Debug, Clone)]
pub struct Release {
    /// What the feed says about the release.
    pub item: Item,
    /// The bytes a download returns. For a grab that really downloads, make it
    /// `ArticleSource::nzb` of a source that a `TestServer` serves.
    pub nzb: Arc<[u8]>,
}

impl Release {
    /// A release in the TV categories 5000 and 5040 with the details an indexer lists beside
    /// it: poster, group, a file count and no password.
    pub fn new(title: &str, guid: &str, posted: i64, size: u64, nzb: impl Into<Arc<[u8]>>) -> Self {
        Self {
            item: Item {
                title: title.to_owned(),
                guid: guid.to_owned(),
                posted: Some(posted),
                size: Some(size),
                categories: vec![5000, 5040],
                files: Some(5),
                grabs: Some(0),
                poster: Some("poster@fusenet.test".to_owned()),
                group: Some(GROUP.to_owned()),
                password: Some(0),
                ..Item::default()
            },
            nzb: nzb.into(),
        }
    }

    /// An episode of a show: title `Show.S01E02.1080p.WEB.h264-FUSE`, guid `tvdb81189s1e2`, the
    /// TVDB id, and `season` and `episode` attributes written as `S01` and `E02`, as nZEDb does.
    pub fn episode(
        show: &str,
        tvdb: u32,
        season: u32,
        episode: u32,
        posted: i64,
        nzb: impl Into<Arc<[u8]>>,
    ) -> Self {
        let mut release = Self::new(
            &format!("{show}.S{season:02}E{episode:02}.1080p.WEB.h264-FUSE"),
            &format!("tvdb{tvdb}s{season}e{episode}"),
            posted,
            1_500_000_000,
            nzb,
        );
        release.item.ids.tvdb = Some(tvdb);
        release.item.attrs = vec![
            ("season".to_owned(), format!("S{season:02}")),
            ("episode".to_owned(), format!("E{episode:02}")),
        ];
        release
    }

    /// This release as an episode of a daily show, by the day it aired: `season` is the year and
    /// `episode` the month and the day (`S2024`, `E01/15`), as NNTmux and nZEDb list one.
    #[must_use]
    pub fn aired_on(mut self, year: u16, month: u8, day: u8) -> Self {
        self.item.attrs = vec![
            ("season".to_owned(), format!("S{year}")),
            ("episode".to_owned(), format!("E{month:02}/{day:02}")),
        ];
        self
    }
}

impl Release {
    /// A movie in the categories 2000 and 2040: title `Movie.<name>.2008.1080p.BluRay.x264-FUSE`,
    /// guid `imdb<imdb>`, the IMDb id.
    pub fn movie(name: &str, imdb: u32, posted: i64, nzb: impl Into<Arc<[u8]>>) -> Self {
        let mut release = Self::new(
            &format!("Movie.{name}.2008.1080p.BluRay.x264-FUSE"),
            &format!("imdb{imdb}"),
            posted,
            4_000_000_000,
            nzb,
        );
        release.item.categories = vec![2000, 2040];
        release.item.ids.imdb = Some(imdb);
        release
    }

    /// An album in the categories 3000 and 3010: title `Artist-Album-2008-FLAC-FUSE`, guid
    /// `album-<artist>-<album>`.
    pub fn album(artist: &str, album: &str, posted: i64, nzb: impl Into<Arc<[u8]>>) -> Self {
        let mut release = Self::new(
            &format!("{artist}-{album}-2008-FLAC-FUSE"),
            &format!("album-{artist}-{album}"),
            posted,
            300_000_000,
            nzb,
        );
        release.item.categories = vec![3000, 3010];
        release
    }
}

/// `count` episodes of season 1 of a show, the first posted at `newest` and each of the others
/// `step_seconds` before the one before it. Give three indexers different `newest` and `step`
/// values for date ranges that interleave, and one a small step for a dense one.
pub fn dated_episodes(
    show: &str,
    tvdb: u32,
    count: usize,
    newest: i64,
    step_seconds: i64,
    nzb: &[u8],
) -> Vec<Release> {
    let nzb: Arc<[u8]> = Arc::from(nzb);
    (0..count)
        .map(|index| {
            let age = i64::try_from(index).unwrap_or(i64::MAX);
            Release::episode(
                show,
                tvdb,
                1,
                u32::try_from(index + 1).unwrap_or(u32::MAX),
                newest.saturating_sub(age.saturating_mul(step_seconds)),
                Arc::clone(&nzb),
            )
        })
        .collect()
}

/// A release list as the indexer keeps it: newest first, ties by guid.
pub(crate) fn sorted(mut releases: Vec<Release>) -> Vec<Release> {
    releases.sort_by(|a, b| {
        b.item
            .posted
            .cmp(&a.item.posted)
            .then_with(|| a.item.guid.cmp(&b.item.guid))
    });
    releases
}

/// The caps of an indexer that offers everything the fake can answer: `search` with `q`;
/// `tvsearch` with `q`, `season`, `ep` and every TV id; `movie` with `q`, `imdbid` and `tmdbid`;
/// no music or book search; the standard categories; pages of 100.
pub fn full_caps() -> Caps {
    let offered = |params: &[SearchParam]| SearchCap {
        available: true,
        params: params.to_vec(),
        engine: None,
    };
    let mut caps = Caps {
        server_title: Some("Fake Indexer".to_owned()),
        limits: Limits::default(),
        categories: CapsCategory::standard_tree(),
        ..Caps::default()
    };
    caps.searching.search = offered(&[SearchParam::Q]);
    caps.searching.tv = offered(&[
        SearchParam::Q,
        SearchParam::Season,
        SearchParam::Ep,
        SearchParam::TvdbId,
        SearchParam::TvRageId,
        SearchParam::TvmazeId,
        SearchParam::ImdbId,
        SearchParam::TmdbId,
    ]);
    caps.searching.movie = offered(&[SearchParam::Q, SearchParam::ImdbId, SearchParam::TmdbId]);
    caps.searching.music = SearchCap {
        available: false,
        params: vec![SearchParam::Q],
        engine: None,
    };
    caps.searching.book = caps.searching.music.clone();
    caps
}

/// The releases a request finds, newest first. A category matches a release filed under it or
/// under one of its children. Every word of `q` has to be in the title, in any case. An id, the
/// season and the episode filter only when the caps list them for the function, as an indexer
/// that does not know a parameter ignores it. A daily show's episode (`season=2024&ep=01/15`) is
/// matched by the attributes [`Release::aired_on`] gives a release.
pub(crate) fn search<'a>(
    releases: &'a [Release],
    caps: &Caps,
    request: &Request,
) -> Vec<&'a Release> {
    releases
        .iter()
        .filter(|release| matches(release, caps, request))
        .collect()
}

fn matches(release: &Release, caps: &Caps, request: &Request) -> bool {
    let item = &release.item;
    let takes = |param: SearchParam| caps.supports(request.function, &param);
    if !request.categories.is_empty()
        && !request.categories.iter().any(|&wanted| {
            item.categories
                .iter()
                .any(|&filed| category_matches(wanted, filed))
        })
    {
        return false;
    }
    if let Some(words) = &request.query {
        let title = item.title.to_lowercase();
        if !words
            .split_whitespace()
            .all(|word| title.contains(&word.to_lowercase()))
        {
            return false;
        }
    }
    let ids = &request.ids;
    for (wanted, listed, param) in [
        (ids.tvdb, item.ids.tvdb, SearchParam::TvdbId),
        (ids.imdb, item.ids.imdb, SearchParam::ImdbId),
        (ids.tmdb, item.ids.tmdb, SearchParam::TmdbId),
        (ids.tvmaze, item.ids.tvmaze, SearchParam::TvmazeId),
        (ids.tvrage, item.ids.tvrage, SearchParam::TvRageId),
        (ids.trakt, item.ids.trakt, SearchParam::TraktId),
        (ids.douban, item.ids.douban, SearchParam::DoubanId),
    ] {
        if wanted.is_some() && takes(param) && listed != wanted {
            return false;
        }
    }
    if let Some(season) = request.season
        && takes(SearchParam::Season)
        && numbered(item, "season") != Some(season.0)
    {
        return false;
    }
    if let Some(episode) = request.episode
        && takes(SearchParam::Ep)
        && attr(item, "episode").and_then(Episode::parse) != Some(episode)
    {
        return false;
    }
    let size = item.size.unwrap_or(0);
    request.min_size.is_none_or(|min| size >= min) && request.max_size.is_none_or(|max| size <= max)
}

/// The number in an attribute such as `S01` or `E02`.
fn numbered(item: &Item, name: &str) -> Option<u32> {
    attr(item, name)?.parse().ok()
}

/// What an attribute such as `S01`, `E02` or `E01/15` says after its letter.
fn attr<'a>(item: &'a Item, name: &str) -> Option<&'a str> {
    let (_, value) = item.attrs.iter().find(|(known, _)| known == name)?;
    Some(value.trim_start_matches(|c: char| c.is_ascii_alphabetic()))
}

/// Whether the caps offer a function, which `Function::Caps` always is.
pub(crate) fn offers(caps: &Caps, function: Function) -> bool {
    caps.searching.get(function).is_none_or(|cap| cap.available)
}
