//! The half of the SABnzbd API that reads the store or does something: the modes `sab::plan`
//! hands over as a [`Need`]. Each reads what its pure function in `sab/` asks for, calls it, and
//! turns a failure of the store into a 500 that says nothing of the store.

use std::net::IpAddr;
use std::path::Path;

use super::body::StagedFile;
use super::ctx::Ctx;
use super::key::KeyLevel;
use super::sab::act::{self, Action};
use super::sab::speed::{Resolved, SpeedLimit};
use super::sab::{
    self, Facts, HistoryRequest, JobProgress, LiveProgress, Need, QueueQuery, SabAnswer, SabError,
    StatusInput,
};
use super::{backup, edit, measure, process, read, rotate, server_test, surface};
use crate::add::{Credential, LocalError, Wanted};
use crate::app::AppState;
use crate::config_edit::{self, ConfigChange, NoCount};
use crate::config_writer::ConfigWriterError;
use crate::dispatch::{DispatchError, Files};
use crate::domain::stats::{self, Calendar};
use crate::domain::{NzoId, Priority, Timestamp};
use crate::retry::{Retrier, RetryError};
use crate::settings::{Snapshot, set_rate_limit};
use crate::store::{Removal, StoreError};
use fusenet_config::WriteError;

/// What the stateful modes read of a request: the app, the settings it was judged by, and the
/// files it carried. It is these and not the request itself, whose body is not shareable between
/// threads, that an answer holds across an await.
pub(super) struct Call<'a> {
    pub app: &'a AppState,
    /// Where the request came from, for the note of a refusal.
    pub ip: IpAddr,
    pub snap: &'a Snapshot,
    pub files: &'a [StagedFile],
}

impl<'a> Call<'a> {
    /// A call made by a button of a page, which brings no files and has no address to note.
    pub(super) fn inside(app: &'a AppState, snap: &'a Snapshot) -> Self {
        Self {
            app,
            ip: IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED),
            snap,
            files: &[],
        }
    }

    pub(super) fn of(ctx: &'a Ctx) -> Self {
        Self {
            app: &ctx.app,
            ip: ctx.client.ip,
            snap: &ctx.snap,
            files: &ctx.request.files,
        }
    }
}

/// What every answer reads besides the request: the settings of the snapshot the request was
/// judged by, the keys, the folders, and the numbers measured for it.
pub(super) fn facts<'a>(call: &Call<'a>, status: &'a StatusInput) -> Facts<'a> {
    let startup = call.app.startup();
    Facts {
        settings: &call.snap.settings,
        api_key: call.snap.keys.api_key(),
        nzb_key: call.snap.keys.nzb_key(),
        password_set: call.snap.password_set(),
        work_dir: &call.snap.dirs.work,
        complete_dir: &call.snap.dirs.complete,
        data_dir: &startup.data_dir,
        config_file: &startup.config_path,
        status,
    }
}

/// Runs what a request needs and answers it. `level` is the credential the request showed.
pub(super) async fn run(call: &Call<'_>, need: Need, level: Option<KeyLevel>) -> SabAnswer {
    match need {
        Need::FullStatus { skip_dashboard } => {
            let mut status = measure::status(call.app, &call.snap.dirs).await;
            status.folders = measure::folders(call.app).await;
            sab::status::full_status(&facts(call, &status), level, skip_dashboard)
        }
        Need::Queue(query) => queue(call, &query).await,
        Need::History(request) => history(call, &request).await,
        Need::AddFile(wanted) => add_file(call, &wanted).await,
        Need::AddUrl { url, wanted } => add_url(call, &url, &wanted, level).await,
        Need::AddLocal { path, wanted } => add_local(call, &path, &wanted).await,
        Need::Act(action) => self::act(call, action).await,
        Need::Surface(mode) => surface::run(call, mode).await,
        Need::Edit(job_edit) => edit::run(call, job_edit).await,
        Need::ServerStats => server_stats(call).await,
        Need::EditConfig(change) => edit_config(call, change, level).await,
        Need::Warnings { clear } => warnings(call, clear).await,
        Need::Files { value } => get_files(call, &value).await,
        Need::RotateKey(which) => rotate::run(call, which).await,
        Need::TestServer(test) => server_test::run(call, test).await,
        Need::CreateBackup => backup::run(call).await,
        Need::Stop(stop) => process::stop(call, stop),
        Need::ShowLog => process::show_log(call).await,
        Need::PurgeLogs => process::purge_logs(call).await,
        Need::Browse(request) => process::browse(&request).await,
        Need::Scripts => get_scripts(call).await,
    }
}

/// `get_scripts`: a fresh listing of `scripts_dir`.
async fn get_scripts(call: &Call<'_>) -> SabAnswer {
    let dir = call.snap.dirs.scripts.clone();
    let listing =
        tokio::task::spawn_blocking(move || dir.as_deref().and_then(crate::post::script::list))
            .await
            .ok()
            .flatten();
    sab::info::scripts(listing.as_deref())
}

/// The engine's side of the queue, from the dispatcher's live snapshot: whether there is an
/// engine, and the speed, stage and bytes of the job it runs.
pub(super) fn live(call: &Call<'_>) -> LiveProgress {
    let view = call.app.dispatcher().board().view();
    LiveProgress {
        engine: call.app.live().engine().get().is_some(),
        speed: view.speed,
        jobs: view
            .jobs
            .iter()
            .map(|job| {
                let progress = JobProgress {
                    stage: job.stage,
                    bytes_done: job.bytes_done,
                };
                (job.nzo_id.clone(), progress)
            })
            .collect(),
    }
}

pub(super) fn failed(error: &StoreError) -> SabAnswer {
    tracing::warn!(%error, "the SABnzbd API could not read the store");
    SabAnswer::internal_error()
}

/// `set_config`, `del_config` and `set_config_default`: the change goes through the config writer, which edits the file as
/// it is now, checks the result and applies it before it answers. The answer is read from the
/// settings that are live after that, as `get_config` reads them. A value the file's own checks
/// refuse, or a retention count with no kind to go with it, is an invalid value, and nothing is
/// logged of it, since the text of such a refusal quotes what the request gave.
async fn edit_config(call: &Call<'_>, change: ConfigChange, level: Option<KeyLevel>) -> SabAnswer {
    let edit = change.clone();
    let written = call
        .app
        .writer()
        .run(move |file| {
            let retention = file.settings().downloads.history_retention;
            let mut refused = Ok(());
            file.edit(|document| refused = config_edit::apply(document, retention, &edit))?;
            Ok(refused)
        })
        .await;
    match written {
        Ok(Err(NoCount)) => SabAnswer::error(SabError::InvalidValue),
        Ok(Ok(())) => {
            let snap = call.app.snapshot();
            let fresh = Call {
                app: call.app,
                ip: call.ip,
                snap: &snap,
                files: call.files,
            };
            let status = StatusInput::default();
            sab::set_config::answer(&facts(&fresh, &status), level, &change)
        }
        Err(ConfigWriterError::Write(WriteError::Invalid(_))) => {
            SabAnswer::error(SabError::InvalidValue)
        }
        Err(error) => {
            tracing::warn!(%error, "the settings could not be changed through the SABnzbd API");
            SabAnswer::error(SabError::NotSaved)
        }
    }
}

/// `server_stats`: every row of `server_day`, and the servers the settings name, so that one that
/// has sent nothing has today at zero.
async fn server_stats(call: &Call<'_>) -> SabAnswer {
    let rows = match call.app.store().server_days().await {
        Ok(rows) => rows,
        Err(error) => return failed(&error),
    };
    let configured: Vec<String> = call
        .snap
        .settings
        .servers
        .iter()
        .map(|server| server.name.clone())
        .collect();
    let calendar = Calendar::of(Timestamp::now());
    sab::stats::answer(&stats::server_stats(&rows, &configured, &calendar))
}

/// `get_files`: the files of the NZB of the job `value` names, or none when it names no job on
/// the queue.
async fn get_files(call: &Call<'_>, value: &str) -> SabAnswer {
    let Some(id) = NzoId::parse(value) else {
        return sab::files::none();
    };
    let parses = call.app.adder().parses();
    match read::files(call.app.store(), parses, &id, Timestamp::now()).await {
        Ok(answer) => answer,
        Err(error) => failed(&error),
    }
}

/// `warnings`: the rows of the store, which `clear` removes first. 4.5.4 answers a clear with a
/// bare status.
async fn warnings(call: &Call<'_>, clear: bool) -> SabAnswer {
    if clear {
        return match call.app.store().clear_warnings().await {
            Ok(_) => sab::info::cleared(),
            Err(error) => failed(&error),
        };
    }
    match read::warnings(call.app.store()).await {
        Ok(answer) => answer,
        Err(error) => failed(&error),
    }
}

async fn queue(call: &Call<'_>, query: &QueueQuery) -> SabAnswer {
    let status = measure::status(call.app, &call.snap.dirs).await;
    let live = live(call);
    match read::queue(call.app.store(), &facts(call, &status), query, &live).await {
        Ok(answer) => answer,
        Err(error) => failed(&error),
    }
}

async fn history(call: &Call<'_>, request: &HistoryRequest) -> SabAnswer {
    let status = StatusInput::default();
    let live = live(call);
    match read::history(call.app.store(), &facts(call, &status), request, &live).await {
        Ok(answer) => answer,
        Err(error) => failed(&error),
    }
}

async fn add_file(call: &Call<'_>, wanted: &Wanted) -> SabAnswer {
    let files = &call.files;
    let upload = ["name", "nzbfile"]
        .iter()
        .find_map(|field| files.iter().find(|file| file.field() == *field));
    let Some(upload) = upload else {
        return SabAnswer::error(SabError::NoValue);
    };
    sab::add::answer(
        call.app
            .adder()
            .file(call.snap, upload.path(), upload.filename(), wanted)
            .await,
    )
}

async fn add_url(
    call: &Call<'_>,
    url: &str,
    wanted: &Wanted,
    level: Option<KeyLevel>,
) -> SabAnswer {
    let credential = Credential::of(level.unwrap_or(KeyLevel::Nzb));
    sab::add::answer(
        call.app
            .adder()
            .url(call.snap, url, wanted, credential)
            .await,
    )
}

/// `addlocalfile`: a path that may not be read is one answer, and one note that a request was
/// refused, which names neither the path nor the reason.
async fn add_local(call: &Call<'_>, path: &str, wanted: &Wanted) -> SabAnswer {
    let added = call
        .app
        .adder()
        .local(call.snap, Path::new(path), wanted)
        .await;
    if matches!(added, Err(LocalError::Refused)) {
        call.app
            .refused(call.ip, "an addlocalfile request was refused");
    }
    sab::add::answer_local(added)
}

/// The ids of a request that name a job. One that is not shaped like an id names none.
pub(super) fn parsed(ids: &[String]) -> Vec<NzoId> {
    ids.iter().filter_map(|id| NzoId::parse(id)).collect()
}

pub(super) fn dispatch_failed(error: &DispatchError) -> SabAnswer {
    tracing::warn!(%error, "the SABnzbd API could not change the queue");
    SabAnswer::internal_error()
}

/// A job that moved on or is gone is not a failure of a pause or a priority: SABnzbd answers as
/// it does for an id it does not know.
pub(super) fn is_gone(error: &DispatchError) -> bool {
    matches!(
        error,
        DispatchError::Store(StoreError::JobMoved { .. } | StoreError::NoSuchJob(_))
    )
}

pub(super) fn files(del_files: bool) -> Files {
    if del_files {
        Files::Delete
    } else {
        Files::Keep
    }
}

async fn act(call: &Call<'_>, action: Action) -> SabAnswer {
    let dispatcher = call.app.dispatcher();
    match action {
        Action::PauseAll => match dispatcher.pause_all(None).await {
            Ok(_) => act::done(),
            Err(error) => dispatch_failed(&error),
        },
        Action::ResumeAll => match dispatcher.resume_all().await {
            Ok(_) => act::done(),
            Err(error) => dispatch_failed(&error),
        },
        Action::SetSpeedLimit(limit) => set_speed_limit(call, limit).await,
        Action::PauseFor { minutes } => pause_for(call, minutes).await,
        Action::PauseJobs { ids } => pause_jobs(call, &ids, true).await,
        Action::ResumeJobs { ids } => pause_jobs(call, &ids, false).await,
        Action::DeleteQueued { ids, del_files } => {
            match dispatcher
                .delete_queued(parsed(&ids), files(del_files))
                .await
            {
                Ok(removed) => {
                    let ids: Vec<String> = removed
                        .iter()
                        .map(|removed| removed.row.nzo_id.to_string())
                        .collect();
                    act::handled(&ids)
                }
                Err(error) => dispatch_failed(&error),
            }
        }
        Action::SetPriority { ids, priority } => set_priority(call, &ids, priority).await,
        Action::Retry { id, password } => retry(call, &id, password.as_deref()).await,
        Action::RetryAll => retry_all(call).await,
        Action::MarkCompleted { ids } => match dispatcher.mark_completed(parsed(&ids)).await {
            Ok(_) => act::done(),
            Err(error) => dispatch_failed(&error),
        },
        Action::DeleteHistory {
            ids,
            del_files,
            archive,
        } => {
            let how = if archive {
                Removal::Archive
            } else {
                Removal::Delete
            };
            match dispatcher
                .delete_history(parsed(&ids), how, files(del_files))
                .await
            {
                Ok(_) => act::done(),
                Err(error) => dispatch_failed(&error),
            }
        }
    }
}

fn retrier<'a>(call: &'a Call<'_>) -> Retrier<'a> {
    let app = call.app;
    Retrier::new(
        app.store(),
        app.live().engine(),
        app.adder().grabber(),
        app.dispatcher(),
    )
}

/// `retry_all`: every failed job in history again, and the new ids.
async fn retry_all(call: &Call<'_>) -> SabAnswer {
    match retrier(call).retry_all().await {
        Ok(ids) => sab::retry::retried_all(&ids),
        Err(error) => failed(&error),
    }
}

/// `retry`: the failed job becomes a new job, or runs its failed script again, and the answer is
/// the id of the job that runs. A job that is not a failure, is gone, or has lost its NZB is
/// `item does not exist`, as SABnzbd says of one it cannot repair. An NZB sent to replace the
/// job's own is not built.
async fn retry(call: &Call<'_>, id: &str, password: Option<&str>) -> SabAnswer {
    let uploaded = call
        .files
        .iter()
        .any(|file| matches!(file.field(), "name" | "nzbfile"));
    if uploaded {
        return SabAnswer::error(SabError::NotImplemented);
    }
    let Some(id) = NzoId::parse(id) else {
        return SabAnswer::error(SabError::NoItem);
    };
    let retrier = retrier(call);
    match retrier.retry(&id, password).await {
        Ok(retried) => sab::retry::retried(retried.id()),
        Err(RetryError::NothingToRetry(_)) => SabAnswer::error(SabError::NoItem),
        Err(error @ (RetryError::NoEngine(_) | RetryError::Discard { .. })) => {
            tracing::warn!(%error, "a job could not be retried");
            SabAnswer::error(SabError::NotRetried)
        }
        Err(RetryError::Store(error)) => failed(&error),
    }
}

/// `config` `speedlimit`: the rate goes into the settings file, and the config writer takes it to
/// the engine, which the running job follows within two seconds. A share of a `bandwidth_max`
/// that is not set changes nothing and is written down as a warning, and the answer is `true`,
/// as SABnzbd's is.
async fn set_speed_limit(call: &Call<'_>, limit: SpeedLimit) -> SabAnswer {
    let rate = match limit.resolve(call.snap.settings.downloads.bandwidth_max) {
        Resolved::Rate(rate) => rate,
        Resolved::NeedsMaximum => {
            let text = "a speed limit in percent needs bandwidth_max in the [downloads] table of the settings, which is not set, so the limit was not changed";
            tracing::warn!("{text}");
            if let Err(error) = call
                .app
                .store()
                .add_warning(Timestamp::now(), "settings", text)
                .await
            {
                tracing::warn!(%error, "could not write a warning row");
            }
            return act::done();
        }
    };
    match call
        .app
        .writer()
        .edit(move |document| set_rate_limit(document, rate))
        .await
    {
        Ok(()) => act::done(),
        Err(error) => {
            tracing::warn!(%error, "the speed limit could not be saved");
            SabAnswer::error(SabError::NotSaved)
        }
    }
}

/// `config` `set_pause`: the queue is paused for `minutes`, which `pause_int` counts down, or
/// resumed when there are none.
async fn pause_for(call: &Call<'_>, minutes: i64) -> SabAnswer {
    let dispatcher = call.app.dispatcher();
    let paused = if minutes > 0 {
        let until = Timestamp::now()
            .secs()
            .saturating_add(minutes.saturating_mul(60));
        dispatcher
            .pause_all(Some(Timestamp::from_secs(until)))
            .await
    } else {
        dispatcher.resume_all().await
    };
    match paused {
        Ok(_) => act::done(),
        Err(error) => dispatch_failed(&error),
    }
}

/// `queue` `pause` and `resume`: the jobs the ids name, and the answer says every id it was given,
/// as SABnzbd does for ids it does not know.
async fn pause_jobs(call: &Call<'_>, ids: &[String], pause: bool) -> SabAnswer {
    let dispatcher = call.app.dispatcher();
    for id in parsed(ids) {
        let done = if pause {
            dispatcher.pause_job(&id).await
        } else {
            dispatcher.resume_job(&id).await
        };
        if let Err(error) = done
            && !is_gone(&error)
        {
            return dispatch_failed(&error);
        }
    }
    act::handled(ids)
}

/// `queue` `priority`: each job gets the priority, and the answer is where the last one stands, or
/// -1 when it is not a job. -2 is SABnzbd's number for paused, and a number outside -2 to 2 is
/// Normal, as it is for an add.
async fn set_priority(call: &Call<'_>, ids: &[String], number: i64) -> SabAnswer {
    let mut place = -1;
    for id in parsed(ids) {
        match place_after(call, &id, number).await {
            Ok(index) => place = i64::try_from(index).unwrap_or(i64::MAX),
            Err(error) if is_gone(&error) => place = -1,
            Err(error) => return dispatch_failed(&error),
        }
    }
    call.app.dispatcher().wake();
    act::position(place)
}

/// Gives one job the priority `number` names, and says how many jobs run before it.
async fn place_after(call: &Call<'_>, id: &NzoId, number: i64) -> Result<u64, DispatchError> {
    let store = call.app.store();
    if number == -2 {
        call.app.dispatcher().pause_job(id).await?;
        return Ok(store.queue_index(id).await?);
    }
    let priority = Priority::from_number(number).unwrap_or(Priority::Normal);
    Ok(store.set_priority(id, priority).await?)
}
