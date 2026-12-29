//! Across disks, a partial copy must never have a name. Keep the original
//! until both the published copy and the catalogue entry are durable.

use std::fs::File;
use std::io::{self, Read};
use std::os::fd::AsRawFd;

use rustix::fs::{AtFlags, CWD, Mode, OFlags, fstatvfs, linkat, openat, unlinkat};

use super::{Plan, Store, StoreError, identity};

/// A filesystem without unnamed writable files cannot safely do this handoff.
fn stage(plan: &Plan) -> io::Result<File> {
    if !plan.check()? {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let video = plan.chosen();
    let mut source = plan.source()?.file()?;
    if identity(&source.metadata()?) != video.identity {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let to = plan.destination(false)?;
    let space = fstatvfs(&to.folder)?;
    if space.f_bavail.saturating_mul(space.f_frsize) < video.size {
        return Err(io::ErrorKind::StorageFull.into());
    }
    let mut file = File::from(openat(
        &to.folder,
        ".",
        OFlags::TMPFILE | OFlags::WRONLY | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o666),
    )?);
    let count = io::copy(
        &mut source.by_ref().take(video.size.saturating_add(1)),
        &mut file,
    )?;
    if count != video.size || identity(&source.metadata()?) != video.identity {
        return Err(io::ErrorKind::InvalidData.into());
    }
    file.sync_all()?;
    Ok(file)
}

pub(super) async fn run(store: &Store, plan: &mut Plan) -> Result<bool, StoreError> {
    let before = plan.clone();
    let (file, stamp) = tokio::task::spawn_blocking(move || -> io::Result<_> {
        let file = stage(&before)?;
        let stamp = identity(&file.metadata()?);
        Ok((file, stamp))
    })
    .await
    .map_err(io::Error::other)??;
    let previous = plan.request.clone();
    plan.request.copied = Some(stamp.clone());
    if !plan.library.can_scan(store, plan.to.root).await?
        || !store
            .claim_import(
                plan.from.clone(),
                plan.to.clone(),
                plan.path.clone(),
                plan.request.clone(),
                Some(previous),
            )
            .await?
    {
        return Ok(false);
    }
    crash_point!("after_manual_copy");
    let checked = plan.clone();
    let moved = tokio::task::spawn_blocking(move || -> io::Result<bool> {
        if !checked.check()? {
            return Ok(false);
        }
        let to = checked.destination(false)?;
        // Only follow our own held descriptor. linkat refuses an existing name.
        let name = format!("/proc/self/fd/{}", file.as_raw_fd());
        linkat(CWD, name, &to.folder, to.name, AtFlags::SYMLINK_FOLLOW)?;
        crash_point!("after_manual_move");
        to.sync_folder()?;
        Ok(checked.destination(false)?.moved_here(&stamp))
    })
    .await
    .map_err(io::Error::other)??;
    Ok(moved)
}

pub(super) async fn cleanup(plan: Plan) {
    let job = plan.from.job.clone();
    let result = tokio::task::spawn_blocking(move || -> io::Result<()> {
        let Some(stamp) = &plan.request.copied else {
            return Ok(());
        };
        let from = plan.source()?;
        if plan.destination(false)?.moved_here(stamp)
            && identity(&from.info()?) == plan.chosen().identity
        {
            unlinkat(&from.folder, from.name, AtFlags::empty())?;
            from.sync_folder()?;
        }
        Ok(())
    })
    .await;
    if !matches!(result, Ok(Ok(()))) {
        tracing::warn!(%job, "could not remove the original after a manual import");
    }
}
