//! Read-only folder matching, followed by an explicit, checked import.

use super::Frame;
use crate::collect::scan::{self, Folder, PAGE};
use crate::domain::{AddHow, Monitor};
use crate::http::{
    ctx::field,
    pages::render,
    reply,
    ui::{Chrome, Visit},
};
use crate::movies::AddMovie;
use crate::store::OnDisk;
use askama::Template;
use axum::{
    body::Body,
    http::{Response, StatusCode},
};
use fusenet_tv::{choose::ResolutionFilter, upgrade::Wish};

#[derive(Template)]
#[template(path = "settings_scan.html")]
struct Preview<'a> {
    chrome: &'a Chrome,
    frame: Frame,
    source: &'a str,
    movies: bool,
    stamp: String,
    start: usize,
    total: usize,
    previous: Option<usize>,
    next: Option<usize>,
    rows: Vec<Row>,
    applied: bool,
}
struct Row {
    index: usize,
    folder: Folder,
    hits: Vec<(u32, String)>,
    message: String,
}

fn query(name: &str) -> &str {
    let name = name.split_once(" {").map_or(name, |(title, _)| title);
    if let Some((title, year)) = name.rsplit_once(" (")
        && year
            .strip_suffix(')')
            .is_some_and(|y| y.len() == 4 && y.parse::<u16>().is_ok())
    {
        return title;
    }
    name
}
fn label(name: String, year: Option<u16>) -> String {
    match year {
        Some(y) => format!("{name} ({y})"),
        None => name,
    }
}

async fn matches(v: &Visit, movies: bool, q: &str) -> Result<Vec<(u32, String)>, String> {
    if movies {
        v.app
            .movies()
            .lookup(q)
            .await
            .map(|hits| {
                hits.into_iter()
                    .take(12)
                    .map(|m| (m.id, label(m.title, m.year)))
                    .collect()
            })
            .map_err(|e| e.to_string())
    } else {
        v.app
            .series()
            .lookup(q)
            .await
            .map(|hits| {
                hits.into_iter()
                    .take(12)
                    .map(|h| {
                        let s = h.show;
                        (s.id, label(s.name, s.premiered.map(|d| d.year())))
                    })
                    .collect()
            })
            .map_err(|e| e.to_string())
    }
}

async fn adopt(
    v: &Visit,
    movies: bool,
    row: &Row,
    id: u32,
    fields: &[(String, String)],
) -> Result<(), String> {
    let folder = &row.folder;
    let wish = Wish {
        resolution: ResolutionFilter::Any,
        upgrade: false,
    };
    if movies {
        let idx = field(fields, &format!("video-{}", row.index));
        let n = if idx.is_empty() && folder.videos.len() == 1 {
            0
        } else {
            idx.parse().map_err(|_| "Choose a file")?
        };
        let file = folder.movie(n).ok_or("Choose a file")?;
        v.app
            .movies()
            .adopt(
                id,
                folder.name.clone(),
                Some(file),
                AddMovie {
                    wish,
                    monitored: false,
                },
            )
            .await
            .map_err(|e| e.to_string())?;
    } else {
        let files = folder.episodes();
        let disk = OnDisk {
            folder: folder.name.clone(),
            files,
        };
        v.app
            .series()
            .adopt(
                id,
                disk,
                AddHow {
                    wish,
                    monitor: Monitor::None,
                },
            )
            .await
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub(super) async fn run(
    v: &Visit,
    chrome: &Chrome,
    fields: &[(String, String)],
    apply: bool,
) -> Response<Body> {
    let source = field(fields, "source");
    let movies = match source {
        "series" => false,
        "movies" => true,
        _ => return reply::text(StatusCode::BAD_REQUEST, "Unknown library"),
    };
    let root = if movies {
        v.app.movies().library()
    } else {
        v.app.series().library()
    }
    .root()
    .to_owned();
    let start = field(fields, "start").parse::<usize>().unwrap_or(0);
    let Ok(Ok(scan)) = tokio::task::spawn_blocking(move || scan::page(root, movies, start)).await
    else {
        return reply::text(
            StatusCode::CONFLICT,
            "Library unavailable or scan incomplete",
        );
    };
    if apply && field(fields, "stamp") != scan.stamp {
        return reply::text(StatusCode::CONFLICT, "Library changed. Preview again");
    }
    let mut rows = vec![];
    for (index, folder) in scan.folders.into_iter().enumerate() {
        let mut row = Row {
            index,
            folder,
            hits: Vec::new(),
            message: String::new(),
        };
        if apply {
            if !fields
                .iter()
                .any(|(k, v)| k == "pick" && v == &index.to_string())
            {
                continue;
            }
            let selected = field(fields, &format!("match-{index}")).parse::<u32>();
            row.message = match selected {
                Ok(id) if id > 0 => match adopt(v, movies, &row, id, fields).await {
                    Ok(()) => "Imported".into(),
                    Err(e) => e,
                },
                _ => "Choose a title".into(),
            };
        } else {
            let typed = field(fields, &format!("query-{index}")).trim();
            let q = if typed.is_empty() {
                query(&row.folder.name)
            } else {
                typed
            };
            match matches(v, movies, q).await {
                Ok(hits) => row.hits = hits,
                Err(e) => row.message = e,
            }
        }
        rows.push(row);
    }
    let end = start.saturating_add(PAGE);
    reply::html(
        StatusCode::OK,
        render(&Preview {
            chrome,
            frame: Frame::of(v, "import").await,
            source,
            movies,
            stamp: scan.stamp,
            start,
            total: scan.total,
            previous: (start > 0).then_some(start.saturating_sub(PAGE)),
            next: (end < scan.total).then_some(end),
            rows,
            applied: apply,
        }),
    )
}
