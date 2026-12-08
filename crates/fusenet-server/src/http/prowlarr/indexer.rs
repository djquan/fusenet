//! `GET /api/v1/indexer`, `/indexer/categories` and `/indexerstatus`: the indexers as Prowlarr's
//! `IndexerResource` tells of them. Homarr reads `id`, `name`, `enable` and `indexerUrls`, Heimdall
//! counts `enable`, and both count the entries of the status list for the indexers that fail.
//! Everything comes from the settings and from what the indexer client holds; no request goes to
//! an indexer.

use std::future::Future;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Response, StatusCode};
use fusenet_newznab::{Caps, CapsCategory, SearchCap, SearchParam};
use serde::Serialize;

use super::{ok, respond};
use crate::http::ctx::Ctx;
use crate::http::date::{UNSET, iso8601};
use crate::http::newznab::who;
use crate::indexers::{KeyTrial, Overview};

/// The date a hold that only an edit lifts is told as ending on: the last day .NET can write.
const FOREVER: i64 = 253_402_300_799;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
enum Protocol {
    Usenet,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
enum Privacy {
    Private,
}

/// Prowlarr's `IndexerCategory`: a number, a name and what sits under it.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Category {
    id: u32,
    name: String,
    description: Option<String>,
    sub_categories: Vec<Category>,
}

impl Category {
    fn of(category: &CapsCategory) -> Self {
        Self {
            id: category.id,
            name: category.name.clone(),
            description: None,
            sub_categories: category
                .subcategories
                .iter()
                .map(|sub| Self {
                    id: sub.id,
                    name: sub.name.clone(),
                    description: None,
                    sub_categories: Vec::new(),
                })
                .collect(),
        }
    }
}

/// What an indexer searches by, as Prowlarr names the parameters. A function that is not offered
/// lists none.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Capabilities {
    id: i32,
    limits_max: Option<u32>,
    limits_default: Option<u32>,
    categories: Vec<Category>,
    supports_raw_search: bool,
    search_params: Vec<&'static str>,
    tv_search_params: Vec<&'static str>,
    movie_search_params: Vec<&'static str>,
    music_search_params: Vec<&'static str>,
    book_search_params: Vec<&'static str>,
}

/// `name` is Prowlarr's word for a Newznab parameter in one function, or `None` where Prowlarr
/// has no word for it.
type Words = fn(&SearchParam) -> Option<&'static str>;

fn words(cap: &SearchCap, word: Words) -> Vec<&'static str> {
    if !cap.available {
        return Vec::new();
    }
    cap.params.iter().filter_map(word).collect()
}

fn search_word(param: &SearchParam) -> Option<&'static str> {
    matches!(param, SearchParam::Q).then_some("q")
}

fn tv_word(param: &SearchParam) -> Option<&'static str> {
    Some(match param {
        SearchParam::Q => "q",
        SearchParam::Season => "season",
        SearchParam::Ep => "ep",
        SearchParam::ImdbId => "imdbId",
        SearchParam::TvdbId => "tvdbId",
        SearchParam::TvRageId => "rId",
        SearchParam::TvmazeId => "tvMazeId",
        SearchParam::TraktId => "traktId",
        SearchParam::TmdbId => "tmdbId",
        SearchParam::DoubanId => "doubanId",
        SearchParam::Genre => "genre",
        SearchParam::Year => "year",
        _ => return None,
    })
}

fn movie_word(param: &SearchParam) -> Option<&'static str> {
    Some(match param {
        SearchParam::Q => "q",
        SearchParam::ImdbId => "imdbId",
        SearchParam::TmdbId => "tmdbId",
        SearchParam::TraktId => "traktId",
        SearchParam::DoubanId => "doubanId",
        SearchParam::Genre => "genre",
        SearchParam::Year => "year",
        _ => return None,
    })
}

fn music_word(param: &SearchParam) -> Option<&'static str> {
    Some(match param {
        SearchParam::Q => "q",
        SearchParam::Album => "album",
        SearchParam::Artist => "artist",
        SearchParam::Label => "label",
        SearchParam::Year => "year",
        SearchParam::Genre => "genre",
        SearchParam::Track => "track",
        _ => return None,
    })
}

fn book_word(param: &SearchParam) -> Option<&'static str> {
    Some(match param {
        SearchParam::Q => "q",
        SearchParam::Title => "title",
        SearchParam::Author => "author",
        SearchParam::Publisher => "publisher",
        SearchParam::Genre => "genre",
        SearchParam::Year => "year",
        _ => return None,
    })
}

impl Capabilities {
    /// What Prowlarr says of an indexer that has not given its caps: no limits, no categories and
    /// no parameters.
    fn of(caps: Option<&Caps>) -> Self {
        let Some(caps) = caps else {
            return Self {
                id: 0,
                limits_max: None,
                limits_default: None,
                categories: Vec::new(),
                supports_raw_search: false,
                search_params: Vec::new(),
                tv_search_params: Vec::new(),
                movie_search_params: Vec::new(),
                music_search_params: Vec::new(),
                book_search_params: Vec::new(),
            };
        };
        let searching = &caps.searching;
        Self {
            id: 0,
            limits_max: Some(caps.limits.max),
            limits_default: Some(caps.limits.default),
            categories: caps.categories.iter().map(Category::of).collect(),
            supports_raw_search: searching.search.supports(&SearchParam::Q),
            search_params: words(&searching.search, search_word),
            tv_search_params: words(&searching.tv, tv_word),
            movie_search_params: words(&searching.movie, movie_word),
            music_search_params: words(&searching.music, music_word),
            book_search_params: words(&searching.book, book_word),
        }
    }
}

/// Prowlarr's `IndexerStatusResource`: an indexer that is held, and until when.
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub(super) struct Status {
    id: u16,
    indexer_id: u16,
    disabled_till: String,
    most_recent_failure: Option<String>,
    initial_failure: Option<String>,
}

impl Status {
    /// `None` for an indexer that is not held.
    fn of(overview: &Overview) -> Option<Self> {
        let till = overview.hold?.until().unwrap_or(FOREVER);
        Some(Self {
            id: overview.id,
            indexer_id: overview.id,
            disabled_till: iso8601(till),
            most_recent_failure: overview.failures.map(|span| iso8601(span.last)),
            initial_failure: overview.failures.map(|span| iso8601(span.first)),
        })
    }
}

/// Prowlarr's `IndexerResource`, for a Newznab indexer. The fields of its provider form
/// (`fields`, `presets`, `tags`) are empty, because fusenet's settings are a file.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct IndexerResource<'a> {
    id: u16,
    name: &'a str,
    fields: [(); 0],
    implementation_name: &'static str,
    implementation: &'static str,
    config_contract: &'static str,
    info_link: Option<&'static str>,
    message: Option<()>,
    tags: [i32; 0],
    presets: [(); 0],
    indexer_urls: [String; 1],
    legacy_urls: [String; 0],
    definition_name: &'static str,
    description: &'static str,
    language: &'static str,
    encoding: &'static str,
    enable: bool,
    redirect: bool,
    supports_rss: bool,
    supports_search: bool,
    supports_redirect: bool,
    supports_pagination: bool,
    app_profile_id: i32,
    protocol: Protocol,
    privacy: Privacy,
    capabilities: Capabilities,
    priority: u8,
    download_client_id: i32,
    added: &'static str,
    status: Option<Status>,
    sort_name: String,
}

/// `GET /api/v1/indexer`. The future holds none of the request, which could not be held across an
/// await.
pub fn list(ctx: &Ctx) -> impl Future<Output = Response<Body>> + Send + use<> {
    let snap = Arc::clone(&ctx.snap);
    let app = ctx.app.clone();
    async move {
        let overview = app.indexers().overview(&snap).await;
        let redactor = app.live().redactor();
        let resources: Vec<IndexerResource<'_>> = snap
            .settings
            .indexers
            .iter()
            .map(|cfg| {
                let known = overview.iter().find(|known| known.id == cfg.id.get());
                IndexerResource {
                    id: cfg.id.get(),
                    name: &cfg.name,
                    fields: [],
                    implementation_name: "Newznab",
                    implementation: "Newznab",
                    config_contract: "NewznabSettings",
                    info_link: None,
                    message: None,
                    tags: [],
                    presets: [],
                    indexer_urls: [redactor.redact(cfg.url.as_str()).into_owned()],
                    legacy_urls: [],
                    definition_name: "Newznab",
                    description: "",
                    language: "",
                    encoding: "",
                    enable: cfg.enabled,
                    redirect: false,
                    supports_rss: true,
                    supports_search: true,
                    supports_redirect: false,
                    supports_pagination: true,
                    app_profile_id: 0,
                    protocol: Protocol::Usenet,
                    privacy: Privacy::Private,
                    capabilities: Capabilities::of(known.and_then(|known| known.caps.as_ref())),
                    priority: cfg.priority,
                    download_client_id: 0,
                    added: UNSET,
                    status: known.and_then(Status::of),
                    sort_name: cfg.name.to_lowercase(),
                }
            })
            .collect();
        ok(&resources)
    }
}

/// `GET /api/v1/indexer/categories`: the standard Newznab tree, which every client hardcodes.
pub fn categories() -> Response<Body> {
    let tree: Vec<Category> = CapsCategory::standard_tree()
        .iter()
        .map(Category::of)
        .collect();
    ok(&tree)
}

/// `GET /api/v1/indexerstatus`: the indexers that are held now, as Prowlarr lists the ones it
/// has disabled. An indexer that works is not in the list.
pub fn status(ctx: &Ctx) -> impl Future<Output = Response<Body>> + Send + use<> {
    let snap = Arc::clone(&ctx.snap);
    let app = ctx.app.clone();
    async move {
        let held: Vec<Status> = app
            .indexers()
            .overview(&snap)
            .await
            .iter()
            .filter_map(Status::of)
            .collect();
        ok(&held)
    }
}

/// What FluentValidation says of one thing that is wrong: Prowlarr's UI shows `errorMessage`.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ValidationFailure {
    property_name: &'static str,
    error_message: String,
    severity: &'static str,
}

/// Prowlarr's `ProviderTestAllResult`.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Tested {
    id: u16,
    is_valid: bool,
    validation_failures: Vec<ValidationFailure>,
}

/// `POST /api/v1/indexer/testall`: every enabled indexer is asked for its caps, all at once, and
/// told of in the order of their numbers. 200 when every one answered, 400 with the same list
/// when any did not, as Prowlarr answers. A test lifts the hold on the indexer first. One whose
/// key was not tried, because a limit on searches is used up, is not valid: it is told of as a
/// limited indexer is.
pub fn test_all(ctx: &Ctx) -> impl Future<Output = Response<Body>> + Send + use<> {
    let snap = Arc::clone(&ctx.snap);
    let app = ctx.app.clone();
    let who = who(ctx);
    async move {
        let mut enabled: Vec<u16> = snap
            .settings
            .indexers
            .iter()
            .filter(|cfg| cfg.enabled)
            .map(|cfg| cfg.id.get())
            .collect();
        enabled.sort_unstable();
        let indexers = app.indexers();
        let outcomes = futures_util::future::join_all(
            enabled.iter().map(|id| indexers.test(&snap, *id, &who)),
        )
        .await;
        let results: Vec<Tested> = enabled
            .iter()
            .zip(outcomes)
            .map(|(id, outcome)| {
                let failure = match outcome {
                    Ok(KeyTrial::Taken) => None,
                    Ok(KeyTrial::NotTried(failure)) | Err(failure) => Some(failure),
                };
                Tested {
                    id: *id,
                    is_valid: failure.is_none(),
                    validation_failures: failure
                        .map(|failure| ValidationFailure {
                            property_name: "",
                            error_message: failure.error.description,
                            severity: "error",
                        })
                        .into_iter()
                        .collect(),
                }
            })
            .collect();
        let status = if results.iter().all(|result| result.is_valid) {
            StatusCode::OK
        } else {
            StatusCode::BAD_REQUEST
        };
        respond(status, &results)
    }
}
