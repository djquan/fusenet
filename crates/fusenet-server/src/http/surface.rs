//! The modes of `sab::surface`: what each does through the dispatcher, the store and the engine,
//! and the answer of SABnzbd 4.5.4.

use fusenet::JobId;

use super::api::{Call, dispatch_failed, parsed};
use super::read;
use super::sab::act;
use super::sab::surface::no_file_changed;
use super::sab::{SabAnswer, SabError, Surface};
use crate::add::AddError;
use crate::dispatch::{self, DispatchError, PostCancel};
use crate::domain::NzoId;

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
        Surface::UnblockServer => unblock_server(call).await,
        Surface::Disconnect => Ok(disconnect()),
        Surface::WatchedNow => Ok(watched_now(call)),
        Surface::CancelPost(ids) => cancel_post(call, &ids).await,
        Surface::DeleteNzf { job, nzf_ids } | Surface::MoveNzf { job, nzf_ids } => {
            change_files(call, &job, &nzf_ids).await
        }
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

/// `status` `unblock_server`: 4.5.4 takes the name of a server and tries it again at once, and
/// says `true` for any name. The servers here are not blocked one by one: a job that fails every
/// server is held, and the dispatcher probes the servers for it later each time. This asks them
/// now, for every server and whatever name was given, and does nothing when nothing is held.
async fn unblock_server(call: &Call<'_>) -> Result<SabAnswer, DispatchError> {
    let held = call.app.dispatcher().unblock_servers().await?;
    tracing::debug!(held, "the servers were asked about a held queue");
    Ok(act::done())
}

/// `disconnect`: 4.5.4 closes the connections it keeps open between jobs. The engine opens its
/// connections for a job and closes them when the job ends, and keeps none idle, so there is
/// nothing to close, and the connections of a job that runs are the job's.
fn disconnect() -> SabAnswer {
    act::done()
}

/// `watched_now`: the watcher looks at the folder now. The answer does not wait for the look,
/// as 4.5.4's does not, and with no watched folder the look finds nothing to do.
fn watched_now(call: &Call<'_>) -> SabAnswer {
    call.app.scan_now().ask();
    act::done()
}

/// `cancel_pp`: the jobs the engine is verifying, repairing or unpacking are stopped, and the
/// answer says which, as `{"status":true,"nzo_ids":[...]}`. 4.5.4 says every id it was given, and
/// looks at the first job of its post-processing queue only. When none was stopped the answer is
/// `item does not exist`, as 4.5.4's is for a job that is not in post-processing, or
/// `not implemented` when a job is in the server's step, which is post-processing that this
/// does not stop.
async fn cancel_post(call: &Call<'_>, ids: &[String]) -> Result<SabAnswer, DispatchError> {
    let said = call.app.dispatcher().cancel_post(parsed(ids)).await?;
    let cancelled: Vec<String> = said
        .iter()
        .filter(|(_, found)| *found == PostCancel::Cancelled)
        .map(|(id, _)| id.to_string())
        .collect();
    if !cancelled.is_empty() {
        return Ok(act::handled(&cancelled));
    }
    let stuck = said
        .iter()
        .any(|(_, found)| *found == PostCancel::InServerStep);
    Ok(SabAnswer::error(if stuck {
        SabError::NotImplemented
    } else {
        SabError::NoItem
    }))
}

/// `queue` `delete_nzf` and `move_nzf_bulk`. The files of an NZB are not entries of the queue:
/// the engine runs one job and pipelines its files, and the files `get_files` lists are the
/// NZB's own, with ids from its digest, which is the job's identity. Taking one out or putting it
/// elsewhere would be a change to the NZB, so for a job on the queue that has a file asked about
/// it is `not implemented`. Anything else asked about, a job that is not on the queue or ids that
/// are none of its files, changes nothing and says so in the shape of `delete_nzf`'s answer, where
/// `move_nzf_bulk` of 4.5.4 says `true` for any ids after moving none.
async fn change_files(
    call: &Call<'_>,
    job: &str,
    nzf_ids: &[String],
) -> Result<SabAnswer, DispatchError> {
    let Some(id) = NzoId::parse(job) else {
        return Ok(no_file_changed());
    };
    let files = read::file_ids(call.app.store(), call.app.adder().parses(), &id).await?;
    let named = nzf_ids.iter().any(|asked| files.contains(asked));
    Ok(if named {
        SabAnswer::error(SabError::NotImplemented)
    } else {
        no_file_changed()
    })
}
