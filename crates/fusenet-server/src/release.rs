//! A release an indexer listed becomes a job (M7 of `docs/web-server/plan.md`, the "in-process
//! grab"): its NZB comes through the indexer client with its backoff, its grab limit and its
//! copy on disk, the job is added through the add path under the release's title, in the category
//! the release's Newznab number picks, and the job is linked to the release, so that the release,
//! the job and its row in history name each other.
//!
//! ```text
//!   (indexer, guid) ──► release row ──► Indexers::take ──► Adder::grabbed ──► Wake
//!        │ unknown: 404       │ no NZB, a limit, a backoff: 409        │ link_release
//!                             └─ the next copy of the release, when there is one (`grab_first`)
//! ```
//!
//! A release that several indexers list has a copy on each. [`grab_first`] takes them in order
//! and uses the first whose NZB can be had, so that a takedown, a limit or a backoff at one
//! indexer is not the end of the grab. Each try is the indexer client's own: its backoff, its
//! limit and its `grab` row.

use crate::add::choice::grab_category;
use crate::add::{AddError, Intake, Wanted};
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
    grab_first(app, snap, &[release], wanted.category, wanted.origin, who).await
}

/// Grabs the first of `copies`, which are copies of one release in the order to try them, whose
/// NZB can be had, and adds it as a job linked to that copy. A copy whose indexer refuses it
/// (a takedown, a page that is no NZB, a limit, a backoff, a disabled indexer) is left for the
/// next. When none can be had, the answer says why for each; fusenet's own failure to keep an
/// NZB ends it at once, because another copy would meet it too. A job that the add path
/// refuses (a duplicate, an NZB it cannot use) is the end as well: that is not the indexer's.
pub async fn grab_first(
    app: &AppState,
    snap: &Snapshot,
    copies: &[ReleaseRow],
    category: Option<&str>,
    origin: GrabOrigin,
    who: &Who,
) -> Result<Grabbed, GrabError> {
    let mut refusals: Vec<(String, String)> = Vec::new();
    for release in copies {
        match app.indexers().take(snap, release, who, origin).await {
            Ok(intake) => return add(app, snap, release, intake, category, origin).await,
            Err(failure) => {
                let name = indexer_name(snap, release)
                    .map_or_else(|| format!("Indexer {}", release.indexer_id), str::to_owned);
                refusals.push((name, failure.error.description));
                if failure.status == KEEPING_FAILED {
                    break;
                }
            }
        }
    }
    if refusals.is_empty() {
        return Err(GrabError::Unknown);
    }
    Err(GrabError::Failed(refused_text(&refusals)))
}

/// The status of the failure that says fusenet could not keep an NZB it was given.
const KEEPING_FAILED: u16 = 500;

/// The name the settings give the indexer that listed `release`, if it is still there.
fn indexer_name<'s>(snap: &'s Snapshot, release: &ReleaseRow) -> Option<&'s str> {
    snap.settings
        .indexers
        .iter()
        .find(|indexer| indexer.id.get() == release.indexer_id)
        .map(|indexer| indexer.name.as_str())
}

/// What is said when no copy could be had: the reason alone for one copy, as an app is told it,
/// and for several a line for each, `indexer: reason`, in the order they were tried.
fn refused_text(refusals: &[(String, String)]) -> String {
    match refusals {
        [(_, reason)] => reason.clone(),
        _ => {
            let mut text = format!("None of its {} sources could be had.", refusals.len());
            for (indexer, reason) in refusals {
                text.push_str(&format!("\n{indexer}: {reason}"));
            }
            text
        }
    }
}

/// Adds the job for the NZB of `release`, linked to it.
async fn add(
    app: &AppState,
    snap: &Snapshot,
    release: &ReleaseRow,
    intake: Intake,
    category: Option<&str>,
    origin: GrabOrigin,
) -> Result<Grabbed, GrabError> {
    let how = Wanted {
        nzbname: Some(release.title.clone()),
        cat: category
            .or_else(|| grab_category(&snap.settings, release.category))
            .map(str::to_owned),
        ..Wanted::default()
    };
    let link = ReleaseLink {
        id: Some(release.id),
        indexer: indexer_name(snap, release).unwrap_or_default().to_owned(),
        title: release.title.clone(),
    };
    let job = app
        .adder()
        .grabbed(snap, intake, &how, link, origin)
        .await
        .map_err(|error| match error {
            error @ (AddError::Invalid(_) | AddError::Duplicate) => {
                GrabError::Failed(error.to_string())
            }
            AddError::Store(error) => GrabError::Store(error.to_string()),
        })?;
    Ok(Grabbed {
        job,
        release: release.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refusal(indexer: &str, reason: &str) -> (String, String) {
        (indexer.to_owned(), reason.to_owned())
    }

    #[test]
    fn one_refusal_is_its_reason_alone_as_it_always_was() {
        assert_eq!(
            refused_text(&[refusal("Fake 2", "No such item")]),
            "No such item"
        );
    }

    #[test]
    fn several_refusals_are_a_line_each_in_the_order_they_were_tried() {
        assert_eq!(
            refused_text(&[
                refusal("Fake 2", "No such item"),
                refusal("Fake 1", "Request limit reached"),
                refusal("Indexer 9", "The indexer is disabled"),
            ]),
            "None of its 3 sources could be had.\nFake 2: No such item\n\
             Fake 1: Request limit reached\nIndexer 9: The indexer is disabled"
        );
    }
}
