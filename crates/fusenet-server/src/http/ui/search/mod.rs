//! The Search page: a search over every indexer as the aggregate feed answers it, each release
//! with what a job already says of it and where a grab would put it, and the one-click grab.
//!
//! ```text
//!   GET /search?q=..  ──► form::read ──► Indexers::search (group, order, limits, backoff)
//!                                              │                  │
//!                              the failures, by indexer           the releases of one page,
//!                                                                 each with its copies
//!                          Store::release_marks (a job has it?)  ─┤  Hub (that job's state)
//!                                                                 ▼
//!                                  rows: the best copy's title, size and age, lands in, mark,
//!                                        and a disclosure of every copy when it has several
//!   POST /search/grab/N?others=.. ──► release::grab_first (the best copy, else the next)
//!                                                                             ──► the row's state
//!   GET  /search/state/N?others=.. ─► the row's state again, until the job is done
//! ```
//!
//! A search is an ordinary GET, so the address holds it and the back button works. Each
//! indexer's failure is a note above the results, named for the indexer. A release is shown
//! only through the entries the aggregate made of it: its title, its key-free page link and its
//! numbers. The NZB's link, which carries an indexer's key, is never on this page.
//!
//! A release that several indexers list is one row, with the best copy's numbers, a badge that
//! names its sources and a table of every copy. The row's links name the other copies
//! ([`sources`]), so that a grab can fall back to them and the state can find a job of any
//! copy.

mod compare;
mod form;
pub(super) use form::similar;
mod order;
mod sources;
pub(super) mod titles;
mod view;

use std::collections::{BTreeMap, HashMap, HashSet};

use axum::body::Body;
use axum::http::{Response, StatusCode};
use fusenet_config::Settings;
use fusenet_newznab::{STANDARD_CATEGORIES, category_name};
use fusenet_tv::movie;

use super::queue::model::QueueState;
use super::watched::Watched;
use super::{Chrome, Visit, fmt};
use crate::add::choice::grab_category;
use crate::collect::offers::offers;
use crate::domain::GrabOrigin;
use crate::http::reply;
use crate::indexers::Who;
use crate::indexers::aggregate::{Entry, Post, Scope, Search};
use crate::indexers::classify::Why;
use crate::indexers::health::Hold;
use crate::release::{self, GrabError, Refused, Source};
use crate::store::{LibraryPick, ReleaseMark, ReleaseRow, Standing};
use form::{Asked, PAGE_SIZE, Typed};
use order::{Column, WINDOW};
use sources::{MAX_COPIES, Sources, Whose};

/// Open a comparison only when a real watch still owns this job. Its local id
/// selects the profile on the results page and is never part of the indexer query.
pub(super) fn compare_similar(query: &mut String, watched: &Watched) {
    if query.is_empty() {
        return;
    }
    let target = match watched {
        Watched::Show(show) => Whose::Show(show.series),
        Watched::Movie(movie) => Whose::Movie(movie.movie),
    };
    query.push_str("&compare=");
    query.push_str(&target.to_string());
}
use view::{
    CategoryGroup, CategoryOption, Choice, CopyRow, Failed, FormView, Found, Head, Into, Mark,
    Note, Outcome, Pending, ResultRow, Sentence,
};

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
    let closed = closed(settings);
    let mut titles = None;
    let (typed, outcome) = match form::read(&visit.params, settings) {
        form::Visit::Blank => (Typed::default(), Outcome::Blank),
        form::Visit::Wrong(typed, problem) => (typed, Outcome::Problem(problem)),
        form::Visit::Search(asked) => {
            titles = titles::shelf(visit, &asked).await;
            let found = if closed.is_some() {
                Outcome::Blank
            } else if visit.htmx {
                Outcome::Found(Box::new(search(visit, &asked).await))
            } else {
                Outcome::Pending(Pending {
                    query: asked.query(asked.offset),
                    text: searching(settings, &asked),
                })
            };
            (
                Typed {
                    kind: Some(asked.kind),
                    text: asked.text,
                    season: asked.season,
                    episode: asked.episode,
                    category: asked.category,
                    indexer: asked.indexer.map(|id| id.to_string()).unwrap_or_default(),
                    order: asked.order,
                    read: asked.read,
                },
                found,
            )
        }
    };
    let known = known(visit).await;
    let into = into_choices(settings);
    let form = form_view(
        settings,
        typed,
        matches!(outcome, Outcome::Blank) && closed.is_none(),
        &known,
        closed,
    );
    reply::html(
        StatusCode::OK,
        crate::http::pages::render(&view::Page {
            chrome,
            compare: visit.params.get("compare").and_then(Whose::read),
            form: &form,
            titles: titles.as_ref(),
            into: &into,
            outcome: &outcome,
        }),
    )
}

/// What the results region says while it waits for its search: the page is answered at once, and
/// the region asks for the search itself, so a slow indexer never holds the whole page.
fn searching(settings: &Settings, asked: &Asked) -> String {
    match asked
        .indexer
        .and_then(|id| settings.indexers.iter().find(|i| i.id.get() == id))
    {
        Some(indexer) => format!("Searching {}…", indexer.name),
        None => {
            let count = enabled(settings);
            let noun = if count == 1 { "indexer" } else { "indexers" };
            format!("Searching {count} {noun}…")
        }
    }
}

/// Why a search cannot be made at all: no indexer is turned on.
fn closed(settings: &Settings) -> Option<Sentence> {
    if settings.indexers.iter().any(|indexer| indexer.enabled) {
        None
    } else if settings.indexers.is_empty() {
        Some(Sentence::linked("No indexer yet. ", "Add indexer", ""))
    } else {
        Some(Sentence::linked(
            "Every indexer is turned off. ",
            "Turn one on",
            "",
        ))
    }
}

/// What the indexers are known to be: which are held and why, whose own limits are used up, and the
/// categories their caps list.
#[derive(Default)]
struct Known {
    holds: HashMap<u16, Hold>,
    /// The indexers whose search limit, or whose own report of it, is used up.
    searches_full: HashSet<u16>,
    /// The indexers whose grab limit is used up.
    grabs_full: HashSet<u16>,
    /// Every category some indexer lists, by number: the name, where it is not a standard one.
    categories: BTreeMap<u32, String>,
}

async fn known(visit: &Visit) -> Known {
    let mut known = Known::default();
    for overview in visit.app.indexers().overview(&visit.snap).await {
        if let Some(hold) = overview.hold {
            known.holds.insert(overview.id, hold);
        }
        if overview.queries_full.is_some() {
            known.searches_full.insert(overview.id);
        }
        if overview.grabs_full.is_some() {
            known.grabs_full.insert(overview.id);
        }
        let Some(caps) = &overview.caps else {
            continue;
        };
        for category in &caps.categories {
            known
                .categories
                .entry(category.id)
                .or_insert_with(|| category.name.clone());
            for sub in &category.subcategories {
                known
                    .categories
                    .entry(sub.id)
                    .or_insert_with(|| sub.name.clone());
            }
        }
    }
    known
}

/// The groups of the category list, in the order a person looks for them. What a group offers
/// is what the indexers' caps list when they are known, else the standard tree.
fn category_groups(chosen: &str, known: &Known) -> Vec<CategoryGroup> {
    const GROUPS: [(&str, u32); 8] = [
        ("TV", 5000),
        ("Movies", 2000),
        ("Music", 3000),
        ("Books", 7000),
        ("Console", 1000),
        ("PC", 4000),
        ("XXX", 6000),
        ("Other", 8000),
    ];
    let name = |id: u32| -> String {
        music_named(category_name(id).map_or_else(
            || {
                known
                    .categories
                    .get(&id)
                    .cloned()
                    .unwrap_or_else(|| id.to_string())
            },
            str::to_owned,
        ))
    };
    GROUPS
        .iter()
        .map(|(label, parent)| {
            let subs: Vec<u32> = STANDARD_CATEGORIES
                .iter()
                .find(|top| top.id == *parent)
                .map(|top| top.subcategories.iter().map(|sub| sub.id).collect())
                .unwrap_or_default();
            let listed =
                |id: &u32| known.categories.is_empty() || known.categories.contains_key(id);
            let mut options = vec![*parent];
            options.extend(subs.into_iter().filter(listed));
            CategoryGroup {
                label,
                options: options
                    .into_iter()
                    .map(|id| CategoryOption {
                        value: id.to_string(),
                        label: name(id),
                        selected: id.to_string() == chosen,
                        tv: id / 1000 == 5,
                    })
                    .collect(),
            }
        })
        .collect()
}

fn form_view(
    settings: &Settings,
    typed: Typed,
    autofocus: bool,
    known: &Known,
    closed: Option<Sentence>,
) -> FormView {
    let typed_category_empty = typed.category.is_empty();
    let groups = category_groups(&typed.category, known);
    let named = (!typed.category.is_empty()
        && form::number(&typed.category).is_none()
        && !groups
            .iter()
            .any(|group| group.options.iter().any(|option| option.selected)))
    .then(|| CategoryOption {
        value: typed.category.clone(),
        label: typed.category.clone(),
        selected: true,
        tv: false,
    });
    let mut indexers = vec![Choice {
        value: String::new(),
        name: "Every indexer".to_owned(),
        state: None,
        selected: typed.indexer.is_empty(),
    }];
    indexers.extend(settings.indexers.iter().map(|indexer| {
        let value = indexer.id.get().to_string();
        Choice {
            selected: value == typed.indexer,
            value,
            name: indexer.name.clone(),
            state: filter_state(indexer, known),
        }
    }));
    let (sort, order) = if typed.order.is_default() {
        (String::new(), String::new())
    } else {
        (
            typed.order.column.value().to_owned(),
            typed.order.dir.value().to_owned(),
        )
    };
    let set = filters_set(&typed, &groups, settings);
    FormView {
        set,
        read: typed.read,
        text: typed.text,
        sort,
        order,
        season: typed.season,
        episode: typed.episode,
        anything: typed_category_empty,
        groups,
        named,
        indexers,
        closed,
        autofocus,
        asks: enabled(settings),
    }
}

/// What the Indexer filter says of an indexer that a search may not reach, in the words of its chip
/// on the Indexers page.
fn filter_state(indexer: &fusenet_config::Indexer, known: &Known) -> Option<&'static str> {
    let id = indexer.id.get();
    if !indexer.enabled {
        return Some("off");
    }
    match known.holds.get(&id) {
        Some(Hold::Auth) => Some("key refused"),
        Some(Hold::Backoff { .. }) => Some("failing"),
        Some(Hold::Limit { .. }) => Some("limit reached"),
        None if known.searches_full.contains(&id) => Some("limit reached"),
        None if known.grabs_full.contains(&id) => Some("grab limit reached"),
        None => None,
    }
}

/// What is picked besides the words, as the summary of the filters says it: `TV · S1E3`.
fn filters_set(typed: &Typed, groups: &[CategoryGroup], settings: &Settings) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(chosen) = groups
        .iter()
        .flat_map(|group| &group.options)
        .find(|option| option.selected)
    {
        parts.push(chosen.label.clone());
    } else if !typed.category.is_empty() {
        parts.push(typed.category.clone());
    }
    match (typed.season.is_empty(), typed.episode.is_empty()) {
        (false, false) => parts.push(format!("S{}E{}", typed.season, typed.episode)),
        (false, true) => parts.push(format!("S{}", typed.season)),
        _ => {}
    }
    if let Some(indexer) = settings
        .indexers
        .iter()
        .find(|indexer| indexer.id.get().to_string() == typed.indexer)
    {
        parts.push(indexer.name.clone());
    }
    parts.join(" · ")
}

/// Where a row's menu offers to put a grab: each category, and the default last.
fn into_choices(settings: &Settings) -> Vec<Into> {
    let query = |name: &str| serde_urlencoded::to_string([("category", name)]).unwrap_or_default();
    settings
        .categories
        .iter()
        .filter(|category| category.name != "*")
        .map(|category| Into {
            label: category.name.clone(),
            query: query(&category.name),
        })
        .chain(std::iter::once(Into {
            label: fmt::category_label("*").to_owned(),
            query: query("*"),
        }))
        .collect()
}

/// The search of one page: the aggregate's answer, each failure by name, and each release with
/// its mark. In the default order with nothing to find, the page is a page of the aggregate's
/// list. Else the newest [`WINDOW`] releases are read, those whose titles have the words of Find
/// kept, and sorted, and the page is a page of that: a count of one page would be a wrong count,
/// and the default order reads the indexers a page at a time.
async fn search(visit: &Visit, asked: &Asked) -> Found {
    let paged = asked.order.is_default() && asked.find.is_empty();
    let settings = &visit.snap.settings;
    let mut request = asked.request(settings);
    if paged {
        // A full upstream page can end exactly at the last row on screen. Look
        // one release ahead so the Next link reaches the following page.
        request.limit = Some(PAGE_SIZE + 1);
    }
    let only = asked.indexer.map(|id| [id]);
    let scope = only.as_ref().map_or(Scope::All, |ids| Scope::Only(ids));
    let who = who();
    let indexers = visit.app.indexers();
    let search = Search {
        snap: &visit.snap,
        request: &request,
        scope,
        who: &who,
    };
    let searched = if paged {
        indexers.search(search).await
    } else {
        indexers.search_newest(search, WINDOW).await
    };
    let asked_of = asked.indexer.map_or_else(|| enabled(settings), |_| 1);
    let broken: Vec<_> = searched
        .failed
        .iter()
        .filter(|(_, failure)| failure.why != Why::Off)
        .collect();
    let failed = (!broken.is_empty()).then(|| Failed {
        head: failed_head(broken.len(), asked_of),
        notes: broken
            .iter()
            .map(|(id, failure)| Note {
                indexer: *id,
                text: failure_text(settings, *id, failure),
                fix: fix_of(&failure.why),
            })
            .collect(),
    });
    let (posts, total, complete) = match searched.found {
        Ok(found) => (found.posts, found.total, found.complete),
        Err(_) => (Vec::new(), 0, true),
    };
    let now = indexers.clock().now().secs();
    let from = asked.offset;
    let (page, total, sort_note) = if paged {
        let shown = posts.len().min(PAGE_SIZE as usize);
        (adjacent(&posts[..shown]), total, String::new())
    } else {
        let covered = u32::try_from(posts.len()).unwrap_or(u32::MAX);
        let words: Vec<String> = asked
            .find
            .split_whitespace()
            .map(str::to_lowercase)
            .collect();
        let mut ordered: Vec<&Post> = posts
            .iter()
            .filter(|post| has_words(post, &words))
            .collect();
        asked.order.sort(&mut ordered, settings);
        let found = u32::try_from(ordered.len()).unwrap_or(u32::MAX);
        let page = ordered
            .into_iter()
            .skip(usize::try_from(from).unwrap_or(usize::MAX))
            .take(PAGE_SIZE as usize)
            .collect();
        let whole = complete && total == covered;
        (page, found, window_note(whole, covered, words.is_empty()))
    };
    let mut rows = rows_of(visit, &page, now).await;
    let comparison = match asked.compare {
        Some(target) => Some(
            compare::annotate(visit, target, &page, &mut rows, now)
                .await
                .unwrap_or_else(|| "Comparison unavailable".to_owned()),
        ),
        None => None,
    };
    let shown = u32::try_from(rows.len()).unwrap_or(u32::MAX);
    let next_at = from.saturating_add(shown);
    Found {
        comparison,
        find: asked.find.clone(),
        keep: asked.kept_by_find(),
        count: count_text(from, shown, total),
        empty: empty_text(settings, asked, broken.len(), asked_of),
        prev: (from > 0).then(|| asked.query(from.saturating_sub(PAGE_SIZE))),
        next: (shown == PAGE_SIZE && next_at < total).then(|| asked.query(next_at)),
        prev_label: format!("Previous {}", from.min(PAGE_SIZE)),
        next_label: format!("Next {}", total.saturating_sub(next_at).min(PAGE_SIZE)),
        heads: heads(asked),
        sort_note,
        rows,
        failed,
    }
}

/// What a sort or a Find covered, when it did not cover the whole search: neither reaches releases
/// that were never read, and the page says so instead of pretending.
fn window_note(whole: bool, covered: u32, sorted_only: bool) -> String {
    match (whole, sorted_only) {
        (true, _) => String::new(),
        (false, true) => format!("Sorted among the newest {covered} releases."),
        (false, false) => format!("Found among the newest {covered} releases."),
    }
}

/// Whether the title of `post` has every one of `words`, which are in lower case.
fn has_words(post: &Post, words: &[String]) -> bool {
    let title = post.best().item.title.to_lowercase();
    words.iter().all(|word| title.contains(word.as_str()))
}

/// The table's headers: each sortable column links to the search in the order a click on it asks
/// for, and the column in use says which way it is sorted.
fn heads(asked: &Asked) -> Vec<Head> {
    let sortable = Column::ALL.map(|column| Head {
        key: column.value(),
        label: column.label(),
        link: Some(asked.query_ordered(asked.order.after_click(column))),
        aria: if asked.order.column == column {
            asked.order.dir.aria()
        } else {
            ""
        },
    });
    let mut heads = sortable.to_vec();
    for (key, label) in [("lands", "Goes in"), ("state", "Grab")] {
        heads.push(Head {
            key,
            label,
            link: None,
            aria: "",
        });
    }
    heads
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

/// How many indexers are turned on.
fn enabled(settings: &Settings) -> usize {
    settings
        .indexers
        .iter()
        .filter(|indexer| indexer.enabled)
        .count()
}

/// `2 of 5 indexers could not be searched`
fn failed_head(failed: usize, asked: usize) -> String {
    let noun = if asked == 1 { "indexer" } else { "indexers" };
    format!("{failed} of {asked} {noun} could not be searched")
}

/// The words of the link from a failed indexer's line to its row on the Indexers page, or none
/// when nothing there mends it: the indexer's own request limit is the indexer's.
fn fix_of(why: &Why) -> Option<&'static str> {
    match why {
        Why::KeyRefused { .. } => Some("Fix the key"),
        Why::Off => Some("Turn it on"),
        Why::Backoff { .. } | Why::Failed(_) => Some("Open Indexers"),
        Why::Reported { .. } | Why::Own { .. } => Some("See its limits"),
        Why::IndexerLimit { .. } => None,
    }
}

/// What an empty result says, so that it points at what to do. The indexers that failed are the
/// reason only when every indexer that was asked failed.
fn empty_text(settings: &Settings, asked: &Asked, failed: usize, asked_of: usize) -> Sentence {
    if let Some(indexer) = asked
        .indexer
        .and_then(|id| settings.indexers.iter().find(|i| i.id.get() == id))
        .filter(|indexer| !indexer.enabled)
    {
        return Sentence::linked(
            &format!("{} is turned off. Turn it on on the ", indexer.name),
            "Indexers page",
            ".",
        );
    }
    if failed > 0 && failed >= asked_of {
        return Sentence::plain(
            "No release to list: the indexers named above did not answer.".to_owned(),
        );
    }
    if asked.offset > 0 {
        return Sentence::plain("There are no more releases.".to_owned());
    }
    if !asked.find.is_empty() {
        return Sentence::plain(format!("No release has {} in its title.", asked.find));
    }
    let mut text = "No releases found.".to_owned();
    if failed > 0 {
        let noun = if failed == 1 {
            "1 indexer"
        } else {
            &format!("{failed} indexers")
        };
        text.push_str(&format!(" {noun} could not be searched."));
    }
    Sentence::plain(text)
}

/// What an indexer's failure says: its name, why it gave nothing, and for how long when it is
/// held (`Why::sentence`).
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
    failure.why.sentence(name)
}

/// The rows of a page, each with the mark of the job that has any copy of its release.
async fn rows_of(visit: &Visit, posts: &[&Post], now: i64) -> Vec<ResultRow> {
    if posts.is_empty() {
        return Vec::new();
    }
    let ids: Vec<i64> = posts
        .iter()
        .flat_map(|post| shown(post))
        .map(|entry| entry.release)
        .collect();
    let marks = match visit.app.store().release_marks(&ids).await {
        Ok(marks) => marks,
        Err(error) => {
            tracing::warn!(%error, "the Search page could not look for jobs that have these releases");
            HashMap::new()
        }
    };
    let whose = whose(visit, posts).await;
    let queue = visit.app.hub().refresh().await;
    let settings = &visit.snap.settings;
    let grabs_full: HashSet<u16> = visit
        .app
        .indexers()
        .overview(&visit.snap)
        .await
        .into_iter()
        .filter(|overview| overview.grabs_full.is_some())
        .map(|overview| overview.id)
        .collect();
    posts
        .iter()
        .zip(whose)
        .map(|(post, whose)| {
            row_of(
                settings,
                post,
                whose,
                &marks,
                &queue.state,
                &grabs_full,
                now,
            )
        })
        .collect()
}

/// The watched movie or show each of `posts` is a release of. A read of the store that fails is
/// logged, and finds none: each goes where its category says.
async fn whose(visit: &Visit, posts: &[&Post]) -> Vec<Option<Whose>> {
    let offers = offers(posts.iter().copied(), |_| false);
    let movies = visit.app.movies().whose(&offers).await;
    let movies = movies.unwrap_or_else(|error| {
        tracing::warn!(%error, "the Search page could not look for the movies of its releases");
        vec![None; posts.len()]
    });
    let shows = visit.app.series().whose(&offers).await;
    let shows = shows.unwrap_or_else(|error| {
        tracing::warn!(%error, "the Search page could not look for the shows of its releases");
        vec![None; posts.len()]
    });
    let both = shows.into_iter().zip(movies);
    both.map(|(show, movie)| show.map(Whose::Show).or(movie.map(Whose::Movie)))
        .collect()
}

/// The copies of a post that its row lists: the best, then the others, at most [`MAX_COPIES`].
fn shown(post: &Post) -> impl Iterator<Item = &Entry> {
    post.copies().take(MAX_COPIES)
}

/// How often the indexers say a release was downloaded: the sum over the copies the row lists,
/// each indexer counting its own, or none when no copy says. The best copy's number alone would
/// say little of a release that three indexers list.
fn grabs_of(post: &Post) -> Option<u64> {
    shown(post)
        .filter_map(|copy| copy.item.grabs)
        .fold(None, |sum, grabs| Some(sum.unwrap_or(0) + u64::from(grabs)))
}

/// The posts of a page with those of one title together: a title takes the place of its first
/// post, the newest, and its other posts follow it in order. A repack or a post of another size
/// is a release of its own, and is next to the one it repeats. The page is a slice of the
/// merged list, so the posts of a title that a page boundary parts stay parted.
fn adjacent(posts: &[Post]) -> Vec<&Post> {
    let mut clusters: Vec<Vec<&Post>> = Vec::new();
    let mut at: HashMap<&str, usize> = HashMap::new();
    for post in posts {
        let cluster = match at.get(post.title()) {
            Some(&cluster) if !post.title().is_empty() => cluster,
            _ => {
                clusters.push(Vec::new());
                at.insert(post.title(), clusters.len() - 1);
                clusters.len() - 1
            }
        };
        clusters[cluster].push(post);
    }
    clusters.into_iter().flatten().collect()
}

/// The row of a post. A release that no job has, whose every source has used up its grab limit
/// (`grabs_full`), offers no Grab that would only be refused, and says why.
fn row_of(
    settings: &Settings,
    post: &Post,
    whose: Option<Whose>,
    marks: &HashMap<i64, ReleaseMark>,
    queue: &QueueState,
    grabs_full: &HashSet<u16>,
    now: i64,
) -> ResultRow {
    let best = post.best();
    let item = &best.item;
    let number = item.categories.first().copied();
    let copies: Vec<&Entry> = shown(post).collect();
    let sources = Sources {
        best: best.release,
        others: copies.iter().skip(1).map(|entry| entry.release).collect(),
        whose,
    };
    let several = !sources.others.is_empty();
    let mut mark = mark_of(stands_for(&sources.ids(), marks), queue, settings, several);
    let mut indexers: Vec<u16> = Vec::new();
    for copy in &copies {
        if !indexers.contains(&copy.indexer) {
            indexers.push(copy.indexer);
        }
    }
    if mark.offer && indexers.iter().all(|id| grabs_full.contains(id)) {
        let names: Vec<String> = indexers
            .iter()
            .map(|id| indexer_name(settings, *id))
            .collect();
        mark = mark.blocked(&names.join(", "));
    }
    let mut row = ResultRow {
        id: sources.best,
        comparison: String::new(),
        reasons: Vec::new(),
        winner: None,
        query: sources.query(),
        title: item.title.clone(),
        indexer: indexer_name(settings, best.indexer),
        size: item.size.map(fmt::bytes).unwrap_or_default(),
        age: item
            .posted
            .map(|posted| age(now, posted))
            .unwrap_or_default(),
        grabs: grabs_of(post)
            .map(|grabs| grabs.to_string())
            .unwrap_or_default(),
        category: number.map(category_text).unwrap_or_default(),
        lands: if !mark.offer && !mark.category.is_empty() {
            mark.category.clone()
        } else if let Some(whose) = whose {
            fmt::category_label(whose.category(settings)).to_owned()
        } else {
            lands_in(settings, number)
        },
        of: whose.map(Whose::path),
        cam: number.is_some_and(|number| number / 1000 == 2)
            && movie::parse(&item.title)
                .is_some_and(|release| release.flaw == Some(movie::Flaw::Leaked)),
        info: item.comments.clone().filter(|link| is_web_link(link)),
        mark,
        sources: String::new(),
        source_names: String::new(),
        copies: Vec::new(),
    };
    if several {
        row.sources = format!("{} sources", indexers.len());
        row.source_names = indexers
            .iter()
            .map(|id| indexer_name(settings, *id))
            .collect::<Vec<_>>()
            .join(", ");
        row.copies = copies
            .iter()
            .map(|copy| copy_row(settings, copy, now))
            .collect();
    }
    row
}

fn copy_row(settings: &Settings, copy: &Entry, now: i64) -> CopyRow {
    let item = &copy.item;
    CopyRow {
        id: copy.release,
        indexer: indexer_name(settings, copy.indexer),
        age: item
            .posted
            .map(|posted| age(now, posted))
            .unwrap_or_default(),
        size: item.size.map(fmt::bytes).unwrap_or_default(),
        grabs: item
            .grabs
            .map(|grabs| grabs.to_string())
            .unwrap_or_default(),
    }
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
    music_named(category_name(number).map_or_else(|| number.to_string(), str::to_owned))
}

/// The standard tree's `Audio` as the page says it, `Music`, in the filter and the results alike.
fn music_named(text: String) -> String {
    match text.strip_prefix("Audio") {
        Some(rest) => format!("Music{rest}"),
        None => text,
    }
}

/// The name of the category a grab of a release with this Newznab number lands in.
fn lands_in(settings: &Settings, number: Option<u32>) -> String {
    fmt::category_label(grab_category(settings, number).unwrap_or("*")).to_owned()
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

/// The job that stands for a release that has the copies `ids`: the one that is not finished,
/// else the one that completed, else the one that failed; of those that stand alike, the one
/// that was grabbed from a copy and not found by its name, then the first copy's.
fn stands_for<'a>(ids: &[i64], marks: &'a HashMap<i64, ReleaseMark>) -> Option<&'a ReleaseMark> {
    ids.iter()
        .filter_map(|id| marks.get(id))
        .min_by_key(|mark| (mark.standing, !mark.linked))
}

/// What a row says of the job that has its release. A job that is not finished takes its
/// state from the live queue, and is `Queued` for the moment before the queue has it. A release
/// with `several` sources says which one the job was grabbed from.
fn mark_of(
    found: Option<&ReleaseMark>,
    queue: &QueueState,
    settings: &Settings,
    several: bool,
) -> Mark {
    let Some(found) = found else {
        return Mark::none();
    };
    let mark = match found.standing {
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
    };
    let mark = mark.job(found.job.as_str(), &found.category);
    if several && found.linked {
        mark.via(&indexer_name(settings, found.indexer))
    } else {
        mark
    }
}

/// The state cell of one result, as it is now.
async fn state_of(visit: &Visit, sources: &Sources) -> Result<String, Response<Body>> {
    let row = match visit.app.store().release_by_id(sources.best).await {
        Ok(Some(row)) => row,
        Ok(None) => return Err(unknown()),
        Err(error) => {
            tracing::warn!(%error, "the Search page could not read a release");
            return Err(refuse(
                StatusCode::INTERNAL_SERVER_ERROR,
                "The release could not be read.".to_owned(),
            ));
        }
    };
    let ids = sources.ids();
    let marks = visit
        .app
        .store()
        .release_marks(&ids)
        .await
        .unwrap_or_default();
    let queue = visit.app.hub().refresh().await;
    let mark = mark_of(
        stands_for(&ids, &marks),
        &queue.state,
        &visit.snap.settings,
        !sources.others.is_empty(),
    );
    Ok(view::state(
        &visit.base,
        row.id,
        &row.title,
        sources,
        &mark,
        &into_choices(&visit.snap.settings),
    ))
}

/// `GET /search/state/N`: the state of the row of release `N`, and of the copies its link names.
pub async fn state(visit: &Visit, id: i64) -> Response<Body> {
    let sources = match Sources::read(id, &visit.params) {
        Ok(sources) => sources,
        Err(text) => return refuse(StatusCode::BAD_REQUEST, text),
    };
    match state_of(visit, &sources).await {
        Ok(markup) => reply::html(StatusCode::OK, markup),
        Err(refused) => refused,
    }
}

/// Does what a button of the page asks, for a request that has passed the gate. `fields` is
/// the form it came with. A grab tries the copies its link names in order, or only the one it
/// picks, and the first has to exist: a copy that is gone is left out.
pub async fn run(visit: &Visit, action: Action, fields: &[(String, String)]) -> Response<Body> {
    let Action::Grab(id) = action;
    let sources = match Sources::read(id, &visit.params) {
        Ok(sources) => sources,
        Err(text) => return refuse(StatusCode::BAD_REQUEST, text),
    };
    let tried = match sources.to_try(&visit.params) {
        Ok(tried) => tried,
        Err(text) => return refuse(StatusCode::BAD_REQUEST, text),
    };
    let chosen = crate::http::ctx::field(fields, "category").trim();
    let chosen = if chosen.is_empty() {
        visit.params.get("category").map_or("", str::trim)
    } else {
        chosen
    };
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
    let mut copies: Vec<ReleaseRow> = Vec::new();
    for (place, wanted) in tried.iter().enumerate() {
        match visit.app.store().release_by_id(*wanted).await {
            Ok(Some(row)) => copies.push(row),
            Ok(None) if place == 0 => return unknown(),
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(%error, "a grab could not read its release");
                return refuse(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "The release could not be read.".to_owned(),
                );
            }
        }
    }
    let library = match library_pick(visit, &sources, category, &copies).await {
        Ok(library) => library,
        Err(refused) => return refused,
    };
    let category = match (&library, sources.whose) {
        (Some(_), Some(whose)) => Some(whose.category(settings)),
        _ => category,
    };
    match release::grab_first(
        &visit.app,
        &visit.snap,
        &copies,
        category,
        GrabOrigin::Ui,
        &who(),
        library,
    )
    .await
    {
        Ok(_) if visit.htmx => match state_of(visit, &sources).await {
            Ok(markup) => reply::html(StatusCode::OK, markup),
            Err(refused) => refused,
        },
        Ok(_) => reply::redirect(&visit.at("/queue")),
        Err(GrabError::Unknown) => unknown(),
        Err(GrabError::Failed(refused)) if visit.htmx => {
            let mark = refusal_mark(&refused);
            reply::html(
                StatusCode::OK,
                view::state(
                    &visit.base,
                    sources.best,
                    copies.first().map_or("", |row| row.title.as_str()),
                    &sources,
                    &mark,
                    &into_choices(settings),
                ),
            )
        }
        Err(GrabError::Failed(refused)) => refuse(StatusCode::CONFLICT, refused.to_string()),
        Err(GrabError::Store(error)) => {
            tracing::warn!(%error, "a grab from the Search page could not be stored");
            refuse(
                StatusCode::INTERNAL_SERVER_ERROR,
                "fusenet could not keep the job.".to_owned(),
            )
        }
    }
}

/// What the grab is for, when the release is of something that is watched: the same as when a watcher
/// grabs it, unless the person picked another category than its own. A movie that is watched no more
/// is no reason to refuse: the release goes where its category says.
async fn library_pick(
    visit: &Visit,
    sources: &Sources,
    category: Option<&str>,
    copies: &[ReleaseRow],
) -> Result<Option<LibraryPick>, Response<Body>> {
    let settings = &visit.snap.settings;
    let (Some(whose), Some(release)) = (sources.whose, copies.first()) else {
        return Ok(None);
    };
    if category.is_some_and(|picked| picked != whose.category(settings)) {
        return Ok(None);
    }
    let (picked, library) = match whose {
        Whose::Movie(id) => {
            let movies = visit.app.movies();
            let picked = movies.pick(id, &release.title).await;
            let picked = picked.map_err(|error| error.to_string());
            (
                picked.map(|pick| pick.map(LibraryPick::Movie)),
                movies
                    .library()
                    .for_title(visit.app.store(), id.get())
                    .await,
            )
        }
        Whose::Show(id) => {
            let series = visit.app.series();
            let picked = series.pick(id, &release.title, release.posted).await;
            let picked = picked.map_err(|error| error.to_string());
            (
                picked.map(|pick| pick.map(LibraryPick::Series)),
                series
                    .library()
                    .for_title(visit.app.store(), id.get())
                    .await,
            )
        }
    };
    let picked = picked.map_err(|error| {
        tracing::warn!(%error, "a grab could not read what it is for");
        refuse(
            StatusCode::INTERNAL_SERVER_ERROR,
            "The release could not be read.".to_owned(),
        )
    })?;
    let library = library.map_err(|_| reply::empty(StatusCode::SERVICE_UNAVAILABLE))?;
    if picked.is_some() && !library.is_there(visit.app.store()).await.unwrap_or(false) {
        let folder = library.root().display();
        return Err(refuse(
            StatusCode::CONFLICT,
            format!("The folder {folder} is not there."),
        ));
    }
    Ok(picked)
}

/// What a source that could not be had says, in a line: `Fake 3 has removed this release.` An
/// indexer's own words begin with "The indexer", which here is its name.
fn refusal_line(source: &Source) -> String {
    match &source.failure.why {
        Why::Failed(text) => match text.strip_prefix("The indexer ") {
            Some(rest) => format!("{} {rest}", source.indexer),
            None => source.failure.why.sentence(&source.indexer),
        },
        why => why.sentence(&source.indexer),
    }
}

/// The row after a grab that was refused: what each source said, with a Grab again.
fn refusal_mark(refused: &Refused) -> Mark {
    match refused {
        Refused::NotAdded(text) => Mark::refused(format!("Not grabbed: {text}"), Vec::new()),
        Refused::Sources(sources) => match sources.as_slice() {
            [one] => Mark::refused(format!("Not grabbed: {}", refusal_line(one)), Vec::new()),
            many => Mark::refused(
                format!(
                    "Not grabbed. None of its {} sources could be had:",
                    many.len()
                ),
                many.iter().map(refusal_line).collect(),
            ),
        },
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
    fn consoles_and_computers_have_groups_of_their_own_and_no_category_is_offered_twice() {
        let groups = category_groups("", &Known::default());
        let labels: Vec<&str> = groups.iter().map(|group| group.label).collect();
        assert_eq!(
            labels,
            [
                "TV", "Movies", "Music", "Books", "Console", "PC", "XXX", "Other"
            ]
        );
        let values: Vec<&str> = groups
            .iter()
            .flat_map(|group| &group.options)
            .map(|option| option.value.as_str())
            .collect();
        let mut unique = values.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), values.len(), "{values:?}");
        for legacy in ["10", "20"] {
            assert!(!values.contains(&legacy), "{legacy} is 8010 or 8020 again");
        }
        let console = &groups[4];
        assert_eq!(console.options[0].value, "1000");
        assert!(
            console
                .options
                .iter()
                .all(|option| option.value.starts_with('1'))
        );
        assert!(
            groups[5]
                .options
                .iter()
                .all(|option| option.value.starts_with('4'))
        );
    }

    #[test]
    fn the_results_name_a_category_as_the_filter_does() {
        assert_eq!(category_text(3000), "Music");
        assert_eq!(category_text(3010), "Music/MP3");
        assert_eq!(category_text(5040), "TV/HD");
        assert_eq!(category_text(123_456), "123456");
    }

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

    fn post(indexer: u16, guid: &str, title: &str, date: i64) -> Post {
        let item = fusenet_newznab::Item {
            title: title.to_owned(),
            guid: guid.to_owned(),
            posted: Some(date),
            size: Some(1_000_000),
            ..fusenet_newznab::Item::default()
        };
        crate::indexers::aggregate::group(
            &mut [],
            vec![Entry::new(indexer, 25, i64::from(indexer), item)],
        )
        .remove(0)
    }

    fn titles(posts: &[&Post]) -> Vec<String> {
        posts
            .iter()
            .map(|post| post.best().item.guid.clone())
            .collect()
    }

    #[test]
    fn the_posts_of_one_title_are_put_together_at_the_place_of_the_newest() {
        let posts = vec![
            post(1, "a1", "Show.S01E01", 500),
            post(1, "b", "Other", 400),
            post(1, "c", "Third", 300),
            post(2, "a2", "show s01e01", 200),
            post(1, "d", "Fourth", 150),
            post(3, "a3", "SHOW-S01E01", 100),
        ];
        assert_eq!(
            titles(&adjacent(&posts)),
            ["a1", "a2", "a3", "b", "c", "d"],
            "the three of one title where the first is, in the order they came"
        );
        let apart = vec![post(1, "x", "One", 3), post(1, "y", "Two", 2)];
        assert_eq!(titles(&adjacent(&apart)), ["x", "y"], "nothing to move");
        assert!(adjacent(&[]).is_empty());
    }

    #[test]
    fn a_title_with_nothing_in_it_is_no_title_two_posts_share() {
        let posts = vec![
            post(1, "a", "...", 30),
            post(1, "b", "Other", 20),
            post(2, "c", "---", 10),
        ];
        assert_eq!(titles(&adjacent(&posts)), ["a", "b", "c"]);
    }

    fn mark(job: u32, standing: Standing, linked: bool) -> ReleaseMark {
        ReleaseMark {
            job: crate::domain::NzoId::parse(&format!("SABnzbd_nzo_{job:08}")).unwrap(),
            standing,
            linked,
            indexer: 1,
            category: "tv".to_owned(),
        }
    }

    #[test]
    fn the_job_that_stands_for_a_release_is_the_unfinished_then_the_completed_then_the_failed() {
        let marks = HashMap::from([
            (1, mark(1, Standing::Failed, true)),
            (2, mark(2, Standing::Completed, false)),
            (3, mark(3, Standing::Open, false)),
        ]);
        let job = |ids: &[i64]| stands_for(ids, &marks).map(|mark| mark.job.clone());
        let nzo = |n: u32| crate::domain::NzoId::parse(&format!("SABnzbd_nzo_{n:08}")).unwrap();
        assert_eq!(job(&[1, 2, 3]), Some(nzo(3)));
        assert_eq!(job(&[1, 2]), Some(nzo(2)));
        assert_eq!(job(&[1]), Some(nzo(1)));
        assert_eq!(job(&[9]), None, "no copy has a job");
        assert_eq!(job(&[]), None);
    }

    #[test]
    fn of_jobs_that_stand_alike_the_one_grabbed_from_a_copy_comes_before_one_found_by_name() {
        let marks = HashMap::from([
            (1, mark(1, Standing::Completed, false)),
            (2, mark(2, Standing::Completed, true)),
            (3, mark(3, Standing::Completed, true)),
        ]);
        let found = stands_for(&[1, 2, 3], &marks).unwrap();
        assert!(found.linked && found.job == mark(2, Standing::Completed, true).job);
    }
}
