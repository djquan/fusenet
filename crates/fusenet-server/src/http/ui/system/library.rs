//! The System page checks one library on request. Only the Import preview can apply a match.

use std::collections::BTreeMap;

use askama::Template;
use axum::{
    body::Body,
    http::{Response, StatusCode},
};

use super::{Chrome, SYSTEM, Tab, Visit, fmt, render, reply, tabs};
use crate::add::name::display_release;
use crate::collect::{
    health::{self, Problem, Report},
    maintenance::{self, Location, Schedule},
};
use crate::store::{LibraryKind, StoreError};

const PAGE: usize = 50;

impl Location {
    pub fn label(&self) -> &'static str {
        match self.kind {
            LibraryKind::Series => "Series",
            LibraryKind::Movies => "Movies",
        }
    }

    pub fn query(&self) -> String {
        let mut query = format!("?source={}", self.kind.source());
        if let Some(id) = self.id {
            query.push_str(&format!("&root={id}"));
        }
        query
    }
}

pub(super) async fn locations(v: &Visit) -> Result<Vec<Location>, StoreError> {
    maintenance::locations(v.app.store(), &v.snap).await
}

struct Row {
    label: &'static str,
    path: String,
    detail: String,
    title: Option<i64>,
    preview: Option<String>,
}

fn category(problem: &Problem) -> (&'static str, &'static str) {
    match problem {
        Problem::Missing => ("missing", "Missing file"),
        Problem::Link => ("linked", "Linked path"),
        Problem::Changed { .. } => ("size", "Size changed"),
        Problem::Empty => ("empty", "Empty file"),
        Problem::Unrecognized => ("unrecognized", "Unrecognized"),
        Problem::Duplicate(_) => ("duplicate", "Possible duplicate"),
        Problem::Quality { .. } => ("quality", "Quality mismatch"),
        Problem::Import { .. } => ("import", "Broken import"),
    }
}

fn row(issue: health::Finding) -> Row {
    let (_, label) = category(&issue.problem);
    let path = if matches!(issue.problem, Problem::Import { .. }) {
        display_release(&issue.path)
    } else {
        issue.path
    };
    let detail = match issue.problem {
        Problem::Missing | Problem::Link | Problem::Empty | Problem::Unrecognized => String::new(),
        Problem::Changed { was, now } => {
            format!("Recorded {} · Now {}", fmt::bytes(was), fmt::bytes(now))
        }
        Problem::Duplicate(other) => format!("Also matches {}", other.display()),
        Problem::Quality {
            recorded,
            named,
            target,
        } => {
            let mut parts = Vec::new();
            if recorded != Default::default() {
                parts.push(format!("Recorded {recorded}"));
            }
            if named != Default::default() && named != recorded {
                parts.push(format!("Filename {named}"));
            }
            if let Some(target) = target {
                parts.push(format!("Target {target}"));
            }
            parts.join(" · ")
        }
        Problem::Import { reason, tries } => {
            reason.unwrap_or_else(|| format!("Failed attempts · {tries}"))
        }
    };
    Row {
        label,
        path,
        detail,
        title: issue.title,
        preview: issue.preview,
    }
}

struct Results {
    checked: usize,
    total: usize,
    partial: bool,
    rows: Vec<Row>,
    counts: BTreeMap<(&'static str, &'static str), usize>,
    filter: String,
    page: usize,
    pages: usize,
}

impl Results {
    fn of(mut report: Report, wanted: usize, filter: &str) -> Self {
        let mut counts = BTreeMap::new();
        for item in &report.findings {
            *counts.entry(category(&item.problem)).or_default() += 1;
        }
        let filter = if counts.keys().any(|(key, _)| *key == filter) {
            report
                .findings
                .retain(|item| category(&item.problem).0 == filter);
            format!("&issue={filter}")
        } else {
            String::new()
        };
        let total = report.findings.len();
        let pages = total.div_ceil(PAGE).max(1);
        let page = wanted.clamp(1, pages);
        let rows = report
            .findings
            .into_iter()
            .skip((page - 1) * PAGE)
            .take(PAGE)
            .map(row)
            .collect();
        Self {
            checked: report.checked,
            total,
            partial: report.partial,
            rows,
            counts,
            filter,
            page,
            pages,
        }
    }
}

#[derive(Template)]
#[template(path = "system_library.html")]
struct Page<'a> {
    chrome: &'a Chrome,
    tabs: Vec<Tab>,
    locations: &'a [Location],
    selected: Option<&'a Location>,
    results: Option<Results>,
    schedule: &'a Schedule,
    time_zone: std::sync::Arc<str>,
    last: Option<super::Stamp>,
    pending: bool,
}

impl Page<'_> {
    fn result(&self, location: &Location) -> Option<&maintenance::Summary> {
        self.schedule
            .last
            .as_ref()?
            .roots
            .iter()
            .find(|r| r.matches(location))
    }
}

/// A blank time disables the schedule. A recheck can only run an enabled schedule.
pub async fn schedule(v: &Visit, fields: Option<&[(String, String)]>) -> Response<Body> {
    let busy = || reply::text(StatusCode::SERVICE_UNAVAILABLE, "Library busy");
    let store = v.app.store();
    let Ok((mut schedule, before)) = Schedule::load(store).await else {
        return busy();
    };
    if let Some(fields) = fields {
        let Some((_, at)) = fields.iter().find(|(key, _)| key == "at") else {
            return reply::text(StatusCode::BAD_REQUEST, "Missing check time");
        };
        if at.is_empty() || crate::http::ctx::field(fields, "disable") == "yes" {
            schedule = Schedule::default();
        } else if crate::automation::minute(at).is_some() {
            schedule.at = at.clone();
            let media = crate::http::ctx::field(fields, "media") == "yes";
            if media != schedule.media {
                schedule.media = media;
                schedule.last = None;
            }
        } else {
            return reply::text(StatusCode::BAD_REQUEST, "Invalid check time");
        }
    } else if schedule.at.is_empty() {
        return reply::text(StatusCode::CONFLICT, "Daily check off");
    } else {
        schedule.requested = true;
    }
    match schedule.save(store, before).await {
        Ok(true) => {
            v.app.library_check().changed.notify_one();
            reply::redirect(&v.at("/system/library#daily"))
        }
        Ok(false) => reply::text(StatusCode::CONFLICT, "Library check changed"),
        Err(_) => busy(),
    }
}

pub async fn page(v: &Visit, chrome: &Chrome) -> Response<Body> {
    let busy = || reply::text(StatusCode::SERVICE_UNAVAILABLE, "Library busy");
    let Ok(locations) = locations(v).await else {
        return busy();
    };
    let Ok((schedule, _)) = Schedule::load(v.app.store()).await else {
        return busy();
    };
    let zone = v.app.live().engine().zone();
    let mut view = Page {
        schedule: &schedule,
        pending: schedule.due(v.app.indexers().clock().now(), &zone),
        time_zone: zone.name,
        last: schedule
            .last
            .as_ref()
            .map(|sweep| super::Stamp::of(crate::domain::Timestamp::from_secs(sweep.started))),
        chrome,
        tabs: tabs(&v.base, "system", &SYSTEM, "library"),
        locations: &locations,
        selected: None,
        results: None,
    };
    if v.params.has("source") || v.params.has("root") {
        let kind = v.params.get("source").and_then(LibraryKind::from_source);
        let root = v.params.get("root");
        let Some(selected) = locations
            .iter()
            .find(|l| Some(l.kind) == kind && l.id.map(|id| id.to_string()).as_deref() == root)
        else {
            return reply::text(StatusCode::BAD_REQUEST, "Unknown library root");
        };
        let page = v
            .params
            .get("page")
            .and_then(|p| p.parse().ok())
            .unwrap_or(1);
        let Ok(report) = maintenance::check(v.app.store(), selected, &locations).await else {
            return busy();
        };
        view.selected = Some(selected);
        view.results = report
            .map(|report| Results::of(report, page, v.params.get("issue").unwrap_or_default()));
    }
    reply::html(StatusCode::OK, render(&view))
}
