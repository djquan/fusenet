//! What an add asked for, resolved against the settings: the category, where its jobs go, and
//! the priority and post-processing level the job gets.

use std::path::{Path, PathBuf};

use fusenet_config::{Category, Settings};

use crate::domain::{CategoryName, Pp, Priority, ScriptName, is_no_script};

/// What a client's `addfile`, `addurl` or `addlocalfile` said, as far as the job is concerned.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Wanted {
    /// `nzbname`: the job's name.
    pub nzbname: Option<String>,
    /// `cat`: the category's name.
    pub cat: Option<String>,
    /// `priority`: SABnzbd's number, -100 for "whatever the category says".
    pub priority: Option<i64>,
    /// `pp`: 0 to 3.
    pub pp: Option<i64>,
    /// `password`.
    pub password: Option<String>,
    /// `script`: a script's name, `None`, or `Default` for whatever the category says.
    pub script: Option<String>,
}

/// The category, folder, priority and post-processing level an add ends with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chosen {
    /// The category's name as the settings spell it, or `*`.
    pub category: CategoryName,
    /// `complete_dir` below the category's `dir`: the folder the job's own folder goes in.
    pub output_dir: PathBuf,
    /// Never `Default` or `Paused`: those are not priorities.
    pub priority: Priority,
    /// `priority=-2`: the job is added paused.
    pub paused: bool,
    /// How far post-processing goes.
    pub pp: Pp,
    /// The script the job runs once its files are in place.
    pub script: Option<ScriptName>,
}

/// SABnzbd's number for "paused", which is a flag on the job.
const PAUSED: i64 = -2;

/// SABnzbd's number for "whatever the category says".
const DEFAULT_PRIORITY: i64 = -100;

/// The settings' category of this name, without regard to case, and the name it is stored under.
/// An unknown name is no category: it is `*`, as SABnzbd does (plan Q23).
pub fn category<'a>(
    settings: &'a Settings,
    name: Option<&str>,
) -> (CategoryName, Option<&'a Category>) {
    let default = || {
        let none = CategoryName::none();
        let entry = settings.categories.iter().find(|entry| entry.name == "*");
        (none, entry)
    };
    let Some(name) = name
        .map(str::trim)
        .filter(|name| !name.is_empty() && *name != "*")
    else {
        return default();
    };
    let wanted = name.to_lowercase();
    settings
        .categories
        .iter()
        .find(|entry| entry.name.to_lowercase() == wanted)
        .and_then(|entry| Some((CategoryName::new(&entry.name).ok()?, Some(entry))))
        .unwrap_or_else(default)
}

/// `complete_dir` with the category's `dir` below it. An empty `dir` is no subfolder, and an
/// absolute one, which only the file can say, is itself.
pub fn output_dir(complete_dir: &Path, category: Option<&Category>) -> PathBuf {
    match category {
        Some(entry) if !entry.dir.as_os_str().is_empty() => complete_dir.join(&entry.dir),
        _ => complete_dir.to_path_buf(),
    }
}

/// The folder a category's jobs go in, for a category the job already has.
pub fn output_dir_of(settings: &Settings, complete_dir: &Path, name: &CategoryName) -> PathBuf {
    let (_, entry) = category(settings, Some(name.as_str()));
    output_dir(complete_dir, entry)
}

/// The priority a category gives, which `Default` says nothing about.
fn category_priority(priority: fusenet_config::Priority) -> Option<Priority> {
    match priority {
        fusenet_config::Priority::Default => None,
        fusenet_config::Priority::Low => Some(Priority::Low),
        fusenet_config::Priority::Normal => Some(Priority::Normal),
        fusenet_config::Priority::High => Some(Priority::High),
        fusenet_config::Priority::Force => Some(Priority::Force),
    }
}

/// The category a release goes to when nobody picked one (HP13, "Grab default"): the first
/// `[[category]]` whose `newznab` list holds `number`, else the first whose list holds its
/// thousand (5040 to 5000). `None` is the default category `*`, which a list never names.
pub fn grab_category(settings: &Settings, number: Option<u32>) -> Option<&str> {
    let number = number?;
    let holding = |wanted: u32| {
        settings
            .categories
            .iter()
            .filter(|entry| entry.name != "*")
            .find(|entry| entry.newznab.contains(&wanted))
            .map(|entry| entry.name.as_str())
    };
    holding(number).or_else(|| holding(number - number % 1000))
}

/// Resolves `wanted`. `nzb_category` is the NZB's own `category`, which picks the category when
/// the client named none (HP13).
///
/// A number the client sent wins. Without one, a job takes its category's `pp` and `priority`,
/// then `*`'s, then `[downloads] default_pp` and Normal, as SABnzbd's `cat_to_opts` does. A
/// priority of -100 is "whatever the category says", and a `pp` that is not 0 to 3 is no `pp`.
pub fn choose(
    settings: &Settings,
    complete_dir: &Path,
    wanted: &Wanted,
    nzb_category: Option<&str>,
) -> Chosen {
    let named = wanted
        .cat
        .as_deref()
        .filter(|name| !name.trim().is_empty())
        .or(nzb_category);
    let (category, entry) = category(settings, named);
    let star = settings.categories.iter().find(|entry| entry.name == "*");
    let inherited = || {
        [entry, star]
            .into_iter()
            .flatten()
            .find_map(|entry| category_priority(entry.priority))
            .unwrap_or(Priority::Normal)
    };
    let (priority, paused) = match wanted.priority {
        Some(PAUSED) => (Priority::Normal, true),
        Some(DEFAULT_PRIORITY) | None => (inherited(), false),
        Some(number) => (
            Priority::from_number(number).unwrap_or(Priority::Normal),
            false,
        ),
    };
    let pp = wanted
        .pp
        .and_then(Pp::from_number)
        .or_else(|| {
            [entry, star]
                .into_iter()
                .flatten()
                .find_map(|entry| entry.pp)
                .and_then(|pp| Pp::from_number(i64::from(pp.number())))
        })
        .or_else(|| Pp::from_number(i64::from(settings.downloads.default_pp.number())))
        .unwrap_or(Pp::UnpackDelete);
    let script = match wanted.script.as_deref().map(str::trim) {
        Some(asked) if !asked.is_empty() && !asked.eq_ignore_ascii_case("default") => {
            ScriptName::new(asked)
        }
        _ => category_script(entry, star),
    };
    Chosen {
        category,
        output_dir: output_dir(complete_dir, entry),
        priority,
        paused,
        pp,
        script,
    }
}

/// The script a category gives, as SABnzbd's `cat_to_opts` reads it: the category's own, or `*`'s
/// when the category says none or `Default`. `None` is no script.
pub fn category_script(entry: Option<&Category>, star: Option<&Category>) -> Option<ScriptName> {
    fn said(entry: Option<&Category>) -> Option<&str> {
        entry
            .and_then(|entry| entry.script.as_deref())
            .filter(|name| !name.eq_ignore_ascii_case("default"))
    }
    let name = said(entry).or_else(|| said(star))?;
    if is_no_script(name) {
        None
    } else {
        ScriptName::new(name)
    }
}
