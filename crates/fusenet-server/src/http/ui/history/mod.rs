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

use super::{Chrome, Visit};
use crate::dispatch::Files;
use crate::domain::NzoId;
use crate::http::pages::render;
use crate::http::reply;
use crate::retry::{Retrier, RetryError};
use crate::store::{Removal, Store, StoreError};
use model::{Filter, Listing, pages_of};

/// What a button of the page asks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Run the failed job again, as a new job.
    Retry(NzoId),
    /// Take the job out of the list and keep it in the archive.
    Archive(NzoId),
    /// Take the job out of history. `Files::Leftovers` removes what a failed job left in the
    /// work folder and keeps a completed job's folder; `Files::Delete` takes that folder too.
    Delete(NzoId, Files),
}

/// The action a path under `/history/` names, if it names one.
pub fn parse(path: &str) -> Option<Action> {
    let rest = path.strip_prefix("/history/")?;
    let parts: Vec<&str> = rest.split('/').collect();
    let [id, rest @ ..] = parts.as_slice() else {
        return None;
    };
    let id = NzoId::parse(id)?;
    match rest {
        ["retry"] => Some(Action::Retry(id)),
        ["archive"] => Some(Action::Archive(id)),
        ["delete"] => Some(Action::Delete(id, Files::Leftovers)),
        ["delete", "files"] => Some(Action::Delete(id, Files::Delete)),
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
        let last = pages_of(read.total);
        if page > last {
            page = last;
            continue;
        }
        return Ok(Listing::new(&read.jobs, read.total, page));
    }
}

/// The History page.
pub async fn page(visit: &Visit, chrome: &Chrome) -> Response<Body> {
    let filter = Filter::parse(&visit.params);
    let store = visit.app.store();
    // The counter before the list: a change in between leaves the page with a counter that is
    // behind its list, which the stream answers with one more fetch, and not the other way.
    let read_at = match store.history_counter().await {
        Ok(counter) => counter,
        Err(error) => return unread(&error),
    };
    let listing = match read(store, &filter).await {
        Ok(listing) => listing,
        Err(error) => return unread(&error),
    };
    let categories = view::category_options(&visit.snap.settings.categories, &filter.category);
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
        }),
    )
}

fn unread(error: &dyn std::fmt::Display) -> Response<Body> {
    tracing::warn!(%error, "the history page could not be read");
    reply::text(
        StatusCode::INTERNAL_SERVER_ERROR,
        "history could not be read",
    )
}

fn failed(error: &dyn std::fmt::Display) -> Response<Body> {
    tracing::warn!(%error, "the history page could not change history");
    reply::text(
        StatusCode::INTERNAL_SERVER_ERROR,
        "history could not be changed",
    )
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
pub async fn run(visit: &Visit, action: Action) -> Response<Body> {
    let app = &visit.app;
    let dispatcher = app.dispatcher();
    let done = match action {
        Action::Retry(id) => return retry(visit, &id).await,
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
        Ok(_) => left(visit),
        Err(error) => failed(&error),
    }
}

/// Retry: the failed job becomes a new job, as `mode=retry` makes it.
async fn retry(visit: &Visit, id: &NzoId) -> Response<Body> {
    let app = &visit.app;
    let retrier = Retrier::new(
        app.store(),
        app.live().engine(),
        app.adder().grabber(),
        app.dispatcher(),
    );
    match retrier.retry(id, None).await {
        Ok(_) => left(visit),
        Err(RetryError::NothingToRetry(_)) => reply::text(
            StatusCode::NOT_FOUND,
            "That job cannot be retried: it is not a failed job, or its NZB is gone.",
        ),
        Err(error @ (RetryError::NoEngine(_) | RetryError::Discard { .. })) => {
            tracing::warn!(%error, "a job could not be retried");
            reply::text(
                StatusCode::CONFLICT,
                "The job was not retried: its work folder could not be cleared first. Add a news server, or try again.",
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
