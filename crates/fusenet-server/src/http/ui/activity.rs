//! Recent searches and downloads for one watched title.

use askama::Template;
use axum::body::Body;
use axum::http::{Response, StatusCode};

use super::series::model::When;
use super::{Chrome, Visit};
use crate::add::name::{blank_url_keys, without_password};
use crate::domain::{BlockReason, GrabOutcome};
use crate::http::{pages::render, reply};
use crate::store::{
    LibraryKind,
    activity::{Action, Event},
};

#[derive(Template)]
#[template(path = "activity.html")]
struct Page<'a> {
    chrome: &'a Chrome,
    back: String,
    title: String,
    held: u32,
    next: Option<When>,
    queued: bool,
    due: bool,
    events: Vec<Line>,
}

struct Line {
    at: When,
    scope: String,
    label: &'static str,
    release: String,
    detail: String,
    rejected: Vec<(String, String)>,
    job: Option<String>,
}

impl From<Event> for Line {
    fn from(event: Event) -> Self {
        let scope = match event.scope {
            None => String::new(),
            Some((s, None)) => format!("Season {s}"),
            Some((s, Some(e))) => format!("S{s:02}E{e:02}"),
        };
        let mut line = Self {
            at: When::of(event.at),
            scope,
            label: "",
            release: String::new(),
            detail: String::new(),
            rejected: Vec::new(),
            job: None,
        };
        match event.action {
            Action::Restored(title) => {
                line.label = "Upgrade undone";
                line.release = blank_url_keys(&without_password(&title));
            }
            Action::Search {
                grabbed,
                note,
                rejected,
            } => {
                line.rejected = rejected;
                line.label = if grabbed.is_some() {
                    "Search completed"
                } else {
                    "Search queued"
                };
                if let Some(n) = grabbed {
                    line.detail = match note {
                        Some(note) => note.said().unwrap_or("Nothing wanted").to_owned(),
                        None => format!("{n} grabbed"),
                    };
                }
            }
            Action::Release {
                title,
                job,
                outcome,
                filing,
            } => {
                line.release = blank_url_keys(&without_password(&title));
                line.job = job.map(|(id, finished)| {
                    if finished {
                        format!("/history?job={id}#job-{id}")
                    } else {
                        format!("/queue#job-{id}")
                    }
                });
                line.label = match outcome {
                    None => "Download added",
                    Some(GrabOutcome::Imported) => match filing.as_deref() {
                        Some("filed") => "Imported",
                        Some("upgrade") => "Upgraded",
                        Some("found") => "Existing file found",
                        Some("kept") => "Existing file kept",
                        Some("changed") => "File changed",
                        _ => "Completed",
                    },
                    Some(GrabOutcome::Blocked(reason)) => {
                        line.detail = match reason {
                            BlockReason::Removed => "Removed".into(),
                            BlockReason::Failed(Some(kind)) => kind.headline().into(),
                            BlockReason::Failed(None) => "Download failed".into(),
                            BlockReason::NoVideo(_) => "No matching video".into(),
                        };
                        "Release blocked"
                    }
                };
            }
        }
        line
    }
}

pub(super) async fn page(
    visit: &Visit,
    chrome: &Chrome,
    kind: LibraryKind,
    id: i64,
) -> Response<Body> {
    let (source, now) = match kind {
        LibraryKind::Movies => ("movies", visit.app.movies().clock().now()),
        LibraryKind::Series => ("series", visit.app.series().clock().now()),
    };
    let activity = match visit.app.store().activity(kind, id, now).await {
        Ok(Some(activity)) => activity,
        Ok(None) => return super::not_found(chrome),
        Err(error) => {
            tracing::warn!(%error,"could not read title activity");
            return reply::text(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Could not read the library",
            );
        }
    };
    reply::html(
        StatusCode::OK,
        render(&Page {
            chrome,
            title: activity.title,
            back: format!("/{source}/{id}"),
            held: activity.held,
            queued: activity.queued,
            due: activity.next.is_some_and(|at| at.secs() <= now.secs()),
            next: activity.next.map(When::of),
            events: activity.events.into_iter().map(Line::from).collect(),
        }),
    )
}
