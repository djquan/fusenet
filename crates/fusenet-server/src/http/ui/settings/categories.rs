//! Settings, Categories: a category's folder, post-processing level, priority and the Newznab
//! categories it covers. `*`, the category a job gets when none is asked for, is always the first
//! and cannot be deleted. A name is not edited: a job keeps the name it was added under.
//!
//! The folder is a path below the finished folder, as the SABnzbd API may set it, or a full path,
//! which only a session may set (`category_dir`). A full path is looked at on the disk before it
//! is written, and a folder the form does not touch is kept as the file has it.

use askama::Template;
use axum::body::Body;
use axum::http::{Response, StatusCode};
use fusenet_config::toml_edit::{DocumentMut, Table, Value};
use fusenet_config::{Category, Pp, Priority};

use super::form::{Errors, Fact, Field, NO_ERRORS, Rejected, Saved, entries, settle};
use super::{Frame, Who, plain, saved_at};
use crate::add::choice::output_dir;
use crate::category_dir::{CategoryDir, OwnFolders, Refusal};
use crate::config_edit::{put, tables};
use crate::http::ctx::field;
use crate::http::pages::render;
use crate::http::reply;
use crate::http::ui::{Chrome, Visit};

const KEYS: [(&str, &str); 5] = [
    ("name", "name"),
    ("dir", "dir"),
    ("pp", "pp"),
    ("priority", "priority"),
    ("newznab", "newznab"),
];

const DEFAULT: &str = "*";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Index(usize),
    New,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Save(Target),
    Delete(usize),
}

pub fn parse(rest: &[&str]) -> Option<Action> {
    let index = |text: &str| {
        (!text.is_empty() && text.len() <= 4 && text.bytes().all(|b| b.is_ascii_digit()))
            .then(|| text.parse::<usize>().ok())
            .flatten()
    };
    match rest {
        ["new", "save"] => Some(Action::Save(Target::New)),
        [n, "save"] => Some(Action::Save(Target::Index(index(n)?))),
        [n, "delete"] => Some(Action::Delete(index(n)?)),
        _ => None,
    }
}

#[derive(Debug, Clone)]
pub struct Values {
    name: String,
    dir: String,
    pp: String,
    priority: String,
    newznab: String,
}

impl Values {
    fn blank() -> Self {
        Self {
            name: String::new(),
            dir: String::new(),
            pp: String::new(),
            priority: Priority::Default.name().to_owned(),
            newznab: String::new(),
        }
    }

    fn of(category: &Category) -> Self {
        Self {
            name: category.name.clone(),
            dir: category.dir.display().to_string(),
            pp: category
                .pp
                .map(|pp| pp.number().to_string())
                .unwrap_or_default(),
            priority: category.priority.name().to_owned(),
            newznab: category
                .newznab
                .iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(", "),
        }
    }

    fn from_form(fields: &[(String, String)]) -> Self {
        Self {
            name: field(fields, "name").trim().to_owned(),
            dir: field(fields, "dir").trim().to_owned(),
            pp: field(fields, "pp").trim().to_owned(),
            priority: field(fields, "priority").trim().to_owned(),
            newznab: field(fields, "newznab").to_owned(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Dir {
    /// The form left the folder as the file has it.
    Keep,
    /// The folder is the default, the category's name.
    Clear,
    Set(CategoryDir),
}

#[derive(Debug, Clone)]
struct Change {
    name: String,
    dir: Dir,
    pp: Option<Pp>,
    priority: Priority,
    newznab: Vec<i64>,
}

/// `values` as a change. `now` is the category as the file has it, if it has it, so that a folder
/// the form does not touch is kept.
fn check(values: &Values, now: Option<&Category>) -> Result<Change, Errors> {
    let mut errors = Errors::default();
    let name = now.map_or_else(|| values.name.clone(), |category| category.name.clone());
    if name.is_empty() {
        errors.field("name", "Give the category a name.");
    }
    let dir = match now {
        Some(category) if category.dir.display().to_string() == values.dir => Dir::Keep,
        _ if values.dir.is_empty() => Dir::Clear,
        _ => match CategoryDir::parse(&values.dir) {
            Ok(dir) => Dir::Set(dir),
            Err(refusal) => {
                errors.field("dir", refusal.to_string());
                Dir::Clear
            }
        },
    };
    let pp = match values.pp.as_str() {
        "" => None,
        level => match level.parse::<u8>().ok().and_then(Pp::from_number) {
            Some(pp) => Some(pp),
            None => {
                errors.field("pp", "Post-processing is one of the levels in the list.");
                None
            }
        },
    };
    let priority = Priority::ALL
        .iter()
        .copied()
        .find(|priority| priority.name() == values.priority)
        .unwrap_or_else(|| {
            errors.field("priority", "Priority is one of the choices in the list.");
            Priority::Default
        });
    let mut newznab = Vec::new();
    for entry in entries(&values.newznab) {
        match entry
            .bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| entry.parse::<i64>().ok())
            .flatten()
        {
            Some(number) => newznab.push(number),
            None => errors.field(
                "newznab",
                "Newznab categories are numbers like 5000, separated by commas.",
            ),
        }
    }
    if errors.is_empty() {
        Ok(Change {
            name,
            dir,
            pp,
            priority,
            newznab,
        })
    } else {
        Err(errors)
    }
}

/// Looks at the disk for a full path, away from the thread that serves the page. A relative
/// folder, and one the form leaves as it is, have nothing to look at.
async fn probe(visit: &Visit, dir: &Dir) -> Result<(), Errors> {
    let Dir::Set(CategoryDir::Absolute(dir)) = dir else {
        return Ok(());
    };
    let dirs = &visit.snap.dirs;
    let own = OwnFolders {
        work: dirs.work.clone(),
        data: visit.app.startup().data_dir.clone(),
        complete: dirs.complete.clone(),
    };
    let path = dir.as_str().to_owned();
    let dir = dir.clone();
    let looked = tokio::task::spawn_blocking(move || dir.probe(&own))
        .await
        .unwrap_or_else(|_| {
            Err(Refusal::Unreadable {
                path,
                error: "the check did not finish".to_owned(),
            })
        });
    looked.map_err(|refusal| {
        let mut errors = Errors::default();
        errors.field("dir", refusal.to_string());
        errors
    })
}

fn write(table: &mut Table, change: &Change) {
    match &change.dir {
        Dir::Keep => {}
        Dir::Clear => {
            table.remove("dir");
        }
        Dir::Set(dir) => put(table, "dir", Value::from(dir.as_str())),
    }
    match change.pp {
        Some(pp) => put(table, "pp", Value::from(i64::from(pp.number()))),
        None => {
            table.remove("pp");
        }
    }
    if change.priority != Priority::Default || table.contains_key("priority") {
        put(table, "priority", Value::from(change.priority.name()));
    }
    if change.newznab.is_empty() {
        table.remove("newznab");
    } else {
        put(
            table,
            "newznab",
            Value::from(
                change
                    .newznab
                    .iter()
                    .copied()
                    .collect::<fusenet_config::toml_edit::Array>(),
            ),
        );
    }
}

fn apply(document: &mut DocumentMut, index: Option<usize>, change: &Change) {
    let Some(categories) = tables(document, "category", true) else {
        return;
    };
    let at = match index {
        Some(at) => at,
        None => {
            let mut table = Table::new();
            table["name"] = fusenet_config::toml_edit::value(change.name.clone());
            categories.push(table);
            categories.len().saturating_sub(1)
        }
    };
    if let Some(table) = categories.get_mut(at) {
        write(table, change);
    }
}

fn remove(document: &mut DocumentMut, index: usize) {
    if let Some(categories) = tables(document, "category", false)
        && index < categories.len()
    {
        categories.remove(index);
    }
}

fn current<'a>(
    categories: &'a [Category],
    index: usize,
    was: &str,
) -> Result<&'a Category, Rejected> {
    categories
        .get(index)
        .filter(|category| category.name == was)
        .ok_or(Rejected::Stale)
}

#[derive(Debug)]
pub struct Card {
    pub anchor: String,
    pub title: String,
    pub is_new: bool,
    /// The name of the default category, which the form sends as it is.
    pub fixed_name: String,
    pub can_delete: bool,
    pub fields: Vec<Field>,
    pub errors: Vec<String>,
    /// Where this category's finished jobs go, as a full path. Empty for a category not made yet.
    pub lands_in: String,
    pub was: String,
    pub save: String,
    pub delete: String,
    pub changed: bool,
    /// Whether the form is open: it is the one a submit came back to.
    pub open: bool,
    /// What the row says without the form, from what is saved.
    pub facts: Vec<Fact>,
}

const PP_LEVELS: [(&str, &str); 5] = [
    ("", "Same as the default category"),
    ("0", "0 Download only"),
    ("1", "1 Download and repair"),
    ("2", "2 Download, repair and unpack"),
    ("3", "3 Download, repair, unpack and delete the archives"),
];

/// What an empty level means on the default category: the downloads setting, named with its level.
fn default_pp_label(default_pp: Pp) -> String {
    let number = default_pp.number().to_string();
    let level = PP_LEVELS
        .iter()
        .find(|(value, _)| *value == number)
        .map_or("", |(_, label)| *label);
    format!("Same as Settings, Downloads ({level})")
}

/// The choices of a priority. A job's own priority always wins; this one is for a job that asks
/// none. A named category then falls back to the default category, and that one to Normal.
fn priorities(is_default: bool) -> Vec<(&'static str, &'static str)> {
    let first = if is_default {
        ("default", "Normal")
    } else {
        ("default", "Same as the default category")
    };
    let mut choices = vec![first, ("low", "Low")];
    if !is_default {
        choices.push(("normal", "Normal"));
    }
    choices.extend([("high", "High"), ("force", "Force")]);
    choices
}

/// The priority a select shows: on the default category, Normal is the same as no priority.
fn shown_priority(value: &str, is_default: bool) -> &str {
    match value {
        "normal" if is_default => "default",
        other => other,
    }
}

fn card(
    visit: &Visit,
    target: Target,
    was: &str,
    values: &Values,
    errors: &Errors,
    fixed: bool,
    lands_in: String,
) -> Card {
    let base = &visit.base;
    let default_pp = visit.snap.settings.downloads.default_pp;
    let is_default = fixed || was == DEFAULT;
    let (prefix, anchor, path) = match target {
        Target::Index(i) => (format!("c{i}"), format!("category-{i}"), i.to_string()),
        Target::New if fixed => ("cdef".into(), "category-default".into(), "new".into()),
        Target::New => ("cnew".into(), "category-new".into(), "new".to_owned()),
    };
    let at = |action: &str| format!("{base}/settings/categories/{path}/{action}");
    let mut fields = Vec::new();
    if target == Target::New && !fixed {
        fields.push(
            Field::text(&prefix, "name", "Name", &values.name)
                .hint("What an app or a release names it. It cannot be changed later."),
        );
    }
    fields.push(
        Field::text(&prefix, "dir", "Folder", &values.dir)
            .placeholder(if is_default { "" } else { "the name" })
            .hint(if is_default {
                "Below the finished folder, or a full path like /media/books that fusenet can write to. Empty is the finished folder itself."
            } else {
                "Below the finished folder, or a full path like /media/books that fusenet can write to. Empty is the category's name."
            }),
    );
    let own_label = default_pp_label(default_pp);
    let mut levels = PP_LEVELS;
    if is_default {
        levels[0].1 = &own_label;
    }
    fields.push(Field::select(
        &prefix,
        "pp",
        "After downloading",
        &values.pp,
        &levels,
    ));
    fields.push(Field::select(
        &prefix,
        "priority",
        "Priority",
        shown_priority(&values.priority, is_default),
        &priorities(is_default),
    ));
    fields.push(
        Field::text(&prefix, "newznab", "Newznab categories", &values.newznab)
            .placeholder("5000, 5040")
            .hint("The indexer categories it covers. 5000 covers 5xxx."),
    );
    let fields = fields.into_iter().map(|f| f.with_error(errors)).collect();
    let (title, fixed_name) = if fixed {
        ("* (the default category)".to_owned(), DEFAULT.to_owned())
    } else if target == Target::New {
        ("Add a category".to_owned(), String::new())
    } else {
        (was.to_owned(), String::new())
    };
    Card {
        anchor,
        title,
        is_new: target == Target::New && !fixed,
        fixed_name,
        can_delete: matches!(target, Target::Index(_)) && was != DEFAULT,
        fields,
        errors: errors.general.clone(),
        lands_in,
        was: was.to_owned(),
        save: at("save"),
        delete: at("delete"),
        changed: errors.changed,
        open: false,
        facts: Vec::new(),
    }
}

/// The words of the choice `value` of a select, or the value when the list does not have it.
fn label_of(choices: &[(&str, &str)], value: &str) -> String {
    choices
        .iter()
        .find(|(choice, _)| *choice == value)
        .map_or_else(|| value.to_owned(), |(_, label)| (*label).to_owned())
}

/// What the row of a category says: where its files land, what is done after the download, how
/// urgent it is and which indexer categories it covers.
fn facts(own: &Values, lands_in: &str, is_default: bool, default_pp: Pp) -> Vec<Fact> {
    let pp = if is_default && own.pp.is_empty() {
        default_pp_label(default_pp)
    } else {
        label_of(&PP_LEVELS, &own.pp)
    };
    let priority = label_of(
        &priorities(is_default),
        shown_priority(&own.priority, is_default),
    );
    let newznab = if own.newznab.trim().is_empty() {
        "None".to_owned()
    } else {
        own.newznab.clone()
    };
    vec![
        Fact::code("Files land in", lands_in),
        Fact::text("After downloading", pp),
        Fact::text("Priority", priority),
        Fact::text("Newznab categories", newznab),
    ]
}

pub struct Edited {
    target: Target,
    values: Values,
    errors: Errors,
}

#[derive(Template)]
#[template(path = "settings_categories.html")]
struct Page<'a> {
    chrome: &'a Chrome,
    frame: &'a Frame,
    cards: Vec<Card>,
    new: Card,
}

async fn view(
    visit: &Visit,
    chrome: &Chrome,
    status: StatusCode,
    edited: Option<Edited>,
) -> Response<Body> {
    let frame = Frame::of(visit, "categories").await;
    let categories = &visit.snap.settings.categories;
    let mut cards = Vec::new();
    let default_at = categories.iter().position(|c| c.name == DEFAULT);
    let default_pp = visit.snap.settings.downloads.default_pp;
    if default_at.is_none() {
        let own = Values {
            name: DEFAULT.into(),
            ..Values::blank()
        };
        let on_this = edited
            .as_ref()
            .filter(|e| e.target == Target::New && e.values.name == DEFAULT);
        let (values, errors) = on_this.map_or((&own, &NO_ERRORS), |e| (&e.values, &e.errors));
        let lands_in = output_dir(&visit.snap.dirs.complete, None)
            .display()
            .to_string();
        let mut card = card(visit, Target::New, DEFAULT, values, errors, true, lands_in);
        card.open = on_this.is_some();
        card.facts = facts(&own, &card.lands_in, true, default_pp);
        cards.push(card);
    }
    for (index, category) in categories.iter().enumerate() {
        let own = Values::of(category);
        let on_this = edited.as_ref().filter(|e| e.target == Target::Index(index));
        let (values, errors) = on_this.map_or((&own, &NO_ERRORS), |e| (&e.values, &e.errors));
        let lands_in = output_dir(&visit.snap.dirs.complete, Some(category))
            .display()
            .to_string();
        let mut card = card(
            visit,
            Target::Index(index),
            &category.name,
            values,
            errors,
            false,
            lands_in,
        );
        card.open = on_this.is_some();
        card.facts = facts(&own, &card.lands_in, category.name == DEFAULT, default_pp);
        cards.push(card);
    }
    // The default category goes first, whether the file has it or not.
    if let Some(at) = default_at {
        let first = cards.remove(at);
        cards.insert(0, first);
    }
    let blank = Values::blank();
    let new_edit = edited
        .as_ref()
        .filter(|e| e.target == Target::New && e.values.name != DEFAULT);
    let (values, errors) = new_edit.map_or((&blank, &NO_ERRORS), |e| (&e.values, &e.errors));
    let mut new = card(visit, Target::New, "", values, errors, false, String::new());
    new.open = new_edit.is_some();
    reply::html(
        status,
        render(&Page {
            chrome,
            frame: &frame,
            cards,
            new,
        }),
    )
}

pub async fn page(visit: &Visit, chrome: &Chrome) -> Response<Body> {
    view(visit, chrome, StatusCode::OK, None).await
}

pub async fn run(
    visit: &Visit,
    chrome: &Chrome,
    _who: &Who,
    action: Action,
    fields: &[(String, String)],
) -> Response<Body> {
    match action {
        Action::Save(target) => save(visit, chrome, target, fields).await,
        Action::Delete(index) => delete(visit, chrome, index, fields).await,
    }
}

async fn stale(visit: &Visit, chrome: &Chrome) -> Response<Body> {
    if visit.htmx {
        return plain(
            StatusCode::CONFLICT,
            "The categories changed since this page was made. Reload the page and try again."
                .into(),
        );
    }
    view(visit, chrome, StatusCode::CONFLICT, None).await
}

async fn save(
    visit: &Visit,
    chrome: &Chrome,
    target: Target,
    fields: &[(String, String)],
) -> Response<Body> {
    let mut values = Values::from_form(fields);
    let was = field(fields, "was").to_owned();
    let categories = &visit.snap.settings.categories;
    let now = match target {
        Target::Index(i) => categories.get(i).filter(|c| c.name == was),
        Target::New => None,
    };
    if matches!(target, Target::Index(_)) && now.is_none() {
        return stale(visit, chrome).await;
    }
    if let Some(category) = now {
        category.name.clone_into(&mut values.name);
    }
    let failed = |errors| async {
        view(
            visit,
            chrome,
            StatusCode::UNPROCESSABLE_ENTITY,
            Some(Edited {
                target,
                values: values.clone(),
                errors,
            }),
        )
        .await
    };
    let change = match check(&values, now) {
        Ok(change) => change,
        Err(errors) => return failed(errors).await,
    };
    if let Err(errors) = probe(visit, &change.dir).await {
        return failed(errors).await;
    }
    let index = match target {
        Target::Index(i) => Some(i),
        Target::New => None,
    };
    let scope = format!(
        "[[category]] number {}",
        index.unwrap_or(categories.len()) + 1
    );
    let answer = visit
        .app
        .writer()
        .run(move |file| {
            if let Some(i) = index
                && let Err(rejected) = current(&file.settings().categories, i, &was)
            {
                return Ok(Err(rejected));
            }
            if index.is_none()
                && file
                    .settings()
                    .categories
                    .iter()
                    .any(|c| c.name.eq_ignore_ascii_case(&change.name))
            {
                return Ok(Err(Rejected::Message(format!(
                    "There is a category named {} already.",
                    change.name
                ))));
            }
            file.edit(|document| apply(document, index, &change))
                .map(|()| Ok(()))
        })
        .await;
    match settle(answer, &scope, &KEYS) {
        Saved::Done => saved_at(
            visit,
            "/settings/categories",
            &format!("category-{}", index.unwrap_or(categories.len())),
        ),
        Saved::Stale => stale(visit, chrome).await,
        Saved::Failed(errors) => failed(errors).await,
    }
}

async fn delete(
    visit: &Visit,
    chrome: &Chrome,
    index: usize,
    fields: &[(String, String)],
) -> Response<Body> {
    let was = field(fields, "was").to_owned();
    let answer = visit
        .app
        .writer()
        .run(move |file| {
            match current(&file.settings().categories, index, &was) {
                Ok(category) if category.name == DEFAULT => {
                    return Ok(Err(Rejected::Message(
                        "The default category cannot be deleted.".into(),
                    )));
                }
                Ok(_) => {}
                Err(rejected) => return Ok(Err(rejected)),
            }
            file.edit(|document| remove(document, index))
                .map(|()| Ok(()))
        })
        .await;
    match settle(answer, "", &KEYS) {
        Saved::Done => saved_at(visit, "/settings/categories", "categories"),
        Saved::Stale => stale(visit, chrome).await,
        Saved::Failed(errors) => {
            if visit.htmx {
                return plain(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    errors.all_messages().join(" "),
                );
            }
            let Some(category) = visit.snap.settings.categories.get(index) else {
                return stale(visit, chrome).await;
            };
            view(
                visit,
                chrome,
                StatusCode::UNPROCESSABLE_ENTITY,
                Some(Edited {
                    target: Target::Index(index),
                    values: Values::of(category),
                    errors,
                }),
            )
            .await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn category(text: &str) -> Category {
        fusenet_config::Settings::parse(text)
            .unwrap()
            .categories
            .remove(0)
    }

    fn values(dir: &str, pp: &str, priority: &str, newznab: &str) -> Values {
        Values {
            name: "tv".into(),
            dir: dir.into(),
            pp: pp.into(),
            priority: priority.into(),
            newznab: newznab.into(),
        }
    }

    #[test]
    fn each_button_names_one_action_and_a_malformed_path_names_none() {
        assert_eq!(parse(&["new", "save"]), Some(Action::Save(Target::New)));
        assert_eq!(parse(&["2", "save"]), Some(Action::Save(Target::Index(2))));
        assert_eq!(parse(&["2", "delete"]), Some(Action::Delete(2)));
        for rest in [
            &[][..],
            &["new"],
            &["new", "delete"],
            &["x", "save"],
            &["1", "go"],
            &["1"],
        ] {
            assert_eq!(parse(rest), None, "{rest:?}");
        }
    }

    #[test]
    fn a_form_is_checked_for_its_folder_level_priority_and_numbers() {
        assert!(check(&values("shows/tv", "2", "high", "5000, 5040"), None).is_ok());
        assert!(check(&values("/media/books", "", "default", ""), None).is_ok());
        for dir in ["../x", "/", "/a/../b", "a//b", "a/./b", "a\\b"] {
            let errors = check(&values(dir, "", "default", ""), None).unwrap_err();
            assert!(errors.of("dir").is_some(), "{dir}");
        }
        assert!(
            check(&values("", "4", "default", ""), None)
                .unwrap_err()
                .of("pp")
                .is_some()
        );
        assert!(
            check(&values("", "", "urgent", ""), None)
                .unwrap_err()
                .of("priority")
                .is_some()
        );
        for text in ["50x0", "-5000", "5000.5"] {
            let errors = check(&values("", "", "default", text), None).unwrap_err();
            assert!(errors.of("newznab").is_some(), "{text}");
        }
        let mut new = values("", "", "default", "");
        new.name = String::new();
        assert!(check(&new, None).unwrap_err().of("name").is_some());
    }

    #[test]
    fn a_folder_the_form_leaves_alone_is_kept_even_when_it_is_absolute() {
        let now = category("[[category]]\nname = \"tv\"\ndir = \"/mnt/tv\"\n");
        let change = check(&values("/mnt/tv", "", "default", ""), Some(&now)).unwrap();
        assert_eq!(change.dir, Dir::Keep);
        let other = check(&values("/mnt/other", "", "default", ""), Some(&now)).unwrap();
        assert_eq!(
            other.dir,
            Dir::Set(CategoryDir::parse("/mnt/other").unwrap()),
            "a changed folder is set, after the disk has been looked at"
        );
    }

    #[test]
    fn an_edit_changes_the_keys_it_names_and_keeps_comments_and_the_script() {
        let mut doc: DocumentMut = "# my categories\n[[category]]\nname = \"tv\"  # shows\ndir = \"tv\"\nscript = \"x.sh\"\n\n[[category]]\nname = \"movies\"\n"
            .parse()
            .unwrap();
        let now = category(&doc.to_string());
        let change = check(&values("shows", "2", "high", "5000"), Some(&now)).unwrap();
        apply(&mut doc, Some(0), &change);
        let text = doc.to_string();
        assert!(text.starts_with("# my categories\n"));
        assert!(text.contains("name = \"tv\"  # shows"));
        let settings = fusenet_config::Settings::parse(&text).unwrap();
        let tv = &settings.categories[0];
        assert_eq!(tv.dir.display().to_string(), "shows");
        assert_eq!(tv.pp, Some(Pp::Unpack));
        assert_eq!(tv.priority, Priority::High);
        assert_eq!(tv.newznab, [5000]);
        assert_eq!(tv.script.as_deref(), Some("x.sh"));
        assert_eq!(settings.categories[1].name, "movies");
    }

    #[test]
    fn clearing_a_field_takes_its_key_out_and_a_default_priority_is_not_written() {
        let mut doc: DocumentMut = "[[category]]\nname = \"tv\"\npp = 1\nnewznab = [5000]\n"
            .parse()
            .unwrap();
        let now = category(&doc.to_string());
        let change = check(&values("tv", "", "default", ""), Some(&now)).unwrap();
        apply(&mut doc, Some(0), &change);
        let text = doc.to_string();
        assert!(
            !text.contains("pp") && !text.contains("newznab") && !text.contains("priority"),
            "{text}"
        );
    }

    #[test]
    fn a_new_category_is_added_at_the_end_in_the_order_the_file_reads() {
        let mut doc: DocumentMut = "[[category]]\nname = \"tv\"\n".parse().unwrap();
        let mut new = values("", "3", "low", "2000");
        new.name = "Movies HD".into();
        let change = check(&new, None).unwrap();
        apply(&mut doc, None, &change);
        let settings = fusenet_config::Settings::parse(&doc.to_string()).unwrap();
        assert_eq!(settings.categories[1].name, "Movies HD");
        assert_eq!(settings.categories[1].newznab, [2000]);
    }

    #[test]
    fn deleting_leaves_the_others_and_works_on_an_inline_list() {
        let mut doc: DocumentMut = "category = [{ name = \"a\" }, { name = \"b\" }]\n"
            .parse()
            .unwrap();
        remove(&mut doc, 0);
        let settings = fusenet_config::Settings::parse(&doc.to_string()).unwrap();
        assert_eq!(settings.categories.len(), 1);
        assert_eq!(settings.categories[0].name, "b");
    }
}
