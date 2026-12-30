//! The History page: finished jobs, newest first, and what its buttons do.
//!
//! ```text
//!   GET /history?search=&category=&failed=1&archived=1&page=2
//!        ──► Filter ──► store.history ──► Listing ──► view::Page
//!   POST /history/{id}/retry | archive | delete | delete/files
//!        ──► parse ──► Action ──► the dispatcher, the retrier ──► nothing: the row leaves
//!   POST /history/bulk/retry | failed | completed?<the filters>&counted=N.T.D
//!        ──► the jobs the page counted, or 409 ──► a notice that says how many
//!   GET /history/{id}/ended ──► 204 until the retried job ends, then a notice that says how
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

mod availability;
pub mod model;
pub mod view;

use axum::body::Body;
use axum::http::{Response, StatusCode};

use super::notice::{Kind, with_notice};
use super::{Chrome, Visit, watched};
use crate::app::AppState;
use crate::dispatch::{DispatchError, Files};
use crate::domain::NzoId;
use crate::http::ctx::field;
use crate::http::pages::render;
use crate::http::reply;
use crate::retry::{Retried, Retrier, RetryError};
use crate::store::{Counted, Removal, Store, StoreError, Taking};
use model::{Entry, Filter, How, Listing, pages_of};

/// What a button of the page asks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Run the failed job again, as a new job.
    Retry(NzoId),
    Dismiss(NzoId),
    RestoreAttention(NzoId),
    DismissShown,
    RetryShown,
    Availability(NzoId),
    /// Take the job out of the list and keep it in the archive.
    Archive(NzoId),
    /// Bring an archived job back to the list.
    Unarchive(NzoId),
    /// Retry the failed jobs, or take the failed or the completed ones out of history: those the
    /// list shows, on every page of it.
    Bulk(Taking),
    /// Take the job out of history. `Files::Leftovers` removes what a failed job left in the
    /// work folder and keeps a completed job's folder; `Files::Delete` takes that folder too.
    Delete(NzoId, Files),
}

/// The action a path under `/history/` names, if it names one.
pub fn parse(path: &str) -> Option<Action> {
    let rest = path.strip_prefix("/history/")?;
    let parts: Vec<&str> = rest.split('/').collect();
    match parts.as_slice() {
        ["bulk", "retry-shown"] => return Some(Action::RetryShown),
        ["bulk", "dismiss"] => return Some(Action::DismissShown),
        ["bulk", "retry"] => return Some(Action::Bulk(Taking::Retryable)),
        ["bulk", "failed"] => return Some(Action::Bulk(Taking::Failed)),
        ["bulk", "completed"] => return Some(Action::Bulk(Taking::Completed)),
        _ => {}
    }
    let [id, rest @ ..] = parts.as_slice() else {
        return None;
    };
    let id = NzoId::parse(id)?;
    match rest {
        ["retry"] => Some(Action::Retry(id)),
        ["availability"] => Some(Action::Availability(id)),
        ["dismiss"] => Some(Action::Dismiss(id)),
        ["restore-attention"] => Some(Action::RestoreAttention(id)),
        ["archive"] => Some(Action::Archive(id)),
        ["delete"] => Some(Action::Delete(id, Files::Leftovers)),
        ["delete", "files"] => Some(Action::Delete(id, Files::Delete)),
        ["unarchive"] => Some(Action::Unarchive(id)),
        _ => None,
    }
}

/// Both the server and the browser need the id. The server finds the page
/// and tab, then the browser scrolls to the row.
pub(crate) fn job_link(id: &NzoId) -> String {
    format!("/history?job={id}#job-{id}")
}

async fn read(
    app: &AppState,
    filter: &mut Filter,
    target: Option<&NzoId>,
) -> Result<Listing, StoreError> {
    let store = app.store();
    let read = if let Some(id) = target
        && let Some((page, archived, read)) =
            store.history_containing(id.clone(), filter.size).await?
    {
        *filter = Filter {
            page,
            archived,
            size: filter.size,
            ..Filter::default()
        };
        read
    } else {
        loop {
            let Some(query) = filter.query(filter.page) else {
                return Ok(Listing::none());
            };
            let read = store.history(query).await?;
            let last = pages_of(read.total, filter.size);
            if filter.page <= last {
                break read;
            }
            filter.page = last;
        }
    };
    let mut listing = Listing::sized(&read.jobs, read.total, filter.page, filter.size);
    let mut watched = watched::of_jobs(app.series(), app.movies(), &read.jobs).await;
    for entry in &mut listing.entries {
        entry.dismissed = read.dismissed.contains(&entry.id);
        entry.set_watch(watched.remove(&entry.id));
        entry.check_script_folder().await;
    }
    Ok(listing)
}

/// What each bulk act takes of the list `filter` asks for, which is nothing in the archive.
async fn counts(store: &Store, filter: &Filter) -> Result<view::Counts, StoreError> {
    let Some(query) = filter.query(1).filter(|_| !filter.archived) else {
        return Ok(view::Counts::default());
    };
    Ok(view::Counts {
        retryable: store
            .count_history(query.clone(), Taking::Retryable)
            .await?,
        failed: store.count_history(query.clone(), Taking::Failed).await?,
        completed: store.count_history(query, Taking::Completed).await?,
    })
}

pub async fn page(visit: &Visit, chrome: &Chrome) -> Response<Body> {
    let mut filter = Filter::parse(&visit.params);
    let target = visit.params.get("job").and_then(NzoId::parse);
    let store = visit.app.store();
    // The counter before the list: a change in between leaves the page with a counter that is
    // behind its list, which the stream answers with one more fetch, and not the other way.
    let read_at = match store.history_counter().await {
        Ok(counter) => counter,
        Err(error) => return unread(&error),
    };
    let listing = match read(&visit.app, &mut filter, target.as_ref()).await {
        Ok(listing) => listing,
        Err(error) => return unread(&error),
    };
    let categories = view::category_options(&visit.snap.settings.categories, &filter.category);
    let counts = match counts(store, &filter).await {
        Ok(counts) => counts,
        Err(error) => return unread(&error),
    };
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
            open: target.as_ref().filter(|_| !visit.htmx).map(NzoId::as_str),
            refresh: match &target {
                Some(id) if listing.entries.iter().any(|entry| &entry.id == id) => {
                    format!("{}/history?job={id}&size={}", chrome.base, filter.size)
                }
                _ => filter.href(&chrome.base, listing.page),
            },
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
            acts: view::acts(&filter, &chrome.base, &counts),
            archived_total: store.archived_total().await.unwrap_or_default(),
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

/// Take the occurrences the reader confirmed. Reading the page again could
/// silently substitute a different job, or the next failure of the same job.
fn occurrences(fields: &[(String, String)]) -> Option<Vec<(NzoId, i64)>> {
    let mut shown = Vec::new();
    for (_, value) in fields.iter().filter(|(name, _)| name == "occurrence") {
        let (id, finished) = value.split_once(':')?;
        let id = NzoId::parse(id)?;
        if shown.len() >= super::attention::FAILURE_PAGE
            || shown.iter().any(|(seen, _)| seen == &id)
        {
            return None;
        }
        shown.push((id, finished.parse().ok()?));
    }
    (!shown.is_empty()).then_some(shown)
}

/// Does what a button of the page asks, for a request that has passed the gate.
pub async fn run(visit: &Visit, action: Action, fields: &[(String, String)]) -> Response<Body> {
    let app = &visit.app;
    let dispatcher = app.dispatcher();
    let unarchiving = matches!(action, Action::Unarchive(_));
    let removing = match &action {
        Action::Archive(id) | Action::Delete(id, _) => Some(id.clone()),
        _ => None,
    };
    let page;
    let back = match field(fields, "from") {
        "home" => "/",
        "system" => match field(fields, "failures").parse::<usize>() {
            Ok(number) if number > 1 => {
                page = format!("/system/status?failures={number}#health");
                &page
            }
            _ => "/system/status#health",
        },
        _ => "/history",
    };
    let done = match action {
        Action::Availability(id) => return availability::check(app, &id).await,
        Action::RetryShown => {
            let Some(shown) = occurrences(fields) else {
                return reply::text(StatusCode::BAD_REQUEST, "Invalid failure list");
            };
            let Some(kind) = crate::domain::FailKind::parse(field(fields, "cause"))
                .filter(|k| k.shared_problem())
            else {
                return reply::text(StatusCode::BAD_REQUEST, "Invalid retry group");
            };
            let asked = shown.len();
            let reviewed = crate::store::ReviewedFailures { kind, shown };
            return match retrier(visit).retry_shown(reviewed).await {
                Ok(runs) => {
                    let retried = runs.len();
                    let skipped = asked.saturating_sub(retried);
                    let mut path = format!("/system/status?retried={retried}&skipped={skipped}");
                    if let Ok(n) = field(fields, "failures").parse::<usize>()
                        && n > 1
                    {
                        path.push_str(&format!("&failures={n}"));
                    }
                    path.push_str("#health");
                    reply::redirect(&visit.at(&path))
                }
                Err(error) => failed(&error),
            };
        }
        Action::DismissShown => {
            let Some(shown) = occurrences(fields) else {
                return reply::text(StatusCode::BAD_REQUEST, "Invalid failure list");
            };
            return match app.store().dismiss_failures(shown).await {
                Ok(_) => reply::redirect(&visit.at(back)),
                Err(error) => failed(&error),
            };
        }
        Action::RestoreAttention(id) => {
            let Ok(finished) = field(fields, "finished").parse::<i64>() else {
                return reply::text(StatusCode::BAD_REQUEST, "Invalid failure time");
            };
            return match app.store().restore_attention(id, finished).await {
                Ok(true) => reply::redirect(&visit.at("/history?failed=1")),
                Ok(false) => reply::text(StatusCode::CONFLICT, "This failure has changed."),
                Err(error) => failed(&error),
            };
        }
        Action::Dismiss(id) => {
            let Ok(finished) = field(fields, "finished").parse::<i64>() else {
                return reply::text(StatusCode::BAD_REQUEST, "Invalid failure time");
            };
            return match app.store().dismiss_failure(&id, finished).await {
                Ok(_) => reply::redirect(&visit.at(back)),
                Err(error) => failed(&error),
            };
        }
        Action::Retry(id) => return retry(visit, &id, field(fields, "password"), back).await,
        Action::Bulk(which) => return bulk(visit, which).await,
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
        Ok(removed) if removed.is_empty() && !unarchiving => {
            if let Some(id) = removing
                && let Ok(Some(offer)) = app.store().unfiled_job(id).await
                && offer.pending.is_some()
            {
                return reply::message(StatusCode::CONFLICT, "Manual import pending");
            }
            gone(visit)
        }
        Ok(_) => left(visit),
        Err(error) => failed(&error),
    }
}

/// How many jobs one command of the dispatcher takes out of history: it looks at the queue
/// between two.
const BULK_PAGE: usize = 500;

/// The jobs a bulk act takes: those the page counted when it asked, or a sentence when they are
/// not the same any more, so that nothing goes that the reader did not see counted.
async fn asked_for(
    visit: &Visit,
    taking: Taking,
    nothing: &'static str,
) -> Result<Vec<NzoId>, Response<Body>> {
    let changed = || {
        reply::message(
            StatusCode::CONFLICT,
            format!("{nothing}: history has changed."),
        )
    };
    let filter = Filter::parse(&visit.params);
    let counted = visit.params.get("counted").and_then(Counted::parse);
    let (Some(counted), Some(query)) = (counted, filter.query(1).filter(|_| !filter.archived))
    else {
        return Err(changed());
    };
    match visit
        .app
        .store()
        .counted_history(query, taking, counted)
        .await
    {
        Ok(Some(ids)) => Ok(ids),
        Ok(None) => Err(changed()),
        Err(error) => Err(failed(&error)),
    }
}

/// Takes `ids` out of history for good, and says how many went.
async fn remove(visit: &Visit, ids: &[NzoId], files: Files) -> Result<usize, DispatchError> {
    let mut taken = 0;
    for page in ids.chunks(BULK_PAGE) {
        taken += visit
            .app
            .dispatcher()
            .delete_history(page.to_vec(), Removal::Delete, files)
            .await?
            .len();
    }
    Ok(taken)
}

/// Retry all failed, Delete all failed or Remove completed, for the jobs the list shows. A failed
/// job goes with what it left in the work folder and a completed one keeps its files; a folder a
/// failed job's server step published to stays, as the row's own Delete keeps it.
async fn bulk(visit: &Visit, taking: Taking) -> Response<Body> {
    let nothing = match taking {
        Taking::Retryable => "Nothing was retried",
        Taking::Failed => "Nothing was deleted",
        Taking::Completed => "Nothing was removed",
    };
    let ids = match asked_for(visit, taking, nothing).await {
        Ok(ids) => ids,
        Err(refused) => return refused,
    };
    let said = match taking {
        Taking::Retryable => match retrier(visit).retry_each(&ids).await {
            Ok(runs) if runs.is_empty() => {
                return reply::message(
                    StatusCode::CONFLICT,
                    format!("{} could not be retried.", view::jobs(ids.len() as u64)),
                );
            }
            Ok(runs) => {
                let left = ids.len().saturating_sub(runs.len());
                let mut said = format!("Retrying {}.", view::jobs(runs.len() as u64));
                if left > 0 {
                    said.push_str(&format!(" {left} could not be retried."));
                }
                Ok(said)
            }
            Err(error) => Err(error.to_string()),
        },
        Taking::Failed => remove(visit, &ids, Files::Leftovers)
            .await
            .map(|taken| format!("Deleted {}.", view::counted(taken as u64, "failed")))
            .map_err(|error| error.to_string()),
        Taking::Completed => remove(visit, &ids, Files::Keep)
            .await
            .map(|taken| {
                format!(
                    "Removed {} from history.",
                    view::counted(taken as u64, "completed")
                )
            })
            .map_err(|error| error.to_string()),
    };
    match said {
        Ok(text) if visit.htmx => {
            with_notice(reply::html(StatusCode::OK, String::new()), Kind::Ok, &text)
        }
        Ok(_) => reply::redirect(&visit.at("/history")),
        Err(error) => failed(&error),
    }
}

fn retrier(visit: &Visit) -> Retrier<'_> {
    let app = &visit.app;
    Retrier::new(
        app.store(),
        app.live().engine(),
        app.adder().grabber(),
        app.dispatcher(),
    )
}

/// The job a Retry's line follows, when `path` is what the line asks for.
pub fn followed(path: &str) -> Option<NzoId> {
    NzoId::parse(path.strip_prefix("/history/")?.strip_suffix("/ended")?)
}

/// What the line a Retry left asks when history changes: nothing to swap while the job `id` that
/// it made runs, and then no line and a notice that says how the job ended.
pub async fn ended(visit: &Visit, id: &NzoId) -> Response<Body> {
    let row = match visit.app.store().job(id).await {
        Ok(row) => row,
        Err(error) => return unread(&error),
    };
    let gone = reply::html(StatusCode::OK, String::new());
    let Some(row) = row else {
        return gone;
    };
    let Some(entry) = Entry::of(&row) else {
        return reply::empty(StatusCode::NO_CONTENT);
    };
    match entry.how {
        How::Completed => with_notice(gone, Kind::Ok, &format!("{} completed.", entry.name)),
        How::Failed => with_notice(
            gone,
            Kind::Error,
            &format!(
                "{} failed. {}",
                entry.name,
                entry.reason().unwrap_or_default()
            ),
        ),
    }
}

/// Retry, as `mode=retry` does it: a new job downloads the failed one again, or the job runs its
/// script again on its folder.
async fn retry(visit: &Visit, id: &NzoId, password: &str, back: &str) -> Response<Body> {
    let password = (!password.is_empty()).then_some(password);
    let name = match visit.app.store().job(id).await {
        Ok(Some(row)) => row.name,
        Ok(None) => return gone(visit),
        Err(error) => return failed(&error),
    };
    match retrier(visit).retry(id, password).await {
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
        Ok(_) => reply::redirect(&visit.at(back)),
        Err(RetryError::NothingToRetry(_)) => reply::text(
            StatusCode::NOT_FOUND,
            "That job cannot be retried. Check that it failed and its saved NZB is intact.",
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
        for (kind, taking) in [
            ("retry", Taking::Retryable),
            ("failed", Taking::Failed),
            ("completed", Taking::Completed),
        ] {
            assert_eq!(
                parse(&format!("/history/bulk/{kind}")),
                Some(Action::Bulk(taking))
            );
        }
        assert_eq!(followed(&format!("/history/{ID}/ended")), Some(id()));
        assert_eq!(followed(&format!("/history/{ID}")), None);
        assert_eq!(followed("/history/ended"), None);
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
