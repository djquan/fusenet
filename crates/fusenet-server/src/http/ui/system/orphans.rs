//! System, Orphans: the work folders that no job owns.
//!
//! ```text
//!   GET  /system/orphans                     ──► Dispatcher::orphans ──► the list, each folder measured
//!   POST /system/orphans/{id}/delete         ──► Dispatcher::discard_orphans([id]) ──► the list again
//!   POST /system/orphans/delete-all          ──► Dispatcher::discard_all_orphans   ──► the list again
//! ```
//!
//! The dispatcher decides what an orphan is, in the one task that submits jobs, so that no job
//! can begin on a folder between the page and the delete. A button names a folder by its id and
//! can delete only an orphan: an id that a job owns, or that is gone, is refused and said so.
//! The name of a folder is read from the NZB it holds, which is hostile text like any other.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use askama::Template;
use axum::body::Body;
use axum::http::{Response, StatusCode};
use fusenet::JobId;

use crate::dispatch::Discarded;
use crate::http::date;
use crate::http::pages::render;
use crate::http::reply;
use crate::http::ui::notice::{Kind, with_notice};
use crate::http::ui::pages::SYSTEM;
use crate::http::ui::settings::{Tab, tabs};
use crate::http::ui::{Chrome, Visit, fmt};

/// How many folders the page lists. Delete all deletes every one there is.
pub(super) const SHOWN: usize = 200;
/// The most entries of one folder that are counted for its size: a folder of a job holds a few
/// hundred.
const MAX_ENTRIES: usize = 50_000;
/// The largest NZB that is read for the name of its folder.
const NAME_FROM_NZB: u64 = 4 << 20;
/// The longest name the page prints.
const NAME_LEN: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Delete(JobId),
    DeleteAll,
}

/// The action the rest of a path after `/system/orphans/` names, if it names one.
pub fn parse(rest: &str) -> Option<Action> {
    match rest.split('/').collect::<Vec<_>>().as_slice() {
        ["delete-all"] => Some(Action::DeleteAll),
        [id, "delete"] => JobId::from_hex(id).map(Action::Delete),
        _ => None,
    }
}

/// A moment, as the page writes it: the script turns it into the visitor's local time.
#[derive(Debug, Clone)]
pub struct Stamp {
    pub secs: i64,
    pub iso: String,
}

#[derive(Debug, Clone)]
pub struct Row {
    id: JobId,
    pub name: String,
    pub path: String,
    pub size: String,
    pub written: Option<Stamp>,
    pub delete: String,
    pub confirm: String,
}

impl Row {
    /// The folder, which may break after each `/`.
    pub fn path_breaks(&self) -> fmt::PathBreaks<'_> {
        fmt::path_breaks(&self.path)
    }
}

#[derive(Debug, Clone)]
pub struct List {
    /// Whether the downloader runs: with none, nothing can be said to be left over.
    pub engine: bool,
    pub rows: Vec<Row>,
    /// How many orphans there are, which may be more than the rows.
    pub total: usize,
    pub servers: String,
    pub delete_all: String,
    pub delete_all_confirm: String,
}

/// What the page knows of one folder before it is a [`Row`].
struct Described {
    id: JobId,
    name: String,
    path: PathBuf,
    bytes: u64,
    newest: Option<i64>,
}

fn describe(work: &Path, id: JobId) -> Described {
    let path = work.join(id.to_string());
    let (bytes, newest) = measure(&path);
    let name = name_of(&path.join("job.nzb")).unwrap_or_else(|| "Unknown job".to_owned());
    Described {
        id,
        name,
        path,
        bytes,
        newest,
    }
}

/// What the folder takes on the disk, and when something in it was last written. Links are
/// counted as links and never followed, and at most [`MAX_ENTRIES`] entries are looked at.
fn measure(root: &Path) -> (u64, Option<i64>) {
    let mut bytes = 0u64;
    let mut newest: Option<i64> = None;
    let mut seen = 0usize;
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            seen += 1;
            if seen > MAX_ENTRIES {
                return (bytes, newest);
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            let written = meta
                .modified()
                .ok()
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .and_then(|since| i64::try_from(since.as_secs()).ok());
            newest = newest.max(written);
            if meta.is_dir() {
                pending.push(entry.path());
            } else if meta.is_file() {
                bytes += meta.blocks() * 512;
            }
        }
    }
    (bytes, newest)
}

/// The title of the NZB in a folder, else the name of its first file.
fn name_of(nzb: &Path) -> Option<String> {
    let meta = fs::symlink_metadata(nzb).ok()?;
    if !meta.is_file() || meta.len() > NAME_FROM_NZB {
        return None;
    }
    let parsed = fusenet::nzb::parse(&fs::read(nzb).ok()?).ok()?;
    let name = parsed
        .meta
        .title
        .filter(|title| !title.trim().is_empty())
        .or_else(|| parsed.files.iter().find_map(|file| file.name_guess.clone()))?;
    Some(name.trim().chars().take(NAME_LEN).collect())
}

fn stamp(secs: i64) -> Stamp {
    Stamp {
        secs,
        iso: date::iso8601(secs),
    }
}

async fn describe_all(work: &Path, ids: Vec<JobId>) -> Vec<Described> {
    let work = work.to_path_buf();
    tokio::task::spawn_blocking(move || ids.into_iter().map(|id| describe(&work, id)).collect())
        .await
        .unwrap_or_else(|error| {
            tracing::warn!(%error, "the leftover folders could not be measured");
            Vec::new()
        })
}

fn row(visit: &Visit, found: Described) -> Row {
    let path = found.path.display().to_string();
    Row {
        id: found.id,
        confirm: format!(
            "Delete {}? Its folder {path} and the {} in it are deleted.",
            found.name,
            fmt::bytes(found.bytes)
        ),
        delete: visit.at(&format!("/system/orphans/{}/delete", found.id)),
        size: fmt::bytes(found.bytes),
        written: found.newest.map(stamp),
        name: found.name,
        path,
    }
}

async fn list(visit: &Visit) -> List {
    let engine = visit.app.live().engine().get().is_some();
    let ids = match visit.app.dispatcher().orphans().await {
        Ok(ids) => ids,
        Err(error) => {
            tracing::warn!(%error, "the leftover folders could not be listed");
            Vec::new()
        }
    };
    let total = ids.len();
    let shown: Vec<JobId> = ids.into_iter().take(SHOWN).collect();
    let described = describe_all(&visit.snap.dirs.work, shown).await;
    let size: u64 = described.iter().map(|found| found.bytes).sum();
    let rows = described
        .into_iter()
        .map(|found| row(visit, found))
        .collect();
    let delete_all_confirm = if total > SHOWN {
        format!("Delete all {total} leftover folders? Everything in them is deleted.")
    } else {
        format!(
            "Delete all {total} leftover folders? The {} in them is deleted.",
            fmt::bytes(size)
        )
    };
    List {
        engine,
        rows,
        total,
        servers: visit.at("/settings/servers"),
        delete_all: visit.at("/system/orphans/delete-all"),
        delete_all_confirm,
    }
}

#[derive(Template)]
#[template(path = "system_orphans.html")]
struct Page<'a> {
    chrome: &'a Chrome,
    tabs: Vec<Tab>,
    list: List,
}

#[derive(Template)]
#[template(
    source = r#"{% import "system_orphans_list.html" as o %}{% call o::list(list, csrf) %}{% endcall %}"#,
    ext = "html"
)]
struct Piece<'a> {
    list: List,
    csrf: &'a str,
}

pub async fn page(visit: &Visit, chrome: &Chrome) -> Response<Body> {
    reply::html(
        StatusCode::OK,
        render(&Page {
            chrome,
            tabs: tabs(&visit.base, "system", &SYSTEM, "orphans"),
            list: list(visit).await,
        }),
    )
}

pub async fn run(visit: &Visit, chrome: &Chrome, action: Action) -> Response<Body> {
    let dispatcher = visit.app.dispatcher();
    let (done, named) = match action {
        Action::Delete(id) => {
            let named = describe_all(&visit.snap.dirs.work, vec![id]).await;
            (
                dispatcher.discard_orphans(vec![id]).await,
                named.into_iter().next().map(|found| found.name),
            )
        }
        Action::DeleteAll => (dispatcher.discard_all_orphans().await, None),
    };
    let done = match done {
        Ok(done) => done,
        Err(error) => {
            tracing::warn!(%error, "leftover folders could not be deleted");
            return reply::message(
                StatusCode::INTERNAL_SERVER_ERROR,
                "fusenet could not reach the downloader. Try again.",
            );
        }
    };
    tracing::info!(
        gone = done.gone.len(),
        kept = done.kept.len(),
        refused = done.refused.len(),
        "leftover folders were deleted from the System page"
    );
    if !visit.htmx {
        return reply::redirect(&visit.at("/system/orphans"));
    }
    let (kind, text) = words(&done, named.as_deref());
    let piece = Piece {
        list: list(visit).await,
        csrf: &chrome.csrf,
    };
    with_notice(reply::html(StatusCode::OK, render(&piece)), kind, &text)
}

/// What a delete did, in the words of a notice: a folder deleted is teal, and anything that was
/// kept or refused is red.
fn words(done: &Discarded, named: Option<&str>) -> (Kind, String) {
    let gone = done.gone.len();
    let folders = |n: usize| {
        if n == 1 {
            "1 folder".to_owned()
        } else {
            format!("{n} folders")
        }
    };
    if !done.refused.is_empty() {
        return (
            Kind::Error,
            format!(
                "The downloader could not delete {}. The log says why.",
                folders(done.refused.len())
            ),
        );
    }
    if !done.kept.is_empty() {
        return (
            Kind::Error,
            "That folder belongs to a job now or is already gone, so nothing was deleted."
                .to_owned(),
        );
    }
    match (gone, named) {
        (0, _) => (Kind::Ok, "There was nothing to delete.".to_owned()),
        (1, Some(name)) => (Kind::Ok, format!("Deleted {name}.")),
        (n, _) => (Kind::Ok, format!("Deleted {}.", folders(n))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(byte: u8) -> JobId {
        JobId::from_nzb_bytes(&[byte])
    }

    #[test]
    fn each_button_names_one_action_and_a_folder_by_its_id() {
        let one = id(1);
        assert_eq!(parse("delete-all"), Some(Action::DeleteAll));
        assert_eq!(parse(&format!("{one}/delete")), Some(Action::Delete(one)));
        for rest in [
            "",
            "delete",
            "delete-all/x",
            "not-an-id/delete",
            "../../etc/delete",
            &format!("{one}"),
            &format!("{one}/delete/x"),
            &format!("{}/delete", one.to_string().to_uppercase()),
        ] {
            assert_eq!(parse(rest), None, "{rest}");
        }
    }

    #[test]
    fn what_a_delete_did_is_said_in_one_sentence() {
        let (a, b) = (id(1), id(2));
        let gone = |ids: &[JobId]| Discarded {
            gone: ids.to_vec(),
            ..Discarded::default()
        };
        assert_eq!(
            words(&gone(&[a]), Some("Show.S01")),
            (Kind::Ok, "Deleted Show.S01.".to_owned())
        );
        assert_eq!(
            words(&gone(&[a, b]), None),
            (Kind::Ok, "Deleted 2 folders.".to_owned())
        );
        assert_eq!(words(&gone(&[a]), None).1, "Deleted 1 folder.");
        assert_eq!(words(&gone(&[]), None).1, "There was nothing to delete.");
        let kept = Discarded {
            kept: vec![a],
            ..Discarded::default()
        };
        assert_eq!(words(&kept, Some("x")).0, Kind::Error);
        let refused = Discarded {
            gone: vec![a],
            refused: vec![b],
            ..Discarded::default()
        };
        assert_eq!(
            words(&refused, None),
            (
                Kind::Error,
                "The downloader could not delete 1 folder. The log says why.".to_owned()
            )
        );
    }

    #[test]
    fn a_folder_with_no_nzb_is_an_unknown_job() {
        let work =
            std::env::temp_dir().join(format!("fusenet-orphans-name-{}", std::process::id()));
        let one = id(7);
        fs::create_dir_all(work.join(one.to_string())).unwrap();
        assert_eq!(describe(&work, one).name, "Unknown job");
        fs::remove_dir_all(&work).unwrap();
    }

    #[test]
    fn a_folder_is_measured_by_what_it_takes_and_a_link_is_not_followed() {
        let root = std::env::temp_dir().join(format!("fusenet-orphans-{}", std::process::id()));
        let inner = root.join("partial");
        fs::create_dir_all(&inner).unwrap();
        fs::write(root.join("job.nzb"), vec![1u8; 10_000]).unwrap();
        fs::write(inner.join("a"), vec![2u8; 20_000]).unwrap();
        std::os::unix::fs::symlink("/", root.join("link")).unwrap();
        let (bytes, newest) = measure(&root);
        assert!((30_000..60_000).contains(&bytes), "{bytes}");
        assert!(newest.is_some());
        assert_eq!(measure(&root.join("nothing")), (0, None));
        fs::remove_dir_all(&root).unwrap();
    }
}
