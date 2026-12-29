//! The System page checks one library on request. Only the Import preview can apply a match.

use std::collections::BTreeMap;

use askama::Template;
use axum::{
    body::Body,
    http::{Response, StatusCode},
};
use tokio::sync::Semaphore;

use super::{Chrome, SYSTEM, Tab, Visit, fmt, render, reply, tabs};
use crate::add::name::display_release;
use crate::collect::{
    Library,
    health::{self, Problem, Report},
    inventory,
};
use crate::store::{LibraryKind, StoreError};

const PAGE: usize = 50;
static CHECKS: Semaphore = Semaphore::const_new(2);

pub(super) struct Location {
    pub kind: LibraryKind,
    pub id: Option<i64>,
    pub library: Library,
}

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
    let roots = v.app.store().library_roots().await?;
    let mut locations = Vec::new();
    for (kind, category) in [
        (LibraryKind::Series, &v.snap.settings.series.category),
        (LibraryKind::Movies, &v.snap.settings.movies.category),
    ] {
        let library = Library::of(&v.snap, kind, category);
        if library.configured() {
            locations.push(Location {
                kind,
                id: None,
                library: library.clone(),
            });
        }
        for root in roots.iter().filter(|r| r.kind == kind) {
            locations.push(Location {
                kind,
                id: Some(root.id),
                library: library.clone().at(Some(&root.path)),
            });
        }
    }
    Ok(locations)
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
}

async fn check(
    v: &Visit,
    location: &Location,
    locations: &[Location],
) -> Result<Option<Report>, StoreError> {
    let store = v.app.store();
    let Ok(permit) = CHECKS.acquire().await else {
        return Ok(None);
    };
    if !location.library.can_scan(store, location.id).await? {
        return Ok(None);
    }
    let kind = location.kind;
    let root = location.library.root().to_owned();
    let shared = locations
        .iter()
        .filter(|l| l.library.root() == root && (l.kind, l.id) != (kind, location.id))
        .map(|l| (l.kind, l.id))
        .collect();
    let mut catalogue = store
        .audit(kind, location.id, shared, inventory::ENTRIES)
        .await?;
    // A category may sit below another one. It has its own check.
    for other in locations {
        if let Ok(path) = other.library.root().strip_prefix(&root)
            && !path.as_os_str().is_empty()
        {
            catalogue.other_folders.insert(path.to_owned());
        }
    }
    Ok(tokio::task::spawn_blocking(move || {
        let _permit = permit;
        if !Library::valid_root(&root) {
            return None;
        }
        health::check(&root, kind, catalogue).ok()
    })
    .await
    .unwrap_or_default())
}

pub async fn page(v: &Visit, chrome: &Chrome) -> Response<Body> {
    let busy = || reply::text(StatusCode::SERVICE_UNAVAILABLE, "Library busy");
    let Ok(locations) = locations(v).await else {
        return busy();
    };
    let mut view = Page {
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
        let Ok(report) = check(v, selected, &locations).await else {
            return busy();
        };
        view.selected = Some(selected);
        view.results = report
            .map(|report| Results::of(report, page, v.params.get("issue").unwrap_or_default()));
    }
    reply::html(StatusCode::OK, render(&view))
}
