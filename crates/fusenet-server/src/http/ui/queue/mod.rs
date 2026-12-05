//! The Queue page: the page itself, and what its buttons do.
//!
//! ```text
//!   GET /queue, GET /  ──► hub.refresh ──► model::QueueState ──► view::Page
//!   POST /queue/...    ──► parse ──► Action ──► the dispatcher or the store ──► hub.refresh
//!                                                  └─► the row or the controls, as markup
//! ```
//!
//! A button posts with htmx (`HX-Request`) and gets the piece of the page it changed: the row, or
//! the pause button, or nothing for a row that is gone. A form that posts without htmx goes back
//! to the queue. Every change is the dispatcher's or the store's own call, the ones the SABnzbd
//! API uses, so a job is in the same state whichever door changed it.

pub mod model;
pub mod view;

use axum::body::Body;
use axum::http::{HeaderValue, Response, StatusCode};

use super::{Chrome, Visit};
use crate::add::Wanted;
use crate::dispatch::{DispatchError, Files};
use crate::domain::{Credential, NzoId, Priority, Timestamp};
use crate::http::ctx::field;
use crate::http::pages::render;
use crate::http::reply;
use crate::store::{Place, StoreError};

/// The longest a timed pause may be: a week.
const LONGEST_PAUSE: u64 = 7 * 24 * 60;

/// What a button of the page asks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    PauseAll,
    ResumeAll,
    /// Pause for this many minutes.
    PauseFor(u64),
    /// Add the link in the form.
    Add,
    Job(NzoId, JobAction),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobAction {
    Pause,
    Resume,
    Priority(Priority),
    Move(Place),
    Delete(Files),
}

fn number(text: &str) -> Option<i64> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// The action a path under `/queue/` names, if it names one.
pub fn parse(path: &str) -> Option<Action> {
    let rest = path.strip_prefix("/queue/")?;
    let parts: Vec<&str> = rest.split('/').collect();
    match parts.as_slice() {
        ["pause"] => Some(Action::PauseAll),
        ["resume"] => Some(Action::ResumeAll),
        ["add"] => Some(Action::Add),
        ["pause", minutes] => {
            let minutes = u64::try_from(number(minutes)?).ok()?;
            (1..=LONGEST_PAUSE)
                .contains(&minutes)
                .then_some(Action::PauseFor(minutes))
        }
        [id, rest @ ..] => {
            let id = NzoId::parse(id)?;
            let action = match rest {
                ["pause"] => JobAction::Pause,
                ["resume"] => JobAction::Resume,
                ["priority", n] => JobAction::Priority(Priority::from_number(number(n)?)?),
                ["move", "first"] => JobAction::Move(Place::First),
                ["move", "last"] => JobAction::Move(Place::Last),
                ["delete"] => JobAction::Delete(Files::Keep),
                ["delete", "files"] => JobAction::Delete(Files::Delete),
                _ => return None,
            };
            Some(Action::Job(id, action))
        }
        [] => None,
    }
}

/// The Queue page.
pub async fn page(visit: &Visit, chrome: &Chrome) -> Response<Body> {
    let frame = visit.app.hub().refresh().await;
    reply::html(
        StatusCode::OK,
        render(&view::Page {
            chrome,
            state: &frame.state,
            rev: format!("{:016x}", frame.state.digest()),
        }),
    )
}

fn gone() -> Response<Body> {
    reply::text(StatusCode::NOT_FOUND, "that job is not in the queue")
}

fn failed(error: &dyn std::fmt::Display) -> Response<Body> {
    tracing::warn!(%error, "the queue page could not change the queue");
    reply::text(
        StatusCode::INTERNAL_SERVER_ERROR,
        "the queue could not be changed",
    )
}

/// A job that moved on, or is gone, is not a failure of the button.
fn is_gone(error: &DispatchError) -> bool {
    matches!(
        error,
        DispatchError::Store(StoreError::JobMoved { .. } | StoreError::NoSuchJob(_))
    )
}

/// The row of `id` as it is now, or nothing when it has left the queue: an htmx swap of nothing
/// takes the old row away.
async fn row_now(visit: &Visit, id: &NzoId) -> Response<Body> {
    let frame = visit.app.hub().refresh().await;
    let markup = frame
        .state
        .row(id)
        .map(|row| view::row(&visit.base, row, false))
        .unwrap_or_default();
    reply::html(StatusCode::OK, markup)
}

/// The pause button and the notices as they are now.
async fn controls_now(visit: &Visit) -> Response<Body> {
    let frame = visit.app.hub().refresh().await;
    reply::html(
        StatusCode::OK,
        view::controls(&visit.base, &frame.state.controls, false),
    )
}

/// What a button that is not htmx goes back to.
fn back(visit: &Visit) -> Response<Body> {
    reply::redirect(&visit.at("/queue"))
}

/// Does what a button of the page asks, for a request that has passed the gate. `fields` is the
/// form it came with.
pub async fn run(visit: &Visit, action: Action, fields: &[(String, String)]) -> Response<Body> {
    let dispatcher = visit.app.dispatcher();
    match action {
        Action::PauseAll | Action::ResumeAll | Action::PauseFor(_) => {
            let done = match action {
                Action::PauseAll => dispatcher.pause_all(None).await,
                Action::PauseFor(minutes) => {
                    let until = Timestamp::now()
                        .secs()
                        .saturating_add(i64::try_from(minutes).unwrap_or(0).saturating_mul(60));
                    dispatcher
                        .pause_all(Some(Timestamp::from_secs(until)))
                        .await
                }
                _ => dispatcher.resume_all().await,
            };
            match done {
                Ok(_) if visit.htmx => controls_now(visit).await,
                Ok(_) => back(visit),
                Err(error) => failed(&error),
            }
        }
        Action::Add => add(visit, field(fields, "url")).await,
        Action::Job(id, job) => {
            let done = match job {
                JobAction::Pause => dispatcher.pause_job(&id).await,
                JobAction::Resume => dispatcher.resume_job(&id).await,
                JobAction::Priority(priority) => visit
                    .app
                    .store()
                    .set_priority(&id, priority)
                    .await
                    .map(|_| dispatcher.wake())
                    .map_err(DispatchError::from),
                JobAction::Move(place) => visit
                    .app
                    .store()
                    .move_job(&id, place)
                    .await
                    .map(|()| dispatcher.wake())
                    .map_err(DispatchError::from),
                JobAction::Delete(files) => dispatcher
                    .delete_queued(vec![id.clone()], files)
                    .await
                    .map(|_| ()),
            };
            match done {
                Ok(()) if visit.htmx => row_now(visit, &id).await,
                Ok(()) => back(visit),
                Err(error) if is_gone(&error) => gone(),
                Err(error) => failed(&error),
            }
        }
    }
}

/// The form's link: added as a job that fetches it, with the category and priority the settings
/// give a job with no say of its own. The row arrives by the stream.
async fn add(visit: &Visit, link: &str) -> Response<Body> {
    let link = link.trim();
    let lower = link.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://"))
        || link.contains(char::is_whitespace)
    {
        return reply::text(
            StatusCode::BAD_REQUEST,
            "That is not a link to an NZB. It must start with http:// or https://.",
        );
    }
    match visit
        .app
        .adder()
        .url(&visit.snap, link, &Wanted::default(), Credential::Full)
        .await
    {
        Ok(_) if visit.htmx => {
            let mut response = reply::html(
                StatusCode::OK,
                render(&view::Added {
                    message: "Added. The job appears in the queue in a moment.",
                }),
            );
            response
                .headers_mut()
                .insert("hx-trigger", HeaderValue::from_static("fusenet:added"));
            response
        }
        Ok(_) => back(visit),
        Err(error) => failed(&error),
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
        assert_eq!(parse("/queue/pause"), Some(Action::PauseAll));
        assert_eq!(parse("/queue/resume"), Some(Action::ResumeAll));
        assert_eq!(parse("/queue/add"), Some(Action::Add));
        assert_eq!(parse("/queue/pause/15"), Some(Action::PauseFor(15)));
        let job = |action| Some(Action::Job(id(), action));
        assert_eq!(parse(&format!("/queue/{ID}/pause")), job(JobAction::Pause));
        assert_eq!(
            parse(&format!("/queue/{ID}/resume")),
            job(JobAction::Resume)
        );
        assert_eq!(
            parse(&format!("/queue/{ID}/priority/2")),
            job(JobAction::Priority(Priority::Force))
        );
        assert_eq!(
            parse(&format!("/queue/{ID}/priority/-1")),
            job(JobAction::Priority(Priority::Low))
        );
        assert_eq!(
            parse(&format!("/queue/{ID}/move/first")),
            job(JobAction::Move(Place::First))
        );
        assert_eq!(
            parse(&format!("/queue/{ID}/move/last")),
            job(JobAction::Move(Place::Last))
        );
        assert_eq!(
            parse(&format!("/queue/{ID}/delete")),
            job(JobAction::Delete(Files::Keep))
        );
        assert_eq!(
            parse(&format!("/queue/{ID}/delete/files")),
            job(JobAction::Delete(Files::Delete))
        );
    }

    #[test]
    fn a_path_that_is_no_action_names_none() {
        for path in [
            "/queue",
            "/queue/",
            "/queue/pause/",
            "/queue/pause/0",
            "/queue/pause/-5",
            "/queue/pause/+5",
            "/queue/pause/5x",
            "/queue/pause/10081",
            "/queue/pause/99999999999999999999999",
            "/queue/add/x",
            "/queue/nonsense",
            "/queue/SABnzbd_nzo_short/pause",
            "/queue/SABnzbd_nzo_abcd1234",
            "/queue/SABnzbd_nzo_abcd1234/",
            "/queue/SABnzbd_nzo_abcd1234/explode",
            "/queue/SABnzbd_nzo_abcd1234/pause/now",
            "/queue/SABnzbd_nzo_abcd1234/priority",
            "/queue/SABnzbd_nzo_abcd1234/priority/3",
            "/queue/SABnzbd_nzo_abcd1234/priority/-2",
            "/queue/SABnzbd_nzo_abcd1234/priority/+1",
            "/queue/SABnzbd_nzo_abcd1234/priority/high",
            "/queue/SABnzbd_nzo_abcd1234/move/up",
            "/queue/SABnzbd_nzo_abcd1234/delete/everything",
            "/history/SABnzbd_nzo_abcd1234/pause",
            "/queue/..%2f/pause",
        ] {
            assert_eq!(parse(path), None, "{path}");
        }
    }

    #[test]
    fn the_longest_timed_pause_is_a_week() {
        assert_eq!(parse("/queue/pause/10080"), Some(Action::PauseFor(10_080)));
        assert_eq!(parse("/queue/pause/1"), Some(Action::PauseFor(1)));
    }
}
