//! Which indexer is asked what (HP10, step 1). An RSS request, which has neither text nor an id,
//! reaches every indexer that can list its latest releases; a request with ids and no text
//! skips an indexer that takes none of them; a request with text goes to every indexer that has
//! the function or a plain search.

use fusenet_newznab::{Caps, Function, Request, SearchParam};

use crate::indexers::upstream::{as_plain_search, is_rss};

/// The request `caps`' indexer is sent for `request`, or `None` when it cannot answer it. A
/// function the indexer lacks goes as a plain `t=search` if it has one, as Sonarr sends an
/// anime search; the rest of the request is shaped to the caps when it is sent.
pub fn route(request: &Request, caps: &Caps) -> Option<Request> {
    let offers = |function: Function| {
        caps.searching
            .get(function)
            .is_some_and(|cap| cap.available)
    };
    let plain = || offers(Function::Search).then(|| as_plain_search(request));
    let as_asked = || offers(request.function).then(|| request.clone());
    if is_rss(request) {
        return as_asked().or_else(plain);
    }
    if !searches_by_text(request) && !request.ids.is_empty() {
        return takes_an_id(request, caps).then(|| request.clone());
    }
    as_asked().or_else(plain)
}

/// Whether the request searches by a title, an artist or the like, and not only by ids.
fn searches_by_text(request: &Request) -> bool {
    [
        &request.query,
        &request.artist,
        &request.album,
        &request.label,
        &request.track,
        &request.author,
        &request.title,
        &request.publisher,
    ]
    .iter()
    .any(|field| field.is_some())
}

/// Whether the indexer's caps list any id the request carries, for its function.
fn takes_an_id(request: &Request, caps: &Caps) -> bool {
    let ids = &request.ids;
    [
        (ids.imdb, SearchParam::ImdbId),
        (ids.tmdb, SearchParam::TmdbId),
        (ids.tvdb, SearchParam::TvdbId),
        (ids.tvmaze, SearchParam::TvmazeId),
        (ids.tvrage, SearchParam::TvRageId),
        (ids.trakt, SearchParam::TraktId),
        (ids.douban, SearchParam::DoubanId),
    ]
    .iter()
    .any(|(id, param)| id.is_some() && caps.supports(request.function, param))
}
