//! Home, the first page of the site: what downloads, what needs attention, what arrived in seven
//! days, what comes in the next seven, and how much is wanted (`docs/features/plan.md`). And More,
//! the page of the places a phone's navigation has no room for.
//!
//! ```text
//!   GET /                    ──► the five parts, whole
//!   GET /?jobs=…&seen=…      ──► by htmx, from the page's one poller: the parts that differ from
//!                                the ones seen, out of band, or 204
//!   GET /native/v1/events?page=home ──► the numbers of what downloads, and `home` when the queue
//!                                or history changed, which the poller hears
//! ```
//!
//! The poller asks on its own every 20 seconds too: a file that is imported, a server that fails and
//! an episode that airs change nothing in the queue.

mod model;

use askama::Template;
use axum::body::Body;
use axum::http::{Response, StatusCode};

use super::attention::Notices;
use super::chrome::NavEntry;
use super::{Chrome, Visit};
use crate::domain::{NzoId, Timestamp};
use crate::http::pages::render;
use crate::http::reply;
use crate::series::SeriesError;
use model::{Body as Listed, Download, Inputs, PARTS, Part};

/// How far Home looks back and ahead.
const WEEK_SECS: i64 = 7 * 86_400;

#[derive(Template)]
#[template(path = "home.html")]
struct Page<'a> {
    chrome: &'a Chrome,
    parts: &'a [Part; PARTS],
    poll: String,
}

#[derive(Template)]
#[template(path = "upcoming.html")]
struct UpcomingPage<'a> {
    chrome: &'a Chrome,
    count: usize,
    rows: Vec<model::Row>,
}

/// The whole list behind the Coming heading, with the same grouping and window as Home.
pub async fn upcoming(visit: &Visit, chrome: &Chrome) -> Response<Body> {
    let now = visit.app.series().clock().now();
    let until = Timestamp::from_secs(now.secs() + WEEK_SECS);
    let week = match visit.app.store().upcoming_week(now, until).await {
        Ok(week) => week,
        Err(error) => {
            tracing::warn!(%error, "upcoming releases could not be read");
            return reply::text(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Upcoming releases could not be read.",
            );
        }
    };
    let (count, rows) = model::coming(&week, now, until);
    reply::html(
        StatusCode::OK,
        render(&UpcomingPage {
            chrome,
            count,
            rows,
        }),
    )
}

/// The answer to the poller: what differs, and the poller again.
#[derive(Template)]
#[template(path = "home_live.html")]
struct LivePage<'a> {
    chrome: &'a Chrome,
    parts: Vec<&'a Part>,
    /// Whether the navigation is sent too, for the count of what needs attention.
    nav: bool,
    poll: String,
}

#[derive(Template)]
#[template(path = "more.html")]
struct MorePage<'a> {
    chrome: &'a Chrome,
    places: Vec<&'a NavEntry>,
}

/// What a page that is open says it shows: its jobs, in their order, and the digest of each part.
struct Seen {
    jobs: Vec<NzoId>,
    parts: Vec<u32>,
}

impl Seen {
    fn of(visit: &Visit) -> Option<Self> {
        let parts = visit.params.get("seen")?;
        Some(Self {
            jobs: visit
                .params
                .list("jobs")
                .filter_map(NzoId::parse)
                .take(model::DOWNLOADS)
                .collect(),
            parts: parts
                .split('.')
                .filter_map(|part| u32::from_str_radix(part, 16).ok())
                .collect(),
        })
    }
}

/// Where the poller of a page with these parts asks, below the site's own base.
fn poll(parts: &[Part; PARTS]) -> String {
    let jobs: Vec<&str> = match &parts[0].body {
        Listed::Downloads(rows) => rows.iter().map(|row| row.id.as_str()).collect(),
        _ => Vec::new(),
    };
    let seen: Vec<String> = parts
        .iter()
        .map(|part| format!("{:08x}", part.digest()))
        .collect();
    format!("/?jobs={}&seen={}", jobs.join(","), seen.join("."))
}

/// The parts of the page as they are now, for one that shows `jobs`.
async fn read(
    visit: &Visit,
    jobs: &[NzoId],
    notices: Notices,
) -> Result<[Part; PARTS], SeriesError> {
    let store = visit.app.store();
    let series = visit.app.series();
    let now = series.clock().now();
    let until = Timestamp::from_secs(now.secs() + WEEK_SECS);
    let since = Timestamp::from_secs(now.secs() - WEEK_SECS);
    let (frame, week, wanted) = tokio::join!(
        visit.app.hub().refresh(),
        store.week(now, since, until),
        series.wanted(0, 0),
    );
    let state = &frame.state;
    let active: Vec<NzoId> = model::active(state)
        .into_iter()
        .map(|row| row.id.clone())
        .collect();
    let mut downloads = Vec::with_capacity(model::DOWNLOADS);
    for id in model::slots(jobs, &active) {
        downloads.extend(match state.row(&id) {
            Some(row) => Some(Download::of(row)),
            None => store.job(&id).await?.as_ref().and_then(Download::ended),
        });
    }
    let parts = model::parts(Inputs {
        jobs: state.rows.len(),
        downloads,
        notices,
        week: week?,
        wanted: wanted?.episodes,
        now,
        until,
    });
    Ok(parts)
}

/// `/`, with what needs attention, which the frame of the page counted.
pub async fn page(visit: &Visit, chrome: &Chrome, notices: Notices) -> Response<Body> {
    let seen = visit.htmx.then(|| Seen::of(visit)).flatten();
    let jobs = seen.as_ref().map_or(&[][..], |seen| &seen.jobs);
    let parts = match read(visit, jobs, notices).await {
        Ok(parts) => parts,
        Err(error) => {
            tracing::warn!(%error, "home could not be read");
            return reply::text(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Home could not be read. Try again.",
            );
        }
    };
    let Some(seen) = seen else {
        return reply::html(
            StatusCode::OK,
            render(&Page {
                chrome,
                poll: poll(&parts),
                parts: &parts,
            }),
        );
    };
    let changed: Vec<&Part> = parts
        .iter()
        .enumerate()
        .filter(|(at, part)| seen.parts.get(*at) != Some(&part.digest()))
        .map(|(_, part)| part)
        .collect();
    if changed.is_empty() {
        return reply::empty(StatusCode::NO_CONTENT);
    }
    reply::html(
        StatusCode::OK,
        render(&LivePage {
            chrome,
            nav: changed.iter().any(|part| part.id == "home-attention"),
            parts: changed,
            poll: poll(&parts),
        }),
    )
}

/// `/more`: the places a phone's navigation has no room for.
pub fn more(chrome: &Chrome) -> Response<Body> {
    reply::html(
        StatusCode::OK,
        render(&MorePage {
            chrome,
            places: chrome
                .nav
                .iter()
                .filter(|entry| entry.nav.is_under_more())
                .collect(),
        }),
    )
}
