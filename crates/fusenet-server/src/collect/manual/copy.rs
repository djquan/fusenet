//! Across disks, a partial copy must never have a name. Keep the original
//! until both the published copy and the catalogue entry are durable.

use std::io;

use crate::collect::files::entry::{publish_copy, stage};
use rustix::fs::{AtFlags, unlinkat};

use super::{Plan, Store, StoreError, identity};

pub(super) async fn run(store: &Store, plan: &mut Plan) -> Result<bool, StoreError> {
    let before = plan.clone();
    let (file, stamp) = tokio::task::spawn_blocking(move || -> io::Result<_> {
        if !before.check()? {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let video = before.chosen();
        let file = stage(
            &before.source()?,
            &before.destination(false)?,
            &video.identity,
            video.size,
        )?;
        let stamp = identity(&file.metadata()?);
        Ok((file, stamp))
    })
    .await
    .map_err(io::Error::other)??;
    let previous = plan.claim.clone();
    plan.claim.copied = Some(stamp.clone());
    if !plan.library.can_scan(store, plan.to.root).await?
        || !store
            .claim_import(
                plan.from.clone(),
                plan.to.clone(),
                plan.claim.clone(),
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
        publish_copy(&file, &to)?;
        crash_point!("after_manual_move");
        to.sync_folder()?;
        checked.published(&stamp)
    })
    .await
    .map_err(io::Error::other)??;
    Ok(moved)
}

pub(super) async fn cleanup(plan: Plan) {
    let job = plan.from.job.clone();
    let result = tokio::task::spawn_blocking(move || -> io::Result<()> {
        let Some(stamp) = &plan.claim.copied else {
            return Ok(());
        };
        let from = plan.source()?;
        if plan.published(stamp)? && identity(&from.info()?) == plan.chosen().identity {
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
