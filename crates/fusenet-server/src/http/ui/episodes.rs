//! Episode decisions and recovery. Search results and the automatic pick share a single response.
use super::{Chrome, Visit, fmt, render};
use crate::domain::Quality;
use crate::http::{ctx::field, date::iso8601, reply};
use crate::media::{
    import,
    selection::{self, active, storage},
};
use crate::store::{GrabState, MediaGrab};
use askama::Template;
use axum::{
    body::Body,
    http::{Response, StatusCode},
};
use std::collections::HashSet;

pub async fn actions(
    visit: &Visit,
) -> Result<std::collections::HashMap<i64, &'static str>, crate::store::StoreError> {
    let mut actions = std::collections::HashMap::new();
    for grab in visit.app.store().media_grabs().await? {
        let label = match grab.state {
            GrabState::Failed | GrabState::Blocked => "Review",
            GrabState::Imported => "In library",
            state => state_label(state),
        };
        actions.entry(grab.episode_id).or_insert(label);
    }
    Ok(actions)
}

#[derive(Template)]
#[template(path = "episode.html")]
struct Page<'a> {
    chrome: &'a Chrome,
    title: String,
    series: i64,
    episode: i64,
    profile: String,
    searched: bool,
    failure: String,
    unavailable: Vec<String>,
    eligible: Vec<Row>,
    excluded: Vec<Row>,
    preview: String,
    events: Vec<Event>,
    busy: bool,
    retry: bool,
    destination: String,
}
struct Event {
    time: i64,
    when: String,
    label: String,
    detail: String,
    job: Option<String>,
}
struct Row {
    id: i64,
    title: String,
    size: String,
    reason: String,
    best: bool,
}
#[derive(Template)]
#[template(path = "automation.html")]
struct Automation<'a> {
    chrome: &'a Chrome,
    minutes: u32,
    fallback: bool,
    intervals: [u32; 5],
}
#[derive(Template)]
#[template(path = "library_health.html")]
struct Health<'a> {
    chrome: &'a Chrome,
    issues: Vec<Issue>,
}
struct Issue {
    episode: i64,
    problem: String,
    detail: String,
}

fn quality_label(q: Quality) -> String {
    format!("{}p", q.as_str().replace('_', " ").to_uppercase())
}

fn state_label(state: GrabState) -> &'static str {
    match state {
        GrabState::Pending => "Grabbing",
        GrabState::Downloading => "In queue",
        GrabState::Failed => "Download failed",
        GrabState::Ready => "Waiting for import",
        GrabState::Blocked => "Import blocked",
        GrabState::Imported => "In library",
    }
}

fn event(g: &MediaGrab) -> Event {
    let time = g.import_secs.or(g.finished).unwrap_or(g.added_secs);
    Event {
        time,
        when: iso8601(time),
        label: state_label(g.state).into(),
        detail: match &g.error {
            Some(error) => format!("{} · {error}", g.title),
            None => g.title.clone(),
        },
        job: g.job.clone(),
    }
}

const INTERVALS: [u32; 5] = [0, 15, 30, 60, 360];
pub async fn page(visit: &Visit, chrome: &Chrome, path: &str) -> Response<Body> {
    match show(visit, chrome, path).await {
        Ok(html) => reply::html(StatusCode::OK, html),
        Err(error) => reply::message(StatusCode::BAD_REQUEST, error),
    }
}

async fn show(visit: &Visit, chrome: &Chrome, path: &str) -> Result<String, String> {
    let app = &visit.app;
    let store = app.store();
    let (minutes, fallback) = store.automation().await.map_err(storage)?;
    if path == "/library/automation" {
        return Ok(render(&Automation {
            chrome,
            minutes,
            fallback,
            intervals: INTERVALS,
        }));
    }
    if path == "/library/health" {
        let grabs = store.media_grabs().await.map_err(storage)?;
        let mut issues = Vec::new();
        let mut seen = HashSet::new();
        for g in &grabs {
            if seen.insert(g.episode_id)
                && matches!(g.state, GrabState::Blocked | GrabState::Failed)
            {
                issues.push(Issue {
                    episode: g.episode_id,
                    problem: state_label(g.state).into(),
                    detail: event(g).detail,
                });
            }
        }
        for (episode, detail) in import::missing_files(store).await? {
            issues.push(Issue {
                episode,
                problem: "File missing".into(),
                detail,
            });
        }
        return Ok(render(&Health { chrome, issues }));
    }
    let id = visit
        .params
        .get("id")
        .and_then(|id| id.parse().ok())
        .ok_or("No episode selected.")?;
    let target = selection::target(app, id).await?;
    let grabs = store.read_grabs(Some(id)).await.map_err(storage)?;
    let e = &target.episode;
    let mut p = Page {
        chrome,
        title: format!(
            "{} S{:02}E{:02} · {}",
            target.series.title, e.season_number, e.episode_number, e.title
        ),
        series: e.series_id,
        episode: id,
        profile: target.profile.name.clone(),
        searched: visit.params.get("search") == Some("1"),
        failure: String::new(),
        unavailable: Vec::new(),
        eligible: Vec::new(),
        excluded: Vec::new(),
        preview: String::new(),
        events: Vec::new(),
        busy: false,
        retry: false,
        destination: store
            .root_folders()
            .await
            .map_err(storage)?
            .into_iter()
            .find(|root| root.id == target.series.root_folder_id)
            .map(|root| {
                root.path
                    .join(&target.series.path_relative)
                    .join(import::season_folder(e))
                    .display()
                    .to_string()
            })
            .unwrap_or_default(),
    };
    for g in &grabs {
        p.events.push(event(g));
        if let Some(time) = g.finished
            && g.import_secs.is_some()
        {
            p.events.push(Event {
                time,
                when: iso8601(time),
                label: "Download complete".into(),
                detail: g.title.clone(),
                job: g.job.clone(),
            });
        }
        if g.finished.is_some() || g.import_secs.is_some() {
            p.events.push(Event {
                time: g.added_secs,
                when: iso8601(g.added_secs),
                label: "Grabbed".into(),
                detail: g.title.clone(),
                job: None,
            });
        }
        p.busy |= active(g.state) || g.state == GrabState::Imported;
        p.retry |= g.state == GrabState::Blocked;
    }
    p.retry = p.retry && import::retry_available(store, id).await;
    if p.searched {
        let results = selection::search(app, Some(&target)).await;
        store
            .record_episode_search(id, results.rows.len())
            .await
            .map_err(storage)?;
        for indexer in results.unavailable {
            if let Some(found) = visit
                .snap
                .settings
                .indexers
                .iter()
                .find(|i| i.id.get() == indexer)
            {
                p.unavailable.push(found.name.clone());
            }
        }
        if results.failed {
            p.failure = "No indexer answered.".into();
        }
        let best = target.winner(&results.rows, &HashSet::new());
        let wanted = store
            .list_wanted(app.indexers().clock().now().secs())
            .await
            .map_err(storage)?
            .iter()
            .any(|episode| episode.id == id);
        p.preview = if !wanted {
            "This episode is not wanted.".into()
        } else {
            match selection::automation_skip(&grabs, id, fallback) {
                Err(reason) => reason.into(),
                Ok(skip) => target
                    .winner(&results.rows, &skip)
                    .and_then(|winner| results.rows.iter().find(|r| r.id == winner))
                    .map_or_else(
                        || "No eligible release.".into(),
                        |r| format!("Would grab {}", r.release.title),
                    ),
            }
        };
        for candidate in results.rows {
            let mut row = Row {
                id: candidate.id,
                title: candidate.release.title.clone(),
                size: candidate.release.size.map(fmt::bytes).unwrap_or_default(),
                reason: String::new(),
                best: Some(candidate.id) == best,
            };
            match target.evaluate(&candidate) {
                Ok(q) => {
                    row.reason = quality_label(q);
                    p.eligible.push(row);
                }
                Err(reason) => {
                    row.reason = reason.into();
                    p.excluded.push(row);
                }
            }
        }
        p.eligible.sort_by_key(|r| !r.best);
    }
    for (time, count) in store.episode_searches(id).await.map_err(storage)? {
        p.events.push(Event {
            time,
            when: iso8601(time),
            label: "Search".into(),
            detail: format!("Releases found · {count}"),
            job: None,
        });
    }
    p.events.sort_by_key(|e| std::cmp::Reverse(e.time));
    Ok(render(&p))
}

pub async fn run(visit: &Visit, fields: &[(String, String)], path: &str) -> Response<Body> {
    match change(visit, fields, path).await {
        Ok(url) => reply::redirect(&visit.at(&url)),
        Err(error) => reply::message(StatusCode::CONFLICT, error),
    }
}

async fn change(visit: &Visit, fields: &[(String, String)], path: &str) -> Result<String, String> {
    let app = &visit.app;
    let store = app.store();
    if path == "/library/automation" {
        let minutes = field(fields, "minutes")
            .parse()
            .ok()
            .filter(|n| INTERVALS.contains(n))
            .ok_or("Choose a search interval.")?;
        store
            .set_automation(minutes, field(fields, "fallback") == "1")
            .await
            .map_err(storage)?;
        return Ok(path.to_owned());
    }
    let id = field(fields, "episode")
        .parse()
        .map_err(|_| "No episode selected.")?;
    match field(fields, "action") {
        "retry" => import::run(store, id, visit.snap.settings.downloads.permissions).await?,
        "grab" => {
            let release = field(fields, "release")
                .parse()
                .map_err(|_| "Choose a release.")?;
            let app = app.clone();
            tokio::spawn(async move { selection::grab(&app, id, release, false).await })
                .await
                .map_err(|_| "Grab interrupted.")??;
        }
        _ => return Err("Unknown action.".into()),
    }
    Ok(format!("/library/episode?id={id}"))
}
