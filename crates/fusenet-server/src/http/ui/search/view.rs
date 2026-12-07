//! The Search page and the state of a release's row as markup: askama templates over what
//! `mod.rs` made of a search. Every value is printed by askama, which escapes it: a release's
//! title, its indexer's name and an indexer's error come from outside.

use askama::Template;

use crate::http::ui::Chrome;

/// What a row says of the job that has its release, and what it offers.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Mark {
    /// The job's state in a word, or empty when no job has the release.
    pub label: String,
    /// How far a download has come, when one is running.
    pub percent: String,
    /// Which colour the chip burns in.
    pub look: &'static str,
    /// Whether the row asks again until the job is done.
    pub poll: bool,
    /// Whether the row has a Grab button: no job has the release, or the one that did failed.
    pub offer: bool,
}

impl Mark {
    /// No job has it.
    pub fn none() -> Self {
        Self {
            offer: true,
            look: "wait",
            ..Self::default()
        }
    }

    /// A job that is not finished, in `label` (`Queued`, `Downloading`, `Verifying`...).
    pub fn open(label: &str, look: &'static str, percent: String) -> Self {
        Self {
            label: label.to_owned(),
            percent,
            look,
            poll: true,
            offer: false,
        }
    }

    pub fn completed() -> Self {
        Self {
            label: "Completed".to_owned(),
            look: "done",
            ..Self::default()
        }
    }

    pub fn failed() -> Self {
        Self {
            label: "Failed".to_owned(),
            look: "bad",
            offer: true,
            ..Self::default()
        }
    }
}

/// One release of the results.
#[derive(Debug, Clone)]
pub struct ResultRow {
    /// The `release` row, which the Grab button names.
    pub id: i64,
    pub title: String,
    pub indexer: String,
    pub size: String,
    pub age: String,
    pub category: String,
    /// The category a grab would put the job in.
    pub lands: String,
    /// The release's page, when its indexer gave an http or https one.
    pub info: Option<String>,
    pub mark: Mark,
}

/// A choice of a `<select>`.
#[derive(Debug, Clone)]
pub struct Choice {
    pub value: String,
    pub label: String,
    pub selected: bool,
}

/// What a note above the results says of one indexer.
#[derive(Debug, Clone)]
pub struct Note {
    pub indexer: u16,
    pub text: String,
}

/// A search that was made.
#[derive(Debug, Clone, Default)]
pub struct Found {
    pub rows: Vec<ResultRow>,
    pub notes: Vec<Note>,
    /// `10 releases`, or `1 to 50 of 60 releases`.
    pub count: String,
    /// Why there is nothing to list, when there is not.
    pub empty: String,
    /// The query strings of the neighbouring pages, when there are any.
    pub prev: Option<String>,
    pub next: Option<String>,
}

/// What the page shows below its form.
#[derive(Debug, Clone, Default)]
pub enum Outcome {
    /// No search yet.
    #[default]
    Blank,
    /// A search that cannot be made.
    Problem(String),
    /// A search that was.
    Found(Found),
}

/// What the form holds.
#[derive(Debug, Clone, Default)]
pub struct FormView {
    pub text: String,
    pub season: String,
    pub episode: String,
    pub kinds: Vec<Choice>,
    pub categories: Vec<Choice>,
    pub indexers: Vec<Choice>,
}

#[derive(Template)]
#[template(path = "search.html")]
pub struct Page<'a> {
    pub chrome: &'a Chrome,
    pub form: &'a FormView,
    /// The choices of the category a grab goes in: the release's own, then each category.
    pub grab_into: &'a [Choice],
    pub outcome: &'a Outcome,
}

#[derive(Template)]
#[template(path = "search_state.html")]
struct State<'a> {
    base: &'a str,
    id: i64,
    mark: &'a Mark,
}

/// The state cell of the row of release `id`, with no whitespace around it, to swap in as it is.
pub fn state(base: &str, id: i64, mark: &Mark) -> String {
    crate::http::pages::render(&State { base, id, mark })
        .trim()
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOSTILE: &str = "<img src=x onerror=\"window.x=1\">\"'&";

    fn chrome() -> Chrome {
        Chrome {
            base: "/fusenet".to_owned(),
            css: "/static/app.css".to_owned(),
            icon: "/static/icon.svg".to_owned(),
            htmx: "/static/htmx.js".to_owned(),
            htmx_sse: "/static/sse.js".to_owned(),
            script: "/static/app.js".to_owned(),
            csrf: "t".repeat(64),
            session: true,
            nav: Vec::new(),
        }
    }

    fn row(title: &str, mark: Mark) -> ResultRow {
        ResultRow {
            id: 7,
            title: title.to_owned(),
            indexer: title.to_owned(),
            size: "1.4 GB".to_owned(),
            age: "3d".to_owned(),
            category: title.to_owned(),
            lands: title.to_owned(),
            info: Some("https://indexer.example/details/7?a=1&b=2".to_owned()),
            mark,
        }
    }

    fn page(rows: Vec<ResultRow>) -> String {
        let outcome = Outcome::Found(Found {
            rows,
            notes: vec![Note {
                indexer: 2,
                text: HOSTILE.to_owned(),
            }],
            count: "1 release".to_owned(),
            ..Found::default()
        });
        let form = FormView {
            text: HOSTILE.to_owned(),
            season: HOSTILE.to_owned(),
            episode: HOSTILE.to_owned(),
            kinds: vec![Choice {
                value: HOSTILE.to_owned(),
                label: HOSTILE.to_owned(),
                selected: true,
            }],
            categories: Vec::new(),
            indexers: Vec::new(),
        };
        crate::http::pages::render(&Page {
            chrome: &chrome(),
            form: &form,
            grab_into: &[],
            outcome: &outcome,
        })
    }

    #[test]
    fn a_release_nobody_has_offers_a_grab_that_posts_under_the_base_and_never_asks_again() {
        let cell = state("/fusenet", 7, &Mark::none());
        assert!(cell.contains("data-grab"), "{cell}");
        assert!(
            cell.contains("hx-post=\"/fusenet/search/grab/7\""),
            "{cell}"
        );
        assert!(cell.contains("hx-include=\"#grab-into\""), "{cell}");
        assert!(!cell.contains("hx-trigger"), "{cell}");
        assert!(
            cell.starts_with("<div class=\"result-state\" id=\"state-7\">"),
            "{cell}"
        );
    }

    #[test]
    fn a_job_that_runs_is_a_chip_that_asks_again_and_one_that_is_done_is_not() {
        let open = state("", 7, &Mark::open("Downloading", "run", "43.2%".to_owned()));
        assert!(
            open.contains(">Downloading</span>") && open.contains("43.2%"),
            "{open}"
        );
        assert!(
            open.contains("hx-get=\"/search/state/7\" hx-trigger=\"every 2s\""),
            "{open}"
        );
        assert!(!open.contains("data-grab"), "{open}");
        let done = state("", 7, &Mark::completed());
        assert!(done.contains(">Completed</span>"), "{done}");
        assert!(
            !done.contains("hx-trigger") && !done.contains("data-grab"),
            "{done}"
        );
        let failed = state("", 7, &Mark::failed());
        assert!(
            failed.contains(">Failed</span>") && failed.contains("Grab again"),
            "{failed}"
        );
        assert!(!failed.contains("hx-trigger"), "{failed}");
    }

    #[test]
    fn nothing_an_indexer_sent_is_markup_on_the_page() {
        let html = page(vec![row(HOSTILE, Mark::none())]);
        assert!(!html.contains("<img"), "{html}");
        assert!(!html.contains("onerror=\"window"), "{html}");
        assert!(
            html.contains("&#60;img src=x onerror=&#34;window.x=1&#34;&#62;"),
            "{html}"
        );
        assert!(
            html.contains("href=\"https://indexer.example/details/7?a=1&#38;b=2\""),
            "{html}"
        );
        assert_eq!(
            html.matches("<script").count(),
            3,
            "the page's own three scripts, with a src each"
        );
        assert!(!html.contains(" style=\""));
    }
}
