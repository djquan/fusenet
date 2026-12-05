//! A release an indexer listed becomes a job (M7 of `docs/web-server/plan.md`, the "in-process
//! grab"): its NZB comes through the indexer client with its backoff, its grab limit and its
//! copy on disk, the job is added through the add path under the release's title, in the category
//! the release's Newznab number picks, and the job is linked to the release, so that the release,
//! the job and its row in history name each other.
//!
//! ```text
//!   (indexer, guid) ──► release row ──► Indexers::take ──► Adder::grabbed ──► Wake
//!        │ unknown: 404       │ no NZB, a limit, a backoff: 409        │ link_release
//! ```

use crate::add::choice::grab_category;
use crate::add::{AddError, Wanted};
use crate::app::AppState;
use crate::domain::{GrabOrigin, NzoId, ReleaseLink};
use crate::indexers::Who;
use crate::settings::Snapshot;
use crate::store::ReleaseRow;

/// Which release to grab, and how.
pub struct Grab<'a> {
    /// The indexer that listed it.
    pub indexer: u16,
    /// Its guid, as a search showed it.
    pub guid: &'a str,
    /// The category to put the job in, if the one the release's number picks is not wanted.
    pub category: Option<&'a str>,
    /// The door the grab came through.
    pub origin: GrabOrigin,
}

/// What a grab made.
#[derive(Debug)]
pub struct Grabbed {
    /// The job.
    pub job: NzoId,
    /// The release, as the store has it.
    pub release: ReleaseRow,
}

/// Why a release was not grabbed.
#[derive(Debug, thiserror::Error)]
pub enum GrabError {
    /// No search of that indexer has listed that guid, or the release has been pruned.
    #[error("no such release: search again")]
    Unknown,
    /// The NZB could not be had: the indexer said no, is held, or sent no NZB.
    #[error("{0}")]
    Failed(String),
    /// The server could not keep the job.
    #[error("the job could not be stored: {0}")]
    Store(String),
}

/// Grabs a release: see the module.
pub async fn grab(
    app: &AppState,
    snap: &Snapshot,
    wanted: &Grab<'_>,
    who: &Who,
) -> Result<Grabbed, GrabError> {
    let release = app
        .store()
        .release_by_guid(wanted.indexer, wanted.guid)
        .await
        .map_err(|error| GrabError::Store(error.to_string()))?
        .ok_or(GrabError::Unknown)?;
    let intake = app
        .indexers()
        .take(snap, &release, who, wanted.origin)
        .await
        .map_err(|failure| GrabError::Failed(failure.error.description))?;
    let indexer = snap
        .settings
        .indexers
        .iter()
        .find(|indexer| indexer.id.get() == release.indexer_id)
        .map(|indexer| indexer.name.clone())
        .unwrap_or_default();
    let how = Wanted {
        nzbname: Some(release.title.clone()),
        cat: wanted
            .category
            .or_else(|| grab_category(&snap.settings, release.category))
            .map(str::to_owned),
        ..Wanted::default()
    };
    let link = ReleaseLink {
        id: Some(release.id),
        indexer,
        title: release.title.clone(),
    };
    let job = app
        .adder()
        .grabbed(snap, intake, &how, link, wanted.origin)
        .await
        .map_err(|error| match error {
            error @ (AddError::Invalid(_) | AddError::Duplicate) => {
                GrabError::Failed(error.to_string())
            }
            AddError::Store(error) => GrabError::Store(error.to_string()),
        })?;
    Ok(Grabbed { job, release })
}
