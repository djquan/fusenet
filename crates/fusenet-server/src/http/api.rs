//! The half of the SABnzbd API that reads the store or does something: the modes `sab::plan`
//! hands over as a [`Need`]. Each reads what its pure function in `sab/` asks for, calls it, and
//! turns a failure of the store into a 500 that says nothing of the store.

use super::body::StagedFile;
use super::ctx::Ctx;
use super::key::KeyLevel;
use super::sab::{
    self, Facts, HistoryRequest, LiveProgress, Need, QueueQuery, SabAnswer, SabError, StatusInput,
};
use super::{measure, read};
use crate::add::{Credential, Wanted};
use crate::app::AppState;
use crate::settings::Snapshot;
use crate::store::StoreError;

/// What the stateful modes read of a request: the app, the settings it was judged by, and the
/// files it carried. It is these and not the request itself, whose body is not shareable between
/// threads, that an answer holds across an await.
pub(super) struct Call<'a> {
    pub app: &'a AppState,
    pub snap: &'a Snapshot,
    pub files: &'a [StagedFile],
}

impl<'a> Call<'a> {
    pub(super) fn of(ctx: &'a Ctx) -> Self {
        Self {
            app: &ctx.app,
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
            let status = measure::status(call.app, &call.snap.dirs).await;
            sab::status::full_status(&facts(call, &status), level, skip_dashboard)
        }
        Need::Queue(query) => queue(call, &query).await,
        Need::History(request) => history(call, &request).await,
        Need::AddFile(wanted) => add_file(call, &wanted).await,
        Need::AddUrl { url, wanted } => add_url(call, &url, &wanted, level).await,
    }
}

/// The engine's side of the queue. No dispatcher exists in the server yet, so the engine is
/// whether there is one, and no job is running.
fn live(call: &Call<'_>) -> LiveProgress {
    LiveProgress {
        engine: call.app.live().engine().get().is_some(),
        ..LiveProgress::default()
    }
}

fn failed(error: &StoreError) -> SabAnswer {
    tracing::warn!(%error, "the SABnzbd API could not read the store");
    SabAnswer::internal_error()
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
