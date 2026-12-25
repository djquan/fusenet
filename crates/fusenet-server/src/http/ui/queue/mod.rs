//! The Queue page: the page itself, and what its buttons do.
//!
//! ```text
//!   GET /queue, GET /  ──► hub.refresh ──► model::QueueState ──► view::Page
//!   POST /queue/...    ──► parse ──► Action ──► the dispatcher or the store ──► hub.refresh
//!                                                  └─► the row or the controls, as markup
//!   POST /queue/upload ──► the body is one NZB ──► staged ──► Adder::file, as `addfile` does
//!                                                  └─► one sentence, which the script shows
//! ```
//!
//! A button posts with htmx (`HX-Request`) and gets the piece of the page it changed: the row, or
//! the pause button, or nothing for a row that is gone. A form that posts without htmx goes back
//! to the queue. Every change is the dispatcher's or the store's own call, the ones the SABnzbd
//! API uses, so a job is in the same state whichever door changed it.

pub mod model;
pub mod view;

use axum::body::Body;
use axum::http::{HeaderMap, HeaderValue, Response, StatusCode};

use fusenet::ByteRate;
use fusenet::nzb::ParseError;

use super::hub::host_of;
use super::notice::{Kind, with_notice};
use super::{Chrome, Visit};
use crate::add::{AddError, IntakeError, Wanted};
use crate::dispatch::{DispatchError, Files};
use crate::domain::order::{self, SwitchTo};
use crate::domain::{Credential, JobRow, NzoId, Pp, Priority, Timestamp};
use crate::http::api::Call;
use crate::http::body::{Refusal, UPLOAD_CAP, stage_body};
use crate::http::ctx::field;
use crate::http::edit as edits;
use crate::http::pages::render;
use crate::http::reply;
use crate::http::sab::speed::{Resolved, SpeedLimit};
use crate::settings::set_rate_limit;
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
    /// Hold the speed to the limit the form names, or lift it.
    Speed,
    /// Do this to each job of the form's `ids`.
    Bulk(Bulk),
    /// Add the link in the form.
    Add,
    /// Add the file the request's body is.
    Upload,
    Job(NzoId, JobAction),
}

/// What the bar over a selection of jobs does to each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bulk {
    Pause,
    Resume,
    /// To the priority the form's `value` names.
    Priority,
    /// To the category the form's `value` names.
    Category,
    Delete,
}

/// A step of one place in the queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Up,
    Down,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobAction {
    Pause,
    Resume,
    Priority(Priority),
    Move(Place),
    /// One place up or down.
    Step(Step),
    /// Takes the job and what it downloaded so far: the page has one delete.
    Delete,
    /// The category the form's `value` names, `*` for the default.
    Category,
    /// The post-processing level the form's `value` names, 0 to 3.
    Pp,
    /// The name and password of the form.
    Rename,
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
        ["speed"] => Some(Action::Speed),
        ["bulk", what] => Some(Action::Bulk(match *what {
            "pause" => Bulk::Pause,
            "resume" => Bulk::Resume,
            "priority" => Bulk::Priority,
            "category" => Bulk::Category,
            "delete" => Bulk::Delete,
            _ => return None,
        })),
        ["add"] => Some(Action::Add),
        ["upload"] => Some(Action::Upload),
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
                ["move", "up"] => JobAction::Step(Step::Up),
                ["move", "down"] => JobAction::Step(Step::Down),
                ["delete"] => JobAction::Delete,
                ["category"] => JobAction::Category,
                ["pp"] => JobAction::Pp,
                ["rename"] => JobAction::Rename,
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
    let categories = visit
        .snap
        .settings
        .categories
        .iter()
        .map(|category| category.name.as_str())
        .filter(|name| *name != "*")
        .collect();
    reply::html(
        StatusCode::OK,
        render(&view::Page {
            chrome,
            state: &frame.state,
            rev: format!("{:016x}", frame.state.digest()),
            categories,
            upload_cap: UPLOAD_CAP,
            torrents: visit.snap.settings.torrents.is_some(),
        }),
    )
}

/// A row whose job has left the queue: nothing, which the swap puts in the row's place, and a
/// notice that says why (D27).
fn gone() -> Response<Body> {
    with_notice(
        reply::html(StatusCode::OK, String::new()),
        Kind::Ok,
        "That job has already left the queue.",
    )
}

fn failed(error: &dyn std::fmt::Display) -> Response<Body> {
    tracing::warn!(%error, "the queue page could not change the queue");
    reply::text(
        StatusCode::INTERNAL_SERVER_ERROR,
        "The queue could not be changed. Try again.",
    )
}

/// A job that moved on, or is gone, is not a failure of the button.
fn is_gone(error: &DispatchError) -> bool {
    matches!(
        error,
        DispatchError::Store(StoreError::JobMoved { .. } | StoreError::NoSuchJob(_))
    )
}

/// Says which frame an answer is of (`X-Frame`), which the page compares with what its stream told.
fn of_frame(mut response: Response<Body>, seq: u64) -> Response<Body> {
    response
        .headers_mut()
        .insert("x-frame", HeaderValue::from(seq));
    response
}

/// The row of `id` as it is now, or nothing and a notice when it has left the queue: an htmx swap
/// of nothing takes the old row away.
async fn row_now(visit: &Visit, id: &NzoId) -> Response<Body> {
    let frame = visit.app.hub().refresh().await;
    match frame.state.row(id) {
        Some(row) => of_frame(
            reply::html(StatusCode::OK, view::row(&visit.base, row, false)),
            frame.seq,
        ),
        None => gone(),
    }
}

/// Where Move to the top or to the bottom put a job: `Up.Next is next in line.`, or, when jobs of
/// another priority are beyond it, `Up.Next is first among Normal jobs; High jobs stay above it.`
fn landed(state: &model::QueueState, id: &NzoId, place: Place) -> Option<String> {
    let row = state.row(id)?;
    let priority = row.fixed.priority;
    let mut beyond: Vec<Priority> = state
        .rows
        .iter()
        .map(|other| other.fixed.priority)
        .filter(|other| match place {
            Place::First => *other > priority,
            Place::Last => *other < priority,
        })
        .collect();
    beyond.sort_by_key(|priority| std::cmp::Reverse(*priority));
    beyond.dedup();
    let names: Vec<&str> = beyond
        .into_iter()
        .map(crate::http::sab::slot::priority_name)
        .collect();
    let name = &row.fixed.name;
    let Some((last, rest)) = names.split_last() else {
        return Some(match place {
            Place::First if row.fixed.next => format!("{name} is next in line."),
            Place::First => format!("{name} is at the top."),
            Place::Last => format!("{name} is at the bottom."),
        });
    };
    let others = if rest.is_empty() {
        (*last).to_owned()
    } else {
        format!("{} and {last}", rest.join(", "))
    };
    let (end, side) = match place {
        Place::First => ("first", "above"),
        Place::Last => ("last", "below"),
    };
    Some(format!(
        "{name} is {end} among {} jobs; {others} jobs stay {side} it.",
        row.priority_name()
    ))
}

/// The pause button and the notices as they are now.
async fn controls_now(visit: &Visit) -> Response<Body> {
    let frame = visit.app.hub().refresh().await;
    of_frame(
        reply::html(
            StatusCode::OK,
            view::controls(&visit.base, &frame.state.controls, false),
        ),
        frame.seq,
    )
}

/// What a button that is not htmx goes back to.
fn back(visit: &Visit) -> Response<Body> {
    reply::redirect(&visit.at("/queue"))
}

/// What a request that adds a file brings: its headers, which say how long the file is, and its
/// body, which is the file. The gate has not read it.
pub struct Incoming {
    pub headers: HeaderMap,
    pub body: Body,
}

/// Does what a button of the page asks, for a request that has passed the gate. `fields` is the
/// form it came with, and `incoming` the request's headers and body, which only a file's
/// upload reads.
pub async fn run(
    visit: &Visit,
    action: Action,
    fields: &[(String, String)],
    incoming: Incoming,
) -> Response<Body> {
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
        Action::Speed => speed(visit, fields).await,
        Action::Bulk(what) => bulk(visit, what, fields).await,
        Action::Add => add(visit, fields).await,
        Action::Upload => upload(visit, incoming).await,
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
                JobAction::Step(step) => step_job(visit, &id, step).await,
                JobAction::Delete => dispatcher
                    .delete_queued(vec![id.clone()], Files::Delete)
                    .await
                    .map(|_| ()),
                JobAction::Category | JobAction::Pp | JobAction::Rename => {
                    return edit(visit, &id, job, fields).await;
                }
            };
            match done {
                Ok(()) if visit.htmx && job == JobAction::Delete => {
                    reply::html(StatusCode::OK, String::new())
                }
                Ok(()) if visit.htmx => {
                    let row = row_now(visit, &id).await;
                    let JobAction::Move(place) = job else {
                        return row;
                    };
                    match landed(&visit.app.hub().latest().state, &id, place) {
                        Some(text) => with_notice(row, Kind::Ok, &text),
                        None => row,
                    }
                }
                Ok(()) => back(visit),
                Err(error) if is_gone(&error) => gone(),
                Err(error) => failed(&error),
            }
        }
    }
}

/// Whether `name` is the default category or one of the settings'.
fn known_category(visit: &Visit, name: &str) -> bool {
    name == "*"
        || visit
            .snap
            .settings
            .categories
            .iter()
            .any(|category| category.name == name)
}

/// Counts a job that was changed, and lets one that is gone pass.
fn tally(done: &mut usize, result: Result<(), DispatchError>) -> Result<(), DispatchError> {
    match result {
        Ok(()) => {
            *done += 1;
            Ok(())
        }
        Err(error) if is_gone(&error) => Ok(()),
        Err(error) => Err(error),
    }
}

/// `1 job`, `3 jobs`.
fn jobs(count: usize) -> String {
    format!("{count} job{}", if count == 1 { "" } else { "s" })
}

/// One place up or down in the order the queue runs in. At the top or the bottom it is nothing
/// to do, and no error.
async fn step_job(visit: &Visit, id: &NzoId, step: Step) -> Result<(), DispatchError> {
    let moved = id.clone();
    let place = move |rows: &[JobRow]| {
        let at = rows.iter().position(|row| row.nzo_id == moved)?;
        let to = match step {
            Step::Up => at.checked_sub(1)?,
            Step::Down => at + 1,
        };
        let done = order::switch(rows, &moved, &SwitchTo::Index(i64::try_from(to).ok()?))?;
        Some((done.order, ()))
    };
    visit.app.store().reorder(place).await?;
    visit.app.dispatcher().wake();
    Ok(())
}

/// What the bar over a selection does: the same change the row's own button makes, to each job
/// of `ids`. A job that is gone is skipped. The answer is a notice that says how many.
async fn bulk(visit: &Visit, what: Bulk, fields: &[(String, String)]) -> Response<Body> {
    let mut ids: Vec<NzoId> = Vec::new();
    for id in field(fields, "ids").split(',').filter_map(NzoId::parse) {
        if !ids.contains(&id) && ids.len() < BULK_MOST {
            ids.push(id);
        }
    }
    if ids.is_empty() {
        return reply::text(StatusCode::BAD_REQUEST, "Select a job first.");
    }
    let value = field(fields, "value");
    let dispatcher = visit.app.dispatcher();
    let mut done = 0usize;
    let outcome: Result<&str, DispatchError> = async {
        match what {
            Bulk::Pause => {
                for id in &ids {
                    tally(&mut done, dispatcher.pause_job(id).await)?;
                }
                Ok("Paused")
            }
            Bulk::Resume => {
                for id in &ids {
                    tally(&mut done, dispatcher.resume_job(id).await)?;
                }
                Ok("Resumed")
            }
            Bulk::Priority => {
                let Some(priority) = value.parse().ok().and_then(Priority::from_number) else {
                    return Ok("");
                };
                for id in &ids {
                    tally(
                        &mut done,
                        visit
                            .app
                            .store()
                            .set_priority(id, priority)
                            .await
                            .map(|_| ())
                            .map_err(DispatchError::from),
                    )?;
                }
                dispatcher.wake();
                Ok("Set the priority of")
            }
            Bulk::Category => {
                if !known_category(visit, value) {
                    return Ok("");
                }
                let call = Call::inside(&visit.app, &visit.snap);
                let names: Vec<String> = ids.iter().map(|id| id.as_str().to_owned()).collect();
                edits::change_category(&call, &names, value).await?;
                done = ids.len();
                Ok("Moved")
            }
            Bulk::Delete => {
                done = dispatcher
                    .delete_queued(ids.clone(), Files::Delete)
                    .await?
                    .len();
                Ok("Deleted")
            }
        }
    }
    .await;
    match outcome {
        Ok("") => reply::text(
            StatusCode::BAD_REQUEST,
            match what {
                Bulk::Priority => "The priority is Force, High, Normal or Low.",
                _ => "That category is not in the settings.",
            },
        ),
        Ok(verb) => with_notice(
            of_frame(
                reply::html(StatusCode::OK, String::new()),
                visit.app.hub().refresh().await.seq,
            ),
            Kind::Ok,
            &format!("{verb} {}.", jobs(done)),
        ),
        Err(error) => failed(&error),
    }
}

/// The most jobs one bulk action takes: a queue of hundreds, and no more.
const BULK_MOST: usize = 1000;

/// What the row menu's edits ask: a category, a post-processing level, or a name with a password.
/// Each is the change the SABnzbd API's `change_cat`, `change_opts` and `rename` make, through the
/// same helpers, and the answer is the row as it is now.
async fn edit(
    visit: &Visit,
    id: &NzoId,
    job: JobAction,
    fields: &[(String, String)],
) -> Response<Body> {
    let call = Call::inside(&visit.app, &visit.snap);
    let ids = [id.as_str().to_owned()];
    let value = field(fields, "value");
    let done = match job {
        JobAction::Category => {
            if !known_category(visit, value) {
                return reply::text(
                    StatusCode::BAD_REQUEST,
                    "That category is not in the settings.",
                );
            }
            edits::change_category(&call, &ids, value).await
        }
        JobAction::Pp => match value.parse().ok().and_then(Pp::from_number) {
            Some(pp) => edits::change_pp(&call, &ids, pp).await,
            None => {
                return reply::text(
                    StatusCode::BAD_REQUEST,
                    "Post-processing is 0 (download only) to 3 (repair, unpack, delete archives).",
                );
            }
        },
        _ => {
            let name = field(fields, "name").trim();
            if name.is_empty() {
                return reply::text(StatusCode::BAD_REQUEST, "Enter a name for the job.");
            }
            // A form with no password field keeps the job's passwords; an empty one clears them.
            let password = fields
                .iter()
                .find(|(key, _)| key == "password")
                .map(|(_, value)| value.as_str());
            edits::rename(&call, id.as_str(), name, password).await
        }
    };
    match done {
        Ok(true) if visit.htmx => row_now(visit, id).await,
        Ok(true) => back(visit),
        Ok(false) => gone(),
        Err(error) if is_gone(&error) => gone(),
        Err(error) => failed(&error),
    }
}

/// A speed limit from the menu: a preset's `value` in SABnzbd's own words (`0`, `50%`, `10M`), or
/// the `mb` a person typed, as MB a second. The answer is the controls as they are now.
async fn speed(visit: &Visit, fields: &[(String, String)]) -> Response<Body> {
    let refused = || {
        reply::text(
            StatusCode::BAD_REQUEST,
            "Enter a speed in MB a second, such as 2.5, or choose Unlimited.",
        )
    };
    let rate = if fields.iter().any(|(name, _)| name == "mb") {
        let megabytes: f64 = match field(fields, "mb").trim().parse() {
            Ok(number) if f64::is_finite(number) && number > 0.0 => number,
            _ => return refused(),
        };
        let Some(rate) = ByteRate::new((megabytes * 1_048_576.0).round() as u64) else {
            return refused();
        };
        Some(rate)
    } else {
        match SpeedLimit::parse(field(fields, "value"))
            .resolve(visit.snap.settings.downloads.bandwidth_max)
        {
            Resolved::Rate(rate) => rate,
            Resolved::NeedsMaximum => {
                return reply::text(
                    StatusCode::BAD_REQUEST,
                    "A share of the line speed needs the line speed: set it in Settings, Downloads.",
                );
            }
        }
    };
    match visit
        .app
        .writer()
        .edit(move |document| set_rate_limit(document, rate))
        .await
    {
        Ok(()) if visit.htmx => controls_now(visit).await,
        Ok(()) => back(visit),
        Err(error) => failed(&error),
    }
}

/// What the add forms say about the job: the category, and the priority, the password and the name
/// when they are filled in. A priority is one of SABnzbd's numbers for Force, High, Normal and Low;
/// anything else is a sentence and no job.
fn wanted(
    category: &str,
    priority: &str,
    password: &str,
    name: &str,
) -> Result<Wanted, Response<Body>> {
    let priority = match priority.trim() {
        "" => None,
        number => match number.parse::<i64>() {
            Ok(number @ -1..=2) => Some(number),
            _ => {
                return Err(reply::text(
                    StatusCode::BAD_REQUEST,
                    "The priority is Force, High, Normal or Low.",
                ));
            }
        },
    };
    let filled = |text: &str| (!text.trim().is_empty()).then(|| text.trim().to_owned());
    Ok(Wanted {
        cat: (!category.is_empty()).then(|| category.to_owned()),
        priority,
        password: filled(password),
        nzbname: filled(name),
        ..Wanted::default()
    })
}

/// The form's link: added as a job that fetches it, in the category the form's picker named and
/// with the priority, password and name of its options. The answer is a notice; the row arrives by
/// the stream.
async fn add(visit: &Visit, fields: &[(String, String)]) -> Response<Body> {
    let link = field(fields, "url").trim();
    let lower = link.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://"))
        || link.contains(char::is_whitespace)
    {
        return reply::text(
            StatusCode::BAD_REQUEST,
            "That is not a link to an NZB. It must start with http:// or https://.",
        );
    }
    let wanted = match wanted(
        field(fields, "cat"),
        field(fields, "priority"),
        field(fields, "password"),
        field(fields, "nzbname"),
    ) {
        Ok(wanted) => wanted,
        Err(refusal) => return refusal,
    };
    match visit
        .app
        .adder()
        .url(&visit.snap, link, &wanted, Credential::Full)
        .await
    {
        Ok(id) if visit.htmx => {
            visit.app.hub().follow_link(id, link);
            with_notice(
                reply::html(StatusCode::OK, String::new()),
                Kind::Ok,
                &format!("Fetching the NZB from {}.", host_of(link)),
            )
        }
        Ok(_) => back(visit),
        Err(error) => failed(&error),
    }
}

/// What an NZB that was refused means to the person who chose the file, in words that name it. The
/// parser's own are for the log.
fn plain_intake(name: &str, error: &IntakeError) -> String {
    match error {
        IntakeError::Gzip(_) => format!("{name} is not a valid gzip file."),
        IntakeError::Read(_) => format!("{name} could not be read."),
        IntakeError::TooLarge => {
            format!(
                "{name} is over {} MiB once unzipped.",
                crate::add::NZB_CAP >> 20
            )
        }
        IntakeError::NotNzb(ParseError::NoFiles) => format!("{name} lists no files to download."),
        IntakeError::NotNzb(ParseError::Xml {
            position: 0,
            message,
        }) if message == "no root element" => {
            format!("{name} is empty.")
        }
        IntakeError::NotNzb(ParseError::Xml { message, .. })
            if message == "unexpected end of document" =>
        {
            format!("{name} is damaged (it ends too early).")
        }
        IntakeError::NotNzb(_) => format!("{name} is not an NZB file."),
    }
}

/// The file the page's script sends, one to a request: its name in `name`, the category it was
/// asked into in `cat`, and the file itself as the body. It is added as `addfile` adds it, and
/// the answer is one sentence the script shows beside the name: `Added`, or why not. The row
/// arrives by the stream.
async fn upload(visit: &Visit, incoming: Incoming) -> Response<Body> {
    let name = visit.params.get("name").map(str::trim).unwrap_or_default();
    if name.is_empty() {
        return reply::message(StatusCode::BAD_REQUEST, "The request has no file name.");
    }
    let staged = match stage_body(
        &visit.app.startup().upload_dir(),
        name.to_owned(),
        &incoming.headers,
        incoming.body,
        UPLOAD_CAP,
    )
    .await
    {
        Ok(staged) => staged,
        Err(Refusal::TooLarge) => {
            return reply::message(
                StatusCode::PAYLOAD_TOO_LARGE,
                format!("{name} is over {} MiB.", UPLOAD_CAP >> 20),
            );
        }
        Err(Refusal::Store(error)) => return failed(&error),
        Err(refusal) => {
            tracing::debug!(%refusal, "an upload did not arrive whole");
            return reply::message(StatusCode::BAD_REQUEST, "The file did not arrive whole.");
        }
    };
    let param = |key: &str| visit.params.get(key).unwrap_or_default();
    let wanted = match wanted(
        param("cat"),
        param("priority"),
        param("password"),
        param("nzbname"),
    ) {
        Ok(wanted) => wanted,
        Err(refusal) => return refusal,
    };
    match visit
        .app
        .adder()
        .file(&visit.snap, staged.path(), staged.filename(), &wanted)
        .await
    {
        Ok(_) => reply::message(StatusCode::OK, "Added"),
        Err(AddError::Invalid(error @ IntakeError::TooLarge)) => {
            reply::message(StatusCode::PAYLOAD_TOO_LARGE, plain_intake(name, &error))
        }
        Err(AddError::Invalid(error)) => {
            reply::message(StatusCode::UNPROCESSABLE_ENTITY, plain_intake(name, &error))
        }
        Err(AddError::Duplicate) => reply::message(
            StatusCode::CONFLICT,
            format!("{name} is a duplicate of a job that completed, so it was not added."),
        ),
        Err(AddError::Store(error)) => failed(&error),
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
        assert_eq!(parse("/queue/speed"), Some(Action::Speed));
        assert_eq!(
            parse("/queue/bulk/delete"),
            Some(Action::Bulk(Bulk::Delete))
        );
        assert_eq!(
            parse(&format!("/queue/{ID}/move/up")),
            Some(Action::Job(id(), JobAction::Step(Step::Up)))
        );
        assert_eq!(parse("/queue/upload"), Some(Action::Upload));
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
            job(JobAction::Delete)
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
            "/queue/speed/",
            "/queue/speed/50",
            "/queue/bulk",
            "/queue/bulk/",
            "/queue/bulk/explode",
            "/queue/bulk/pause/now",
            "/queue/upload/",
            "/queue/upload/x",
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
            "/queue/SABnzbd_nzo_abcd1234/move/sideways",
            "/queue/SABnzbd_nzo_abcd1234/delete/everything",
            "/queue/SABnzbd_nzo_abcd1234/delete/files",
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
