//! Storage only measures. The Orphans page and the dispatcher own every deletion.

mod forecast;

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use askama::Template;
use axum::{
    body::Body,
    http::{Response, StatusCode},
};
use fusenet::JobId;
use rustix::fs::{Dev, FileType, Stat};
use tokio::sync::{Semaphore, SemaphorePermit};

use super::{Chrome, SYSTEM, Tab, Visit, fmt, library, orphans, render, reply, tabs};
use crate::collect::inventory;
use crate::store::StoreError;

static READERS: Semaphore = Semaphore::const_new(2);
type Slot = Arc<SemaphorePermit<'static>>;

fn inspect<T: Send + 'static>(
    permit: &Slot,
    read: impl FnOnce() -> T + Send + 'static,
) -> tokio::task::JoinHandle<T> {
    // Disconnecting drops the page future, but a blocking read can still be on the disk.
    let permit = Arc::clone(permit);
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        read()
    })
}

#[derive(Default)]
struct Sizes {
    left: usize,
    seen: HashSet<(Dev, u64)>,
}

impl Sizes {
    fn new() -> Self {
        Self {
            left: inventory::ENTRIES,
            ..Self::default()
        }
    }

    fn measure(
        &mut self,
        path: &Path,
        include: impl Fn(&Path, &Stat) -> bool,
    ) -> std::io::Result<(u64, bool)> {
        let mut bytes = 0u64;
        let complete = inventory::walk(path, &mut self.left, |relative, info| {
            if !include(relative, info) {
                return false;
            }
            if FileType::from_raw_mode(info.st_mode) == FileType::RegularFile
                && self.seen.insert((info.st_dev, info.st_ino))
            {
                let blocks = u64::try_from(info.st_blocks).unwrap_or_default();
                bytes = bytes.saturating_add(blocks.saturating_mul(512));
            }
            true
        })?;
        Ok((bytes, complete))
    }
}

struct Cleanup {
    folders: usize,
    bytes: u64,
    partial: bool,
}

async fn leftovers(v: &Visit, permit: &Slot) -> Option<Cleanup> {
    v.app.live().engine().get()?;
    let ids = v.app.dispatcher().orphans().await.ok()?;
    let mut folders = ids.len();
    let work = v.snap.dirs.work.clone();
    let measured = inspect(permit, move || {
        let mut sizes = Sizes::new();
        ids.into_iter()
            .take(orphans::SHOWN)
            .map(|id| {
                let path = work.join(id.to_string());
                let result = sizes.measure(&path, |_, info| {
                    FileType::from_raw_mode(info.st_mode) == FileType::Directory
                        || info.st_nlink == 1
                });
                (id, result)
            })
            .collect::<Vec<_>>()
    })
    .await
    .ok()?;
    let checked: Vec<JobId> = measured.iter().map(|(id, _)| *id).collect();
    let held = v.app.store().held_contents(checked).await.ok()?;
    let mut partial = measured.len() < folders;
    let mut bytes = 0u64;
    for (id, result) in measured {
        if held.contains(&id) {
            folders -= 1;
        } else if let Ok((amount, true)) = result {
            bytes = bytes.saturating_add(amount);
        } else {
            partial = true;
        }
    }
    Some(Cleanup {
        folders,
        bytes,
        partial,
    })
}

struct Folder {
    label: String,
    path: PathBuf,
    library: Option<String>,
    available: bool,
    bytes: Option<u64>,
    partial: bool,
}

async fn folders(v: &Visit) -> Result<Vec<Folder>, StoreError> {
    let data = &v.app.startup().data_dir;
    let mut roots = BTreeMap::new();
    let mut add = |path: &Path, label: &str, link: Option<String>, available: bool| {
        let folder = roots.entry(path.to_owned()).or_insert_with(|| Folder {
            label: String::new(),
            path: path.to_owned(),
            library: None,
            available: true,
            bytes: None,
            partial: false,
        });
        if !folder.label.is_empty() {
            folder.label.push_str(" · ");
        }
        folder.label.push_str(label);
        folder.available &= available;
        if let Some(link) = link {
            // A shared category opens the library chooser instead of favouring one kind.
            folder.library = Some(if folder.library.is_some() {
                String::new()
            } else {
                link
            });
        }
    };
    add(data, "Data folder", None, true);
    add(&data.join("backups"), "Backups", None, true);
    add(&v.snap.dirs.work, "Downloads in progress", None, true);
    add(&v.snap.dirs.complete, "Finished downloads", None, true);
    for root in library::locations(v).await? {
        let available = root.library.can_scan(v.app.store(), root.id).await?;
        add(
            root.library.root(),
            root.label(),
            Some(root.query()),
            available,
        );
    }
    Ok(roots.into_values().collect())
}

fn measure(mut folders: Vec<Folder>) -> Vec<Folder> {
    let mut sizes = Sizes::new();
    let separate: HashSet<_> = folders.iter().map(|f| f.path.clone()).collect();
    for folder in folders.iter_mut().filter(|f| f.available) {
        let path = &folder.path;
        let result = sizes.measure(path, |relative, info| {
            FileType::from_raw_mode(info.st_mode) != FileType::Directory
                || !separate.contains(&path.join(relative))
        });
        if let Ok((bytes, complete)) = result {
            folder.bytes = Some(bytes);
            folder.partial = !complete;
        }
    }
    folders
}

#[derive(Template)]
#[template(path = "system_storage.html")]
struct Page<'a> {
    chrome: &'a Chrome,
    tabs: Vec<Tab>,
    forecast: forecast::Projection,
    cleanup: Option<Cleanup>,
    folders: Option<Vec<Folder>>,
}

pub async fn page(v: &Visit, chrome: &Chrome) -> Response<Body> {
    let busy = || reply::text(StatusCode::SERVICE_UNAVAILABLE, "Storage unavailable");
    let Ok(permit) = READERS.acquire().await else {
        return busy();
    };
    let permit = Arc::new(permit);
    let (queue, cleanup) = tokio::join!(forecast::queue(v), leftovers(v, &permit));
    let Ok(queue) = queue else { return busy() };
    let work = v.snap.dirs.work.clone();
    let complete = v.snap.dirs.complete.clone();
    let roots = if v.params.get("folders") == Some("1") {
        let Ok(roots) = folders(v).await else {
            return busy();
        };
        Some(roots)
    } else {
        None
    };
    let Ok((forecast, folders)) = inspect(&permit, move || {
        (
            forecast::project(queue, &work, &complete),
            roots.map(measure),
        )
    })
    .await
    else {
        return busy();
    };
    reply::html(
        StatusCode::OK,
        render(&Page {
            chrome,
            tabs: tabs(&v.base, "system", &SYSTEM, "storage"),
            forecast,
            cleanup,
            folders,
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[tokio::test]
    async fn a_worker_still_counts_towards_the_limit_after_a_disconnect() {
        static SLOT: Semaphore = Semaphore::const_new(1);
        let permit = Arc::new(SLOT.acquire().await.unwrap());
        let (release, held) = mpsc::channel();
        let worker = inspect(&permit, move || held.recv());
        drop(permit);
        let available = SLOT.available_permits();
        release.send(()).unwrap();
        worker.await.unwrap().unwrap();
        assert_eq!(available, 0);
        assert_eq!(SLOT.available_permits(), 1);
    }
}
