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
use crate::store::{EpisodeFile, OnDisk, rescan::Title};
use askama::Template;
use axum::{
    body::Body,
    http::{Response, StatusCode},
};
use fusenet_tv::release::{Numbering, parse};
use fusenet_tv::{choose::ResolutionFilter, upgrade::Wish};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};

#[derive(Template)]
#[template(path = "settings_scan.html")]
struct Preview<'a> {
    chrome: &'a Chrome,
    frame: Frame,
    source: &'a str,
    focus: Option<String>,
    selected: Option<crate::store::Root>,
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
    known: Option<Title>,
    missing: Vec<String>,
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

type Assignments = HashMap<(u16, u16), EpisodeFile>;

impl Row {
    fn assign(&self, fields: &[(String, String)]) -> Result<Assignments, String> {
        let mut assignments = self.folder.episodes();
        // A recorded match wins over the filename, including a video shared by episodes.
        let mut recorded = HashMap::new();
        if let Some(known) = &self.known {
            for file in &known.files {
                if let (Some(path), Some(key)) = (file.path.as_deref(), file.number) {
                    recorded
                        .entry(std::path::Path::new(path))
                        .or_insert_with(Vec::new)
                        .push(key);
                }
            }
            assignments.retain(|_, video| !recorded.contains_key(video.path.as_path()));
            for video in &self.folder.videos {
                if let Some(keys) = recorded.get(video.path.as_path()) {
                    for key in keys {
                        assignments.insert(*key, video.clone());
                    }
                }
            }
        }
        let mut manual = HashSet::new();
        for (key, raw) in fields {
            let Some(index) = key.strip_prefix(&format!("episode-{}-", self.index)) else {
                continue;
            };
            let raw = raw.trim();
            if raw.is_empty() {
                continue;
            }
            let video = index
                .parse::<usize>()
                .ok()
                .and_then(|n| self.folder.videos.get(n))
                .ok_or("Unknown video")?;
            if raw == "-" && recorded.contains_key(video.path.as_path()) {
                continue;
            }
            assignments.retain(|_, v| v.path != video.path);
            if raw == "-" {
                continue;
            }
            let Some(Numbering::Episodes { season, episodes }) =
                parse(&format!("Title.{raw}")).map(|v| v.numbering)
            else {
                return Err("Use S01E02".into());
            };
            for number in episodes {
                if assignments
                    .get(&(season, number))
                    .is_some_and(|v| recorded.contains_key(v.path.as_path()))
                    || !manual.insert((season, number))
                {
                    return Err("Episode selected twice".into());
                }
                assignments.insert((season, number), video.clone());
            }
        }
        if let Some(known) = &self.known
            && !manual.is_empty()
        {
            let available: HashSet<_> = known.files.iter().filter_map(|file| file.number).collect();
            if !manual.is_subset(&available) {
                return Err("Unknown episode".into());
            }
        }
        Ok(assignments)
    }

    async fn rescan(
        &self,
        v: &Visit,
        known: &Title,
        fields: &[(String, String)],
    ) -> Result<String, String> {
        let forget = field(fields, &format!("forget-{}", self.index)) == "yes";
        let assigned = self.assign(fields)?;
        let mut edits = vec![];
        let by_path: HashMap<_, _> = self
            .folder
            .videos
            .iter()
            .map(|v| (v.path.as_path(), v))
            .collect();
        let choice = field(fields, &format!("video-{}", self.index))
            .parse::<usize>()
            .ok();
        for row in &known.files {
            let current = row
                .path
                .as_deref()
                .and_then(|p| by_path.get(std::path::Path::new(p)).copied());
            let selected = match row.number {
                Some(key) => assigned.get(&key),
                None => current.or_else(|| {
                    choice
                        .or_else(|| (self.folder.videos.len() == 1).then_some(0))
                        .and_then(|i| self.folder.videos.get(i))
                }),
            };
            // Only an explicit remap clears a present episode. Missing files need consent.
            if current.zip(selected).is_some_and(|(old, new)| {
                old.path == new.path && i64::try_from(new.size).ok() == row.size
            }) || (selected.is_none() && (row.path.is_none() || (current.is_none() && !forget)))
            {
                continue;
            }
            edits.push((row.id, selected.cloned()));
        }
        let library = if known.movies {
            v.app.movies().library()
        } else {
            v.app.series().library()
        };
        if !self
            .folder
            .reviewed(known.root_id)
            .unchanged(library.root())
            .await
        {
            return Err("Library changed. Preview again".into());
        }
        let count = v
            .app
            .store()
            .reconcile(self.folder.name.clone(), known.clone(), edits)
            .await
            .map_err(|_| "Could not update library")?
            .ok_or("Library busy or changed")?;
        Ok(format!("Updated · {count}"))
    }
}

async fn adopt(
    v: &Visit,
    movies: bool,
    row: &Row,
    root_id: Option<i64>,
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
                folder.reviewed(root_id),
                id,
                folder.name.clone(),
                Some(file),
                AddMovie {
                    availability: Default::default(),
                    wish,
                    monitored: false,
                },
            )
            .await
            .map_err(|e| e.to_string())?;
    } else {
        let files = row.assign(fields)?;
        let disk = OnDisk {
            folder: folder.name.clone(),
            files,
        };
        v.app
            .series()
            .adopt(
                folder.reviewed(root_id),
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
    let kind = if movies {
        crate::store::LibraryKind::Movies
    } else {
        crate::store::LibraryKind::Series
    };
    let selected = match super::super::media::selected_root(v, fields, kind).await {
        Ok(found) => found,
        Err(response) => return response,
    };
    let root_id = selected.as_ref().map(|root| root.id);
    let root = if movies {
        v.app.movies().library()
    } else {
        v.app.series().library()
    }
    .at(selected.as_ref().map(|r| r.path.as_str()))
    .root()
    .to_owned();
    let focus = fields
        .iter()
        .find(|(name, _)| name == "focus")
        .map(|(_, folder)| folder.clone());
    let start = if focus.is_some() {
        0
    } else {
        field(fields, "start").parse::<usize>().unwrap_or(0)
    };
    let name = focus.clone();
    let Ok(Ok(scan)) =
        tokio::task::spawn_blocking(move || scan::page(root, movies, start, name)).await
    else {
        return reply::text(
            StatusCode::CONFLICT,
            "Library unavailable or scan incomplete",
        );
    };
    let mut digest = Sha256::new();
    digest.update(root_id.unwrap_or(0).to_le_bytes());
    digest.update(scan.stamp.as_bytes());
    let mut titles = vec![];
    for folder in &scan.folders {
        let Ok(known) = v
            .app
            .store()
            .recorded(movies, folder.name.clone(), root_id)
            .await
        else {
            return reply::text(StatusCode::SERVICE_UNAVAILABLE, "Library busy");
        };
        digest.update(format!("{known:?}").as_bytes());
        titles.push(known);
    }
    let stamp: String = digest
        .finalize()
        .iter()
        .map(|n| format!("{n:02x}"))
        .collect();
    if apply && field(fields, "stamp") != stamp {
        return reply::text(StatusCode::CONFLICT, "Library changed. Preview again");
    }
    let mut rows = vec![];
    for (index, (folder, known)) in scan.folders.into_iter().zip(titles).enumerate() {
        let present: HashSet<_> = folder
            .videos
            .iter()
            .filter_map(|f| f.path.to_str())
            .collect();
        let missing = known
            .iter()
            .flat_map(|t| &t.files)
            .filter_map(|f| f.path.as_ref())
            .filter(|p| !present.contains(p.as_str()))
            .cloned()
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        let mut row = Row {
            index,
            folder,
            known,
            missing,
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
            if let Some(known) = &row.known {
                row.message = row.rescan(v, known, fields).await.unwrap_or_else(|e| e);
                rows.push(row);
                continue;
            }
            let selected = field(fields, &format!("match-{index}")).parse::<u32>();
            row.message = match selected {
                Ok(id) if id > 0 => match adopt(v, movies, &row, root_id, id, fields).await {
                    Ok(()) => "Imported".into(),
                    Err(e) => e,
                },
                _ => "Choose a title".into(),
            };
        } else if row.known.is_none() {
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
            focus,
            selected,
            movies,
            stamp,
            start,
            total: scan.total,
            previous: (start > 0).then_some(start.saturating_sub(PAGE)),
            next: (end < scan.total).then_some(end),
            rows,
            applied: apply,
        }),
    )
}
