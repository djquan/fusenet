//! Turn a completed but unfiled download into explicitly confirmed imports.

mod pack;

use askama::Template;
use axum::{
    body::Body,
    http::{Response, StatusCode},
};

use super::{Chrome, Visit, fmt, render, reply};
use crate::add::name::display_release;
use crate::collect::manual;
use crate::domain::NzoId;
use crate::http::ctx::field;
use crate::store::{
    StoreError,
    manual::{Candidate, PAGE, Request, Target},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Import,
    PreviewPack,
    ImportPack,
    Dismiss,
}

pub fn parse(path: &str) -> Option<Action> {
    match path {
        "/system/recover" => Some(Action::Import),
        "/system/recover/preview-pack" => Some(Action::PreviewPack),
        "/system/recover/import-pack" => Some(Action::ImportPack),
        "/system/recover/dismiss" => Some(Action::Dismiss),
        _ => None,
    }
}

struct Pick {
    job: NzoId,
    release: String,
    videos: Vec<String>,
    selected: usize,
    pack: Option<pack::Matches>,
    targets: Vec<(String, String)>,
    search: Option<String>,
    page: usize,
    more: bool,
}

struct Preview {
    job: NzoId,
    video: String,
    destination: String,
    path: String,
    root: String,
    request: Request,
}

struct Pending {
    job: NzoId,
    root: String,
    path: String,
    check: String,
}

struct Jobs {
    rows: Vec<(String, String)>,
    page: usize,
    more: bool,
}

enum View {
    Pick(Pick),
    Review(pack::Review),
    Result(pack::ResultPage),
    Empty(NzoId),
    Preview(Preview),
    Jobs(Jobs),
    Pending(Pending),
    Changed(Option<NzoId>),
}

#[derive(Template)]
#[template(path = "system_recover.html")]
struct Page<'a> {
    chrome: &'a Chrome,
    view: View,
}

fn video_label(file: &Candidate) -> String {
    let mut text = format!(
        "{} · {}",
        display_release(&file.path.to_string_lossy()),
        fmt::bytes(file.size)
    );
    let count = file.subtitle_count();
    if count > 0 {
        text.push_str(&format!(" · Subtitles · {count}"));
    }
    text
}

fn label(target: &Target) -> String {
    let mut text = target.title.clone();
    if let Some(year) = target.year {
        text.push_str(&format!(" ({year})"));
    }
    if let Some(ep) = &target.episode {
        text.push_str(&format!(
            " · S{:02}E{:02} · {}",
            ep.season, ep.number, ep.title
        ));
    }
    text
}

fn answer(chrome: &Chrome, result: Result<View, StoreError>) -> Response<Body> {
    match result {
        Ok(view) => {
            let status = if matches!(view, View::Changed(_)) {
                StatusCode::CONFLICT
            } else {
                StatusCode::OK
            };
            reply::html(status, render(&Page { chrome, view }))
        }
        Err(error) => {
            tracing::warn!(%error, "could not read a manual import");
            reply::text(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Manual import unavailable",
            )
        }
    }
}

pub async fn page(visit: &Visit, chrome: &Chrome) -> Response<Body> {
    answer(chrome, read(visit).await)
}

async fn read(v: &Visit) -> Result<View, StoreError> {
    let store = v.app.store();
    let page = v
        .params
        .get("page")
        .and_then(|value| value.parse::<u32>().ok())
        .unwrap_or(1)
        .max(1) as usize;
    let offset = (page - 1).saturating_mul(PAGE);
    let Some(job) = v.params.get("job") else {
        let mut rows = store.unfiled(offset, PAGE + 1).await?;
        let more = rows.len() > PAGE;
        rows.truncate(PAGE);
        for (_, name) in &mut rows {
            *name = display_release(name);
        }
        return Ok(View::Jobs(Jobs { rows, page, more }));
    };
    let Some(job) = NzoId::parse(job) else {
        return Ok(View::Changed(None));
    };
    let Some(offer) = store.unfiled_job(job.clone()).await? else {
        return Ok(View::Changed(None));
    };
    if let Some(claim) = offer.pending {
        return Ok(View::Pending(Pending {
            job,
            root: claim.root.display().to_string(),
            path: claim.path,
            check: claim.request.check,
        }));
    }
    let from = offer.source;
    let video = v.params.get("video").and_then(|value| value.parse().ok());
    if let Some(key) = v.params.get("target")
        && !v.params.has("find")
        && !v.params.has("page")
    {
        let Some(video) = video else {
            return Ok(View::Changed(Some(job)));
        };
        let Some(plan) = manual::plan(&v.app, from, video, key.to_owned()).await? else {
            return Ok(View::Changed(Some(job)));
        };
        if !plan.available(store).await? {
            return Ok(View::Changed(Some(job)));
        }
        return Ok(View::Preview(Preview {
            job,
            video: video_label(plan.chosen()),
            destination: label(&plan.to),
            root: plan.library.root().display().to_string(),
            path: plan.claim.path,
            request: plan.claim.request,
        }));
    }
    let search = if v.params.has("find") || v.params.has("search") {
        Some(
            v.params
                .get("q")
                .unwrap_or("")
                .trim()
                .chars()
                .take(150)
                .collect(),
        )
    } else {
        None
    };
    let mut targets = store
        .import_targets(job.clone(), search.clone(), offset)
        .await?;
    let more = targets.len() > PAGE;
    targets.truncate(PAGE);
    let pack = if search.is_none() && page == 1 && video.is_none() {
        let start = v
            .params
            .get("start")
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        pack::matches(&from, &targets, start)
    } else {
        None
    };
    Ok(View::Pick(Pick {
        pack,
        job,
        release: display_release(&from.release),
        videos: from.videos.iter().map(video_label).collect(),
        selected: video.unwrap_or(0),
        targets: targets.iter().map(|to| (to.key(), label(to))).collect(),
        search,
        page,
        more,
    }))
}

pub async fn run(
    v: &Visit,
    chrome: &Chrome,
    action: Action,
    fields: &[(String, String)],
) -> Response<Body> {
    let Some(job) = NzoId::parse(field(fields, "job")) else {
        return answer(chrome, Ok(View::Changed(None)));
    };
    let result = match action {
        Action::PreviewPack => return answer(chrome, pack::preview(v, job, fields).await),
        Action::ImportPack => return answer(chrome, pack::apply(v, job, fields).await),
        Action::Dismiss => v
            .app
            .store()
            .dismiss_import(job.clone(), field(fields, "check").to_owned())
            .await
            .map(|ok| ok.then(|| "/system/status#health".to_owned())),
        Action::Import => {
            let Ok(video) = field(fields, "video").parse() else {
                return answer(chrome, Ok(View::Changed(Some(job))));
            };
            let request = Request {
                video,
                target: field(fields, "target").to_owned(),
                check: field(fields, "check").to_owned(),
            };
            manual::apply(v.app.clone(), job.clone(), request)
                .await
                .map(|target| target.map(|to| format!("/{}/{}", to.kind().source(), to.id)))
        }
    };
    match result {
        Ok(Some(path)) => reply::redirect(&v.at(&path)),
        Ok(None) => answer(chrome, Ok(View::Changed(Some(job)))),
        Err(error) => answer(chrome, Err(error)),
    }
}
