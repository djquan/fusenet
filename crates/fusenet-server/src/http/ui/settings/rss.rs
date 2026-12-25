use crate::{
    http::{
        ctx::field,
        pages::render,
        reply,
        ui::{Chrome, Visit},
    },
    rss::{Feed, Filter, Rules},
};
use askama::Template;
use axum::{
    body::Body,
    http::{Response, StatusCode},
};

#[derive(Template)]
#[template(path = "rss.html")]
struct Page<'a> {
    chrome: &'a Chrome,
    feeds: Vec<Feed>,
    filter: Filter,
    indexers: Vec<(u16, &'a str)>,
    categories: Vec<&'a str>,
    preview: bool,
    matches: Vec<String>,
}

pub(super) async fn run(v: &Visit, chrome: &Chrome, fields: &[(String, String)]) -> Response<Body> {
    let app = &v.app;
    let bad = || reply::text(StatusCode::BAD_REQUEST, "Invalid RSS rule");
    let busy = || reply::text(StatusCode::SERVICE_UNAVAILABLE, "RSS rules unavailable");
    let failed = || reply::text(StatusCode::BAD_GATEWAY, "Could not read all indexers");
    let action = field(fields, "action");
    let mut filter = Filter {
        interval: 60,
        ..Filter::default()
    };
    let mut matches = vec![];
    let _guard = app.feeds().lock().await;
    let Ok(mut rules) = Rules::load(app).await else {
        return busy();
    };
    match action {
        "" => {}
        "preview" | "add" => {
            let value = |key: &str| field(fields, key).trim().to_owned();
            let indexer = match field(fields, "indexer") {
                "" => None,
                id => {
                    let Ok(id) = id.parse() else { return bad() };
                    Some(id)
                }
            };
            filter = Filter {
                query: value("query"),
                include: value("include"),
                exclude: value("exclude"),
                min: value("min"),
                max: value("max"),
                category: value("category"),
                interval: value("interval").parse().unwrap_or(0),
                indexer,
            };
            if !filter.valid(app) {
                return bad();
            }
            let Some(posts) = filter.matches(app).await else {
                return failed();
            };
            if action == "add" {
                if rules.feeds.len() >= 32 {
                    return reply::text(StatusCode::CONFLICT, "RSS rule limit reached");
                }
                rules.last = rules.last.saturating_add(1);
                let mut feed = Feed::new(rules.last, filter);
                if feed
                    .check(app, &posts, field(fields, "current") != "yes")
                    .await
                    .is_err()
                {
                    return busy();
                }
                rules.feeds.push(feed);
                filter = Filter {
                    interval: 60,
                    ..Filter::default()
                };
            } else {
                matches = posts
                    .into_iter()
                    .map(|post| post.best().item.title.clone())
                    .collect();
            }
        }
        "remove" | "check" => {
            let Ok(id) = field(fields, "id").parse::<u64>() else {
                return bad();
            };
            let Some(feed) = rules.feeds.iter_mut().find(|f| f.id == id) else {
                return reply::text(StatusCode::NOT_FOUND, "Unknown RSS rule");
            };
            if action == "check" {
                let Some(posts) = feed.filter.matches(app).await else {
                    return failed();
                };
                if feed.check(app, &posts, false).await.is_err() {
                    return busy();
                }
            } else {
                rules.feeds.retain(|f| f.id != id);
            }
        }
        _ => return bad(),
    }
    if !matches!(action, "" | "preview") && rules.save(app).await.is_err() {
        return busy();
    }
    let indexers = v
        .snap
        .settings
        .indexers
        .iter()
        .filter(|i| i.enabled)
        .map(|i| (i.id.get(), i.name.as_str()))
        .collect();
    let categories = v
        .snap
        .settings
        .categories
        .iter()
        .map(|c| c.name.as_str())
        .collect();
    reply::html(
        StatusCode::OK,
        render(&Page {
            chrome,
            feeds: rules.feeds,
            filter,
            indexers,
            categories,
            preview: action == "preview",
            matches,
        }),
    )
}
