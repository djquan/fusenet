//! Settings, Indexers: each indexer with its health and limits, and the buttons that add, edit,
//! switch, test and delete one. `/indexers`, where the page was, answers 308 to it.
//!
//! ```text
//!   GET /settings/indexers ──► settings + Indexers::overview (caps, hold, last error, counts) ──► rows
//!   POST /settings/indexers/add, /N/save, /N/enable, /N/disable, /N/delete
//!          └─► form (checked, a sentence if wrong) ─► indexer_edit::Change ─► ConfigWriter
//!                                                         │  the file replaced, Live::apply
//!                                                         ▼  the indexer set is the new one
//!                                          the row, or the list, or nothing for a row that is gone
//!   POST /settings/indexers/N/test ──► Indexers::test (lifts the hold, asks for the caps) ──► the row
//! ```
//!
//! A change is written to `config.toml` through the one config writer, which checks the whole
//! file before it replaces it, so what the page cannot check (it checks a lot, for the sentence)
//! is refused by the same rules that read the file at start. A key is never in a page: its field
//! holds `**********`, and what is posted back as that, or as nothing, keeps the stored key.

mod view;

use axum::body::Body;
use axum::http::{Response, StatusCode};
use fusenet_config::{Indexer, IndexerId, MASK, Secret, SecretSource};
use std::collections::HashMap;

use super::notice::{Kind, with_notice};
use super::settings::{Frame, secret_note};
use super::{Chrome, Visit};
use crate::config_writer::ConfigWriterError;
use crate::http::ctx::field;
use crate::http::reply;
use crate::indexer_edit::{self, Change, Fields, Raw};
use crate::indexers::classify::Failure;
use crate::indexers::health::Hold;
use crate::indexers::presets::{self, PRESETS};
use crate::indexers::{KeyTrial, Overview, Who};
use crate::masked::{Address, Stored};
use view::{Form, Panel, Row, Tested, Trial};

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
    /// Try what a form holds, for a new indexer (none) or an edit of one, without saving it.
    Check(Option<IndexerId>),
    /// Test every indexer that is turned on.
    TestAll,
}

/// The action a path under `/settings/indexers/` names, if it names one.
pub fn parse(path: &str) -> Option<Action> {
    let rest = path.strip_prefix("/settings/indexers/")?;
    match rest {
        "add" => return Some(Action::Add),
        "test-all" => return Some(Action::TestAll),
        "check" => return Some(Action::Check(None)),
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
        "check" => Some(Action::Check(Some(id))),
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
    let mut panel = panel(visit).await;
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
            frame: &Frame::of(visit, "indexers").await,
            panel: &panel,
        }),
    )
}

/// The list as it is now.
async fn panel(visit: &Visit) -> Panel {
    let snap = &visit.snap;
    let overviews = visit.app.indexers().overview(snap).await;
    let now = visit.app.indexers().clock().now().secs();
    let rows = snap
        .settings
        .indexers
        .iter()
        .map(|cfg| {
            let overview = overviews.iter().find(|o| o.id == cfg.id.get());
            row_of(
                cfg,
                overview,
                None,
                now,
                snap.indexer_keys.contains_key(&cfg.id.get()),
            )
        })
        .collect();
    Panel {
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
    let key_found = visit.snap.indexer_keys.contains_key(&id.get());
    Some(row_of(cfg, overview, tested, now, key_found))
}

/// `key_found` says whether the key's source gave a value.
fn row_of(
    cfg: &Indexer,
    overview: Option<&Overview>,
    tested: Option<Tested>,
    now: i64,
    key_found: bool,
) -> Row {
    let hold = overview.and_then(|o| o.hold);
    let has_caps = overview.is_some_and(|o| o.caps.is_some());
    let last_error = overview
        .and_then(|o| o.last_error.clone())
        .unwrap_or_default();
    let standing = match overview {
        Some(overview) => overview.standing(cfg, now),
        None => Overview::default().standing(cfg, now),
    };
    let (key, key_note) = match &cfg.api_key {
        Some(SecretSource::Inline(_)) => (MASK.to_owned(), String::new()),
        source => (
            String::new(),
            secret_note(source.as_ref(), key_found).unwrap_or_default(),
        ),
    };
    let mend = match hold {
        _ if !cfg.enabled => "enable",
        Some(Hold::Auth) => "key",
        Some(Hold::Backoff { .. }) => "url",
        _ if overview.is_some_and(|o| o.queries_full.is_some()) => "searches",
        _ if overview.is_some_and(|o| o.grabs_full.is_some()) => "grabs",
        None if !has_caps && !last_error.is_empty() => "url",
        _ => "",
    };
    Row {
        mend: match mend {
            "" => String::new(),
            field => format!("{field}-{}", cfg.id.get()),
        },
        id: cfg.id.get(),
        name: cfg.name.clone(),
        url: cfg.url.as_str().to_owned(),
        auto_test: cfg.enabled
            && hold.is_none()
            && !has_caps
            && last_error.is_empty()
            && tested.is_none(),
        status: standing.chip.to_owned(),
        look: standing.look,
        error: standing.error,
        stats: standing.stats,
        enabled: cfg.enabled,
        priority: cfg.priority.to_string(),
        form: Form {
            name: cfg.name.clone(),
            url: cfg.url.as_str().to_owned(),
            api_path: cfg.api_path.clone(),
            priority: cfg.priority.to_string(),
            query_limit: cfg.query_limit.map(|n| n.to_string()).unwrap_or_default(),
            grab_limit: cfg.grab_limit.map(|n| n.to_string()).unwrap_or_default(),
            hourly: cfg.limits_unit == fusenet_config::LimitsUnit::Hour,
            allow_private: cfg.allow_private,
            key,
        },
        key_note,
        tested,
        open: false,
        problem: None,
        fresh: false,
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
        Action::Test(id) => test(visit, id, checked(fields, "auto")).await,
        Action::TestAll => test_all(visit).await,
        Action::Check(id) => check(visit, id, fields).await,
    }
}

/// An answer that is one row, or the page again for a button that is no htmx.
fn answer_row(visit: &Visit, row: Option<Row>, id: IndexerId) -> Response<Body> {
    match row {
        Some(row) if visit.htmx => reply::html(StatusCode::OK, view::row(&visit.base, &row)),
        Some(_) => reply::redirect(&visit.at("/settings/indexers")),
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

/// A value of a form, or none when the form has none or it is empty.
fn given<'a>(fields: &'a [(String, String)], name: &str) -> Option<&'a str> {
    Some(field(fields, name).trim()).filter(|text| !text.is_empty())
}

/// An answer that goes in the result region of an add form (`add-preset` or `add-url`) and not
/// in the list: htmx is told where to put it.
fn into_form(mut answer: Response<Body>, form: &str) -> Response<Body> {
    let headers = answer.headers_mut();
    for (name, value) in [
        ("hx-retarget", format!("#{form}-result")),
        ("hx-reswap", "innerHTML".to_owned()),
        ("x-fragment", "1".to_owned()),
    ] {
        if let Ok(value) = axum::http::HeaderValue::from_str(&value) {
            headers.insert(name, value);
        }
    }
    answer
}

/// A refusal of an add form: its sentence in the form's result region, with status 422.
fn add_refused(visit: &Visit, form: &str, text: &str) -> Response<Body> {
    if !visit.htmx {
        return unprocessable(text);
    }
    let trial = Trial {
        ok: false,
        text: text.to_owned(),
        anyway: false,
    };
    let mut answer = reply::html(
        StatusCode::UNPROCESSABLE_ENTITY,
        view::trial(&visit.base, &trial),
    );
    answer = into_form(answer, form);
    answer
}

/// The sentence for an indexer that did not answer a trial.
fn trial_failed(failure: &Failure) -> String {
    format!("Test failed: {}", failure.why.cause())
}

/// What a Test says when it sent no search with the key: "The key was not tried: your limit of 1
/// search a day is used up."
fn key_not_tried(limited: &Failure) -> String {
    let cause = limited.why.cause();
    let mut letters = cause.chars();
    let cause = match letters.next() {
        Some(first) => first.to_lowercase().chain(letters).collect(),
        None => cause,
    };
    format!("The key was not tried: {cause}")
}

/// What an add form holds, checked: the indexer it describes, and its key.
struct NewIndexer {
    fields: Fields,
    key: String,
}

/// Reads an add form. The error is a sentence for the person who filled it in.
fn read_new(visit: &Visit, form: &str, fields: &[(String, String)]) -> Result<NewIndexer, String> {
    let preset = form == "add-preset" || fields.iter().any(|(name, _)| name == "preset");
    let refused = |text: &str| text.to_owned();
    let named;
    let raw = if preset {
        let wanted = field(fields, "preset").trim();
        if wanted.is_empty() {
            return Err(refused(
                "Choose an indexer from the list, or add one by its address.",
            ));
        }
        let Some(found) = presets::find(wanted) else {
            return Err(refused(
                "That preset is not in the list. Pick one, or add the indexer by its address.",
            ));
        };
        named = found;
        Raw {
            name: named.name,
            url: named.url,
            api_path: named.api_path,
            priority: given(fields, "priority"),
            query_limit: field(fields, "query_limit"),
            grab_limit: field(fields, "grab_limit"),
            limits_unit: given(fields, "limits_unit"),
            allow_private: false,
        }
    } else {
        Raw {
            name: field(fields, "name"),
            url: field(fields, "url"),
            api_path: field(fields, "api_path"),
            priority: given(fields, "priority"),
            query_limit: field(fields, "query_limit"),
            grab_limit: field(fields, "grab_limit"),
            limits_unit: given(fields, "limits_unit"),
            allow_private: checked(fields, "allow_private"),
        }
    };
    let parsed = Fields::check(&raw).map_err(|(_, text)| refused(&text))?;
    let key = match typed_key(fields) {
        Ok(Some(key)) => key,
        Ok(None) => {
            return Err(refused(
                "Type the indexer's API key. Its account page shows it.",
            ));
        }
        Err(problem) => return Err(problem),
    };
    indexer_edit::clash(&visit.snap, None, &parsed, Some(&key)).map_err(|(_, text)| text)?;
    Ok(NewIndexer {
        fields: parsed,
        key,
    })
}

async fn add(visit: &Visit, fields: &[(String, String)]) -> Response<Body> {
    let form = match field(fields, "form") {
        "add-preset" => "add-preset",
        "add-url" => "add-url",
        _ if fields.iter().any(|(name, _)| name == "preset") => "add-preset",
        _ => "add-url",
    };
    let new = match read_new(visit, form, fields) {
        Ok(new) => new,
        Err(text) => return add_refused(visit, form, &text),
    };
    visit.app.indexers().remember_ids().await;
    let Some(id) = visit.app.indexers().next_free_id() else {
        return add_refused(
            visit,
            form,
            "All 999 indexer numbers have been used. Delete none: a number is never given twice.",
        );
    };
    let name = new.fields.name().to_owned();
    let tried = checked(fields, "anyway") || !visit.htmx;
    if !tried {
        let Some(cfg) = new.fields.indexer(id, None) else {
            return add_refused(visit, form, "The address is not one fusenet can use.");
        };
        if let Err(failure) = visit.app.indexers().probe(&cfg, &new.key).await {
            let trial = Trial {
                ok: false,
                text: trial_failed(&failure),
                anyway: true,
            };
            return into_form(
                reply::html(StatusCode::OK, view::trial(&visit.base, &trial)),
                form,
            );
        }
    }
    let change = Change::Add {
        id,
        key: new.key,
        fields: new.fields,
    };
    if let Err(refused) = write(visit, change).await {
        return refused;
    }
    if !visit.htmx {
        return reply::redirect(&visit.at("/settings/indexers"));
    }
    let fresh = Visit {
        snap: visit.app.snapshot(),
        ..visit.clone()
    };
    let tested = if tried {
        None
    } else {
        let indexers = fresh.app.indexers();
        let outcome = indexers.test(&fresh.snap, id.get(), &who()).await;
        let after = indexers
            .overview(&fresh.snap)
            .await
            .into_iter()
            .find(|o| o.id == id.get());
        let mut tested = tested_of(outcome, after.as_ref());
        tested.text = format!("Added. {}", tested.text);
        Some(tested)
    };
    let mut list = panel(&fresh).await;
    for row in &mut list.rows {
        if row.id == id.get() {
            row.fresh = true;
            row.auto_test = tested.is_none();
            row.tested.clone_from(&tested);
        }
    }
    let answer = reply::html(StatusCode::OK, view::panel(&visit.base, &list));
    if tested.is_none() {
        with_notice(answer, Kind::Ok, &format!("Added {name}."))
    } else {
        answer
    }
}

/// A refusal of the edit form of an indexer: the row again as it is saved, with the form open,
/// what was typed in it, the key too, and the sentence under the field at fault, which has the
/// focus. A mask at fault is no key to send again, so that field is empty. A request that is no
/// htmx is told in text.
async fn edit_refused(
    visit: &Visit,
    id: IndexerId,
    fields: &[(String, String)],
    problem: (&'static str, String),
) -> Response<Body> {
    if !visit.htmx {
        return unprocessable(problem.1);
    }
    let Some(mut row) = row_now(visit, id, None).await else {
        return not_found(visit, id);
    };
    let typed = |name: &str| field(fields, name).trim().to_owned();
    row.form = Form {
        name: typed("name"),
        url: typed("url"),
        api_path: typed("api_path"),
        priority: typed("priority"),
        query_limit: typed("query_limit"),
        grab_limit: typed("grab_limit"),
        hourly: typed("limits_unit") == "hour",
        allow_private: checked(fields, "allow_private"),
        key: match typed("api_key") {
            key if key == MASK && problem.0 == "api_key" => String::new(),
            key => key,
        },
    };
    row.open = true;
    row.auto_test = false;
    row.problem = Some(view::Problem {
        field: problem.0,
        text: problem.1,
    });
    let mut answer = reply::html(
        StatusCode::UNPROCESSABLE_ENTITY,
        view::row(&visit.base, &row),
    );
    if let Ok(value) = axum::http::HeaderValue::from_str("1") {
        answer.headers_mut().insert("x-fragment", value);
    }
    answer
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
        priority: given(fields, "priority"),
        query_limit: field(fields, "query_limit"),
        grab_limit: field(fields, "grab_limit"),
        limits_unit: Some(field(fields, "limits_unit")),
        allow_private: checked(fields, "allow_private"),
    };
    let parsed = match Fields::check(&raw) {
        Ok(parsed) => parsed,
        Err(problem) => return edit_refused(visit, id, fields, problem).await,
    };
    let key = match typed_key(fields) {
        Ok(key) => key,
        Err(problem) => return edit_refused(visit, id, fields, ("api_key", problem)).await,
    };
    if key.is_some() {
        match &cfg.api_key {
            Some(SecretSource::Env(name)) => {
                let text = format!(
                    "This indexer's key is read from the environment variable {name}. Change the variable, and restart fusenet."
                );
                return edit_refused(visit, id, fields, ("api_key", text)).await;
            }
            Some(SecretSource::File(path)) => {
                let text = format!(
                    "This indexer's key is read from the file {}. Change what is in the file.",
                    path.display()
                );
                return edit_refused(visit, id, fields, ("api_key", text)).await;
            }
            Some(SecretSource::Inline(_)) | None => {}
        }
    }
    let Some(edited) = parsed.indexer(id, Some(cfg)) else {
        let text = "The address is not one fusenet can use.".to_owned();
        return edit_refused(visit, id, fields, ("url", text)).await;
    };
    let kept = visit
        .snap
        .kept(Stored::Indexer(id.get()), &Address::of_url(&edited.url));
    if key.is_none()
        && let Err(text) = kept.saved("API key")
    {
        return edit_refused(visit, id, fields, ("api_key", text)).await;
    }
    let would_have = key.as_deref().or(kept.secret().map(Secret::expose));
    if let Err(problem) = indexer_edit::clash(&visit.snap, Some(id), &parsed, would_have) {
        return edit_refused(visit, id, fields, problem).await;
    }
    let reaches_differently = cfg.url.as_str() != parsed.url()
        || cfg.api_path != parsed.api_path()
        || cfg.allow_private != parsed.allow_private()
        || key.is_some();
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
    let tested = if reaches_differently {
        let indexers = fresh.app.indexers();
        let outcome = indexers.test(&fresh.snap, id.get(), &who()).await;
        let after = indexers
            .overview(&fresh.snap)
            .await
            .into_iter()
            .find(|o| o.id == id.get());
        let mut tested = tested_of(outcome, after.as_ref());
        tested.text = format!("Saved. {}", tested.text);
        tested
    } else {
        Tested {
            ok: true,
            text: "Saved.".to_owned(),
        }
    };
    answer_row(visit, row_now(&fresh, id, Some(tested)).await, id)
}

/// Tries what a form holds, for a new indexer or an edit of one, and says what it found in the
/// form's result region. Nothing is written and no state of any indexer changes.
async fn check(
    visit: &Visit,
    id: Option<IndexerId>,
    fields: &[(String, String)],
) -> Response<Body> {
    let said = |ok: bool, text: String| {
        reply::html(
            StatusCode::OK,
            view::trial(
                &visit.base,
                &Trial {
                    ok,
                    text,
                    anyway: false,
                },
            ),
        )
    };
    let (cfg, key) = match id {
        Some(id) => {
            let Some((stored, _)) = visit.snap.indexer(id.get()) else {
                return not_found(visit, id);
            };
            let raw = Raw {
                name: given(fields, "name").unwrap_or(&stored.name),
                url: field(fields, "url"),
                api_path: field(fields, "api_path"),
                priority: given(fields, "priority"),
                query_limit: field(fields, "query_limit"),
                grab_limit: field(fields, "grab_limit"),
                limits_unit: given(fields, "limits_unit"),
                allow_private: checked(fields, "allow_private"),
            };
            let parsed = match Fields::check(&raw) {
                Ok(parsed) => parsed,
                Err((_, text)) => return said(false, text),
            };
            let Some(cfg) = parsed.indexer(id, Some(stored)) else {
                return said(false, "The address is not one fusenet can use.".to_owned());
            };
            let key = match typed_key(fields) {
                Ok(Some(typed)) => Some(typed),
                Ok(None) => {
                    let kept = visit
                        .snap
                        .kept(Stored::Indexer(id.get()), &Address::of_url(&cfg.url));
                    if let Err(text) = kept.saved("API key") {
                        return said(false, text);
                    }
                    kept.secret().map(|key| key.expose().to_owned())
                }
                Err(text) => return said(false, text),
            };
            let Some(key) = key else {
                return said(
                    false,
                    "This indexer has no key to try. Type one.".to_owned(),
                );
            };
            (cfg, key)
        }
        None => {
            let form = if fields.iter().any(|(name, _)| name == "preset") {
                "add-preset"
            } else {
                "add-url"
            };
            let new = match read_new(visit, form, fields) {
                Ok(new) => new,
                Err(text) => return said(false, text),
            };
            let Some(first) = IndexerId::new(1) else {
                return said(false, "The address is not one fusenet can use.".to_owned());
            };
            let Some(cfg) = new.fields.indexer(first, None) else {
                return said(false, "The address is not one fusenet can use.".to_owned());
            };
            (cfg, new.key)
        }
    };
    match visit.app.indexers().probe(&cfg, &key).await {
        Ok(_) => said(true, "Test passed.".to_owned()),
        Err(failure) => said(false, trial_failed(&failure)),
    }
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
        reply::redirect(&visit.at("/settings/indexers"))
    }
}

/// What a test of an indexer found, in a sentence for its row. A failure the row already says, as
/// its last error, is not said twice.
fn tested_of(outcome: Result<KeyTrial, Failure>, after: Option<&Overview>) -> Tested {
    match outcome {
        Ok(KeyTrial::Taken) => Tested {
            ok: true,
            text: "Test passed.".to_owned(),
        },
        Ok(KeyTrial::NotTried(limited)) => Tested {
            ok: false,
            text: key_not_tried(&limited),
        },
        Err(failure) => {
            let shown = after
                .and_then(|o| o.last_error.as_deref())
                .is_some_and(|error| !error.is_empty());
            Tested {
                ok: false,
                text: if shown {
                    "Test failed.".to_owned()
                } else {
                    trial_failed(&failure)
                },
            }
        }
    }
}

/// Tests an indexer and answers its row. The test the page runs by itself for an indexer nobody
/// has asked (`auto`) shows its outcome in the chip only: nobody pressed a button to hear it.
async fn test(visit: &Visit, id: IndexerId, auto: bool) -> Response<Body> {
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
    let tested = (!auto).then(|| tested_of(outcome, after.as_ref()));
    let row = row_now(visit, id, tested).await.map(|mut row| {
        row.auto_test = false;
        row
    });
    answer_row(visit, row, id)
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
    let working = outcomes
        .iter()
        .filter(|outcome| matches!(outcome, Ok(KeyTrial::Taken)))
        .count();
    let failed = outcomes.len() - working;
    let overviews = indexers.overview(&visit.snap).await;
    let now = indexers.clock().now().secs();
    let mut found: HashMap<u16, Tested> = HashMap::new();
    for (id, outcome) in on.iter().zip(outcomes) {
        let after = overviews.iter().find(|o| o.id == *id);
        found.insert(*id, tested_of(outcome, after));
    }
    if !visit.htmx {
        return reply::redirect(&visit.at("/settings/indexers"));
    }
    let rows = visit
        .snap
        .settings
        .indexers
        .iter()
        .map(|cfg| {
            let overview = overviews.iter().find(|o| o.id == cfg.id.get());
            let key_found = visit.snap.indexer_keys.contains_key(&cfg.id.get());
            let mut row = row_of(cfg, overview, found.remove(&cfg.id.get()), now, key_found);
            row.auto_test = false;
            row
        })
        .collect();
    let panel = Panel {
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
        assert_eq!(parse("/settings/indexers/add"), Some(Action::Add));
        assert_eq!(
            parse("/settings/indexers/7/save"),
            Some(Action::Save(id(7)))
        );
        assert_eq!(
            parse("/settings/indexers/7/enable"),
            Some(Action::Enable(id(7)))
        );
        assert_eq!(
            parse("/settings/indexers/7/disable"),
            Some(Action::Disable(id(7)))
        );
        assert_eq!(
            parse("/settings/indexers/999/delete"),
            Some(Action::Delete(id(999)))
        );
        assert_eq!(
            parse("/settings/indexers/1/test"),
            Some(Action::Test(id(1)))
        );
        assert_eq!(parse("/settings/indexers/test-all"), Some(Action::TestAll));
        assert_eq!(parse("/settings/indexers/check"), Some(Action::Check(None)));
        assert_eq!(
            parse("/settings/indexers/4/check"),
            Some(Action::Check(Some(id(4))))
        );
    }

    #[test]
    fn a_path_that_is_no_button_names_none() {
        for path in [
            "/settings/indexers",
            "/settings/indexers/",
            "/settings/indexers/add/",
            "/settings/indexers/add/1",
            "/settings/indexers/0/test",
            "/settings/indexers/1000/test",
            "/settings/indexers/-1/test",
            "/settings/indexers/+1/test",
            "/settings/indexers/007x/test",
            "/settings/indexers/abc/test",
            "/settings/indexers/1",
            "/settings/indexers/1/",
            "/settings/indexers/1/explode",
            "/settings/indexers/1/test/now",
            "/settings/indexers/99999999999/test",
            "/queue/1/test",
            "/indexers/add",
            "/indexers/1/test",
            "/indexers/test-all",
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
