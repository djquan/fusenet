//! The History page: finished jobs, newest first, and what its buttons do.
//!
//! ```text
//!   GET /history?search=&category=&failed=1&archived=1&page=2
//!        ──► Filter ──► store.history ──► Listing ──► view::Page
//!   POST /history/{id}/retry | archive | delete | delete/files
//!        ──► parse ──► Action ──► the dispatcher, the retrier ──► nothing: the row leaves
//!   GET /native/v1/events?page=history&seen=N ──► a `history` event when the counter moves
//!        ──► the page fetches its own address again and swaps its list
//! ```
//!
//! A button posts with `app.js` and gets nothing back, which takes its row away: a retried job
//! is a new job on the Queue page, an archived or a deleted one is not in the list. The same
//! changes the SABnzbd API makes (`history` `delete`, `retry`) are what run, so a job is in the
//! same state whichever door changed it.
//!
//! A job that is still in its server step is on the Queue page, as it is there while the engine
//! downloads it. It comes here when it ends.

pub mod model;
pub mod view;

use axum::body::Body;
use axum::http::{Response, StatusCode};

use super::notice::{Kind, with_notice};
use super::{Chrome, Visit, attention};
use crate::dispatch::{Files, Which, delete_confirmed_history};
use crate::domain::NzoId;
use crate::http::ctx::field;
use crate::http::pages::render;
use crate::http::reply;
use crate::retry::{Retried, Retrier, RetryError};
use crate::store::{Removal, Store, StoreError};
use model::{Filter, Listing, pages_of};

/// What a button of the page asks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Run the failed job again, as a new job.
    Retry(NzoId),
    /// Take the job out of the list and keep it in the archive.
    Archive(NzoId),
    /// Bring an archived job back to the list.
    Unarchive(NzoId),
    /// Take every failed or every completed job out of history.
    Bulk(Which),
    /// Take the job out of history. `Files::Leftovers` removes what a failed job left in the
    /// work folder and keeps a completed job's folder; `Files::Delete` takes that folder too.
    Delete(NzoId, Files),
}

/// The action a path under `/history/` names, if it names one.
pub fn parse(path: &str) -> Option<Action> {
    let rest = path.strip_prefix("/history/")?;
    let parts: Vec<&str> = rest.split('/').collect();
    match parts.as_slice() {
        ["bulk", "failed"] => return Some(Action::Bulk(Which::Failed)),
        ["bulk", "completed"] => return Some(Action::Bulk(Which::Completed)),
        _ => {}
    }
    let [id, rest @ ..] = parts.as_slice() else {
        return None;
    };
    let id = NzoId::parse(id)?;
    match rest {
        ["retry"] => Some(Action::Retry(id)),
        ["archive"] => Some(Action::Archive(id)),
        ["delete"] => Some(Action::Delete(id, Files::Leftovers)),
        ["delete", "files"] => Some(Action::Delete(id, Files::Delete)),
        ["unarchive"] => Some(Action::Unarchive(id)),
        _ => None,
    }
}

/// The page `filter` asks for, or the last one when it asks for one past the end.
async fn read(store: &Store, filter: &Filter) -> Result<Listing, StoreError> {
    let mut page = filter.page;
    loop {
        let Some(query) = filter.query(page) else {
            return Ok(Listing::none());
        };
        let read = store.history(query).await?;
        let last = pages_of(read.total, filter.size);
        if page > last {
            page = last;
            continue;
        }
        let mut listing = Listing::sized(&read.jobs, read.total, page, filter.size);
        for entry in &mut listing.entries {
            if let Some(folder) = &entry.script_folder
                && !tokio::fs::try_exists(folder).await.unwrap_or(false)
            {
                entry.script_folder = None;
            }
        }
        return Ok(listing);
    }
}

/// The History page. Opening its list marks the day's failed jobs as shown, so the rail stops
/// counting them; the rail of this page is counted again after the mark.
pub async fn page(visit: &Visit, chrome: &Chrome) -> Response<Body> {
    let filter = Filter::parse(&visit.params);
    let store = visit.app.store();
    let seen = if filter.archived {
        false
    } else {
        store
            .see_failed(attention::failed_from())
            .await
            .unwrap_or_else(|error| {
                tracing::warn!(%error, "the failed jobs History shows could not be marked as shown");
                false
            })
    };
    let recounted;
    let chrome = if seen {
        recounted = chrome
            .clone()
            .needing_attention(attention::count(visit).await);
        &recounted
    } else {
        chrome
    };
    // The counter before the list: a change in between leaves the page with a counter that is
    // behind its list, which the stream answers with one more fetch, and not the other way.
    let read_at = match store.history_counter().await {
        Ok(counter) => counter,
        Err(error) => return unread(&error),
    };
    let mut listing = match read(store, &filter).await {
        Ok(listing) => listing,
        Err(error) => return unread(&error),
    };
    let mut episodes = store
        .episode_links(listing.entries.iter().map(|r| r.id.to_string()).collect())
        .await
        .unwrap_or_default();
    for entry in &mut listing.entries {
        entry.episode = episodes.remove(entry.id.as_str());
    }
    let categories = view::category_options(&visit.snap.settings.categories, &filter.category);
    let totals = store.history_totals().await.unwrap_or_default();
    // The servers' sums are of all history, so a narrowed list or the archive does not show them
    // beside its own count.
    let sizes = if filter.narrows() || filter.archived {
        None
    } else {
        store
            .server_sums(crate::domain::stats::Calendar::of(
                crate::domain::Timestamp::now(),
            ))
            .await
            .ok()
    };
    reply::html(
        StatusCode::OK,
        render(&view::Page {
            chrome,
            refresh: filter.href(&chrome.base, listing.page),
            previous: listing
                .has_previous()
                .then(|| filter.href(&chrome.base, listing.page - 1)),
            next: listing
                .has_next()
                .then(|| filter.href(&chrome.base, listing.page + 1)),
            filter: &filter,
            listing: &listing,
            counter: read_at,
            categories,
            failed_total: totals.failed,
            completed_total: totals.completed,
            archived_total: totals.archived,
            sizes: sizes.map(|sums| {
                [
                    crate::http::ui::fmt::bytes(sums.day),
                    crate::http::ui::fmt::bytes(sums.week),
                    crate::http::ui::fmt::bytes(sums.month),
                ]
            }),
        }),
    )
}

fn unread(error: &dyn std::fmt::Display) -> Response<Body> {
    tracing::warn!(%error, "the history page could not be read");
    reply::text(
        StatusCode::INTERNAL_SERVER_ERROR,
        "History could not be read. Try again.",
    )
}

fn failed(error: &dyn std::fmt::Display) -> Response<Body> {
    tracing::warn!(%error, "the history page could not change history");
    reply::text(
        StatusCode::INTERNAL_SERVER_ERROR,
        "History could not be changed. Try again.",
    )
}

/// What a button on a row whose job has left history answers: the row goes, and a notice says
/// why, so the same click is not tried again.
fn gone(visit: &Visit) -> Response<Body> {
    if visit.htmx {
        with_notice(
            reply::html(StatusCode::OK, String::new()),
            Kind::Ok,
            "That job is no longer in history.",
        )
    } else {
        reply::redirect(&visit.at("/history"))
    }
}

/// What a button answers when it has done its work: nothing, which takes the row away; and for a
/// form that posts without htmx, the list.
fn left(visit: &Visit) -> Response<Body> {
    if visit.htmx {
        reply::html(StatusCode::OK, String::new())
    } else {
        reply::redirect(&visit.at("/history"))
    }
}

/// Does what a button of the page asks, for a request that has passed the gate.
pub async fn run(visit: &Visit, action: Action, fields: &[(String, String)]) -> Response<Body> {
    let app = &visit.app;
    let dispatcher = app.dispatcher();
    let unarchiving = matches!(action, Action::Unarchive(_));
    let done = match action {
        Action::Retry(id) => return retry(visit, &id, field(fields, "password")).await,
        Action::Bulk(which) => return bulk(visit, which, field(fields, "revision")).await,
        Action::Unarchive(id) => app
            .store()
            .unarchive(&id)
            .await
            .map(|()| Vec::new())
            .map_err(crate::dispatch::DispatchError::from),
        Action::Archive(id) => {
            dispatcher
                .delete_history(vec![id], Removal::Archive, Files::Keep)
                .await
        }
        Action::Delete(id, files) => {
            dispatcher
                .delete_history(vec![id], Removal::Delete, files)
                .await
        }
    };
    match done {
        Ok(removed) if removed.is_empty() && !unarchiving => gone(visit),
        Ok(_) => left(visit),
        Err(error) => failed(&error),
    }
}

/// Every failed job the list shows, with what it left in the work folder, or every completed one,
/// with its files kept: gone from history, as `history` `delete` with `failed` or `completed`
/// makes it, except that the archive is left as it is, since the button counts only the list,
/// and that a folder a failed job's server step published to stays, as its single Delete keeps
/// it.
async fn bulk(visit: &Visit, which: Which, revision: &str) -> Response<Body> {
    let stale = || {
        reply::text(
            StatusCode::CONFLICT,
            "History changed. Check the list before trying again.",
        )
    };
    let Ok(revision) = revision.parse::<u64>() else {
        return stale();
    };
    let failed_ones = which == Which::Failed;
    match delete_confirmed_history(visit.app.store(), visit.app.dispatcher(), which, revision).await
    {
        Ok(None) => stale(),
        Ok(Some(taken)) => {
            let text = if failed_ones {
                format!(
                    "Deleted {taken} failed job{}.",
                    if taken == 1 { "" } else { "s" }
                )
            } else {
                format!(
                    "Removed {taken} completed job{} from history.",
                    if taken == 1 { "" } else { "s" }
                )
            };
            if visit.htmx {
                with_notice(reply::html(StatusCode::OK, String::new()), Kind::Ok, &text)
            } else {
                reply::redirect(&visit.at("/history"))
            }
        }
        Err(error) => failed(&error),
    }
}

/// Retry, as `mode=retry` does it: a new job downloads the failed one again, or the job runs its
/// script again on its folder.
async fn retry(visit: &Visit, id: &NzoId, password: &str) -> Response<Body> {
    let app = &visit.app;
    let retrier = Retrier::new(
        app.store(),
        app.live().engine(),
        app.adder().grabber(),
        app.dispatcher(),
    );
    let password = (!password.is_empty()).then_some(password);
    let name = match visit.app.store().job(id).await {
        Ok(Some(row)) => row.name,
        Ok(None) => return gone(visit),
        Err(error) => return failed(&error),
    };
    match retrier.retry(id, password).await {
        Ok(Retried::Script(_)) if visit.htmx => with_notice(
            reply::html(StatusCode::OK, String::new()),
            Kind::Ok,
            &format!("Running the script again for {name}."),
        ),
        Ok(Retried::Download(new)) if visit.htmx => reply::html(
            StatusCode::OK,
            render(&view::Retrying {
                id,
                new: &new,
                base: &visit.base,
                name: &name,
            }),
        ),
        Ok(_) => left(visit),
        Err(RetryError::NothingToRetry(_)) => reply::text(
            StatusCode::NOT_FOUND,
            "That job cannot be retried: it is not a failed job, or its NZB is gone.",
        ),
        Err(error @ RetryError::NoEngine(_)) => {
            tracing::warn!(%error, "a job could not be retried");
            reply::text(
                StatusCode::CONFLICT,
                "The job was not retried: fusenet has no news server yet. Add one in Settings, then try again.",
            )
        }
        Err(error @ RetryError::Discard { .. }) => {
            tracing::warn!(%error, "a job could not be retried");
            reply::text(
                StatusCode::CONFLICT,
                "The job was not retried: its work folder could not be cleared first. Try again.",
            )
        }
        Err(RetryError::Store(error)) => failed(&error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "SABnzbd_nzo_abcd1234";

    fn id() -> NzoId {
        NzoId::parse(ID).unwrap()
    }

    #[test]
    fn each_button_of_the_page_names_one_action() {
        assert_eq!(
            parse(&format!("/history/{ID}/retry")),
            Some(Action::Retry(id()))
        );
        assert_eq!(
            parse(&format!("/history/{ID}/archive")),
            Some(Action::Archive(id()))
        );
        assert_eq!(
            parse(&format!("/history/{ID}/delete")),
            Some(Action::Delete(id(), Files::Leftovers))
        );
        assert_eq!(
            parse(&format!("/history/{ID}/delete/files")),
            Some(Action::Delete(id(), Files::Delete))
        );
    }

    #[test]
    fn a_path_that_is_no_action_names_none() {
        for path in [
            "/history",
            "/history/",
            "/history/archive",
            "/history/SABnzbd_nzo_short/delete",
            "/history/SABnzbd_nzo_abcd1234",
            "/history/SABnzbd_nzo_abcd1234/",
            "/history/SABnzbd_nzo_abcd1234/explode",
            "/history/SABnzbd_nzo_abcd1234/retry/now",
            "/history/SABnzbd_nzo_abcd1234/archive/files",
            "/history/SABnzbd_nzo_abcd1234/delete/everything",
            "/history/SABnzbd_nzo_abcd1234/delete/files/now",
            "/history/SABnzbd_nzo_abcd1234/Delete",
            "/queue/SABnzbd_nzo_abcd1234/delete",
            "/history/..%2f/delete",
        ] {
            assert_eq!(parse(path), None, "{path}");
        }
    }
}
