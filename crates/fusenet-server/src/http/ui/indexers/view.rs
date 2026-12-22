//! The Indexers page and its pieces as markup: askama templates over what `mod.rs` made of the
//! settings and the client's memory. Every value is printed by askama, which escapes it: an
//! indexer's name and the error it sent come from outside, and a key is never in a template.

use askama::Template;

use crate::http::ui::Chrome;
use crate::http::ui::settings::Frame;
use crate::indexers::Stat;

/// What a test of an indexer found.
#[derive(Debug, Clone)]
pub struct Tested {
    pub ok: bool,
    pub text: String,
}

/// A value of the edit form that was refused, and why.
#[derive(Debug, Clone)]
pub struct Problem {
    /// The form's name for the field: `priority`, `url`.
    pub field: &'static str,
    pub text: String,
}

/// The answer to a trial of what a form holds, shown in the form's result region.
#[derive(Debug, Clone)]
pub struct Trial {
    pub ok: bool,
    pub text: String,
    /// Whether the form may be sent as it is despite a failed test: it gets an Add anyway button.
    pub anyway: bool,
}

/// What the edit form of an indexer holds: its settings, or what was typed in a form that was
/// refused. The row's heading says what is saved either way.
#[derive(Debug, Clone)]
pub struct Form {
    pub name: String,
    pub url: String,
    pub api_path: String,
    pub priority: String,
    pub query_limit: String,
    pub grab_limit: String,
    pub hourly: bool,
    pub allow_private: bool,
    /// What the key field holds: the mask when there is a key to keep, else nothing.
    pub key: String,
}

/// One indexer of the list.
#[derive(Debug, Clone)]
pub struct Row {
    pub id: u16,
    pub name: String,
    pub url: String,
    /// `Working`, `Not tested yet`, `Held for 5 minutes`, `Key refused` or `Off`.
    pub status: String,
    /// Which colour the chip burns in.
    pub look: &'static str,
    /// What went wrong at the last request that did.
    pub error: String,
    /// What was asked of it in the window of its limits: its searches, then its grabs.
    pub stats: [Stat; 2],
    pub enabled: bool,
    pub priority: String,
    pub form: Form,
    /// Where the key is, when it is not in the settings file: the field cannot be typed in.
    pub key_note: String,
    /// What the last test of it found, on the answer to the button that ran it.
    pub tested: Option<Tested>,
    /// Whether the page tests it by itself: it is on, has never been asked and is not held.
    pub auto_test: bool,
    /// Whether the edit form is open: the answer to a form that was refused.
    pub open: bool,
    /// The value of the form that was refused.
    pub problem: Option<Problem>,
    /// Whether it was just added: the page scrolls to it.
    pub fresh: bool,
    /// What is wrong now, which a link to the row goes to: a field of its form, or the button that
    /// turns it on. Empty for nothing.
    pub mend: String,
}

impl Row {
    /// Whether the form's field `name` was refused.
    pub fn is_bad(&self, name: &str) -> bool {
        self.problem
            .as_ref()
            .is_some_and(|problem| problem.field == name)
    }

    /// The sentence for the field `name`, when it was refused.
    pub fn why(&self, name: &str) -> &str {
        self.problem
            .as_ref()
            .filter(|problem| problem.field == name)
            .map_or("", |problem| problem.text.as_str())
    }
}

/// The list, and what the add forms offer.
#[derive(Debug, Clone, Default)]
pub struct Panel {
    pub rows: Vec<Row>,
    /// The names of the presets.
    pub presets: Vec<&'static str>,
}

#[derive(Template)]
#[template(path = "indexers.html")]
pub struct Page<'a> {
    pub chrome: &'a Chrome,
    /// The Settings tabs and notices above the list.
    pub frame: &'a Frame,
    pub panel: &'a Panel,
}

#[derive(Template)]
#[template(path = "indexers_panel.html")]
struct PanelPiece<'a> {
    base: &'a str,
    csrf: &'a str,
    panel: &'a Panel,
}

#[derive(Template)]
#[template(path = "indexers_trial.html")]
struct TrialPiece<'a> {
    base: &'a str,
    trial: &'a Trial,
}

/// What a trial found, to go in the result region of the form that asked for it.
pub fn trial(base: &str, trial: &Trial) -> String {
    crate::http::pages::render(&TrialPiece { base, trial })
        .trim()
        .to_owned()
}

#[derive(Template)]
#[template(path = "indexers_row.html")]
struct RowPiece<'a> {
    base: &'a str,
    csrf: &'a str,
    row: &'a Row,
}

/// The panel alone, to replace the page's after a change of the list. An answer has no token of
/// its own to put in a form: the request's header carries it when a form is posted by htmx.
pub fn panel(base: &str, panel: &Panel) -> String {
    crate::http::pages::render(&PanelPiece {
        base,
        csrf: "",
        panel,
    })
    .trim()
    .to_owned()
}

/// One indexer, to replace its row.
pub fn row(base: &str, row: &Row) -> String {
    crate::http::pages::render(&RowPiece {
        base,
        csrf: "",
        row,
    })
    .trim()
    .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOSTILE: &str = "<img src=x onerror=\"window.x=1\">\"'&";

    fn row() -> Row {
        Row {
            mend: String::new(),
            id: 3,
            name: HOSTILE.to_owned(),
            url: "http://indexer.example".to_owned(),
            status: "Working".to_owned(),
            look: "done",
            error: HOSTILE.to_owned(),
            stats: [
                Stat {
                    label: "Searches, last 24 h".to_owned(),
                    value: "0".to_owned(),
                    warn: String::new(),
                },
                Stat {
                    label: "Grabs, last 24 h".to_owned(),
                    value: "2 of 2".to_owned(),
                    warn: "resets in 5 minutes".to_owned(),
                },
            ],
            enabled: true,
            priority: "25".to_owned(),
            form: Form {
                name: HOSTILE.to_owned(),
                url: "http://indexer.example".to_owned(),
                api_path: "/api".to_owned(),
                priority: "25".to_owned(),
                query_limit: String::new(),
                grab_limit: String::new(),
                hourly: false,
                allow_private: false,
                key: fusenet_config::MASK.to_owned(),
            },
            key_note: String::new(),
            tested: Some(Tested {
                ok: false,
                text: HOSTILE.to_owned(),
            }),
            auto_test: false,
            open: false,
            problem: None,
            fresh: false,
        }
    }

    #[test]
    fn a_row_prints_its_values_as_text_and_its_key_as_the_mask() {
        let html = super::row("/fusenet", &row());
        assert!(!html.contains("<img"), "{html}");
        assert!(
            html.contains("&#60;img src=x onerror=&#34;window.x=1&#34;&#62;"),
            "{html}"
        );
        assert!(html.contains("value=\"**********\""), "{html}");
        assert!(
            html.contains("hx-post=\"/fusenet/settings/indexers/3/save\""),
            "{html}"
        );
        assert!(html.contains("Allow private address") && html.contains("your own network"));
        assert!(html.contains("class=\"item-result alert\""), "{html}");
        assert!(
            !html.contains("hx-trigger=\"load\""),
            "an indexer that has been tested is not tested again"
        );
    }

    #[test]
    fn a_key_that_lives_elsewhere_has_a_field_that_cannot_be_typed_in_and_says_where() {
        let mut elsewhere = row();
        elsewhere.form.key = String::new();
        elsewhere.key_note = "Read from the environment variable KEY.".to_owned();
        let html = super::row("", &elsewhere);
        assert!(
            html.contains("name=\"api_key\" value=\"\" disabled"),
            "{html}"
        );
        assert!(html.contains("Read from the environment variable KEY."));
        assert!(!html.contains("**********"));
    }

    #[test]
    fn an_indexer_that_was_never_asked_tests_itself_when_the_page_loads_it() {
        let mut fresh = row();
        fresh.auto_test = true;
        fresh.tested = None;
        let html = super::row("", &fresh);
        assert!(
            html.contains("hx-post=\"/settings/indexers/3/test\" hx-trigger=\"load\" hx-vals"),
            "{html}"
        );
    }

    #[test]
    fn the_list_offers_the_presets_and_an_empty_list_says_nothing() {
        let panel = Panel {
            rows: Vec::new(),
            presets: vec!["NZBgeek", "Tabula Rasa"],
        };
        let html = super::panel("", &panel);
        assert!(
            html.contains("<option value=\"Tabula Rasa\">Tabula Rasa</option>"),
            "{html}"
        );
        assert!(!html.contains("No indexer yet"), "{html}");
        assert!(!html.contains("<img"), "{html}");
        assert!(html.contains("id=\"add-url\"") && html.contains("id=\"add-preset\""));
    }
}
