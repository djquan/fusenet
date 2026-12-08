//! The Indexers page: each indexer with its health and limits, and the buttons that add, edit,
//! switch, test and delete one.
//!
//! ```text
//!   GET /indexers ──► settings + Indexers::overview (caps, hold, last error, counts) ──► rows
//!   POST /indexers/add, /N/save, /N/enable, /N/disable, /N/delete
//!          └─► form (checked, a sentence if wrong) ─► indexer_edit::Change ─► ConfigWriter
//!                                                         │  the file replaced, Live::apply
//!                                                         ▼  the indexer set is the new one
//!                                          the row, or the list, or nothing for a row that is gone
//!   POST /indexers/N/test ──► Indexers::test (lifts the hold, asks for the caps) ──► the row
//! ```
//!
//! A change is written to `config.toml` through the one config writer, which checks the whole
//! file before it replaces it, so what the page cannot check (it checks a lot, for the sentence)
//! is refused by the same rules that read the file at start. A key is never in a page: its field
//! holds `**********`, and what is posted back as that, or as nothing, keeps the stored key.

mod view;

use axum::body::Body;
use axum::http::{Response, StatusCode};
use fusenet_config::{Indexer, IndexerId, MASK, SecretSource};
use fusenet_newznab::Caps;
use std::collections::HashMap;

use super::notice::{Kind, with_notice};
use super::{Chrome, Visit};
use crate::config_writer::ConfigWriterError;
use crate::http::ctx::field;
use crate::http::reply;
use crate::indexer_edit::{self, Change, Fields, Raw};
use crate::indexers::classify::Failure;
use crate::indexers::presets::{self, PRESETS};
use crate::indexers::{Overview, Who};
use view::{Panel, Row, Tested};

/// What a button of the page asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Add the indexer the form describes.
    Add,
    Save(IndexerId),
    Enable(IndexerId),
    Disable(IndexerId),
    Delete(IndexerId),
    Test(IndexerId),
    /// Test every indexer that is turned on.
    TestAll,
}

/// The action a path under `/indexers/` names, if it names one.
pub fn parse(path: &str) -> Option<Action> {
    let rest = path.strip_prefix("/indexers/")?;
    match rest {
        "add" => return Some(Action::Add),
        "test-all" => return Some(Action::TestAll),
        _ => {}
    }
    let (id, verb) = rest.split_once('/')?;
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let id = IndexerId::new(id.parse().ok()?)?;
    match verb {
        "save" => Some(Action::Save(id)),
        "enable" => Some(Action::Enable(id)),
        "disable" => Some(Action::Disable(id)),
        "delete" => Some(Action::Delete(id)),
        "test" => Some(Action::Test(id)),
        _ => None,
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

/// The answer to a button of an indexer that is not in the settings. A row that htmx put on the
/// page and that was deleted since is taken off it without a word: its swap is empty. A plain
/// post is told.
fn not_found(visit: &Visit, id: IndexerId) -> Response<Body> {
    if visit.htmx {
        return reply::html(StatusCode::OK, String::new());
    }
    refuse(
        StatusCode::NOT_FOUND,
        format!(
            "Indexer {} is not in the settings any more. Reload the page.",
            id.get()
        ),
    )
}

/// Who the indexers are told asked.
fn who() -> Who {
    Who {
        user_agent: Some("fusenet web UI".to_owned()),
        host: None,
    }
}

/// The Indexers page.
pub async fn page(visit: &Visit, chrome: &Chrome) -> Response<Body> {
    let mut panel = panel(visit, None).await;
    if visit.htmx {
        // The page asks for its own list now and then. An indexer nobody has tested is not tested
        // by that.
        for row in &mut panel.rows {
            row.auto_test = false;
        }
    }
    reply::html(
        StatusCode::OK,
        crate::http::pages::render(&view::Page {
            chrome,
            panel: &panel,
        }),
    )
}

/// The list as it is now, with `notice` above it.
async fn panel(visit: &Visit, notice: Option<String>) -> Panel {
    let snap = &visit.snap;
    let overviews = visit.app.indexers().overview(snap).await;
    let now = visit.app.indexers().clock().now().secs();
    let rows = snap
        .settings
        .indexers
        .iter()
        .map(|cfg| {
            let overview = overviews.iter().find(|o| o.id == cfg.id.get());
            row_of(cfg, overview, None, now)
        })
        .collect();
    Panel {
        notice,
        rows,
        presets: PRESETS.iter().map(|preset| preset.name).collect(),
    }
}

/// The row of `id` as it is now, or none when the settings have no such indexer.
async fn row_now(visit: &Visit, id: IndexerId, tested: Option<Tested>) -> Option<Row> {
    let cfg = visit
        .snap
        .settings
        .indexers
        .iter()
        .find(|cfg| cfg.id == id)?;
    let overviews = visit.app.indexers().overview(&visit.snap).await;
    let now = visit.app.indexers().clock().now().secs();
    let overview = overviews.iter().find(|o| o.id == id.get());
    Some(row_of(cfg, overview, tested, now))
}

fn row_of(cfg: &Indexer, overview: Option<&Overview>, tested: Option<Tested>, now: i64) -> Row {
    let hold = overview.and_then(|o| o.hold);
    let has_caps = overview.is_some_and(|o| o.caps.is_some());
    let last_error = overview
        .and_then(|o| o.last_error.clone())
        .unwrap_or_default();
    let standing = match overview {
        Some(overview) => overview.standing(cfg, now),
        None => Overview::default().standing(cfg, now),
    };
    let (key_value, key_note) = match &cfg.api_key {
        Some(SecretSource::Inline(_)) => (MASK.to_owned(), String::new()),
        Some(SecretSource::Env(name)) => (
            String::new(),
            format!("Read from the environment variable {name}, so it cannot be changed here."),
        ),
        Some(SecretSource::File(path)) => (
            String::new(),
            format!(
                "Read from the file {}, so it cannot be changed here.",
                path.display()
            ),
        ),
        None => (String::new(), String::new()),
    };
    Row {
        id: cfg.id.get(),
        name: cfg.name.clone(),
        url: cfg.url.as_str().to_owned(),
        api_path: cfg.api_path.clone(),
        auto_test: cfg.enabled
            && hold.is_none()
            && !has_caps
            && last_error.is_empty()
            && tested.is_none(),
        status: standing.chip.to_owned(),
        look: standing.look,
        error: standing.error,
        limits: standing.limits,
        enabled: cfg.enabled,
        priority: cfg.priority.to_string(),
        query_limit: cfg.query_limit.map(|n| n.to_string()).unwrap_or_default(),
        grab_limit: cfg.grab_limit.map(|n| n.to_string()).unwrap_or_default(),
        hourly: cfg.limits_unit == fusenet_config::LimitsUnit::Hour,
        allow_private: cfg.allow_private,
        key_value,
        key_note,
        tested,
    }
}

/// What the caps of an indexer say it can search for, in words.
fn offers(caps: &Caps) -> String {
    let searching = &caps.searching;
    let names: Vec<&str> = [
        ("search", &searching.search),
        ("tv", &searching.tv),
        ("movie", &searching.movie),
        ("music", &searching.music),
        ("book", &searching.book),
    ]
    .into_iter()
    .filter(|(_, cap)| cap.available)
    .map(|(name, _)| name)
    .collect();
    if names.is_empty() {
        "It offers no search.".to_owned()
    } else {
        format!("It offers {}.", names.join(", "))
    }
}

/// Does what a button of the page asks, for a request that has passed the gate. `fields` is the
/// form it came with.
pub async fn run(visit: &Visit, action: Action, fields: &[(String, String)]) -> Response<Body> {
    match action {
        Action::Add => add(visit, fields).await,
        Action::Save(id) => save(visit, id, fields).await,
        Action::Enable(id) => switch(visit, id, true).await,
        Action::Disable(id) => switch(visit, id, false).await,
        Action::Delete(id) => delete(visit, id).await,
        Action::Test(id) => test(visit, id).await,
        Action::TestAll => test_all(visit).await,
    }
}

/// An answer that is one row, or the page again for a button that is no htmx.
fn answer_row(visit: &Visit, row: Option<Row>, id: IndexerId) -> Response<Body> {
    match row {
        Some(row) if visit.htmx => reply::html(StatusCode::OK, view::row(&visit.base, &row)),
        Some(_) => reply::redirect(&visit.at("/indexers")),
        None => not_found(visit, id),
    }
}

/// Writes `change` through the config writer. The new settings are live when this returns. The
/// error is the response to give.
async fn write(visit: &Visit, change: Change) -> Result<(), Response<Body>> {
    visit.app.indexers().remember_ids().await;
    let wanted = change.clone();
    let result = visit
        .app
        .writer()
        .run(move |file| {
            let mut outcome = Ok(());
            file.edit(|document| outcome = indexer_edit::apply(document, &wanted))?;
            Ok(outcome)
        })
        .await;
    match result {
        Ok(Ok(())) => {
            visit.app.indexers().remember_ids().await;
            Ok(())
        }
        Ok(Err(indexer_edit::Missing(id))) => Err(not_found(visit, id)),
        Err(ConfigWriterError::Stopped) => Err(refuse(
            StatusCode::SERVICE_UNAVAILABLE,
            "The settings writer has stopped. Restart fusenet.".to_owned(),
        )),
        Err(error) => Err(refuse(StatusCode::UNPROCESSABLE_ENTITY, error.to_string())),
    }
}

fn unprocessable(text: impl Into<String>) -> Response<Body> {
    refuse(StatusCode::UNPROCESSABLE_ENTITY, text.into())
}

/// The key a form carries: none to keep the stored one (the field is empty or still the mask),
/// else the key typed.
fn typed_key(fields: &[(String, String)]) -> Result<Option<String>, String> {
    let key = field(fields, "api_key").trim();
    if key.is_empty() || key == MASK {
        return Ok(None);
    }
    if key.chars().any(|c| c.is_control() || c.is_whitespace()) || key.len() > 512 {
        return Err(
            "The API key has spaces or control characters in it. Paste it again.".to_owned(),
        );
    }
    Ok(Some(key.to_owned()))
}

fn checked(fields: &[(String, String)], name: &str) -> bool {
    !field(fields, name).is_empty()
}

async fn add(visit: &Visit, fields: &[(String, String)]) -> Response<Body> {
    let preset = field(fields, "preset").trim();
    let raw = if preset.is_empty() {
        Raw {
            name: field(fields, "name"),
            url: field(fields, "url"),
            api_path: field(fields, "api_path"),
            priority: None,
            query_limit: "",
            grab_limit: "",
            limits_unit: None,
            allow_private: checked(fields, "allow_private"),
        }
    } else {
        let Some(found) = presets::find(preset) else {
            return unprocessable(
                "That preset is not in the list. Pick one, or add the indexer by its address.",
            );
        };
        Raw {
            name: found.name,
            url: found.url,
            api_path: found.api_path,
            priority: None,
            query_limit: "",
            grab_limit: "",
            limits_unit: None,
            allow_private: false,
        }
    };
    let fields_ok = match Fields::from_form(&raw) {
        Ok(fields) => fields,
        Err(problem) => return unprocessable(problem),
    };
    let key = match typed_key(fields) {
        Ok(Some(key)) => key,
        Ok(None) => return unprocessable("Type the indexer's API key. Its account page shows it."),
        Err(problem) => return unprocessable(problem),
    };
    visit.app.indexers().remember_ids().await;
    let Some(id) = visit.app.indexers().next_free_id() else {
        return unprocessable(
            "All 999 indexer numbers have been used. Delete none: a number is never given twice.",
        );
    };
    let name = raw.name.trim().to_owned();
    let change = Change::Add {
        id,
        key,
        fields: fields_ok,
    };
    if let Err(refused) = write(visit, change).await {
        return refused;
    }
    if !visit.htmx {
        return reply::redirect(&visit.at("/indexers"));
    }
    let notice = format!(
        "Added {name} as indexer {}. It is tested as soon as the list shows it.",
        id.get()
    );
    reply::html(
        StatusCode::OK,
        view::panel(&visit.base, &panel_after_write(visit, notice).await),
    )
}

/// The list after a write, read from the settings the write made live.
async fn panel_after_write(visit: &Visit, notice: String) -> Panel {
    let fresh = visit.app.snapshot();
    let visit = Visit {
        snap: fresh,
        ..visit.clone()
    };
    panel(&visit, Some(notice)).await
}

async fn save(visit: &Visit, id: IndexerId, fields: &[(String, String)]) -> Response<Body> {
    let Some(cfg) = visit.snap.settings.indexers.iter().find(|cfg| cfg.id == id) else {
        let gone = not_found(visit, id);
        return if visit.htmx {
            with_notice(
                gone,
                Kind::Error,
                "That indexer is not in the settings any more, so nothing was saved.",
            )
        } else {
            gone
        };
    };
    let raw = Raw {
        name: field(fields, "name"),
        url: field(fields, "url"),
        api_path: field(fields, "api_path"),
        priority: Some(field(fields, "priority")),
        query_limit: field(fields, "query_limit"),
        grab_limit: field(fields, "grab_limit"),
        limits_unit: Some(field(fields, "limits_unit")),
        allow_private: checked(fields, "allow_private"),
    };
    let parsed = match Fields::from_form(&raw) {
        Ok(parsed) => parsed,
        Err(problem) => return unprocessable(problem),
    };
    let key = match typed_key(fields) {
        Ok(key) => key,
        Err(problem) => return unprocessable(problem),
    };
    if key.is_some() {
        match &cfg.api_key {
            Some(SecretSource::Env(name)) => {
                return unprocessable(format!(
                    "This indexer's key is read from the environment variable {name}. Change the variable, and restart fusenet."
                ));
            }
            Some(SecretSource::File(path)) => {
                return unprocessable(format!(
                    "This indexer's key is read from the file {}. Change what is in the file.",
                    path.display()
                ));
            }
            Some(SecretSource::Inline(_)) | None => {}
        }
    }
    let change = Change::Update {
        id,
        key,
        fields: parsed,
    };
    if let Err(refused) = write(visit, change).await {
        return refused;
    }
    let fresh = Visit {
        snap: visit.app.snapshot(),
        ..visit.clone()
    };
    answer_row(visit, row_now(&fresh, id, None).await, id)
}

async fn switch(visit: &Visit, id: IndexerId, on: bool) -> Response<Body> {
    if let Err(refused) = write(visit, Change::Enable(id, on)).await {
        return refused;
    }
    let fresh = Visit {
        snap: visit.app.snapshot(),
        ..visit.clone()
    };
    answer_row(visit, row_now(&fresh, id, None).await, id)
}

async fn delete(visit: &Visit, id: IndexerId) -> Response<Body> {
    let name = visit
        .snap
        .settings
        .indexers
        .iter()
        .find(|cfg| cfg.id == id)
        .map(|cfg| cfg.name.clone());
    if let Err(refused) = write(visit, Change::Delete(id)).await {
        return refused;
    }
    if visit.htmx {
        let answer = reply::html(StatusCode::OK, String::new());
        match name {
            Some(name) => with_notice(answer, Kind::Ok, &format!("Deleted {name}.")),
            None => answer,
        }
    } else {
        reply::redirect(&visit.at("/indexers"))
    }
}

/// What a test of an indexer found, in a sentence for its row.
fn tested_of(outcome: Result<(), Failure>, after: Option<&Overview>) -> Tested {
    match outcome {
        Ok(()) => Tested {
            ok: true,
            text: format!(
                "The indexer answered. {}",
                after
                    .and_then(|o| o.caps.as_ref())
                    .map_or_else(String::new, offers)
            ),
        },
        Err(failure) => Tested {
            ok: false,
            text: format!("Test failed: {}", failure.why.cause()),
        },
    }
}

async fn test(visit: &Visit, id: IndexerId) -> Response<Body> {
    if !visit.snap.settings.indexers.iter().any(|cfg| cfg.id == id) {
        return not_found(visit, id);
    }
    let indexers = visit.app.indexers();
    let outcome = indexers.test(&visit.snap, id.get(), &who()).await;
    let after = indexers
        .overview(&visit.snap)
        .await
        .into_iter()
        .find(|o| o.id == id.get());
    let tested = tested_of(outcome, after.as_ref());
    answer_row(visit, row_now(visit, id, Some(tested)).await, id)
}

/// Tests every indexer that is on, all at once, and answers the list with what each found and
/// a notice that counts them.
async fn test_all(visit: &Visit) -> Response<Body> {
    let indexers = visit.app.indexers();
    let on: Vec<u16> = visit
        .snap
        .settings
        .indexers
        .iter()
        .filter(|cfg| cfg.enabled)
        .map(|cfg| cfg.id.get())
        .collect();
    let who = who();
    let outcomes =
        futures_util::future::join_all(on.iter().map(|id| indexers.test(&visit.snap, *id, &who)))
            .await;
    let working = outcomes.iter().filter(|outcome| outcome.is_ok()).count();
    let failed = outcomes.len() - working;
    let overviews = indexers.overview(&visit.snap).await;
    let now = indexers.clock().now().secs();
    let mut found: HashMap<u16, Tested> = HashMap::new();
    for (id, outcome) in on.iter().zip(outcomes) {
        let after = overviews.iter().find(|o| o.id == *id);
        found.insert(*id, tested_of(outcome, after));
    }
    if !visit.htmx {
        return reply::redirect(&visit.at("/indexers"));
    }
    let rows = visit
        .snap
        .settings
        .indexers
        .iter()
        .map(|cfg| {
            let overview = overviews.iter().find(|o| o.id == cfg.id.get());
            let mut row = row_of(cfg, overview, found.remove(&cfg.id.get()), now);
            row.auto_test = false;
            row
        })
        .collect();
    let panel = Panel {
        notice: None,
        rows,
        presets: PRESETS.iter().map(|preset| preset.name).collect(),
    };
    let noun = if on.len() == 1 { "indexer" } else { "indexers" };
    let counts = match (working, failed) {
        (_, 0) => format!("{working} working"),
        (0, _) => format!("{failed} failed"),
        _ => format!("{working} working, {failed} failed"),
    };
    let text = if on.is_empty() {
        "No indexer is turned on.".to_owned()
    } else {
        format!("Tested {} {noun}: {counts}.", on.len())
    };
    let kind = if failed == 0 { Kind::Ok } else { Kind::Error };
    with_notice(
        reply::html(StatusCode::OK, view::panel(&visit.base, &panel)),
        kind,
        &text,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u16) -> IndexerId {
        IndexerId::new(n).unwrap()
    }

    #[test]
    fn each_button_names_one_action_and_one_indexer() {
        assert_eq!(parse("/indexers/add"), Some(Action::Add));
        assert_eq!(parse("/indexers/7/save"), Some(Action::Save(id(7))));
        assert_eq!(parse("/indexers/7/enable"), Some(Action::Enable(id(7))));
        assert_eq!(parse("/indexers/7/disable"), Some(Action::Disable(id(7))));
        assert_eq!(parse("/indexers/999/delete"), Some(Action::Delete(id(999))));
        assert_eq!(parse("/indexers/1/test"), Some(Action::Test(id(1))));
    }

    #[test]
    fn a_path_that_is_no_button_names_none() {
        for path in [
            "/indexers",
            "/indexers/",
            "/indexers/add/",
            "/indexers/add/1",
            "/indexers/0/test",
            "/indexers/1000/test",
            "/indexers/-1/test",
            "/indexers/+1/test",
            "/indexers/007x/test",
            "/indexers/abc/test",
            "/indexers/1",
            "/indexers/1/",
            "/indexers/1/explode",
            "/indexers/1/test/now",
            "/indexers/99999999999/test",
            "/queue/1/test",
        ] {
            assert_eq!(parse(path), None, "{path}");
        }
    }

    #[test]
    fn a_key_is_kept_when_the_field_is_empty_or_still_the_mask_and_replaced_when_typed() {
        let fields = |key: &str| vec![("api_key".to_owned(), key.to_owned())];
        assert_eq!(typed_key(&fields("")), Ok(None));
        assert_eq!(typed_key(&fields("   ")), Ok(None));
        assert_eq!(typed_key(&fields(MASK)), Ok(None));
        assert_eq!(typed_key(&[]), Ok(None));
        assert_eq!(
            typed_key(&fields(" abc123 ")),
            Ok(Some("abc123".to_owned()))
        );
        for bad in ["a b", "a\tb", "a\u{7}b"] {
            assert!(typed_key(&fields(bad)).is_err(), "{bad:?}");
        }
        assert!(typed_key(&fields(&"k".repeat(513))).is_err());
        assert_eq!(
            typed_key(&fields(&"k".repeat(512))),
            Ok(Some("k".repeat(512)))
        );
    }
}
