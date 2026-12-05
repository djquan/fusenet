//! Rows 2 and 5 to 7 of the dispatch table: the aggregate Newznab feed, one indexer's feed, and
//! the download proxy. This is only the HTTP face of `indexers/`: it reads who is asking and where
//! the links should point, hands the request over, and sends back what comes.

use axum::body::Body;
use axum::http::{HeaderName, HeaderValue, Response, StatusCode, header};

use super::ctx::Ctx;
use super::handlers::refuse_without_feed_key;
use super::key::Presented;
use super::router::IndexerId;
use crate::indexers::aggregate::AggregateCall;
use crate::indexers::{Answer, DownloadCall, FeedCall, Links, Who};

/// `GET /{id}/api`: caps, and the searches of the app that has the feed key.
pub async fn indexer(ctx: Ctx, id: IndexerId) -> Response<Body> {
    if let Some(refusal) = refuse_without_feed_key(&ctx) {
        return refusal;
    }
    let links = links(&ctx);
    let call = FeedCall {
        snap: &ctx.snap,
        id: id.get(),
        params: ctx.request.params.iter().collect(),
        links: &links,
        who: who(&ctx),
    };
    respond(ctx.app.indexers().feed(call).await)
}

/// `GET /newznab/api` and `/api` with a `t`: caps, and the searches of the app that has the feed
/// key, over every enabled indexer.
pub async fn aggregate(ctx: Ctx) -> Response<Body> {
    if let Some(refusal) = refuse_without_feed_key(&ctx) {
        return refusal;
    }
    let links = links(&ctx);
    let call = AggregateCall {
        snap: &ctx.snap,
        params: ctx.request.params.iter().collect(),
        links: &links,
        who: who(&ctx),
    };
    respond(ctx.app.indexers().aggregate(call).await)
}

/// `GET /{id}/download`: the NZB behind a link.
pub async fn download(ctx: Ctx, id: IndexerId) -> Response<Body> {
    if ctx.request.presented == Presented::Nothing {
        ctx.app.refused(
            ctx.client.ip,
            "a Newznab download without a key was refused",
        );
    }
    let call = DownloadCall {
        snap: &ctx.snap,
        id: id.get(),
        link: ctx.request.params.get("link"),
        presented: ctx.request.presented,
        who: who(&ctx),
    };
    respond(ctx.app.indexers().download(call).await)
}

pub(super) fn who(ctx: &Ctx) -> Who {
    Who {
        user_agent: ctx
            .header("user-agent")
            .map(|agent| agent.chars().take(200).collect()),
        host: Some(ctx.client.ip.to_string()),
    }
}

/// Where a link should point: `public_url` when the settings have it, else the address the app
/// used, in the form it used (with the base path only if it sent it). The link carries the feed
/// key, whichever key the app used to ask.
pub(super) fn links(ctx: &Ctx) -> Links {
    let base = match &ctx.snap.settings.web.public_url {
        Some(url) => url.as_str().trim_end_matches('/').to_owned(),
        None => {
            let scheme = if ctx.secure() { "https" } else { "http" };
            let host = match ctx.host() {
                "" => ctx.app.startup().listen.to_string(),
                host => host.to_owned(),
            };
            format!("{scheme}://{host}{}", ctx.prefix())
        }
    };
    Links {
        base,
        feed_key: ctx.snap.keys.feed_key().to_owned(),
    }
}

fn respond(answer: Answer) -> Response<Body> {
    let mut response = Response::new(Body::from(answer.body));
    *response.status_mut() =
        StatusCode::from_u16(answer.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(answer.content_type),
    );
    for (name, value) in answer.headers {
        if let (Ok(name), Ok(value)) = (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_str(&value),
        ) {
            headers.insert(name, value);
        }
    }
    response
}
