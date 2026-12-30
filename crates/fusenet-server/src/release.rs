//! A release an indexer listed becomes a job (M7 of `docs/web-server/plan.md`, the "in-process
//! grab"): its NZB comes through the indexer client with its backoff, its grab limit and its
//! copy on disk, the job is added through the add path under the release's title, in the category
//! the release's Newznab number picks, and the job is linked to the release, so that the release,
//! the job and its row in history name each other.
//!
//! ```text
//!   (indexer, guid) ──► release row ──► Indexers::take ──► Adder::grabbed ──► Wake
//!        │ unknown: 404       │ no NZB, a limit, a backoff: 409        │ the job and its link,
//!                             │                                        │ in one commit
//!                             └─ the next copy of the release, when there is one (`grab_first`)
//! ```
//!
//! A release that several indexers list has a copy on each. [`grab_first`] takes them in order
//! and uses the first whose NZB can be had, so that a takedown, a limit or a backoff at one
//! indexer is not the end of the grab. Each try is the indexer client's own: its backoff, its
//! limit and its `grab` row.
//!
//! A grab from the Search page is its row's Grab, which a release whose job is not finished does
//! not offer. One that comes anyway, from a second tab or a page from before the job, is answered
//! with that job and adds none: the store looks for it in the commit that would add the job, so
//! two grabs at once make one. An app's grab adds a job each time, as Prowlarr's does.

use crate::add::choice::grab_category;
use crate::add::{AddError, Wanted};
use crate::app::AppState;
use crate::domain::{GrabOrigin, NzoId, ReleaseLink};
use crate::indexers::Who;
use crate::indexers::classify::Failure;
use crate::settings::Snapshot;
use crate::store::{JobRelease, LibraryPick, ReleaseRow};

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
    /// The NZB could not be had, or the job could not be added.
    #[error("{0}")]
    Failed(Refused),
    /// The server could not keep the job.
    #[error("the job could not be stored: {0}")]
    Store(String),
}

/// Why a grab could not be had. Its `Display` is what the APIs say, which apps show.
#[derive(Debug)]
pub enum Refused {
    /// No copy's NZB could be had: why each copy's indexer said no, in the order they were tried.
    /// The web UI words each from its [`Failure::why`].
    Sources(Vec<Source>),
    /// The NZB was had, and the add path refused the job: a duplicate, an NZB it cannot use.
    NotAdded(String),
}

/// One copy of a release that could not be had.
#[derive(Debug)]
pub struct Source {
    /// The name of its indexer, or `Indexer N` for one that is no longer in the settings.
    pub indexer: String,
    /// Why it could not be had.
    pub failure: Failure,
}

impl std::fmt::Display for Refused {
    /// The reason alone for one copy, as an app is told it, and for several a line for each,
    /// `indexer: reason`, in the order they were tried.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotAdded(text) => f.write_str(text),
            Self::Sources(sources) => match sources.as_slice() {
                [one] => f.write_str(&one.failure.error.description),
                _ => {
                    write!(f, "None of its {} sources could be had.", sources.len())?;
                    for source in sources {
                        write!(
                            f,
                            "\n{}: {}",
                            source.indexer, source.failure.error.description
                        )?;
                    }
                    Ok(())
                }
            },
        }
    }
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
    grab_first(
        app,
        snap,
        &[release],
        wanted.category,
        wanted.origin,
        who,
        None,
    )
    .await
}

/// Grabs the first of `copies`, which are copies of one release in the order to try them, whose
/// NZB can be had, and adds it as a job linked to that copy. A copy whose indexer refuses it
/// (a takedown, a page that is no NZB, a limit, a backoff, a disabled indexer) is left for the
/// next. When none can be had, the answer says why for each; fusenet's own failure to keep an
/// NZB ends it at once, because another copy would meet it too. A job that the add path
/// refuses (a duplicate, an NZB it cannot use) is the end as well: that is not the indexer's.
/// A grab for a show or a movie says what it picked the release for, and the job is added with the
/// grab of the copy that was had, in one commit. A grab from the Search page of a release whose
/// job is not finished, by any of `copies`, is answered with that job: see the module.
pub async fn grab_first(
    app: &AppState,
    snap: &Snapshot,
    copies: &[ReleaseRow],
    category: Option<&str>,
    origin: GrabOrigin,
    who: &Who,
    for_library: Option<LibraryPick>,
) -> Result<Grabbed, GrabError> {
    let once_of: Vec<i64> = if origin == GrabOrigin::Ui {
        copies.iter().map(|copy| copy.id).collect()
    } else {
        Vec::new()
    };
    if let Some(first) = copies.first()
        && let Some(job) = app
            .store()
            .open_job_of(once_of.clone())
            .await
            .map_err(|error| GrabError::Store(error.to_string()))?
    {
        return Ok(Grabbed {
            job,
            release: first.clone(),
        });
    }
    let mut sources: Vec<Source> = Vec::new();
    let mut had = None;
    for release in copies {
        match app.indexers().take(snap, release, who, origin).await {
            Ok(intake) => {
                had = Some((release, intake));
                break;
            }
            Err(failure) => {
                let indexer = indexer_name(snap, release)
                    .map_or_else(|| format!("Indexer {}", release.indexer_id), str::to_owned);
                let keeping_failed = failure.status == KEEPING_FAILED;
                sources.push(Source { indexer, failure });
                if keeping_failed {
                    break;
                }
            }
        }
    }
    let Some((release, intake)) = had else {
        if sources.is_empty() {
            return Err(GrabError::Unknown);
        }
        return Err(GrabError::Failed(Refused::Sources(sources)));
    };
    let how = Wanted {
        nzbname: Some(release.title.clone()),
        cat: category
            .or_else(|| grab_category(&snap.settings, release.category))
            .map(str::to_owned),
        ..Wanted::default()
    };
    let link = JobRelease {
        link: ReleaseLink {
            id: Some(release.id),
            indexer: indexer_name(snap, release).unwrap_or_default().to_owned(),
            title: release.title.clone(),
        },
        once_of,
    };
    let library = for_library.map(|pick| {
        pick.of_release(
            release.indexer_id,
            release.guid.clone(),
            release.title.clone(),
        )
    });
    let job = app
        .adder()
        .grabbed(snap, intake, &how, link, origin, library)
        .await
        .map_err(|error| match error {
            error @ (AddError::Invalid(_) | AddError::Duplicate) => {
                GrabError::Failed(Refused::NotAdded(error.to_string()))
            }
            AddError::Store(error @ crate::store::StoreError::ImportPending) => {
                GrabError::Failed(Refused::NotAdded(error.to_string()))
            }
            AddError::Store(error) => GrabError::Store(error.to_string()),
        })?;
    Ok(Grabbed {
        job,
        release: release.clone(),
    })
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

#[cfg(test)]
mod tests {
    use fusenet_newznab::ApiError;

    use super::*;
    use crate::indexers::classify::Why;

    fn source(indexer: &str, reason: &str, why: Why) -> Source {
        Source {
            indexer: indexer.to_owned(),
            failure: Failure {
                status: 404,
                error: ApiError::new(300, reason),
                retry_after: None,
                why,
            },
        }
    }

    #[test]
    fn one_refusal_is_its_reason_alone_as_it_always_was() {
        let refused = Refused::Sources(vec![source(
            "Fake 2",
            "No such item",
            Why::Failed("The indexer has removed this release.".into()),
        )]);
        assert_eq!(refused.to_string(), "No such item");
    }

    #[test]
    fn several_refusals_are_a_line_each_in_the_order_they_were_tried_and_keep_their_causes() {
        let refused = Refused::Sources(vec![
            source(
                "Fake 2",
                "No such item",
                Why::Failed("The indexer has removed this release.".into()),
            ),
            source(
                "Fake 1",
                "Request limit reached",
                Why::IndexerLimit { wait: 60 },
            ),
            source("Indexer 9", "The indexer is disabled", Why::Off),
        ]);
        assert_eq!(
            refused.to_string(),
            "None of its 3 sources could be had.\nFake 2: No such item\n\
             Fake 1: Request limit reached\nIndexer 9: The indexer is disabled"
        );
        let Refused::Sources(sources) = refused else {
            panic!("the sources are kept");
        };
        assert_eq!(
            sources
                .iter()
                .map(|source| source.failure.why.sentence(&source.indexer))
                .collect::<Vec<_>>(),
            [
                "Fake 2: The indexer has removed this release.",
                "Fake 1 says its request limit is reached. Try again in 1 minute.",
                "Indexer 9 is turned off.",
            ]
        );
    }

    #[test]
    fn a_job_the_add_path_refused_says_the_add_paths_words() {
        assert_eq!(
            Refused::NotAdded("The NZB holds no file".into()).to_string(),
            "The NZB holds no file"
        );
    }
}
