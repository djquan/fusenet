//! The Search page and the state of a release's row as markup: askama templates over what
//! `mod.rs` made of a search. Every value is printed by askama, which escapes it: a release's
//! title, its indexers' names and an indexer's error come from outside.

use askama::Template;

use super::sources::{Sources, Whose};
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
    /// Whether a finished job offers a quiet Grab again, to fetch the release a second time.
    pub again: bool,
    /// Where the job's NZB came from (`from Fake 2`), for a release with several sources, or
    /// empty.
    pub via: String,
    /// Why a grab of the release was refused, for a row whose Grab did not take.
    pub refused: Option<Refusal>,
    /// Why no grab is offered though no job has the release: every source's grab limit is used
    /// up (`Fake 1: grab limit reached`). Empty when a grab may be made.
    pub blocked: String,
    /// Where the job is, in a person's words (`movies-4k`, `Default`), or empty when not known.
    pub category: String,
    /// The job, for the chip's link.
    pub job: String,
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
            again: false,
            via: String::new(),
            refused: None,
            blocked: String::new(),
            category: String::new(),
            job: String::new(),
        }
    }

    /// The same, in the category `name` (as the settings call it), and the job `id`.
    pub fn job(mut self, id: &str, category: &str) -> Self {
        self.job = id.to_owned();
        self.category = crate::http::ui::fmt::category_label(category).to_owned();
        self
    }

    /// No job, because the grab was refused: `head`, and a line for each source when several
    /// were tried.
    pub fn refused(head: String, lines: Vec<String>) -> Self {
        Self {
            refused: Some(Refusal { head, lines }),
            ..Self::none()
        }
    }

    /// No grab, because every source named has used up its grab limit.
    pub fn blocked(mut self, names: &str) -> Self {
        self.offer = false;
        self.blocked = format!("{names}: grab limit reached");
        self
    }

    /// The same, said to have come from the indexer `name`.
    pub fn via(mut self, name: &str) -> Self {
        self.via = format!("from {name}");
        self
    }

    pub fn completed() -> Self {
        Self {
            label: "Completed".to_owned(),
            look: "done",
            again: true,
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

/// Why a grab was refused, in the words of the row.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Refusal {
    /// `Not grabbed: Fake 3 has removed this release.`
    pub head: String,
    /// One for each source that was tried, when there was more than one.
    pub lines: Vec<String>,
}

/// One copy of a release, in the disclosure of its row.
#[derive(Debug, Clone)]
pub struct CopyRow {
    /// The `release` row, which the copy's own Grab names.
    pub id: i64,
    pub indexer: String,
    pub age: String,
    pub size: String,
    /// How often the indexer says it was downloaded, or empty.
    pub grabs: String,
}

/// One release of the results: the best copy of it, and the others when it has several.
#[derive(Debug, Clone)]
pub struct ResultRow {
    pub comparison: String,
    /// The release on this page that won the same movie or episode.
    pub winner: Option<i64>,
    pub reasons: Vec<String>,
    /// The best copy's `release` row, which the Grab button names.
    pub id: i64,
    /// The query of the row's links, which names the other copies and what is watched
    /// ([`Sources::query`](super::sources::Sources::query)).
    pub query: String,
    pub title: String,
    pub indexer: String,
    pub size: String,
    pub age: String,
    /// How often it was downloaded: the sum of what each indexer that lists it reports, or empty
    /// when none says.
    pub grabs: String,
    pub category: String,
    /// The category a grab would put the job in, or the one the job that has it is in.
    pub lands: String,
    /// The page of the watched movie or show it is a release of, below the site's own base: a grab
    /// files it as that.
    pub of: Option<String>,
    /// The release's page, when its indexer gave an http or https one.
    pub info: Option<String>,
    /// Whether it is a movie filmed in a cinema or leaked another way, which no watcher takes.
    pub cam: bool,
    pub mark: Mark,
    /// `3 sources` for a release that several indexers list, or empty.
    pub sources: String,
    /// The indexers that list it, in the order a grab tries them: `Fake 2, Fake 3, Fake 1`.
    pub source_names: String,
    /// Every copy, the best first, for a release with several sources, else empty.
    pub copies: Vec<CopyRow>,
}

impl ResultRow {
    /// The title, with a break after each dot, underscore and dash: a scene name has no space for
    /// a line to break at.
    pub fn title_breaks(&self) -> crate::http::ui::fmt::NameBreaks<'_> {
        crate::http::ui::fmt::name_breaks(&self.title)
    }
}

/// A choice of a `<select>`.
#[derive(Debug, Clone)]
pub struct Choice {
    pub value: String,
    pub name: String,
    pub state: Option<&'static str>,
    pub selected: bool,
}

/// One entry of the category list.
#[derive(Debug, Clone)]
pub struct CategoryOption {
    /// The Newznab number, or the name of one of the settings' categories for an old link.
    pub value: String,
    pub label: String,
    pub selected: bool,
    /// Whether picking it makes the search a TV search, which has a season and an episode.
    pub tv: bool,
}

/// The categories of one kind of release, under its name.
#[derive(Debug, Clone)]
pub struct CategoryGroup {
    pub label: &'static str,
    pub options: Vec<CategoryOption>,
}

/// A category a grab can go into, in the menu of a row.
#[derive(Debug, Clone)]
pub struct Into {
    /// What the menu says: `movies`, `Default`.
    pub label: String,
    /// The `category` of the request, as the query string writes it: `category=movies`.
    pub query: String,
}

/// A sentence that has a link to the Indexers page in it.
#[derive(Debug, Clone, Default)]
pub struct Sentence {
    pub before: String,
    /// The words of the link, or none when the sentence has no link.
    pub link: String,
    pub after: String,
}

impl Sentence {
    pub fn plain(text: String) -> Self {
        Self {
            before: text,
            ..Self::default()
        }
    }

    pub fn linked(before: &str, link: &str, after: &str) -> Self {
        Self {
            before: before.to_owned(),
            link: link.to_owned(),
            after: after.to_owned(),
        }
    }
}

/// What a note above the results says of one indexer, and where to go to mend it.
#[derive(Debug, Clone)]
pub struct Note {
    pub indexer: u16,
    pub text: String,
    /// The words of the link to the indexer's row (`Fix the key`, `Open Indexers`), or none when
    /// nothing on that page mends it.
    pub fix: Option<&'static str>,
}

/// The indexers that could not be searched, as one alert.
#[derive(Debug, Clone)]
pub struct Failed {
    /// `2 of 5 indexers could not be searched:`
    pub head: String,
    pub notes: Vec<Note>,
}

/// A header of the results table.
#[derive(Debug, Clone)]
pub struct Head {
    /// The column: its `sort` value when it can be sorted, else what it holds.
    pub key: &'static str,
    pub label: &'static str,
    /// The query string of the search in the order a click on the header asks for, or none for a
    /// column that cannot be sorted.
    pub link: Option<String>,
    /// `ascending` or `descending` for the column in use, else empty.
    pub aria: &'static str,
}

/// A search that was made.
#[derive(Debug, Clone, Default)]
pub struct Found {
    pub comparison: Option<String>,
    /// The words of the Find box, which every title listed has.
    pub find: String,
    /// What the Find box sends with its words: the search, in its order, from its first page.
    pub keep: Vec<(&'static str, String)>,
    pub heads: Vec<Head>,
    /// What a sort left out, when it did not cover the whole search, else empty.
    pub sort_note: String,
    pub rows: Vec<ResultRow>,
    pub failed: Option<Failed>,
    /// `10 releases`, or `1 to 50 of 60 releases`.
    pub count: String,
    /// Why there is nothing to list, when there is not.
    pub empty: Sentence,
    /// The query strings of the neighbouring pages, when there are any.
    pub prev: Option<String>,
    pub next: Option<String>,
    /// `Previous 50` and `Next 10`: how many releases the link goes to.
    pub prev_label: String,
    pub next_label: String,
}

impl Found {
    /// Whether there is a page before this one or after it.
    pub fn paged(&self) -> bool {
        self.prev.is_some() || self.next.is_some()
    }
}

/// What the page shows below its form.
#[derive(Debug, Clone, Default)]
pub enum Outcome {
    /// No search yet.
    #[default]
    Blank,
    /// A search that cannot be made.
    Problem(String),
    /// A search the results region asks for once the page is shown.
    Pending(Pending),
    /// A search that was.
    Found(Box<Found>),
}

/// A search that the page loads after itself.
#[derive(Debug, Clone)]
pub struct Pending {
    /// The query string of the search, which the results region asks for.
    pub query: String,
    /// `Searching 3 indexers…`
    pub text: String,
}

/// What the form holds.
#[derive(Debug, Clone, Default)]
pub struct FormView {
    pub text: String,
    /// The table's order, for the form to carry to the next search: empty for the default.
    pub sort: String,
    pub order: String,
    pub season: String,
    pub episode: String,
    /// The categories, in groups, and the one an old link named, which is in no group.
    pub groups: Vec<CategoryGroup>,
    pub named: Option<CategoryOption>,
    /// Whether no category is picked: Anything.
    pub anything: bool,
    pub indexers: Vec<Choice>,
    /// Whether the cursor starts in the box: there is no search yet.
    pub autofocus: bool,
    /// How many indexers a search asks, for the line it shows while it waits.
    pub asks: usize,
    /// Why the form cannot be used: no indexer is turned on.
    pub closed: Option<Sentence>,
    /// What is set besides the text, for the summary of the filters on a phone: `TV · S1E3 · tv`.
    pub set: String,
    /// What was read from the text: `Read S01E02 from the text: searching TV, ...`.
    pub read: Option<String>,
}

#[derive(Template)]
#[template(path = "search.html")]
pub struct Page<'a> {
    pub titles: Option<&'a super::titles::Titles>,
    pub compare: Option<Whose>,
    pub chrome: &'a Chrome,
    pub form: &'a FormView,
    /// Where a row's grab-into menu offers to put a job.
    pub into: &'a [Into],
    pub outcome: &'a Outcome,
}

#[derive(Template)]
#[template(path = "search_state.html")]
struct State<'a> {
    base: &'a str,
    id: i64,
    title: &'a str,
    query: &'a str,
    of: Option<String>,
    mark: &'a Mark,
    into: &'a [Into],
}

/// The state cell of the row of release `id`, whose links name `sources`, with no whitespace around
/// it, to swap in as it is.
pub fn state(
    base: &str,
    id: i64,
    title: &str,
    sources: &Sources,
    mark: &Mark,
    into: &[Into],
) -> String {
    crate::http::pages::render(&State {
        base,
        id,
        title,
        query: &sources.query(),
        of: sources.whose.map(Whose::path),
        mark,
        into,
    })
    .trim()
    .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOSTILE: &str = "<img src=x onerror=\"window.x=1\">\"'&";

    fn alone() -> Sources {
        Sources {
            best: 7,
            others: Vec::new(),
            whose: None,
        }
    }

    fn several() -> Sources {
        Sources {
            others: vec![15, 19],
            ..alone()
        }
    }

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
            comparison: String::new(),
            reasons: Vec::new(),
            winner: None,
            id: 7,
            query: String::new(),
            title: title.to_owned(),
            indexer: title.to_owned(),
            size: "1.4 GB".to_owned(),
            age: "3d".to_owned(),
            grabs: "12".to_owned(),
            category: title.to_owned(),
            lands: title.to_owned(),
            of: None,
            cam: false,
            info: Some("https://indexer.example/details/7?a=1&b=2".to_owned()),
            mark,
            sources: String::new(),
            source_names: String::new(),
            copies: Vec::new(),
        }
    }

    fn page(rows: Vec<ResultRow>) -> String {
        let outcome = Outcome::Found(Box::new(Found {
            rows,
            failed: Some(Failed {
                head: HOSTILE.to_owned(),
                notes: vec![Note {
                    indexer: 2,
                    text: HOSTILE.to_owned(),
                    fix: Some("Open Indexers"),
                }],
            }),
            count: "1 release".to_owned(),
            ..Found::default()
        }));
        let form = FormView {
            text: HOSTILE.to_owned(),
            sort: String::new(),
            order: String::new(),
            season: HOSTILE.to_owned(),
            episode: HOSTILE.to_owned(),
            groups: vec![CategoryGroup {
                label: "TV",
                options: vec![CategoryOption {
                    value: HOSTILE.to_owned(),
                    label: HOSTILE.to_owned(),
                    selected: true,
                    tv: true,
                }],
            }],
            named: None,
            anything: false,
            indexers: Vec::new(),
            autofocus: false,
            asks: 2,
            closed: None,
            set: String::new(),
            read: None,
        };
        crate::http::pages::render(&Page {
            chrome: &chrome(),
            compare: None,
            titles: None,
            form: &form,
            into: &[],
            outcome: &outcome,
        })
    }

    #[test]
    fn a_release_nobody_has_offers_a_grab_that_posts_under_the_base_and_never_asks_again() {
        let cell = state("/fusenet", 7, "A.Title", &alone(), &Mark::none(), &[]);
        assert!(cell.contains("data-grab"), "{cell}");
        assert!(
            cell.contains("hx-post=\"/fusenet/search/grab/7\""),
            "{cell}"
        );
        assert!(!cell.contains("hx-trigger"), "{cell}");
        assert!(
            cell.starts_with("<div class=\"result-state\" id=\"state-7\">"),
            "{cell}"
        );
    }

    #[test]
    fn a_job_that_runs_is_a_chip_that_asks_again_and_one_that_is_done_is_not() {
        let open = state(
            "",
            7,
            "A.Title",
            &alone(),
            &Mark::open("Downloading", "run", "43.2%".to_owned()),
            &[],
        );
        assert!(
            open.contains(">Downloading</span>") && open.contains("43.2%"),
            "{open}"
        );
        assert!(
            open.contains("hx-get=\"/search/state/7\" hx-trigger=\"every 2s\""),
            "{open}"
        );
        assert!(!open.contains("data-grab"), "{open}");
        let done = state("", 7, "A.Title", &alone(), &Mark::completed(), &[]);
        assert!(done.contains(">Completed</span>"), "{done}");
        assert!(
            !done.contains("hx-trigger") && !done.contains("data-grab"),
            "{done}"
        );
        let failed = state("", 7, "A.Title", &alone(), &Mark::failed(), &[]);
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

    fn copy(id: i64, name: &str) -> CopyRow {
        CopyRow {
            id,
            indexer: name.to_owned(),
            age: "3h".to_owned(),
            size: "600.0 MB".to_owned(),
            grabs: "12".to_owned(),
        }
    }

    fn with_sources(mark: Mark) -> ResultRow {
        let mut row = row("A.Title", mark);
        row.query = "others=15,19".to_owned();
        row.sources = "3 sources".to_owned();
        row.source_names = format!("Fake 2, {HOSTILE}, Fake 1");
        row.copies = vec![copy(7, "Fake 2"), copy(15, HOSTILE), copy(19, "Fake 1")];
        row
    }

    #[test]
    fn a_release_with_several_sources_has_a_badge_and_a_table_with_a_grab_for_each_copy() {
        let html = page(vec![with_sources(Mark::none())]);
        assert!(
            html.contains("<details class=\"result-sources\">"),
            "{html}"
        );
        assert!(
            html.contains("data-f=\"sources\">3 sources</span>"),
            "the badge counts: {html}"
        );
        assert_eq!(html.matches("<tr class=\"copy\"").count(), 3, "{html}");
        for (copy, id) in [(7, 7), (15, 15), (19, 19)] {
            assert!(
                html.contains(&format!(
                    "hx-post=\"/fusenet/search/grab/7?others=15,19&#38;only={id}\""
                )),
                "copy {copy} posts for the row and names itself: {html}"
            );
        }
        assert!(
            html.contains("hx-target=\"#state-7\""),
            "a copy's answer is the row's state: {html}"
        );
        assert!(
            html.contains("hx-post=\"/fusenet/search/grab/7?others=15,19\""),
            "and the row's own Grab names the others in order: {html}"
        );
        assert_eq!(html.matches("class=\"result-sources\"").count(), 1);
        let alone = page(vec![row("A.Title", Mark::none())]);
        assert!(
            !alone.contains("result-sources") && !alone.contains("class=\"copy\""),
            "a release that has one source has no disclosure: {alone}"
        );
    }

    #[test]
    fn a_release_that_has_a_job_lists_its_copies_with_no_grab() {
        for mark in [
            Mark::open("Queued", "wait", String::new()),
            Mark::completed(),
        ] {
            let html = page(vec![with_sources(mark)]);
            assert_eq!(html.matches("<tr class=\"copy\"").count(), 3, "{html}");
            assert!(!html.contains("data-copy-grab"), "{html}");
            assert!(!html.contains("data-grab"), "{html}");
        }
        let failed = page(vec![with_sources(Mark::failed())]);
        assert_eq!(
            failed.matches("data-copy-grab").count(),
            3,
            "a failed job may be tried again"
        );
    }

    #[test]
    fn a_job_says_the_source_it_came_from_and_a_release_with_one_source_says_nothing() {
        let said = state(
            "",
            7,
            "A.Title",
            &several(),
            &Mark::completed().via(HOSTILE),
            &[],
        );
        assert!(
            said.contains("data-f=\"via\">from &#60;img src=x onerror=&#34;window.x=1&#34;&#62;&#34;&#39;&#38;</span>"),
            "{said}"
        );
        assert!(!said.contains("<img"), "{said}");
        let open = state(
            "",
            7,
            "A.Title",
            &several(),
            &Mark::open("Queued", "wait", String::new()),
            &[],
        );
        assert!(
            open.contains("hx-get=\"/search/state/7?others=15,19\""),
            "the poll names the copies too: {open}"
        );
        assert!(
            !state("", 7, "A.Title", &alone(), &Mark::completed(), &[]).contains("data-f=\"via\"")
        );
    }

    #[test]
    fn the_names_of_sources_and_the_whole_table_are_text() {
        let html = page(vec![with_sources(Mark::none())]);
        assert!(!html.contains("<img"), "{html}");
        assert!(!html.contains("onerror=\"window"), "{html}");
        assert!(
            html.contains("&#60;img src=x onerror=&#34;window.x=1&#34;&#62;"),
            "{html}"
        );
        assert_eq!(html.matches("<script").count(), 3);
        assert!(!html.contains(" style=\""));
    }
}
