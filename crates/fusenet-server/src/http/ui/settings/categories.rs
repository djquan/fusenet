//! Settings, Categories: a category's folder, post-processing level, priority and the Newznab
//! categories it covers. `*`, the category a job gets when none is asked for, is always the first
//! and cannot be deleted; the page calls it Default, and the rest follow by name. Neither can the
//! category of a library while a show or a movie is watched. A name is shown
//! and not edited: an app asks for a category by it, and a job keeps the name it was added under.
//!
//! The default category is where the level of a job with no category is set: the engine reads
//! the category's `pp`, then `*`'s, then `[downloads] default_pp`, which this page leaves as the
//! file has it. So the default's form has no empty choice and shows the level that applies, and
//! choosing what it already shows writes no `pp`.
//!
//! The folder is a path below the finished folder, as the SABnzbd API may set it, or a full path,
//! which only a session may set (`category_dir`). A full path is looked at on the disk before it
//! is written, and a folder the form does not touch is kept as the file has it.
//!
//! A field the visitor left as the page showed it is not written, so what an app set with
//! `set_config` after the page was loaded stays.

use askama::Template;
use axum::body::Body;
use axum::http::{Response, StatusCode};
use fusenet_config::toml_edit::{DocumentMut, Table, Value};
use fusenet_config::{App, Category, Pp, Priority};
use fusenet_newznab::category_name;

use super::form::{
    Errors, Fact, Field, NO_ERRORS, Rejected, Saved, Unchanged, entries, remember, settle,
};
use super::{Done, Frame, Who, done_at, library, plain, saved_at};
use crate::add::choice::output_dir;
use crate::category_dir::{CategoryDir, OwnFolders, Refusal};
use crate::config_edit::{put, tables};
use crate::http::ctx::field;
use crate::http::pages::render;
use crate::http::reply;
use crate::http::ui::fmt::{self, PathBreaks};
use crate::http::ui::{Chrome, Visit};

const KEYS: [(&str, &str); 5] = [
    ("name", "name"),
    ("dir", "dir"),
    ("pp", "pp"),
    ("priority", "priority"),
    ("newznab", "newznab"),
];

const DEFAULT: &str = "*";

/// What a save says that meets other categories than its page was made from.
pub(super) const CHANGED: &str =
    "The categories changed since this page was made. Reload the page and try again.";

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

    /// The values of the form's fields whose names start with `prefix`.
    fn from_form(fields: &[(String, String)], prefix: &str) -> Self {
        let text = |name| field(fields, &format!("{prefix}{name}"));
        Self {
            name: text("name").trim().to_owned(),
            dir: text("dir").trim().to_owned(),
            pp: text("pp").trim().to_owned(),
            priority: text("priority").trim().to_owned(),
            newznab: text("newznab").to_owned(),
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

/// Why a name cannot be a category's, in the words a person reads.
fn bad_name(name: &str) -> Option<&'static str> {
    if name.is_empty() {
        Some("Give the category a name.")
    } else if name.chars().count() > 64 {
        Some("The name is longer than 64 characters.")
    } else if name == "." || name == ".." {
        Some("The name cannot be . or ..")
    } else if name.contains(['/', '\\']) {
        Some("The name cannot contain / or \\.")
    } else if name.chars().any(char::is_control) {
        Some("The name cannot contain control characters.")
    } else {
        None
    }
}

/// `values` as a change. `now` is the category as the file has it, if it has it, so that a folder
/// the form does not touch is kept. `default_pp` is the level `[downloads]` gives a job that no
/// category says anything about.
/// The folder the form asks for, or why it cannot be one.
fn dir_of(values: &Values, now: Option<&Category>) -> Result<Dir, String> {
    match now {
        Some(category) if category.dir.display().to_string() == values.dir => Ok(Dir::Keep),
        _ if values.dir.is_empty() => Ok(Dir::Clear),
        _ => CategoryDir::parse(&values.dir)
            .map(Dir::Set)
            .map_err(|refusal| refusal.to_string()),
    }
}

fn check(values: &Values, now: Option<&Category>, default_pp: Pp) -> Result<Change, Errors> {
    let mut errors = Errors::default();
    let name = now.map_or_else(|| values.name.clone(), |category| category.name.clone());
    if now.is_none()
        && let Some(message) = bad_name(&name)
    {
        errors.field("name", message);
    }
    let dir = dir_of(values, now).unwrap_or_else(|refusal| {
        errors.field("dir", refusal);
        Dir::Clear
    });
    let pp = match values.pp.as_str() {
        "" => None,
        level => match level.parse::<u8>().ok().and_then(Pp::from_number) {
            Some(pp) => Some(pp),
            None => {
                errors.field("pp", "After downloading is one of the levels in the list.");
                None
            }
        },
    };
    // The default category shows the level that applies. Leaving it as shown says nothing new.
    let pp = if name == DEFAULT && now.is_none_or(|category| category.pp.is_none()) {
        pp.filter(|level| *level != default_pp)
    } else {
        pp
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
                "Indexer categories are numbers like 5000, separated by commas.",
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
async fn probe(visit: &Visit, dir: &Dir) -> Result<(), String> {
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
    looked.map_err(|refusal| refusal.to_string())
}

/// Writes the fields the visitor changed, and leaves the rest as the file has them.
fn write(table: &mut Table, change: &Change, unchanged: &Unchanged) {
    let edited = |name: &str| !unchanged.all(&[name]);
    if edited("dir") {
        match &change.dir {
            Dir::Keep => {}
            Dir::Clear => {
                table.remove("dir");
            }
            Dir::Set(dir) => put(table, "dir", Value::from(dir.as_str())),
        }
    }
    if edited("pp") {
        match change.pp {
            Some(pp) => put(table, "pp", Value::from(i64::from(pp.number()))),
            None => {
                table.remove("pp");
            }
        }
    }
    if edited("priority")
        && (change.priority != Priority::Default || table.contains_key("priority"))
    {
        put(table, "priority", Value::from(change.priority.name()));
    }
    if edited("newznab") {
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
}

fn apply(document: &mut DocumentMut, index: Option<usize>, change: &Change, unchanged: &Unchanged) {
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
        write(table, change, unchanged);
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
    /// What Delete asks first.
    pub delete_question: String,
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
    /// What the row says besides its folder, from what is saved.
    pub facts: Vec<Fact>,
}

impl Card {
    /// The folder, which may break after each `/` and nowhere else.
    pub fn lands_view(&self) -> PathBreaks<'_> {
        fmt::path_breaks(&self.lands_in)
    }
}

/// What the default category gives a job that its own category says nothing about: the level and
/// the priority a named category falls back to, as the engine reads them.
#[derive(Debug, Clone, Copy)]
struct Inherited {
    pp: Pp,
    priority: Priority,
}

impl Inherited {
    fn of(settings: &fusenet_config::Settings) -> Self {
        let star = settings.categories.iter().find(|c| c.name == DEFAULT);
        Self {
            pp: star
                .and_then(|c| c.pp)
                .unwrap_or(settings.downloads.default_pp),
            priority: star.map_or(Priority::Default, |c| c.priority),
        }
    }
}

const LEVELS: [Pp; 4] = [Pp::Download, Pp::Repair, Pp::Unpack, Pp::UnpackDelete];

fn pp_label(pp: Pp) -> &'static str {
    match pp {
        Pp::Download => "Download only",
        Pp::Repair => "Repair",
        Pp::Unpack => "Repair and unpack",
        Pp::UnpackDelete => "Repair, unpack, delete archives",
    }
}

/// The choices of a level. A named category may take the default's, which is named with what it
/// is now; the default itself has no such choice, because it is where the level is set.
fn pp_choices(inherited: Option<Pp>) -> Vec<(String, String)> {
    let mut choices = Vec::new();
    if let Some(pp) = inherited {
        choices.push((String::new(), format!("Default ({})", pp_label(pp))));
    }
    choices.extend(
        LEVELS
            .iter()
            .map(|pp| (pp.number().to_string(), pp_label(*pp).to_owned())),
    );
    choices
}

/// A priority as a person says it. No priority at all is Normal.
fn priority_label(priority: Priority) -> &'static str {
    match priority {
        Priority::Default | Priority::Normal => "Normal",
        Priority::Low => "Low",
        Priority::High => "High",
        Priority::Force => "Force",
    }
}

/// The choices of a priority, the strongest first. A job's own priority always wins; this one is
/// for a job that asks none. A named category then falls back to the default category, and that
/// one to Normal.
fn priorities(inherited: Option<Priority>) -> Vec<(String, String)> {
    let own = |value: &str, words: &str| (value.to_owned(), words.to_owned());
    match inherited {
        Some(priority) => vec![
            (
                "default".to_owned(),
                format!("Default ({})", priority_label(priority)),
            ),
            own("force", "Force"),
            own("high", "High"),
            own("normal", "Normal"),
            own("low", "Low"),
        ],
        None => vec![
            own("force", "Force"),
            own("high", "High"),
            own("default", "Normal"),
            own("low", "Low"),
        ],
    }
}

/// The priority a select shows: on the default category, Normal is the same as no priority.
fn shown_priority(value: &str, is_default: bool) -> &str {
    match value {
        "normal" if is_default => "default",
        other => other,
    }
}

fn borrowed(choices: &[(String, String)]) -> Vec<(&str, &str)> {
    choices
        .iter()
        .map(|(value, words)| (value.as_str(), words.as_str()))
        .collect()
}

/// The fields of a category's form, holding `values`.
fn draw(
    prefix: &str,
    target: Target,
    fixed: bool,
    is_default: bool,
    inherited: Inherited,
    values: &Values,
) -> Vec<Field> {
    let mut fields = Vec::new();
    if target == Target::New && !fixed {
        fields.push(
            Field::text(prefix, "name", "Name", &values.name).hint("It cannot be changed later."),
        );
    }
    fields.push(
        Field::text(prefix, "dir", "Folder", &values.dir).hint(if is_default {
            "Empty: the finished folder itself."
        } else {
            "Empty: the category's name."
        }),
    );
    let (levels, level) = if is_default {
        let shown = if values.pp.is_empty() {
            inherited.pp.number().to_string()
        } else {
            values.pp.clone()
        };
        (pp_choices(None), shown)
    } else {
        (pp_choices(Some(inherited.pp)), values.pp.clone())
    };
    fields.push(Field::select(
        prefix,
        "pp",
        "After downloading",
        &level,
        &borrowed(&levels),
    ));
    let order = priorities((!is_default).then_some(inherited.priority));
    fields.push(Field::select(
        prefix,
        "priority",
        "Priority",
        shown_priority(&values.priority, is_default),
        &borrowed(&order),
    ));
    fields.push(
        Field::text(prefix, "newznab", "Indexer categories", &values.newznab)
            .hint("Numbers, separated by commas. 5000 covers every 5xxx."),
    );
    fields
}

/// A category's card: its form holds `own`, the values of the file, or what `edited` sent.
fn card(
    visit: &Visit,
    target: Target,
    was: &str,
    own: &Values,
    edited: Option<&Edited>,
    fixed: bool,
    lands_in: String,
) -> Card {
    let (values, shown, errors) =
        edited.map_or((own, own, &NO_ERRORS), |e| (&e.values, &e.shown, &e.errors));
    let base = &visit.base;
    let inherited = Inherited::of(&visit.snap.settings);
    let is_default = fixed || was == DEFAULT;
    let (prefix, anchor, path) = match target {
        Target::Index(i) => (format!("c{i}"), format!("category-{i}"), i.to_string()),
        Target::New if fixed => ("cdef".into(), "category-default".into(), "new".into()),
        Target::New => ("cnew".into(), "category-new".into(), "new".to_owned()),
    };
    let at = |action: &str| format!("{base}/settings/categories/{path}/{action}");
    let draw = |values: &Values| draw(&prefix, target, fixed, is_default, inherited, values);
    let mut fields = draw(values);
    remember(&mut fields, &draw(shown));
    let fields = fields.into_iter().map(|f| f.with_error(errors)).collect();
    let (title, fixed_name) = if fixed {
        (fmt::category_label(DEFAULT).to_owned(), DEFAULT.to_owned())
    } else if target == Target::New {
        ("Add category".to_owned(), String::new())
    } else {
        (fmt::category_label(was).to_owned(), String::new())
    };
    Card {
        anchor,
        title,
        is_new: target == Target::New && !fixed,
        fixed_name,
        can_delete: matches!(target, Target::Index(_)) && was != DEFAULT,
        delete_question: delete_question(was, &visit.snap.settings.apps),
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

/// What Delete asks: whether to delete the category `name`, and, when apps send their downloads
/// to it, where those would land.
fn delete_question(name: &str, apps: &[App]) -> String {
    let users: Vec<&str> = apps
        .iter()
        .filter(|app| app.category.eq_ignore_ascii_case(name))
        .map(|app| app.name.as_str())
        .collect();
    let asked = format!("Delete the category {name}?");
    match users.as_slice() {
        [] => format!("{asked} Jobs already in the queue keep its name."),
        [app] => format!(
            "{asked} {app} sends its downloads to {name}; they would land in Default, where {app} does not look."
        ),
        [first @ .., last] => format!(
            "{asked} {} and {last} send their downloads to {name}; they would land in Default, where they do not look.",
            first.join(", ")
        ),
    }
}

/// `5000 TV, 5045 TV/UHD`: each number with the name the standard list gives it.
fn indexer_categories(numbers: &[u32]) -> String {
    if numbers.is_empty() {
        return "None".to_owned();
    }
    numbers
        .iter()
        .map(|number| match category_name(*number) {
            Some(name) => format!("{number} {name}"),
            None => number.to_string(),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// What the row of a category says besides where its files land: what is done after the download,
/// how urgent it is and which indexer categories it covers. What it takes from the default
/// category is "Default", with what that is now in its title.
fn facts(own: &Category, is_default: bool, inherited: Inherited) -> Vec<Fact> {
    const AFTER: &str = "After downloading";
    vec![
        match own.pp {
            Some(pp) => Fact::text(AFTER, pp_label(pp)),
            None if is_default => Fact::text(AFTER, pp_label(inherited.pp)),
            None => Fact::inherited(AFTER, pp_label(inherited.pp)),
        },
        match own.priority {
            Priority::Default if !is_default => {
                Fact::inherited("Priority", priority_label(inherited.priority))
            }
            priority => Fact::text("Priority", priority_label(priority)),
        },
        Fact::text("Indexer categories", indexer_categories(&own.newznab))
            .quiet_if(own.newznab.is_empty()),
    ]
}

pub struct Edited {
    target: Target,
    values: Values,
    /// What the page the form came from was loaded with.
    shown: Values,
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
    let inherited = Inherited::of(&visit.snap.settings);
    let libraries = library::in_use(visit).await;
    let default_at = categories.iter().position(|c| c.name == DEFAULT);
    // The default category goes first, whether the file has it or not; the others follow by name.
    let mut cards = Vec::new();
    if default_at.is_none() {
        let own = Values {
            name: DEFAULT.into(),
            ..Values::blank()
        };
        let on_this = edited
            .as_ref()
            .filter(|e| e.target == Target::New && e.values.name == DEFAULT);
        let lands_in = output_dir(&visit.snap.dirs.complete, None)
            .display()
            .to_string();
        let mut card = card(visit, Target::New, DEFAULT, &own, on_this, true, lands_in);
        card.open = on_this.is_some();
        let none = Category {
            name: DEFAULT.into(),
            dir: std::path::PathBuf::new(),
            pp: None,
            priority: Priority::Default,
            script: None,
            newznab: Vec::new(),
        };
        card.facts = facts(&none, true, inherited);
        cards.push(card);
    }
    let mut named = Vec::new();
    for (index, category) in categories.iter().enumerate() {
        let own = Values::of(category);
        let on_this = edited.as_ref().filter(|e| e.target == Target::Index(index));
        let lands_in = output_dir(&visit.snap.dirs.complete, Some(category))
            .display()
            .to_string();
        let mut card = card(
            visit,
            Target::Index(index),
            &category.name,
            &own,
            on_this,
            false,
            lands_in,
        );
        card.can_delete &= !is_one_of(&libraries, &category.name);
        card.open = on_this.is_some();
        card.facts = facts(category, category.name == DEFAULT, inherited);
        named.push(card);
    }
    named.sort_by_cached_key(|card| card.was.to_lowercase());
    if let Some(at) = named.iter().position(|card| card.was == DEFAULT) {
        let first = named.remove(at);
        cards.insert(0, first);
    }
    cards.extend(named);
    let blank = Values::blank();
    let new_edit = edited
        .as_ref()
        .filter(|e| e.target == Target::New && e.values.name != DEFAULT);
    let mut new = card(
        visit,
        Target::New,
        "",
        &blank,
        new_edit,
        false,
        String::new(),
    );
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

fn is_one_of(names: &[String], name: &str) -> bool {
    names.iter().any(|one| one.eq_ignore_ascii_case(name))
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
        return plain(StatusCode::CONFLICT, CHANGED.into());
    }
    view(visit, chrome, StatusCode::CONFLICT, None).await
}

async fn save(
    visit: &Visit,
    chrome: &Chrome,
    target: Target,
    fields: &[(String, String)],
) -> Response<Body> {
    let mut values = Values::from_form(fields, "");
    let unchanged = Unchanged::of(fields);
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
    let shown = if fields.iter().any(|(name, _)| name.starts_with("was_")) {
        Values {
            name: values.name.clone(),
            ..Values::from_form(fields, "was_")
        }
    } else {
        now.map_or_else(
            || Values {
                name: values.name.clone(),
                ..Values::blank()
            },
            Values::of,
        )
    };
    let failed = |errors: Errors| {
        let edited = Edited {
            target,
            values: values.clone(),
            shown: shown.clone(),
            errors: errors.in_words(),
        };
        async {
            view(
                visit,
                chrome,
                StatusCode::UNPROCESSABLE_ENTITY,
                Some(edited),
            )
            .await
        }
    };
    match store(visit, target, &was, &values, &unchanged).await {
        Saved::Done => {
            let at = match target {
                Target::Index(i) => i,
                Target::New => categories.len(),
            };
            saved_at(visit, "/settings/categories", &format!("category-{at}"))
        }
        Saved::Stale => stale(visit, chrome).await,
        Saved::Failed(errors) => failed(errors).await,
    }
}

/// Checks `values` and writes those that are not `unchanged` to the category `target`, which was
/// named `was` on the page they come from.
async fn store(
    visit: &Visit,
    target: Target,
    was: &str,
    values: &Values,
    unchanged: &Unchanged,
) -> Saved {
    let categories = &visit.snap.settings.categories;
    let index = match target {
        Target::Index(i) => Some(i),
        Target::New => None,
    };
    let now = index.and_then(|i| categories.get(i));
    // Every mistake in one answer: the folder is looked at even when another field is wrong.
    let checked = check(values, now, visit.snap.settings.downloads.default_pp);
    let looked = match dir_of(values, now) {
        Ok(dir) if !unchanged.all(&["dir"]) => probe(visit, &dir).await,
        _ => Ok(()),
    };
    let change = match (checked, looked) {
        (Ok(change), Ok(())) => change,
        (checked, looked) => {
            let mut errors = checked.err().unwrap_or_default();
            if let Err(refusal) = looked {
                errors.field("dir", refusal);
            }
            return Saved::Failed(errors);
        }
    };
    let scope = format!(
        "[[category]] number {}",
        index.unwrap_or(categories.len()) + 1
    );
    let (was, unchanged) = (was.to_owned(), unchanged.clone());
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
                && let Some(there) = file
                    .settings()
                    .categories
                    .iter()
                    .find(|c| c.name.eq_ignore_ascii_case(&change.name))
            {
                return Ok(Err(Rejected::Message(format!(
                    "There is already a category named {}.",
                    there.name
                ))));
            }
            file.edit(|document| apply(document, index, &change, &unchanged))
                .map(|()| Ok(()))
        })
        .await;
    settle(answer, &scope, &KEYS)
}

/// Puts the category `name` in the folder `dir`, with the checks and the write that this page's own
/// form has. One the file has not yet is made, as Add category makes it.
pub(super) async fn set_folder(visit: &Visit, name: &str, dir: &str) -> Saved {
    let categories = &visit.snap.settings.categories;
    let at = categories
        .iter()
        .position(|category| category.name.eq_ignore_ascii_case(name));
    let (target, own) = match at {
        Some(at) => (Target::Index(at), Values::of(&categories[at])),
        None => (
            Target::New,
            Values {
                name: name.to_owned(),
                ..Values::blank()
            },
        ),
    };
    let values = Values {
        dir: dir.trim().to_owned(),
        ..own
    };
    // The fields this sends nothing of are as they were.
    let rest = ["was_pp", "was_priority", "was_newznab"].map(|was| (was.to_owned(), String::new()));
    store(visit, target, &values.name, &values, &Unchanged::of(&rest)).await
}

async fn delete(
    visit: &Visit,
    chrome: &Chrome,
    index: usize,
    fields: &[(String, String)],
) -> Response<Body> {
    let was = field(fields, "was").to_owned();
    // The page has no Delete for a library: this one was made before the first show or movie.
    if is_one_of(&library::in_use(visit).await, &was) {
        return stale(visit, chrome).await;
    }
    let deleted = was.clone();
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
        Saved::Done => done_at(
            visit,
            "/settings/categories",
            None,
            &Done::Deleted(if deleted == DEFAULT {
                "Default".to_owned()
            } else {
                deleted
            }),
        ),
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
                    shown: Values::of(category),
                    errors: errors.in_words(),
                }),
            )
            .await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delete_asks_with_the_apps_that_send_their_downloads_to_the_category() {
        let apps = fusenet_config::Settings::parse(
            "[[app]]\nname = \"Sonarr\"\nkind = \"sonarr\"\nurl = \"http://s:1\"\napi_key = \"k\"\nfusenet_url = \"http://f:1\"\ncategory = \"tv\"\n\
             [[app]]\nname = \"4k\"\nkind = \"sonarr\"\nurl = \"http://s:2\"\napi_key = \"k\"\nfusenet_url = \"http://f:1\"\ncategory = \"TV\"\n",
        )
        .unwrap()
        .apps;
        assert_eq!(
            delete_question("tv", &apps),
            "Delete the category tv? Sonarr and 4k send their downloads to tv; they would land in Default, where they do not look."
        );
        assert_eq!(
            delete_question("movies", &apps),
            "Delete the category movies? Jobs already in the queue keep its name."
        );
    }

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
        assert!(
            check(
                &values("shows/tv", "2", "high", "5000, 5040"),
                None,
                Pp::UnpackDelete
            )
            .is_ok()
        );
        assert!(
            check(
                &values("/media/books", "", "default", ""),
                None,
                Pp::UnpackDelete
            )
            .is_ok()
        );
        for dir in ["../x", "/", "/a/../b", "a//b", "a/./b", "a\\b"] {
            let errors =
                check(&values(dir, "", "default", ""), None, Pp::UnpackDelete).unwrap_err();
            assert!(errors.of("dir").is_some(), "{dir}");
        }
        assert!(
            check(&values("", "4", "default", ""), None, Pp::UnpackDelete)
                .unwrap_err()
                .of("pp")
                .is_some()
        );
        assert!(
            check(&values("", "", "urgent", ""), None, Pp::UnpackDelete)
                .unwrap_err()
                .of("priority")
                .is_some()
        );
        for text in ["50x0", "-5000", "5000.5"] {
            let errors =
                check(&values("", "", "default", text), None, Pp::UnpackDelete).unwrap_err();
            assert!(errors.of("newznab").is_some(), "{text}");
        }
        let mut new = values("", "", "default", "");
        new.name = String::new();
        assert!(
            check(&new, None, Pp::UnpackDelete)
                .unwrap_err()
                .of("name")
                .is_some()
        );
    }

    #[test]
    fn an_indexer_category_is_its_number_and_the_name_the_standard_list_gives_it() {
        assert_eq!(
            indexer_categories(&[5000, 5045, 100_005]),
            "5000 TV, 5045 TV/UHD, 100005"
        );
        assert_eq!(indexer_categories(&[]), "None");
    }

    #[test]
    fn a_level_and_a_priority_are_words_in_one_order_and_the_default_says_what_it_gives() {
        let named = pp_choices(Some(Pp::Repair));
        assert_eq!(named[0], (String::new(), "Default (Repair)".to_owned()));
        assert_eq!(named[4].1, "Repair, unpack, delete archives");
        assert_eq!(pp_choices(None).len(), 4, "the default has none to inherit");
        let order: Vec<String> = priorities(Some(Priority::High))
            .into_iter()
            .map(|(value, _)| value)
            .collect();
        assert_eq!(order, ["default", "force", "high", "normal", "low"]);
        assert_eq!(priorities(Some(Priority::Default))[0].1, "Default (Normal)");
        assert_eq!(priorities(None)[2], ("default".into(), "Normal".into()));
    }

    #[test]
    fn a_name_is_refused_in_words_and_the_default_keeps_no_level_it_already_has() {
        assert_eq!(bad_name("a/b"), Some("The name cannot contain / or \\."));
        assert_eq!(bad_name("a\\b"), bad_name("a/b"));
        assert_eq!(bad_name(".."), Some("The name cannot be . or .."));
        assert_eq!(
            bad_name(&"x".repeat(65)),
            Some("The name is longer than 64 characters.")
        );
        assert_eq!(bad_name("Movies HD"), None);
        let mut star = values("", "3", "default", "");
        star.name = "*".into();
        assert_eq!(check(&star, None, Pp::UnpackDelete).unwrap().pp, None);
        assert_eq!(
            check(&star, None, Pp::Repair).unwrap().pp,
            Some(Pp::UnpackDelete)
        );
    }

    #[test]
    fn a_folder_the_form_leaves_alone_is_kept_even_when_it_is_absolute() {
        let now = category("[[category]]\nname = \"tv\"\ndir = \"/mnt/tv\"\n");
        let change = check(
            &values("/mnt/tv", "", "default", ""),
            Some(&now),
            Pp::UnpackDelete,
        )
        .unwrap();
        assert_eq!(change.dir, Dir::Keep);
        let other = check(
            &values("/mnt/other", "", "default", ""),
            Some(&now),
            Pp::UnpackDelete,
        )
        .unwrap();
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
        let change = check(
            &values("shows", "2", "high", "5000"),
            Some(&now),
            Pp::UnpackDelete,
        )
        .unwrap();
        apply(&mut doc, Some(0), &change, &Unchanged::default());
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
        let change = check(
            &values("tv", "", "default", ""),
            Some(&now),
            Pp::UnpackDelete,
        )
        .unwrap();
        apply(&mut doc, Some(0), &change, &Unchanged::default());
        let text = doc.to_string();
        assert!(
            !text.contains("pp") && !text.contains("newznab") && !text.contains("priority"),
            "{text}"
        );
    }

    #[test]
    fn a_field_left_as_the_page_showed_it_keeps_what_the_file_has_now() {
        let text =
            "[[category]]\nname = \"tv\"\ndir = \"elsewhere\"\npp = 1\npriority = \"high\"\n";
        let mut doc: DocumentMut = text.parse().unwrap();
        let form: Vec<(String, String)> = [
            ("dir", "tv"),
            ("was_dir", "tv"),
            ("pp", ""),
            ("was_pp", ""),
            ("priority", "default"),
            ("was_priority", "default"),
            ("newznab", "5030"),
            ("was_newznab", ""),
        ]
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect();
        let change = check(
            &Values::from_form(&form, ""),
            Some(&category(text)),
            Pp::UnpackDelete,
        )
        .unwrap();
        apply(&mut doc, Some(0), &change, &Unchanged::of(&form));
        assert_eq!(doc.to_string(), format!("{text}newznab = [5030]\n"));
    }

    #[test]
    fn a_new_category_is_added_at_the_end_in_the_order_the_file_reads() {
        let mut doc: DocumentMut = "[[category]]\nname = \"tv\"\n".parse().unwrap();
        let mut new = values("", "3", "low", "2000");
        new.name = "Movies HD".into();
        let change = check(&new, None, Pp::UnpackDelete).unwrap();
        apply(&mut doc, None, &change, &Unchanged::default());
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
