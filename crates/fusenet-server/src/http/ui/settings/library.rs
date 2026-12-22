//! The category of a library and its folder, which Settings, Series and Settings, Movies each hold. The
//! folder is the category's own `dir`, with the checks and the write of Settings, Categories.

use fusenet_config::Category;

use super::categories;
use super::form::{Errors, Field, Saved};
use crate::add::choice::output_dir;
use crate::http::ui::Visit;

/// The category setting of a library, as its page reads it.
#[derive(Clone, Copy)]
pub struct Library<'a> {
    pub visit: &'a Visit,
    /// The prefix of the fields' ids: `series`.
    pub page: &'static str,
    /// The name the settings have now.
    pub set: &'a str,
}

/// The categories whose folders are a library now: that of the series while a show is watched, and that
/// of the movies while one is. Deleting one would leave its files with no place to go.
pub async fn in_use(visit: &Visit) -> Vec<String> {
    let settings = &visit.snap.settings;
    let mut names = Vec::new();
    // A store that cannot be read may hold some.
    if !visit
        .app
        .series()
        .list()
        .await
        .is_ok_and(|shows| shows.is_empty())
    {
        names.push(settings.series.category.clone());
    }
    if !visit
        .app
        .movies()
        .list()
        .await
        .is_ok_and(|movies| movies.is_empty())
    {
        names.push(settings.movies.category.clone());
    }
    names
}

/// The two fields of a library.
pub struct Fields {
    pub category: Field,
    pub folder: Field,
    /// Where the folder is, for one that is not a full path.
    pub lands_in: Option<String>,
}

impl<'a> Library<'a> {
    /// The category of the file named `name`, in any case.
    fn entry(self, name: &str) -> Option<&'a Category> {
        let mut categories = self.visit.snap.settings.categories.iter();
        categories.find(|category| {
            category.name != "*" && category.name.eq_ignore_ascii_case(name.trim())
        })
    }

    /// Whether the library can have the category `name`: one of the file, or the one that is set and
    /// that the first add makes.
    pub fn is_offered(self, name: &str) -> bool {
        self.entry(name).is_some() || self.set.eq_ignore_ascii_case(name.trim())
    }

    /// The name the file gives the category `name`, when that is another than the one that is set.
    pub fn change(self, name: &str) -> Option<String> {
        let entry = self.entry(name)?;
        (!self.set.eq_ignore_ascii_case(&entry.name)).then(|| entry.name.clone())
    }

    /// The categories of the file but the default one, and the one that is set first when the file
    /// has none of its name yet.
    fn category(self, chosen: &str) -> Field {
        let categories = self.visit.snap.settings.categories.iter();
        let mut names: Vec<&str> = categories
            .map(|category| category.name.as_str())
            .filter(|name| *name != "*")
            .collect();
        if self.entry(self.set).is_none() {
            names.insert(0, self.set);
        }
        let entry = self.entry(chosen);
        let chosen = entry.map_or(self.set, |category| category.name.as_str());
        let choices: Vec<(&str, &str)> = names.iter().map(|name| (*name, *name)).collect();
        Field::select(self.page, "category", "Category", chosen, &choices)
    }

    /// The folder of the category `name` as the file has it. One with none has the folder of its
    /// name.
    fn folder(self, name: &str) -> String {
        self.entry(name)
            .map(|category| category.dir.display().to_string())
            .filter(|dir| !dir.is_empty())
            .unwrap_or_else(|| name.trim().to_owned())
    }

    /// The fields with the category `chosen` and its folder, or with what a refused submit `typed`.
    pub fn fields(self, chosen: &str, typed: Option<&str>, errors: &Errors) -> Fields {
        let own = self.folder(chosen);
        let shown = typed.unwrap_or(&own);
        let mut folder = Field::text(self.page, "dir", "Folder", shown).with_error(errors);
        let lands_in = (typed.is_none() && !own.starts_with('/')).then(|| {
            let complete = &self.visit.snap.dirs.complete;
            let root = match self.entry(chosen) {
                Some(category) => output_dir(complete, Some(category)),
                None => complete.join(&own),
            };
            root.display().to_string()
        });
        folder.was = Some(own);
        Fields {
            category: self.category(chosen),
            folder,
            lands_in,
        }
    }

    /// Writes the folder that was `typed` to the category `name`, unless it is what the page `had`.
    pub async fn save_folder(self, name: &str, typed: &str, had: &str) -> Result<(), Errors> {
        if typed.trim() == had.trim() {
            return Ok(());
        }
        match categories::set_folder(self.visit, name.trim(), typed.trim()).await {
            Saved::Done => Ok(()),
            Saved::Stale => Err(Errors::one(categories::CHANGED)),
            Saved::Failed(errors) => Err(errors.in_words()),
        }
    }
}
