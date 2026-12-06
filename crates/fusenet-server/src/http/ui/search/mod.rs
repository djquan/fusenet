//! The Search page: a search over every indexer as the aggregate feed answers it, each release
//! with what a job already says of it and where a grab would put it, and the one-click grab.
//!
//! ```text
//!   GET /search?q=..  ──► form::read ──► Indexers::search (dedup, order, limits, backoff)
//!                                              │                  │
//!                              the failures, by indexer           the releases of one page
//!                                                                 │
//!                          Store::release_marks (a job has it?)  ─┤  Hub (that job's state)
//!                                                                 ▼
//!                                                        rows: title, size, age, lands in, mark
//!   POST /search/grab/N ──► release::grab (the in-process grab of the plan) ──► the row's state
//!   GET  /search/state/N ─► the row's state again, until the job is done
//! ```
//!
//! A search is an ordinary GET, so the address holds it and the back button works. Each
//! indexer's failure is a note above the results, named for the indexer. A release is shown
//! only through the entry the aggregate made of it: its title, its key-free page link and its
//! numbers. The NZB's link, which carries an indexer's key, is never on this page.

mod form;
mod view;

use std::collections::HashMap;

use axum::body::Body;
use axum::http::{Response, StatusCode};
use fusenet_config::Settings;
use fusenet_newznab::category_name;

use super::queue::model::QueueState;
use super::{Chrome, Visit, fmt};
use crate::add::choice::grab_category;
use crate::domain::GrabOrigin;
use crate::http::reply;
use crate::indexers::Who;
use crate::indexers::aggregate::{Entry, Scope, Search};
use crate::release::{self, Grab, GrabError};
use crate::store::{ReleaseMark, Standing};
use form::{Asked, Kind, PAGE_SIZE, Typed};
use view::{Choice, FormView, Found, Mark, Note, Outcome, ResultRow};

/// What the Search page's buttons and fragments ask.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Grab the release with this `release` row.
    Grab(i64),
}

/// The release a path under `/search/` names for a button.
pub fn parse(path: &str) -> Option<Action> {
    let rest = path.strip_prefix("/search/grab/")?;
    release_id(rest).map(Action::Grab)
}

/// The release a fragment path (`state/N`, below `/search/`) names.
pub fn fragment(rest: &str) -> Option<i64> {
    release_id(rest.strip_prefix("state/")?)
}

fn release_id(text: &str) -> Option<i64> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok().filter(|id| *id > 0)
}

/// Who the indexers are told asked: the UI, with no address of an app.
fn who() -> Who {
    Who {
        user_agent: Some("fusenet web UI".to_owned()),
        host: None,
    }
}

/// A refusal with a sentence in it, which the page's script shows in its notice.
fn refuse(status: StatusCode, text: String) -> Response<Body> {
    let mut response = Response::new(Body::from(text));
    *response.status_mut() = status;
    response.headers_mut().insert(
        axum::http::header::CONTENT_TYPE,
        axum::http::HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    response
}

/// The Search page.
pub async fn page(visit: &Visit, chrome: &Chrome) -> Response<Body> {
    let settings = &visit.snap.settings;
    let (typed, outcome) = match form::read(&visit.params, settings) {
        form::Visit::Blank => (Typed::default(), Outcome::Blank),
        form::Visit::Wrong(typed, problem) => (typed, Outcome::Problem(problem)),
        form::Visit::Search(asked) => {
            let found = search(visit, &asked).await;
            (
                Typed {
                    kind: Some(asked.kind),
                    text: asked.text,
                    season: asked.season,
                    episode: asked.episode,
                    category: asked.category,
                    indexer: asked.indexer.map(|id| id.to_string()).unwrap_or_default(),
                },
                Outcome::Found(found),
            )
        }
    };
    let form = form_view(settings, typed);
    let grab_into = grab_into(settings);
    reply::html(
        StatusCode::OK,
        crate::http::pages::render(&view::Page {
            chrome,
            form: &form,
            grab_into: &grab_into,
            outcome: &outcome,
        }),
    )
}

fn choice(value: &str, label: &str, selected: bool) -> Choice {
    Choice {
        value: value.to_owned(),
        label: label.to_owned(),
        selected,
    }
}

fn form_view(settings: &Settings, typed: Typed) -> FormView {
    let kind = typed.kind.unwrap_or(Kind::Any);
    let mut categories = vec![choice("", "Any category", typed.category.is_empty())];
    categories.extend(
        settings
            .categories
            .iter()
            .filter(|category| !category.newznab.is_empty())
            .map(|category| {
                choice(
                    &category.name,
                    &category.name,
                    category.name == typed.category,
                )
            }),
    );
    let mut indexers = vec![choice("", "Every indexer", typed.indexer.is_empty())];
    indexers.extend(settings.indexers.iter().map(|indexer| {
        let id = indexer.id.get().to_string();
        let label = if indexer.enabled {
            indexer.name.clone()
        } else {
            format!("{} (off)", indexer.name)
        };
        let selected = id == typed.indexer;
        Choice {
            value: id,
            label,
            selected,
        }
    }));
    FormView {
        text: typed.text,
        season: typed.season,
        episode: typed.episode,
        kinds: Kind::ALL
            .iter()
            .map(|one| choice(one.value(), one.label(), *one == kind))
            .collect(),
        categories,
        indexers,
    }
}

/// The choices of the category a grab goes in: the release's own, which is the default, then
/// each category, `*` last as the default category.
fn grab_into(settings: &Settings) -> Vec<Choice> {
    let mut choices = vec![choice("", "The release's own category", true)];
    choices.extend(
        settings
            .categories
            .iter()
            .filter(|category| category.name != "*")
            .map(|category| choice(&category.name, &category.name, false)),
    );
    choices.push(choice("*", "Default", false));
    choices
}

/// The search of one page: the aggregate's answer, each failure by name, and each release with
/// its mark.
async fn search(visit: &Visit, asked: &Asked) -> Found {
    let settings = &visit.snap.settings;
    let request = asked.request(settings);
    let only = asked.indexer.map(|id| [id]);
    let scope = only.as_ref().map_or(Scope::All, |ids| Scope::Only(ids));
    let who = who();
    let indexers = visit.app.indexers();
    let searched = indexers
        .search(Search {
            snap: &visit.snap,
            request: &request,
            scope,
            who: &who,
        })
        .await;
    let notes = searched
        .failed
        .iter()
        .map(|(id, failure)| Note {
            indexer: *id,
            text: failure_text(settings, *id, failure),
        })
        .collect();
    let (entries, total) = match searched.found {
        Ok(found) => (found.entries, found.total),
        Err(_) => (Vec::new(), 0),
    };
    let now = indexers.clock().now().secs();
    let rows = rows_of(visit, &entries, now).await;
    let from = asked.offset;
    let shown = u32::try_from(rows.len()).unwrap_or(u32::MAX);
    let next_at = from.saturating_add(shown);
    Found {
        count: count_text(from, shown, total),
        empty: empty_text(settings, asked, !searched.failed.is_empty()),
        prev: (from > 0).then(|| asked.query(from.saturating_sub(PAGE_SIZE))),
        next: (shown == PAGE_SIZE && next_at < total).then(|| asked.query(next_at)),
        rows,
        notes,
    }
}

fn count_text(from: u32, shown: u32, total: u32) -> String {
    let plural = |n: u32| if n == 1 { "release" } else { "releases" };
    if from == 0 && shown >= total {
        format!("{shown} {}", plural(shown))
    } else {
        format!(
            "{} to {} of {total} {}",
            from.saturating_add(1),
            from.saturating_add(shown),
            plural(total)
        )
    }
}

/// What an empty result says, so that it points at what to do.
fn empty_text(settings: &Settings, asked: &Asked, failed: bool) -> String {
    if !settings.indexers.iter().any(|indexer| indexer.enabled) {
        return "No indexer is switched on. Add one on the Indexers page.".to_owned();
    }
    if failed {
        return "No release to list: the indexers named above did not answer.".to_owned();
    }
    if asked.offset > 0 {
        return "There are no more releases.".to_owned();
    }
    "No releases found. Try other words, another type or another category.".to_owned()
}

/// What an indexer's failure says: its name, its error, and when to try again.
fn failure_text(
    settings: &Settings,
    id: u16,
    failure: &crate::indexers::classify::Failure,
) -> String {
    let name = settings
        .indexers
        .iter()
        .find(|indexer| indexer.id.get() == id)
        .map_or("An indexer", |indexer| indexer.name.as_str());
    let mut text = format!("{name}: {}", failure.error.description);
    if let Some(wait) = failure.retry_after {
        text.push_str(&format!(
            ". Try again in {}",
            fmt::minutes(wait.div_ceil(60).max(1))
        ));
    }
    if failure.error.description.contains("allow_private") {
        text.push_str(". Tick Allow private address for this indexer on the Indexers page");
    }
    text.push('.');
    text
}

/// The rows of a page, each with the mark of the job that has its release.
async fn rows_of(visit: &Visit, entries: &[Entry], now: i64) -> Vec<ResultRow> {
    if entries.is_empty() {
        return Vec::new();
    }
    let ids: Vec<i64> = entries.iter().map(|entry| entry.release).collect();
    let marks = match visit.app.store().release_marks(&ids).await {
        Ok(marks) => marks,
        Err(error) => {
            tracing::warn!(%error, "the Search page could not look for jobs that have these releases");
            HashMap::new()
        }
    };
    let queue = visit.app.hub().refresh().await;
    let settings = &visit.snap.settings;
    entries
        .iter()
        .map(|entry| {
            let item = &entry.item;
            let number = item.categories.first().copied();
            ResultRow {
                id: entry.release,
                title: item.title.clone(),
                indexer: indexer_name(settings, entry.indexer),
                size: item.size.map(fmt::bytes).unwrap_or_default(),
                age: item
                    .posted
                    .map(|posted| age(now, posted))
                    .unwrap_or_default(),
                category: number.map(category_text).unwrap_or_default(),
                lands: lands_in(settings, number),
                info: item.comments.clone().filter(|link| is_web_link(link)),
                mark: mark_of(marks.get(&entry.release), &queue.state),
            }
        })
        .collect()
}

fn indexer_name(settings: &Settings, id: u16) -> String {
    settings
        .indexers
        .iter()
        .find(|indexer| indexer.id.get() == id)
        .map_or_else(|| format!("Indexer {id}"), |indexer| indexer.name.clone())
}

/// A link of a release's page is shown only when it is a web address.
fn is_web_link(link: &str) -> bool {
    let lower = link.to_ascii_lowercase();
    (lower.starts_with("http://") || lower.starts_with("https://"))
        && !link.contains(char::is_whitespace)
}

fn category_text(number: u32) -> String {
    category_name(number).map_or_else(|| number.to_string(), str::to_owned)
}

/// The name of the category a grab of a release with this Newznab number lands in.
fn lands_in(settings: &Settings, number: Option<u32>) -> String {
    grab_category(settings, number).map_or_else(|| "Default".to_owned(), str::to_owned)
}

/// `5m`, `3h`, `12d`, `4mo`, `3y`: how long ago, in the coarsest unit that is not zero.
fn age(now: i64, posted: i64) -> String {
    let secs = now.saturating_sub(posted).max(0);
    let (minutes, hours, days) = (secs / 60, secs / 3600, secs / 86_400);
    match () {
        () if hours < 1 => format!("{minutes}m"),
        () if hours < 48 => format!("{hours}h"),
        () if days < 90 => format!("{days}d"),
        () if days < 730 => format!("{}mo", days / 30),
        () => format!("{}y", days / 365),
    }
}

/// What a row says of the job that has its release. A job that is not finished takes its
/// state from the live queue, and is `Queued` for the moment before the queue has it.
fn mark_of(found: Option<&ReleaseMark>, queue: &QueueState) -> Mark {
    let Some(found) = found else {
        return Mark::none();
    };
    match found.standing {
        Standing::Completed => Mark::completed(),
        Standing::Failed => Mark::failed(),
        Standing::Open => match queue.row(&found.job) {
            Some(row) => {
                let percent = if row.live.done > 0 {
                    row.percent()
                } else {
                    String::new()
                };
                Mark::open(row.fixed.status.as_str(), row.look(), percent)
            }
            None => Mark::open("Queued", "wait", String::new()),
        },
    }
}

/// The state cell of one release, as it is now.
async fn state_of(visit: &Visit, id: i64) -> Result<String, Response<Body>> {
    let row = match visit.app.store().release_by_id(id).await {
        Ok(Some(row)) => row,
        Ok(None) => {
            return Err(refuse(
                StatusCode::NOT_FOUND,
                "That release is not in the list any more. Search again.".to_owned(),
            ));
        }
        Err(error) => {
            tracing::warn!(%error, "the Search page could not read a release");
            return Err(refuse(
                StatusCode::INTERNAL_SERVER_ERROR,
                "The release could not be read.".to_owned(),
            ));
        }
    };
    let marks = visit
        .app
        .store()
        .release_marks(&[row.id])
        .await
        .unwrap_or_default();
    let queue = visit.app.hub().refresh().await;
    Ok(view::state(
        &visit.base,
        row.id,
        &mark_of(marks.get(&row.id), &queue.state),
    ))
}

/// `GET /search/state/N`: the state of release `N`'s row.
pub async fn state(visit: &Visit, id: i64) -> Response<Body> {
    match state_of(visit, id).await {
        Ok(markup) => reply::html(StatusCode::OK, markup),
        Err(refused) => refused,
    }
}

/// Does what a button of the page asks, for a request that has passed the gate. `fields` is
/// the form it came with.
pub async fn run(visit: &Visit, action: Action, fields: &[(String, String)]) -> Response<Body> {
    let Action::Grab(id) = action;
    let chosen = crate::http::ctx::field(fields, "category").trim();
    let settings = &visit.snap.settings;
    let category = (!chosen.is_empty()).then_some(chosen);
    if let Some(name) = category
        && name != "*"
        && !settings.categories.iter().any(|known| known.name == name)
    {
        return refuse(
            StatusCode::BAD_REQUEST,
            "That category does not exist. Pick one from the list, or reload the page.".to_owned(),
        );
    }
    let row = match visit.app.store().release_by_id(id).await {
        Ok(Some(row)) => row,
        Ok(None) => return unknown(),
        Err(error) => {
            tracing::warn!(%error, "a grab could not read its release");
            return refuse(
                StatusCode::INTERNAL_SERVER_ERROR,
                "The release could not be read.".to_owned(),
            );
        }
    };
    let wanted = Grab {
        indexer: row.indexer_id,
        guid: &row.guid,
        category,
        origin: GrabOrigin::Ui,
    };
    match release::grab(&visit.app, &visit.snap, &wanted, &who()).await {
        Ok(_) if visit.htmx => match state_of(visit, id).await {
            Ok(markup) => reply::html(StatusCode::OK, markup),
            Err(refused) => refused,
        },
        Ok(_) => reply::redirect(&visit.at("/queue")),
        Err(GrabError::Unknown) => unknown(),
        Err(GrabError::Failed(text)) => refuse(StatusCode::CONFLICT, text),
        Err(GrabError::Store(error)) => {
            tracing::warn!(%error, "a grab from the Search page could not be stored");
            refuse(
                StatusCode::INTERNAL_SERVER_ERROR,
                "fusenet could not keep the job.".to_owned(),
            )
        }
    }
}

fn unknown() -> Response<Body> {
    refuse(
        StatusCode::NOT_FOUND,
        "That release is not in the list any more. Search again.".to_owned(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_grab_button_names_a_release_by_its_number_and_nothing_else() {
        assert_eq!(parse("/search/grab/17"), Some(Action::Grab(17)));
        for path in [
            "/search/grab",
            "/search/grab/",
            "/search/grab/0",
            "/search/grab/-1",
            "/search/grab/+1",
            "/search/grab/1x",
            "/search/grab/1/2",
            "/search/grab/99999999999999999999",
            "/search/state/1",
            "/search",
            "/queue/grab/1",
        ] {
            assert_eq!(parse(path), None, "{path}");
        }
    }

    #[test]
    fn a_state_fragment_names_a_release_by_its_number_and_nothing_else() {
        assert_eq!(fragment("state/17"), Some(17));
        for rest in [
            "state",
            "state/",
            "state/0",
            "state/-3",
            "state/1/2",
            "state/a",
            "grab/1",
            "",
        ] {
            assert_eq!(fragment(rest), None, "{rest}");
        }
    }

    #[test]
    fn an_age_is_the_coarsest_unit_that_is_not_zero() {
        let now = 1_000_000_000;
        for (secs, text) in [
            (0, "0m"),
            (59, "0m"),
            (3599, "59m"),
            (3600, "1h"),
            (47 * 3600, "47h"),
            (48 * 3600, "2d"),
            (89 * 86_400, "89d"),
            (90 * 86_400, "3mo"),
            (729 * 86_400, "24mo"),
            (730 * 86_400, "2y"),
        ] {
            assert_eq!(age(now, now - secs), text, "{secs}");
        }
        assert_eq!(
            age(now, now + 500),
            "0m",
            "a release from the future is new"
        );
    }

    #[test]
    fn the_count_says_the_page_it_is_when_there_are_more() {
        assert_eq!(count_text(0, 1, 1), "1 release");
        assert_eq!(count_text(0, 10, 10), "10 releases");
        assert_eq!(count_text(0, 50, 60), "1 to 50 of 60 releases");
        assert_eq!(count_text(50, 10, 60), "51 to 60 of 60 releases");
    }

    #[test]
    fn only_a_web_address_is_a_link() {
        assert!(is_web_link("https://indexer.example/details/1"));
        assert!(is_web_link("HTTP://indexer.example/x"));
        for link in [
            "javascript:alert(1)",
            "data:text/html,x",
            "//x.example",
            "ftp://x",
            "http://a b",
            "",
        ] {
            assert!(!is_web_link(link), "{link}");
        }
    }
}
