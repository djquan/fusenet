//! The modes of `sab::surface`: what each does through the dispatcher, the store and the engine,
//! and the answer of SABnzbd 4.5.4.

use fusenet::JobId;

use super::api::{Call, dispatch_failed};
use super::sab::act;
use super::sab::{SabAnswer, SabError, Surface};
use crate::add::AddError;
use crate::dispatch::{self, DispatchError};

/// How many work directories one command of the dispatcher discards, so that discarding a great
/// many is never one long hold of its task.
const CHUNK: usize = 25;

/// Does what `surface` says and answers it.
pub(super) async fn run(call: &Call<'_>, surface: Surface) -> SabAnswer {
    let done = match surface {
        Surface::HistoryBulk(bulk) => history_bulk(call, &bulk).await,
        Surface::DeleteOrphan(name) => delete_orphan(call, &name).await,
        Surface::DeleteAllOrphans => delete_all_orphans(call).await,
        Surface::AddOrphan(name) => add_orphan(call, &name).await,
        Surface::AddAllOrphans => add_all_orphans(call).await,
    };
    done.unwrap_or_else(|error| dispatch_failed(&error))
}

async fn history_bulk(
    call: &Call<'_>,
    bulk: &dispatch::HistoryBulk,
) -> Result<SabAnswer, DispatchError> {
    let taken =
        dispatch::delete_history_bulk(call.app.store(), call.app.dispatcher(), bulk).await?;
    tracing::debug!(taken, "a bulk history delete");
    Ok(act::done())
}

/// An orphan is named by the id of its work directory, which is 64 hexadecimal digits and never
/// a path: a name that is not one names no directory.
fn orphan_named(name: &str) -> Option<JobId> {
    JobId::from_hex(name)
}

/// `status` `delete_orphan`: the directory is discarded when the name is an orphan's. 4.5.4 says
/// `true` for any name, after removing what the path of that name was, and this does the same:
/// the answer says the orphan is not there, which a name that is none is not either.
async fn delete_orphan(call: &Call<'_>, name: &str) -> Result<SabAnswer, DispatchError> {
    if let Some(id) = orphan_named(name) {
        call.app.dispatcher().discard_orphans(vec![id]).await?;
    }
    Ok(act::done())
}

async fn delete_all_orphans(call: &Call<'_>) -> Result<SabAnswer, DispatchError> {
    let dispatcher = call.app.dispatcher();
    for chunk in dispatcher.orphans().await?.chunks(CHUNK) {
        dispatcher.discard_orphans(chunk.to_vec()).await?;
    }
    Ok(act::done())
}

/// Makes the orphan `id` a job again, from the NZB in its directory. Says whether it did: the
/// name is no orphan, or its directory holds no NZB that is the one it is named for, or the job
/// could not be added.
async fn readd(call: &Call<'_>, id: JobId) -> Result<bool, DispatchError> {
    let Some(path) = call.app.dispatcher().orphan_nzb(id).await? else {
        return Ok(false);
    };
    match call.app.adder().stored(call.snap, &path, id).await {
        Ok(job) => {
            tracing::info!(job = %job, "an orphaned work directory is a job again");
            Ok(true)
        }
        Err(AddError::Store(error)) => Err(error.into()),
        Err(error) => {
            tracing::warn!(%error, job = %id, "an orphaned work directory could not be made a job");
            Ok(false)
        }
    }
}

/// `status` `add_orphan`. 4.5.4 answers `true` for any value; this says `item does not exist`
/// for a name that is no orphan, or an orphan with no NZB to make a job of, because it did
/// nothing and a job was what was asked.
async fn add_orphan(call: &Call<'_>, name: &str) -> Result<SabAnswer, DispatchError> {
    let added = match orphan_named(name) {
        Some(id) => readd(call, id).await?,
        None => false,
    };
    Ok(if added {
        act::done()
    } else {
        SabAnswer::error(SabError::NoItem)
    })
}

/// `status` `add_all_orphan`: every orphan that has an NZB is a job again, and one that cannot
/// be is passed over.
async fn add_all_orphans(call: &Call<'_>) -> Result<SabAnswer, DispatchError> {
    for id in call.app.dispatcher().orphans().await? {
        readd(call, id).await?;
    }
    Ok(act::done())
}
