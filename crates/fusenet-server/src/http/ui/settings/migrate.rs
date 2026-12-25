//! Bring over selected titles without changing the source installation.
use super::Frame;
use crate::apps::catalogue::Entry;
use crate::collect::scan::{self, Folder, PAGE};
use crate::domain::{AddHow, Monitor};
use crate::http::{
    ctx::field,
    pages::render,
    reply,
    ui::{Chrome, Visit},
};
use crate::movies::AddMovie;
use crate::series::Found;
use crate::store::{LibraryKind, OnDisk, Root};
use askama::Template;
use axum::{
    body::Body,
    http::{Response, StatusCode},
};
use fusenet_config::AppKind;
use sha2::{Digest, Sha256};

#[derive(Template)]
#[template(path = "settings_migrate.html")]
struct Preview<'a> {
    chrome: &'a Chrome,
    frame: Frame,
    name: &'a str,
    selected: Option<Root>,
    rows: Vec<Row>,
    skipped: usize,
    total: usize,
    start: usize,
    next: Option<usize>,
    previous: Option<usize>,
    stamp: String,
    applied: bool,
}
struct Row {
    index: usize,
    entry: Entry,
    videos: usize,
    message: String,
}

pub(super) fn library(kind: AppKind) -> Option<LibraryKind> {
    match kind {
        AppKind::Sonarr => Some(LibraryKind::Series),
        AppKind::Radarr => Some(LibraryKind::Movies),
        AppKind::Lidarr => None,
    }
}

async fn take(
    v: &Visit,
    movies: bool,
    entry: &Entry,
    folder: Folder,
    root_id: Option<i64>,
    monitor: bool,
) -> Result<(), String> {
    let review = folder.reviewed(root_id);
    let monitored = monitor && entry.monitored;
    let wish = entry.wish.clone();
    if movies {
        let file = folder.movie(0);
        let how = AddMovie {
            wish,
            monitored,
            availability: entry.availability,
        };
        v.app
            .movies()
            .adopt(review, entry.id, folder.name, file, how)
            .await
            .map_err(|e| e.to_string())?;
    } else {
        let found = v
            .app
            .series()
            .by_tvdb(entry.id)
            .await
            .map_err(|e| e.to_string())?;
        let Found::Unwatched(show) = found else {
            return Err("Already watched".into());
        };
        let files = folder.episodes();
        if monitored
            && !entry
                .seasons
                .seasons
                .iter()
                .all(|s| show.episodes.iter().any(|e| e.season == *s))
        {
            return Err("Season numbers differ".into());
        }
        let recognised = show
            .episodes
            .iter()
            .filter(|ep| {
                ep.number
                    .is_some_and(|n| files.contains_key(&(ep.season, n)))
            })
            .count();
        if (recognised as u64) < entry.expected_files {
            return Err("Check episode numbers".into());
        }
        let disk = OnDisk {
            folder: folder.name,
            files,
        };
        let monitor = if monitored {
            Monitor::Seasons(entry.seasons.clone())
        } else {
            Monitor::None
        };
        v.app
            .series()
            .adopt_show(review, *show, disk, AddHow { wish, monitor })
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
    let name = field(fields, "app");
    let Some((app, kind)) = v
        .snap
        .settings
        .apps
        .iter()
        .find(|app| app.name == name)
        .and_then(|app| Some((app, library(app.kind)?)))
    else {
        return reply::text(StatusCode::BAD_REQUEST, "Unknown app");
    };
    let movies = kind == LibraryKind::Movies;
    let selected = match super::super::media::selected_root(v, fields, kind).await {
        Ok(found) => found,
        Err(response) => return response,
    };
    let root_id = selected.as_ref().map(|root| root.id);
    let Ok((entries, skipped)) = v.app.apps().catalogue(&v.snap, app).await else {
        return reply::text(
            StatusCode::BAD_GATEWAY,
            "Could not read the library and quality profiles",
        );
    };
    let start = field(fields, "start").parse().unwrap_or(0usize);
    let root = if movies {
        v.app.movies().library()
    } else {
        v.app.series().library()
    }
    .at(selected.as_ref().map(|root| root.path.as_str()))
    .root()
    .to_owned();
    let names = entries.iter().map(|e| e.folder.clone()).collect();
    let Ok(Ok(scan)) =
        tokio::task::spawn_blocking(move || scan::selected(root, movies, names, start)).await
    else {
        return reply::text(StatusCode::CONFLICT, "Check library folders");
    };
    let mut hash = Sha256::new();
    hash.update(root_id.unwrap_or(0).to_le_bytes());
    hash.update(scan.stamp.as_bytes());
    hash.update(name.as_bytes());
    let page: Vec<_> = entries.into_iter().skip(start).take(PAGE).collect();
    hash.update(format!("{page:?}").as_bytes());
    let stamp: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if apply && field(fields, "stamp") != stamp {
        return reply::text(StatusCode::CONFLICT, "Library changed. Preview again");
    }
    let mut rows = vec![];
    for (index, (entry, folder)) in page.into_iter().zip(scan.folders).enumerate() {
        let videos = folder.videos.len();
        // Sonarr counts episodes in a multi-episode file separately. Count identified
        // episodes here and check them against the fresh series details before adoption.
        let local = if movies {
            videos
        } else {
            folder.episodes().len()
        };
        let message = if (local as u64) < entry.expected_files {
            "Files missing".into()
        } else if movies && videos > 1 {
            "Choose a file in Preview movies".into()
        } else if apply {
            if !fields
                .iter()
                .any(|(k, v)| k == "pick" && v == &index.to_string())
            {
                continue;
            }
            match take(
                v,
                movies,
                &entry,
                folder,
                root_id,
                field(fields, "monitor") == "yes",
            )
            .await
            {
                Ok(()) => "Imported".into(),
                Err(e) => e,
            }
        } else {
            String::new()
        };
        rows.push(Row {
            index,
            entry,
            videos,
            message,
        });
    }
    let end = start.saturating_add(PAGE);
    reply::html(
        StatusCode::OK,
        render(&Preview {
            chrome,
            frame: Frame::of(v, "import").await,
            name,
            selected,
            rows,
            skipped,
            total: scan.total,
            start,
            next: (end < scan.total).then_some(end),
            previous: (start > 0).then_some(start.saturating_sub(PAGE)),
            stamp,
            applied: apply,
        }),
    )
}
