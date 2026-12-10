//! The request fusenet sends an indexer for the request an app sent fusenet (HP10 and the known
//! indexer quirks of the plan): which of the app's parameters the indexer's caps allow, the
//! search function an id-less request falls back to, the URL, and the key a cached answer is
//! stored under.

use fusenet_config::Indexer;
use fusenet_newznab::{Caps, Function, Request, SearchParam};

use super::scrub::percent_encode;

/// What goes upstream in place of `request`: the same request with no key and with
/// `extended=1`, with each id the indexer's caps do not list for the function dropped, and, for a
/// movie, music or book search with nothing left to search by, a plain `t=search`. Sphinx-backed
/// indexers answer an id-less `t=movie` with noise, and every indexer answers `t=search&q=` the
/// same way. Without `extended=1` an indexer lists only `category` and `size`: NZBgeek and
/// DrunkenSlug leave out `grabs`, the ids and `usenetdate`.
///
/// With no caps (the fetch failed) the request goes as it is.
pub fn shape(request: &Request, caps: Option<&Caps>) -> Request {
    let mut shaped = request.clone();
    shaped.apikey = None;
    shaped.extended = true;
    if let Some(caps) = caps
        && !matches!(request.function, Function::Search | Function::Caps)
    {
        let listed = |param: SearchParam| caps.supports(request.function, &param);
        let ids = &mut shaped.ids;
        keep(&mut ids.imdb, listed(SearchParam::ImdbId));
        keep(&mut ids.tmdb, listed(SearchParam::TmdbId));
        keep(&mut ids.tvdb, listed(SearchParam::TvdbId));
        keep(&mut ids.tvrage, listed(SearchParam::TvRageId));
        keep(&mut ids.tvmaze, listed(SearchParam::TvmazeId));
        keep(&mut ids.trakt, listed(SearchParam::TraktId));
        keep(&mut ids.douban, listed(SearchParam::DoubanId));
    }
    if has_nothing_to_search_by(&shaped) {
        shaped = as_plain_search(&shaped);
    }
    shaped
}

/// `request` as a plain `t=search`: the text and the categories stay, and what only another
/// function searches by (ids, season, episode, year, genre, artist, author) goes.
pub fn as_plain_search(request: &Request) -> Request {
    let mut plain = request.clone();
    plain.function = Function::Search;
    plain.ids = Default::default();
    plain.season = None;
    plain.episode = None;
    plain.year = None;
    plain.genre = None;
    (plain.artist, plain.album, plain.label, plain.track) = (None, None, None, None);
    (plain.author, plain.title, plain.publisher) = (None, None, None);
    plain
}

fn keep<T>(id: &mut Option<T>, listed: bool) {
    if !listed {
        *id = None;
    }
}

/// A movie, music or book request that names nothing the function searches by.
fn has_nothing_to_search_by(request: &Request) -> bool {
    match request.function {
        Function::Movie => request.ids.is_empty(),
        Function::Music => [
            &request.artist,
            &request.album,
            &request.label,
            &request.track,
        ]
        .iter()
        .all(|field| field.is_none()),
        Function::Book => [&request.author, &request.title, &request.publisher]
            .iter()
            .all(|field| field.is_none()),
        Function::Caps | Function::Search | Function::TvSearch => false,
    }
}

/// An RSS sync: a request with no search text and no id. Sonarr sends `t=tvsearch&cat=...`
/// and Radarr `t=movie&cat=...` on a timer to read what is new.
pub fn is_rss(request: &Request) -> bool {
    request.query.is_none()
        && request.ids.is_empty()
        && request.season.is_none()
        && request.episode.is_none()
        && request.artist.is_none()
        && request.album.is_none()
        && request.author.is_none()
        && request.title.is_none()
}

/// The URL of a call to an indexer: `base`, then `api_path`, then the parameters, the key as
/// `apikey` and the operator's `additional_parameters` (`&extended=1`), which are appended as
/// they are, apart from a parameter that is already in the URL with the same value. `None` when
/// `base` and `api_path` make no URL.
pub fn url(
    base: &str,
    api_path: &str,
    pairs: &[(&str, String)],
    key: Option<&str>,
    additional: &str,
) -> Option<String> {
    let path = if api_path.starts_with('/') {
        api_path.to_owned()
    } else {
        format!("/{api_path}")
    };
    let mut url = fusenet_url(&format!("{}{path}", base.trim_end_matches('/')))?;
    {
        let mut query = url.query_pairs_mut();
        for (name, value) in pairs {
            query.append_pair(name, value);
        }
        if let Some(key) = key {
            query.append_pair("apikey", key);
        }
    }
    let mut text = String::from(url);
    let written: Vec<String> = text
        .split_once('?')
        .map(|(_, query)| query.split('&').map(str::to_owned).collect())
        .unwrap_or_default();
    let extra = additional.trim().trim_start_matches(['&', '?']);
    for part in extra.split('&') {
        if part.is_empty() || written.iter().any(|known| known == part) {
            continue;
        }
        text.push(if text.contains('?') { '&' } else { '?' });
        text.push_str(part);
    }
    Some(text)
}

fn fusenet_url(text: &str) -> Option<reqwest::Url> {
    reqwest::Url::parse(text).ok()
}

/// What two requests to the indexer `cfg` have in common when it would answer them the same way:
/// where they go (the indexer, its address and its API path), the parameters in their fixed order
/// and the operator's extra parameters. An answer listed at one address is never served once the
/// indexer has moved, because a grab of its releases would send the key to the old address. The
/// key is no part of it, so nothing secret is held as a key of the cache.
pub fn cache_key(cfg: &Indexer, pairs: &[(&str, String)]) -> String {
    keyed(
        &format!("{}@{}", cfg.id.get(), place(cfg)),
        pairs,
        &cfg.additional_parameters,
    )
}

/// Where the requests to `cfg` go: its address and its API path.
pub fn place(cfg: &Indexer) -> String {
    format!("{}{}", cfg.url.as_str(), cfg.api_path)
}

/// A key of a cache: `head`, the parameters in their order, then `tail`.
pub fn keyed(head: &str, pairs: &[(&str, String)], tail: &str) -> String {
    let mut key = format!("{head}?");
    for (name, value) in pairs {
        key.push_str(name);
        key.push('=');
        key.push_str(&percent_encode(value));
        key.push('&');
    }
    key.push_str(tail.trim());
    key
}

#[cfg(test)]
mod tests {
    use fusenet_config::Settings;

    use super::*;

    fn indexer(url: &str, api_path: &str) -> Indexer {
        let text = format!(
            "[[indexer]]\nid = 4\nname = \"Four\"\nurl = \"{url}\"\napi_path = \"{api_path}\"\n\
             api_key = \"k\"\n"
        );
        Settings::parse(&text).unwrap().indexers.remove(0)
    }

    #[test]
    fn every_search_asks_for_every_attribute_whatever_the_app_asked() {
        for query in [
            "t=search&q=Show",
            "t=tvsearch&cat=5000&extended=1",
            "t=movie",
        ] {
            let request =
                Request::from_pairs(query.split('&').filter_map(|pair| pair.split_once('=')))
                    .unwrap();
            let pairs = shape(&request, None).to_pairs();
            assert_eq!(
                pairs.iter().filter(|(name, _)| *name == "extended").count(),
                1,
                "{query}: {pairs:?}"
            );
            assert!(pairs.contains(&("extended", "1".to_owned())), "{query}");
        }
    }

    #[test]
    fn the_operators_extended_1_is_not_sent_twice() {
        let pairs = [("t", "search".to_owned()), ("extended", "1".to_owned())];
        let once = url(
            "http://127.0.0.1:9000",
            "/api",
            &pairs,
            Some("K"),
            "&extended=1",
        )
        .unwrap();
        assert_eq!(
            once,
            "http://127.0.0.1:9000/api?t=search&extended=1&apikey=K"
        );
        let others = url(
            "http://127.0.0.1:9000",
            "/api",
            &pairs,
            Some("K"),
            " &extended=1&&attrs=grabs&extended=0",
        )
        .unwrap();
        assert_eq!(
            others, "http://127.0.0.1:9000/api?t=search&extended=1&apikey=K&attrs=grabs&extended=0",
            "only the same parameter with the same value goes"
        );
        let caps = url(
            "http://127.0.0.1:9000",
            "/api",
            &[("t", "caps".to_owned())],
            None,
            "?extended=1",
        )
        .unwrap();
        assert_eq!(caps, "http://127.0.0.1:9000/api?t=caps&extended=1");
    }

    #[test]
    fn an_answer_is_kept_under_the_address_and_the_api_path_it_came_from() {
        let pairs = [("t", "search".to_owned()), ("q", "Show".to_owned())];
        let here = cache_key(&indexer("http://127.0.0.1:9000", "/api"), &pairs);
        assert_eq!(
            here,
            cache_key(&indexer("http://127.0.0.1:9000", "/api"), &pairs)
        );
        assert_ne!(
            here,
            cache_key(&indexer("http://localhost:9000", "/api"), &pairs),
            "two addresses give two keys"
        );
        assert_ne!(
            here,
            cache_key(&indexer("http://127.0.0.1:9000", "/api/v1/api"), &pairs),
            "two API paths give two keys"
        );
        assert!(!here.contains("apikey"), "{here}");
    }
}
