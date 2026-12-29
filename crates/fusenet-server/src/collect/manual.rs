//! Manual import takes one recorded video from a completed library job.
//! The preview and confirmation build the same path from the catalogue.
//! A committed request bridges the no-replace move and the catalogue write.

#[cfg(target_os = "linux")]
mod copy;

use std::collections::HashSet;
use std::ffi::OsStr;
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use rustix::fs::{AtFlags, statat, unlinkat};
use rustix::io::Errno;
use sha2::{Digest, Sha256};

use super::files::entry::{Entry, identity, same_after_move};
use super::files::{list_open, video_extension};
use super::step::{Reach, Stopped};
use super::{INCOMING, Library, REPLACED};
use crate::app::AppState;
use crate::domain::NzoId;
use crate::store::manual::{Candidate, Request, Source, Target};
use crate::store::{LibraryKind, Store, StoreError};

const MAX_CANDIDATES: usize = 512;

fn incoming(folder: &Path) -> bool {
    folder.is_absolute()
        && folder.parent().and_then(Path::file_name) == Some(OsStr::new(INCOMING))
        && folder.file_name().is_some_and(|name| name != REPLACED)
}

fn candidates(folder: &Path) -> io::Result<Vec<Candidate>> {
    if !incoming(folder) {
        return Ok(Vec::new());
    }
    let mut candidates = Vec::new();
    let directory = super::inventory::directory(folder)?;
    for video in list_open(folder, &directory)?.videos {
        let Ok(path) = video.path.strip_prefix(folder) else {
            continue;
        };
        if path.to_str().is_none() || video.size == 0 {
            continue;
        }
        let Ok(entry) = Entry::at(directory.try_clone()?, path, false) else {
            continue;
        };
        let Ok(meta) = entry.info() else { continue };
        if meta.nlink() == 1 && meta.len() == video.size {
            candidates.push(Candidate {
                path: path.to_owned(),
                size: video.size,
                identity: identity(&meta),
            });
            if candidates.len() == MAX_CANDIDATES {
                break;
            }
        }
    }
    Ok(candidates)
}

/// Capture before the watcher records the failure. The two writes can be
/// repeated after a crash. Only a recorded failure makes an offer visible.
pub(crate) async fn offer(store: &Store, job: &NzoId, folder: &Path) -> Result<(), Stopped> {
    let folder = folder.to_owned();
    match tokio::task::spawn_blocking(move || candidates(&folder)).await {
        Ok(Ok(videos)) if !videos.is_empty() => {
            store
                .offer_videos(job.clone(), videos)
                .await
                .reached("remember videos for manual import")?;
        }
        Ok(Ok(_)) => {}
        Ok(Err(error)) => tracing::warn!(%error, "could not look for unfiled videos"),
        Err(error) => tracing::warn!(%error, "could not list unfiled videos"),
    }
    Ok(())
}

/// A path alone would accept the empty mount point left by a departed disk.
type RootId = (u64, u64);

fn open_root(root: &Path) -> io::Result<(OwnedFd, RootId)> {
    let file = std::fs::File::from(super::inventory::directory(root)?);
    let info = file.metadata()?;
    Ok((file.into(), (info.dev(), info.ino())))
}

#[derive(Clone)]
pub(crate) struct Plan {
    pub from: Source,
    pub to: Target,
    pub request: Request,
    pub path: String,
    pub library: Library,
    root_id: Option<RootId>,
}

fn file_name(app: &AppState, from: &Source, to: &Target, video: &Candidate) -> Option<String> {
    let extension = video_extension(&video.path)?;
    let folder = fusenet::folder_name(&to.folder).filter(|safe| safe == &to.folder)?;
    if folder == INCOMING {
        return None;
    }
    let quality = from.quality.parse().ok()?;
    let snapshot = app.snapshot();
    let downloads = &snapshot.settings.downloads;
    let path = if let Some(ep) = &to.episode {
        use crate::series::import::{custom_stem, season_folder, target_name};
        let code = format!("S{:02}E{:02}", ep.season, ep.number);
        let titles = [ep.title.as_str()];
        let name = match custom_stem(
            downloads.episode_format.as_ref(),
            &folder,
            &titles,
            ep.season,
            &code,
            quality,
        ) {
            Some(stem) => format!("{stem}.{extension}"),
            None => target_name(
                &folder,
                ep.season,
                &[ep.number],
                &titles,
                quality,
                extension,
                1,
            ),
        };
        PathBuf::from(folder)
            .join(season_folder(ep.season))
            .join(name)
    } else {
        use crate::movies::import::{custom_stem, movie_path};
        let stem = custom_stem(
            downloads.movie_format.as_ref(),
            &folder,
            &to.title,
            to.year,
            to.tmdb?,
            quality,
        );
        movie_path(stem.as_deref(), &folder, quality, extension, 1)
    };
    path.to_str().map(str::to_owned)
}

pub(crate) async fn plan(
    app: &AppState,
    from: Source,
    video: usize,
    target: String,
) -> Result<Option<Plan>, StoreError> {
    let Some(candidate) = from.videos.get(video) else {
        return Ok(None);
    };
    if !incoming(&from.storage) {
        return Ok(None);
    }
    let store = app.store();
    let Some(to) = store
        .import_target(from.job.clone(), target.clone())
        .await?
    else {
        return Ok(None);
    };
    let Some(path) = file_name(app, &from, &to, candidate) else {
        return Ok(None);
    };
    let library = match to.kind() {
        LibraryKind::Series => app.series().library(),
        LibraryKind::Movies => app.movies().library(),
    }
    .for_title(store, to.id)
    .await?;
    let root = library.root().to_owned();
    let root_id = tokio::task::spawn_blocking(move || open_root(&root).ok().map(|(_, id)| id))
        .await
        .map_err(io::Error::other)?;
    let bytes = serde_json::to_vec(&(
        from.job.as_str(),
        &from.storage,
        candidate,
        &from.release,
        &from.quality,
        from.revision,
        &to,
        library.root(),
        root_id,
        &path,
    ))
    .map_err(io::Error::other)?;
    let check = Sha256::digest(bytes)
        .iter()
        .map(|n| format!("{n:02x}"))
        .collect();
    Ok(Some(Plan {
        from,
        to,
        path,
        library,
        root_id,
        request: Request {
            video,
            target,
            check,
            copied: None,
        },
    }))
}

impl Plan {
    pub(crate) fn chosen(&self) -> &Candidate {
        &self.from.videos[self.request.video]
    }

    fn source(&self) -> io::Result<Entry<'_>> {
        let folder = super::inventory::directory(&self.from.storage)?;
        Entry::at(folder, &self.chosen().path, false)
    }

    fn destination(&self, make: bool) -> io::Result<Entry<'_>> {
        let (folder, id) = open_root(self.library.root())?;
        if Some(id) != self.root_id {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Entry::at(folder, Path::new(&self.path), make)
    }

    /// No directory creation and no following links on a preview.
    fn check(&self) -> io::Result<bool> {
        let file = self.source()?.info()?;
        if file.nlink() != 1 || identity(&file) != self.chosen().identity {
            return Ok(false);
        }
        let to = match self.destination(false) {
            Ok(to) => to,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(true),
            Err(e) => return Err(e),
        };
        Ok(matches!(
            statat(&to.folder, to.name, AtFlags::SYMLINK_NOFOLLOW),
            Err(Errno::NOENT)
        ))
    }

    pub(crate) async fn available(&self, store: &Store) -> Result<bool, StoreError> {
        if self.root_id.is_none() || !self.library.can_scan(store, self.to.root).await? {
            return Ok(false);
        }
        let check = self.clone();
        Ok(matches!(
            tokio::task::spawn_blocking(move || check.check()).await,
            Ok(Ok(true))
        ))
    }

    fn published(&self, stamp: &str) -> io::Result<bool> {
        let info = self.destination(false)?.info()?;
        Ok(info.nlink() == 1 && same_after_move(stamp, &identity(&info)))
    }

    fn place(&self, resume: bool) -> io::Result<bool> {
        let to = self.destination(true)?;
        if let Some(copy) = &self.request.copied {
            if resume && to.moved_here(copy) {
                to.sync_folder()?;
                return self.published(copy);
            }
            // An unpublished, unnamed copy disappeared with its process.
            return Err(io::ErrorKind::CrossesDevices.into());
        }
        let stamp = &self.chosen().identity;
        if resume && to.moved_here(stamp) {
            // The old name may already have been reused. Only touch it
            // when a link-based publication left two names for our file.
            if to.info()?.nlink() == 2 {
                let from = self.source()?;
                if !from.moved_here(stamp) {
                    return Ok(false);
                }
                unlinkat(&from.folder, from.name, AtFlags::empty())?;
            }
        } else {
            let from = self.source()?;
            if identity(&from.info()?) != *stamp {
                return Ok(false);
            }
            from.publish(&to)?;
            crash_point!("after_manual_move");
        }
        to.sync_folder()?;
        self.published(stamp)
    }
}

pub(crate) async fn apply(
    app: AppState,
    job: NzoId,
    request: Request,
) -> Result<Option<Target>, StoreError> {
    // Keep the turn until the blocking move and the commit are both over,
    // even when the browser has gone away.
    tokio::spawn(async move {
        let store = app.store();
        let Some(original) = store.unfiled_job(job.clone()).await? else {
            return Ok(None);
        };
        if original.pending {
            return Ok(None);
        }
        let _alone = store.filing(original.source.kind).await;
        let Some(current) = store.unfiled_job(job).await? else {
            return Ok(None);
        };
        if current.pending {
            return Ok(None);
        }
        let Some(plan) = plan(&app, current.source, request.video, request.target.clone()).await?
        else {
            return Ok(None);
        };
        if plan.request != request || !plan.available(store).await? {
            return Ok(None);
        }
        if !store
            .claim_import(
                plan.from.clone(),
                plan.to.clone(),
                plan.path.clone(),
                request,
                None,
            )
            .await?
        {
            return Ok(None);
        }
        crash_point!("after_manual_claim");
        commit(&app, plan, false).await
    })
    .await
    .map_err(io::Error::other)?
}

async fn commit(app: &AppState, plan: Plan, resume: bool) -> Result<Option<Target>, StoreError> {
    let store = app.store();
    let check = plan.clone();
    let moved = tokio::task::spawn_blocking(move || check.place(resume))
        .await
        .map_err(io::Error::other)?;
    #[cfg(target_os = "linux")]
    let (plan, moved) = match moved {
        Err(e) if e.kind() == io::ErrorKind::CrossesDevices => {
            let mut plan = plan;
            let result = match copy::run(store, &mut plan).await {
                Ok(result) => Ok(result),
                Err(StoreError::Io(error)) => Err(error),
                Err(other) => return Err(other),
            };
            (plan, result)
        }
        other => (plan, other),
    };
    let job = plan.from.job.clone();
    match moved {
        Ok(true) => {
            plan.library.note(store).await?;
            let now = app.indexers().clock().now();
            if store
                .finish_import(
                    plan.from.clone(),
                    plan.to.clone(),
                    plan.path.clone(),
                    plan.request.clone(),
                    now,
                )
                .await?
            {
                let target = plan.to.clone();
                #[cfg(target_os = "linux")]
                if plan.request.copied.is_some() {
                    copy::cleanup(plan).await;
                }
                return Ok(Some(target));
            }
        }
        Ok(false) => {}
        Err(error) => tracing::warn!(%job, %error,"could not place the selected video"),
    }
    store.cancel_import(job).await?;
    Ok(None)
}

/// The watcher owns the filing turn. Resolve interrupted confirmations
/// before it reads the live grabs and retries any deferred imports.
pub(crate) async fn resume(
    app: &AppState,
    kind: LibraryKind,
) -> Result<HashSet<NzoId>, StoreError> {
    let store = app.store();
    let mut waiting = HashSet::new();
    for (job, request) in store.pending_imports(kind).await? {
        if let Some(offer) = store.unfiled_job(job.clone()).await?
            && let Some(mut plan) =
                plan(app, offer.source, request.video, request.target.clone()).await?
        {
            if plan.root_id.is_none() || !plan.library.can_scan(store, plan.to.root).await? {
                // Its file might already be on the absent disk. Never retry
                // an automatic import over this claim.
                waiting.insert(job);
                continue;
            }
            if plan.request.check == request.check {
                plan.request.copied = request.copied;
                commit(app, plan, true).await?;
                continue;
            }
        }
        store.cancel_import(job).await?;
    }
    Ok(waiting)
}
