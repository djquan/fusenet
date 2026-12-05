//! The query of `GET /api/v1/search`: `query`, `type`, `categories`, `indexerIds`, `limit` and
//! `offset`, which Prowlarr's own UI and its clients send.

use fusenet_newznab::{Function, MAX_CATEGORIES, Request};

use crate::http::body::Params;

/// What a search asks for.
pub struct Query {
    /// The Newznab request every indexer is sent a form of.
    pub request: Request,
    /// The indexers to ask, or every enabled one.
    pub indexers: Option<Vec<u16>>,
}

/// Reads the query. The error is the message the caller is told with a 400.
pub fn parse(params: &Params) -> Result<Query, String> {
    let function = match params
        .get("type")
        .map(str::trim)
        .filter(|kind| !kind.is_empty())
    {
        None => Function::Search,
        Some(kind) => Function::from_param(kind)
            .filter(|function| *function != Function::Caps)
            .ok_or_else(|| format!("type is search, tvsearch, movie, music or book, not {kind}"))?,
    };
    let mut request = Request::new(function);
    request.query = params
        .get("query")
        .map(str::trim)
        .filter(|query| !query.is_empty())
        .map(str::to_owned);
    for part in list(params, "categories") {
        let id: u32 = part
            .parse()
            .map_err(|_| format!("categories are numbers, not {part}"))?;
        if !request.categories.contains(&id) {
            request.categories.push(id);
        }
    }
    if request.categories.len() > MAX_CATEGORIES {
        return Err(format!("at most {MAX_CATEGORIES} categories"));
    }
    request.limit = number(params, "limit")?;
    request.offset = number(params, "offset")?;
    Ok(Query {
        request,
        indexers: indexers(params)?,
    })
}

/// Every value of a parameter that may repeat or hold a comma list, without the blanks.
fn list<'a>(params: &'a Params, name: &'a str) -> impl Iterator<Item = &'a str> {
    params
        .iter()
        .filter(move |(key, _)| *key == name)
        .flat_map(|(_, value)| value.split(','))
        .map(str::trim)
        .filter(|part| !part.is_empty())
}

fn number(params: &Params, name: &str) -> Result<Option<u32>, String> {
    match params
        .get(name)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        None => Ok(None),
        Some(value) => value
            .parse()
            .map(Some)
            .map_err(|_| format!("{name} is a number, not {value}")),
    }
}

/// `indexerIds`: numbers, `-1` for every usenet indexer, and `-2` for every torrent one, which
/// fusenet has none of. None given is every indexer too.
fn indexers(params: &Params) -> Result<Option<Vec<u16>>, String> {
    let mut ids = Vec::new();
    let mut all = !params.has("indexerIds");
    for part in list(params, "indexerIds") {
        match part.parse::<i32>() {
            Ok(-1) => all = true,
            Ok(-2) => {}
            Ok(id) => match u16::try_from(id).ok().filter(|id| (1..=999).contains(id)) {
                Some(id) => ids.push(id),
                None => return Err(format!("an indexer id is 1 to 999, -1 or -2, not {id}")),
            },
            Err(_) => return Err(format!("indexerIds are numbers, not {part}")),
        }
    }
    Ok((!all).then_some(ids))
}
