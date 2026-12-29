//! Looking for what the shows want: the queue of searches and the indexers' newest TV releases,
//! and the grab of what [`choose`](fusenet_tv::choose) picks from them (the Choosing a release
//! and Watcher sections of `docs/series/plan.md`).
//!
//! ```text
//!   queue of searches ──► next ──► tvsearch ──┐
//!                                             ├─► offers ──► choose ──► grab_first ──► series_grab
//!   every rss_every ────► tvsearch per indexer┘                 ▲            │
//!                                                               └─ a release that could not be had
//!                                                                  is left out, and the rest chosen again
//! ```
//!
//! What is looked for is what the show wants, and a better file for an episode that has one while it
//! may be replaced (`docs/features/plan.md`, Upgrades and Replace). The feed serves both. A search
//! asks for an episode that has a file only when the file is below what is wanted, or a person asked
//! for another: a `PROPER` of a file that is as wanted is taken when the feed has it.
//!
//! A search asks for a season that wants more than one episode, and for the episode otherwise. It
//! reads the indexers' answer a page at a time, the newest releases first, while an episode it
//! wants is not on the pages read and more pages are there, up to [`PAGES_PER_SEARCH`]. A season
//! whose answer ran past that, with releases of the show numbered by episode or season on its
//! pages, is asked for each episode it still wants; a show whose releases are all dated (a talk
//! show numbered by seasons) is asked for no episode, as no dated release is taken. A search of a show asks for each
//! season that wants something, and is one search with one result. A step asks the indexers at
//! most [`SEARCHES_PER_STEP`] times, a page being one ask; a search that the step's asks ran out
//! on goes on in the next step, from the ask that was cut short. So does one that an indexer had ten
//! releases in vain for, behind them ([`Misses`]).
//!
//! A daily show and an anime are asked for in the form their releases are listed in, as Sonarr asks,
//! and then by season and number for what that did not find ([`requests`]).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use fusenet_newznab::{Episode, Function, Request, Season};
use fusenet_tv::Scheme;
use fusenet_tv::choose::{self, Offer, Pick, Show};

use super::model::Named;
use super::titles::{Names, OTHERS_ASKED};
use super::{ANIME_NEWZNAB_CATEGORY, Hunt, SeriesError, TV_NEWZNAB_CATEGORY};
use crate::app::AppState;
use crate::collect::decisions::Sample;
use crate::collect::history::History;
use crate::collect::offers::{Gone, Misses, has_indexer, offers, taken_since};
use crate::collect::step::{Picks, Reach, Stopped};
use crate::domain::{Asker, GrabOrigin, SearchNote, SeriesId, Timestamp};
use crate::indexers::Who;
use crate::indexers::aggregate::{Post, Scope, Search};
use crate::release::{self, GrabError, Refused};
use crate::settings::Snapshot;
use crate::store::{LibraryPick, SearchScope, SeriesPick, SeriesSearch};

/// How many times one step asks the indexers for a search: each page of an answer is one ask.
pub(super) const SEARCHES_PER_STEP: usize = 20;

/// How many pages of an answer one search reads at most.
const PAGES_PER_SEARCH: usize = 5;

// A search by text asks by the show's own title, its others and by season and number, each as far as
// its pages go. One that a step had no asks for would begin again in every step and never end.
const _: () = assert!((OTHERS_ASKED + 2) * PAGES_PER_SEARCH <= SEARCHES_PER_STEP);

/// How many years of a season of a daily show one search asks for, the latest first. An episode of
/// an earlier one is asked for by its day.
const YEARS_PER_SEARCH: usize = 2;

/// How many searches of the queue are read at a time.
const QUEUE_READ: u32 = 100;

/// One search of the indexers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Ask {
    /// Everything of one season.
    Season(u16),
    /// One episode: its season and its number.
    Episode(u16, u16),
}

impl Ask {
    /// The episodes that `hunt` seeks and the ask is for.
    fn sought(self, hunt: &Hunt) -> Vec<(u16, u16)> {
        match self {
            Self::Season(season) => hunt.sought_in(season),
            Self::Episode(season, number) => hunt
                .sought
                .get(&(season, number))
                .copied()
                .into_iter()
                .collect(),
        }
    }
}

/// A search of the queue that has begun: what it asked the indexers for, and what it grabbed. The
/// watcher keeps it in memory while the search waits for the next step, so a restart runs the
/// search again from its start.
#[derive(Debug, Default)]
pub(super) struct Begun {
    /// The seasons asked for, each with whether its pages ran out before every episode it wants
    /// was on them: such a season is asked for episode by episode.
    seasons: HashMap<u16, bool>,
    /// The episodes asked for by themselves.
    episodes: HashSet<(u16, u16)>,
    picks: Picks,
    rejected: Sample,
    /// What it asked for in vain.
    misses: Misses,
}

impl Begun {
    /// Notes that `ask` was heard.
    fn heard(&mut self, ask: Ask, deeper: bool) {
        match ask {
            Ask::Season(season) => {
                self.seasons.insert(season, deeper);
            }
            Ask::Episode(season, number) => {
                self.seasons.entry(season).or_insert(false);
                self.episodes.insert((season, number));
            }
        }
    }
}

/// The searches that have begun and wait for the next step: each by its show, what it looks for
/// and when it was asked for. A row's number is not its name, as it is given again.
pub(super) type Searching = HashMap<(SeriesId, SearchScope, Timestamp), Begun>;

/// What the search `scope` of the show asks next, from what the show seeks now and what the
/// search has asked. A show is asked for season by season, each season that wants something. A
/// season that wants one episode is asked for that episode, and one that wants more as a whole;
/// when its pages ran out, each episode it still wants is asked for too. `None` once nothing is
/// left to ask.
fn next(scope: SearchScope, hunt: &Hunt, begun: &Begun) -> Option<Ask> {
    let seasons: BTreeSet<u16> = match scope {
        SearchScope::Show => hunt.sought.iter().map(|(season, _)| *season).collect(),
        SearchScope::Season(season) => [season].into(),
        SearchScope::Episode(episode) => {
            let (key, _) = hunt.episodes.iter().find(|(_, id)| **id == episode)?;
            let left = hunt.sought.contains(key) && !begun.episodes.contains(key);
            return left.then_some(Ask::Episode(key.0, key.1));
        }
    };
    seasons.into_iter().find_map(|season| {
        let wanted = hunt.sought_in(season);
        match (begun.seasons.get(&season), wanted.as_slice()) {
            (None, []) | (Some(false), _) => None,
            (None, [(season, number)]) => Some(Ask::Episode(*season, *number)),
            (None, _) => Some(Ask::Season(season)),
            (Some(true), wanted) => wanted
                .iter()
                .find(|key| !begun.episodes.contains(key))
                .map(|(season, number)| Ask::Episode(*season, *number)),
        }
    })
}

/// The request that asks the indexers for `ask` of a show: the TV category, the show by the id
/// an indexer is likeliest to know it by (TheTVDB's, else TVmaze's) and by its title only when
/// it has neither, and the season and the episode.
pub(super) fn request(show: &Show, title: &str, ask: Ask) -> Request {
    let mut request = Request::new(Function::TvSearch);
    request.categories = vec![TV_NEWZNAB_CATEGORY];
    match (show.tvdb, show.tvmaze) {
        (Some(tvdb), _) => request.ids.tvdb = Some(tvdb),
        (None, Some(tvmaze)) => request.ids.tvmaze = Some(tvmaze),
        (None, None) => request.query = Some(title.to_owned()),
    }
    match ask {
        Ask::Season(season) => request.season = Some(Season(u32::from(season))),
        Ask::Episode(season, number) => {
            request.season = Some(Season(u32::from(season)));
            request.episode = Some(Episode::Number(u32::from(number)));
        }
    }
    request
}

/// The requests that ask the indexers for the episodes `wanted` of `ask`, in the order they are
/// made, and whether they leave some of them out. The last is by season and number, as every show
/// has releases so named; the ones before it are in the form of a daily show or an anime:
///
/// - a daily show's episode by its day, `season=2024&ep=01/15`, and more of them by their years,
///   `season=2024`;
/// - an anime's episode by the title and its absolute number, `t=search&q=Title 07`, and more of
///   them by the title, both in the category of anime. Then the same by its other titles
///   ([`Hunt::other_titles`]), one after the other: a show whose releases have its own title is
///   asked for once.
fn requests(hunt: &Hunt, ask: Ask, wanted: &[(u16, u16)]) -> (Vec<Request>, bool) {
    let numbers = &hunt.wants.numbers;
    let by_season = request(&hunt.show, &hunt.title, ask);
    let mut asked = Vec::new();
    let mut left_out = false;
    match numbers.scheme() {
        Scheme::Seasons => {}
        Scheme::Daily => {
            let of_day = |year: u16, episode: Option<Episode>| Request {
                season: Some(Season(u32::from(year))),
                episode,
                ..by_season.clone()
            };
            let days = wanted.iter().filter_map(|&episode| numbers.day_of(episode));
            if let Ask::Episode(..) = ask {
                asked.extend(days.map(|day| {
                    let (month, day_of_month) = (day.month(), day.day());
                    let episode = Episode::Daily {
                        month,
                        day: day_of_month,
                    };
                    of_day(day.year(), Some(episode))
                }));
            } else {
                let years: BTreeSet<u16> = days.map(|day| day.year()).collect();
                left_out = years.len() > YEARS_PER_SEARCH;
                let latest = years.into_iter().rev().take(YEARS_PER_SEARCH);
                asked.extend(latest.map(|year| of_day(year, None)));
                // TVmaze names the seasons of most daily shows by their years.
                asked.retain(|request| *request != by_season);
            }
        }
        Scheme::Absolute => {
            let count = match ask {
                Ask::Season(_) => Some(String::new()),
                Ask::Episode(season, number) => numbers
                    .absolute_of((season, number))
                    .map(|absolute| format!(" {absolute:02}")),
            };
            let titles = [&hunt.title].into_iter().chain(&hunt.other_titles);
            let words = titles.map(|title| search_words(title));
            asked.extend(count.into_iter().flat_map(|count| {
                let words = words.clone().filter(|words| !words.is_empty());
                words.map(move |words| Request {
                    categories: vec![ANIME_NEWZNAB_CATEGORY],
                    query: Some(format!("{words}{count}")),
                    ..Request::new(Function::Search)
                })
            }));
        }
    }
    if numbers.scene().maps_seasons() {
        // A single step must have enough asks for every page. As with daily shows, the
        // individual episodes of a split season can be asked for next.
        let room = (SEARCHES_PER_STEP / PAGES_PER_SEARCH).saturating_sub(asked.len());
        let sources = wanted.iter().filter_map(|&key| numbers.scene().source(key));
        let sources: BTreeSet<_> = sources
            .map(|(season, number)| (season, matches!(ask, Ask::Episode(..)).then_some(number)))
            .collect();
        left_out |= sources.len() > room;
        for (season, number) in sources.into_iter().take(room) {
            let ask = number.map_or(Ask::Season(season), |n| Ask::Episode(season, n));
            let mapped = request(&hunt.show, &hunt.title, ask);
            if !asked.contains(&mapped) {
                asked.push(mapped);
            }
        }
    } else {
        asked.push(by_season);
    }
    (asked, left_out)
}

/// The words of a title as an indexer's search finds them in a release name: no year in brackets at
/// its end, no apostrophe, and a space for every other mark.
fn search_words(title: &str) -> String {
    let name = title.trim_end();
    let year = name.len().checked_sub("(2019)".len()).filter(|&at| {
        name.get(at..).is_some_and(|end| {
            let digits = end.strip_prefix('(').and_then(|end| end.strip_suffix(')'));
            digits.is_some_and(|digits| digits.bytes().all(|byte| byte.is_ascii_digit()))
        })
    });
    let name = year.filter(|&at| at > 0).map_or(name, |at| &name[..at]);
    name.replace(['\'', '\u{2019}'], "")
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// The request that reads an indexer's newest TV releases.
pub(super) fn feed_request() -> Request {
    let mut request = Request::new(Function::TvSearch);
    request.categories = vec![TV_NEWZNAB_CATEGORY];
    request
}

/// What came of asking the indexers.
enum Answer {
    /// Some indexer answered, and the releases grabbed of what they listed hold this many
    /// episodes. `deeper`
    /// when a search of each episode asked for could find what the pages read lack: the pages
    /// ended before every episode was on them (the search read [`PAGES_PER_SEARCH`], or a later
    /// page had no answer), and they held releases of the show numbered by episode or season,
    /// which [`choose`] can take.
    Heard { picks: Picks, deeper: bool },
    /// The step's asks ran out before the search had read what it needs. Nothing was grabbed.
    Postponed,
    /// No indexer answered the first page, and none refused the request, which is an answer.
    Silence,
}

/// What came of reading the pages of one request.
enum Pages {
    /// They were read. `ran_out` when the indexers have more, or a later page had no answer.
    Read { ran_out: bool },
    /// An indexer refuses the request, and would again.
    Refused,
    /// No indexer answered the first page.
    Silence,
    /// The step's asks ran out.
    Postponed,
}

/// Whose rules a search is run by. A person who names an episode or a season is given it; every
/// other search, and a person's of a whole show, looks for what the show wants.
fn named(search: &SeriesSearch) -> Named {
    match (search.asker, search.scope) {
        (Asker::Person, SearchScope::Season(season)) => Named::Season(season),
        (Asker::Person, SearchScope::Episode(episode)) => Named::Episode(episode),
        _ => Named::Wants,
    }
}

/// A show as the watcher reads it.
enum Looked {
    Watched(Box<Hunt>),
    /// No such show is watched, which is so for good.
    Gone,
    /// The store could not say.
    Unreadable,
}

/// What came of a search of the queue.
enum Ran {
    /// It is over, and out of the queue.
    Over,
    /// It stays in the queue and goes on in the next step.
    Later,
    /// It stays in the queue, and no more searches are run in this step.
    Wait,
}

/// One step's looking: what it has asked and what it has grabbed.
pub(super) struct Hunter<'a> {
    locations: crate::collect::Locations,
    app: &'a AppState,
    snap: Arc<Snapshot>,
    who: Who,
    /// The titles of the releases that were grabbed for a show lately, and those this step grabs:
    /// no show takes a release another has. Read by [`learn`](Self::learn), as `names` is.
    taken: HashSet<String>,
    /// Which show has which title. `None` when the store could not say, and then no show is
    /// looked at: a title that two of them have would be taken for either.
    names: Option<Names>,
    learnt: bool,
    history: History,
    gone: &'a mut Gone,
    /// What this search, or this read of the feeds, asked each indexer for in vain.
    misses: Misses,
    searching: &'a mut Searching,
}

impl<'a> Hunter<'a> {
    pub(super) fn new(
        app: &'a AppState,
        gone: &'a mut Gone,
        searching: &'a mut Searching,
        locations: crate::collect::Locations,
    ) -> Self {
        gone.forget(app.series().clock().now());
        Self {
            app,
            locations,
            snap: app.snapshot(),
            who: Who::default(),
            taken: HashSet::new(),
            names: None,
            learnt: false,
            history: History::default(),
            gone,
            misses: Misses::default(),
            searching,
        }
    }

    /// Reads what every show has and is called, once, before the first show is looked at: most steps
    /// look at none.
    async fn learn(&mut self) -> Result<(), Stopped> {
        if self.learnt {
            return Ok(());
        }
        let since = taken_since(self.app.series().clock().now());
        let taken = self.app.store().series_grab_titles(since, None).await;
        let taken = taken.reached("read the grabs of the shows")?;
        self.taken = taken.unwrap_or_default();
        let names = self.app.series().names().await;
        self.names = names.reached("read the titles of the shows")?;
        self.history = self
            .app
            .store()
            .release_history(self.app.series().clock().now())
            .await;
        self.learnt = true;
        Ok(())
    }

    /// Queues the searches that the backlog schedule says are due (see
    /// `Store::queue_due_series_searches`), at most as many as a step asks. With no indexer
    /// enabled nothing is queued.
    pub(super) async fn backlog(&self) -> Result<(), Stopped> {
        if !has_indexer(&self.snap) {
            return Ok(());
        }
        let now = self.app.series().clock().now();
        let limit = u32::try_from(SEARCHES_PER_STEP).unwrap_or(u32::MAX);
        self.app
            .store()
            .queue_due_series_searches_in(now, limit, Some(self.locations.online.clone()))
            .await
            .reached("queue the searches that are due")?;
        Ok(())
    }

    /// Runs the searches of the queue, those of a person first and then the oldest, until the
    /// queue is empty, the step has asked the indexers [`SEARCHES_PER_STEP`] times, or no
    /// indexer answers one of the watcher's. With no indexer enabled those of a person end
    /// unanswered, and the watcher's are left as they are.
    pub(super) async fn searches(&mut self) -> Result<(), Stopped> {
        if !has_indexer(&self.snap) {
            return self.end_asked(SearchNote::NoIndexerAnswered).await;
        }
        let mut asked = 0;
        let mut later = HashSet::new();
        loop {
            let limit = QUEUE_READ.saturating_add(u32::try_from(later.len()).unwrap_or(u32::MAX));
            let Some(mut queue) = self
                .app
                .store()
                .queued_series_searches(limit)
                .await
                .reached("read the queue of searches")?
            else {
                return Ok(());
            };
            queue.retain(|search| !later.contains(&search.id));
            if queue.is_empty() {
                if later.is_empty() {
                    self.searching.clear();
                }
                return Ok(());
            }
            self.learn().await?;
            for search in queue {
                let id = search.id;
                match self.run(search, &mut asked).await? {
                    Ran::Over => {}
                    Ran::Later => {
                        later.insert(id);
                    }
                    Ran::Wait => return Ok(()),
                }
            }
        }
    }

    /// Ends the searches a person asked for, which cannot be made now for the reason `note`. The
    /// watcher's wait until they can.
    pub(super) async fn end_asked(&self, note: SearchNote) -> Result<(), Stopped> {
        loop {
            let queue = self.app.store().queued_series_searches(QUEUE_READ).await;
            let queue = queue.reached("read the queue of searches")?;
            let asked = queue.unwrap_or_default().into_iter();
            let mut asked = asked
                .filter(|search| search.asker == Asker::Person)
                .peekable();
            if asked.peek().is_none() {
                return Ok(());
            }
            for search in asked {
                if let Ran::Wait = self.over(&search, 0, Some(note), None).await? {
                    return Ok(());
                }
            }
        }
    }

    /// The show and what is looked for in it now by the rules of `named`. An episode a person
    /// named is looked for whatever became of its releases: it is not held, and the releases it
    /// may not have are only those another show has and those being fetched, and when it has a file
    /// that is to be replaced, the blocked ones too: that file's own is one. Every other look
    /// leaves out the held episodes and the blocked releases.
    async fn look(&self, series: SeriesId, named: Named) -> Result<Looked, Stopped> {
        let Some(names) = &self.names else {
            return Ok(Looked::Unreadable);
        };
        let mut hunt = match self.app.series().hunt_for(series, named, names).await {
            Ok(hunt) => Box::new(hunt),
            Err(SeriesError::NotFound) => return Ok(Looked::Gone),
            Err(error) => {
                Err::<(), _>(error).reached("read what a show wants")?;
                return Ok(Looked::Unreadable);
            }
        };
        let store = self.app.store();
        let now = self.app.series().clock().now();
        if let Named::Episode(_) = named {
            let titles = store
                .series_grab_titles(taken_since(now), Some(series))
                .await;
            let Some(taken) = titles.reached("read the grabs of the shows")? else {
                return Ok(Looked::Unreadable);
            };
            if hunt.wants.held.is_empty() {
                hunt.blocked = taken;
            } else {
                hunt.blocked.extend(taken);
            }
        } else {
            let held = store.held_series_episodes(series, now).await;
            let Some(held) = held.reached("read the held episodes of a show")? else {
                return Ok(Looked::Unreadable);
            };
            hunt.leave_out(&held);
        }
        Ok(Looked::Watched(hunt))
    }

    /// Asks for each part of the search in turn, until nothing it names is left to ask for, the
    /// step's asks run out, an indexer has more behind what it did not have, or no indexer answers. A
    /// search that waits keeps what it has done, and goes on from there in the next step.
    async fn run(&mut self, search: SeriesSearch, asked: &mut usize) -> Result<Ran, Stopped> {
        if !self.locations.ready(search.series.get()) {
            return self
                .over(&search, 0, Some(SearchNote::NoLibrary), None)
                .await;
        }
        let named = named(&search);
        let key = (search.series, search.scope, search.asked);
        let mut begun = self.searching.remove(&key).unwrap_or_default();
        self.misses = std::mem::take(&mut begun.misses);
        let note = loop {
            let hunt = match self.look(search.series, named).await? {
                Looked::Watched(hunt) => hunt,
                Looked::Gone => break Some(SearchNote::NothingWanted),
                Looked::Unreadable => {
                    self.wait(key, begun);
                    return Ok(Ran::Wait);
                }
            };
            let Some(ask) = next(search.scope, &hunt, &begun) else {
                break if begun.picks.grabbed > 0 {
                    None
                } else if begun.picks.delayed {
                    Some(SearchNote::MinimumAge)
                } else if begun.seasons.is_empty() {
                    Some(SearchNote::NothingWanted)
                } else {
                    Some(SearchNote::NothingFound)
                };
            };
            match self
                .ask(hunt, named, ask, asked, &mut begun.rejected)
                .await?
            {
                Answer::Heard { picks, deeper } => {
                    begun.picks.grabbed += picks.grabbed;
                    begun.picks.delayed |= picks.delayed;
                    if self.misses.goes_on() {
                        self.wait(key, begun);
                        return Ok(Ran::Later);
                    }
                    begun.heard(ask, deeper);
                }
                Answer::Silence if search.asker == Asker::Person => {
                    break Some(SearchNote::NoIndexerAnswered);
                }
                Answer::Postponed | Answer::Silence => {
                    self.wait(key, begun);
                    return Ok(Ran::Wait);
                }
            }
        };
        self.over(&search, begun.picks.grabbed, note, begun.rejected.json())
            .await
    }

    /// Keeps the search as it stands for the next step.
    fn wait(&mut self, key: (SeriesId, SearchScope, Timestamp), begun: Begun) {
        let misses = self.misses.next_step();
        self.searching.insert(key, Begun { misses, ..begun });
    }

    /// Takes the search out of the queue, with the episodes it grabbed and why it grabbed none or
    /// not all. A search whose row is gone, of a show that was removed, is over all the same.
    async fn over(
        &self,
        search: &SeriesSearch,
        grabbed: u32,
        note: Option<SearchNote>,
        rejected: Option<String>,
    ) -> Result<Ran, Stopped> {
        let now = self.app.series().clock().now();
        let finished = self
            .app
            .store()
            .record_series_search(search.id, now, grabbed, note, rejected)
            .await;
        Ok(match finished.reached("finish a search")? {
            Some(_) => Ran::Over,
            None => Ran::Wait,
        })
    }

    /// Asks the indexers for `ask` of the show as `hunt` read it, by each of its [`requests`] until
    /// every episode it is for has a pick, and grabs what is chosen of every page read. Each page
    /// is one of the step's `asked`.
    async fn ask(
        &mut self,
        hunt: Box<Hunt>,
        named: Named,
        ask: Ask,
        asked: &mut usize,
        rejected: &mut Sample,
    ) -> Result<Answer, Stopped> {
        let wanted = ask.sought(&hunt);
        if wanted.is_empty() {
            return Ok(Answer::Heard {
                picks: Picks::default(),
                deeper: false,
            });
        }
        let (requests, omitted) = requests(&hunt, ask, &wanted);
        let mut cut = omitted;
        let mut posts: Vec<Post> = Vec::new();
        let mut marked = false;
        let mut silent = false;
        for request in requests {
            match self
                .read(request, &hunt, named, &wanted, asked, &mut posts)
                .await
            {
                Pages::Postponed => return Ok(Answer::Postponed),
                Pages::Silence => {
                    silent = true;
                    continue;
                }
                Pages::Refused => {}
                Pages::Read { ran_out } => cut |= ran_out,
            }
            if !marked {
                self.mark_searched(&hunt, &wanted).await?;
                marked = true;
            }
            if self.picked(&hunt, named, &posts, &wanted) {
                cut = false;
                silent = false;
                break;
            }
        }
        if silent && posts.is_empty() {
            return Ok(Answer::Silence);
        }
        let numbers = &hunt.wants.numbers;
        let deeper = cut
            && ((omitted && numbers.scene().maps_seasons())
                || offers(&posts, |_| false)
                    .iter()
                    .any(|offer| choose::is_numbered_release(&hunt.show, numbers, offer)));
        let picks = self.grab_best(hunt, named, &posts, Some(rejected)).await?;
        Ok(Answer::Heard { picks, deeper })
    }

    /// Reads the answer to `request` onto `posts`, a page at a time. A page is read while an episode
    /// of `wanted` has no pick on the pages before it and the indexers have more, up to
    /// [`PAGES_PER_SEARCH`].
    async fn read(
        &self,
        mut request: Request,
        hunt: &Hunt,
        named: Named,
        wanted: &[(u16, u16)],
        asked: &mut usize,
        posts: &mut Vec<Post>,
    ) -> Pages {
        let before = posts.len();
        for page in 0..PAGES_PER_SEARCH {
            if *asked >= SEARCHES_PER_STEP {
                return Pages::Postponed;
            }
            *asked += 1;
            request.offset = Some(u32::try_from(posts.len() - before).unwrap_or(u32::MAX));
            let searched = self
                .app
                .indexers()
                .search(Search {
                    snap: &self.snap,
                    request: &request,
                    scope: Scope::All,
                    who: &self.who,
                })
                .await;
            let found = match searched.found {
                Ok(found) => found,
                Err(failure) if page == 0 => {
                    let mut failed = searched.failed.iter();
                    if failed.any(|(_, failure)| failure.refuses_request()) {
                        return Pages::Refused;
                    }
                    tracing::debug!(show = %hunt.title, status = failure.status, "no indexer answered a search");
                    return Pages::Silence;
                }
                Err(failure) => {
                    tracing::debug!(show = %hunt.title, status = failure.status, page, "no indexer answered a later page of a search");
                    return Pages::Read { ran_out: true };
                }
            };
            let more = found.has_more();
            posts.extend(found.posts);
            if !more || self.picked(hunt, named, posts, wanted) {
                return Pages::Read { ran_out: false };
            }
        }
        Pages::Read { ran_out: true }
    }

    /// Notes that the indexers were asked for the episodes `wanted` of the show now.
    async fn mark_searched(&self, hunt: &Hunt, wanted: &[(u16, u16)]) -> Result<(), Stopped> {
        let episodes = wanted
            .iter()
            .filter_map(|key| hunt.episodes.get(key).copied())
            .collect();
        let now = self.app.series().clock().now();
        self.app
            .store()
            .mark_series_searched(episodes, now)
            .await
            .reached("mark the episodes searched")?;
        Ok(())
    }

    /// Whether no release named `title` may be chosen for the show: it is blocked, or taken. For an
    /// episode a person named, `hunt` has the taken ones among the blocked.
    fn is_out(&self, hunt: &Hunt, named: Named, title: &str) -> bool {
        let own = matches!(named, Named::Episode(_));
        hunt.blocked.contains(title) || (!own && self.taken.contains(title))
    }

    /// `posts` as offers to the show: blocked are those it may not have, those that no indexer has any
    /// more and those that `failed`, by title.
    fn offers(
        &self,
        hunt: &Hunt,
        named: Named,
        posts: &[Post],
        failed: &HashSet<String>,
    ) -> Vec<Offer> {
        let mut offers = offers(posts, |title| {
            self.is_out(hunt, named, title) || failed.contains(title)
        });
        for (offer, post) in offers.iter_mut().zip(posts) {
            offer.blocked |= self.misses.lack(self.gone, post);
        }
        offers
    }

    /// The releases of `offers` to grab for the show, as [`choose`](choose::choose) picks them now.
    fn choose(&self, hunt: &Hunt, offers: &[Offer]) -> Vec<Pick> {
        let now = self.app.series().clock().now().secs();
        choose::choose_with_history(&hunt.show, &hunt.wants, offers, now, |offer| {
            self.history.score(offer)
        })
    }

    /// Whether the choice of `posts` for the show has a pick for each of `wanted`. A pick below the
    /// resolution that is wanted does not count: the next page may have a better one, which would
    /// be another grab later.
    fn picked(&self, hunt: &Hunt, named: Named, posts: &[Post], wanted: &[(u16, u16)]) -> bool {
        let offers = self.offers(hunt, named, posts, &HashSet::new());
        let below = |resolution| hunt.show.wish.resolution.below(resolution);
        let picked: HashSet<(u16, u16)> = self
            .choose(hunt, &offers)
            .into_iter()
            .filter(|pick| !below(pick.quality.resolution))
            .flat_map(|pick| pick.episodes)
            .collect();
        wanted.iter().all(|key| picked.contains(key))
    }

    /// Reads each enabled indexer's newest TV releases and grabs, for every show, what it wants of
    /// them. Says whether the indexers were asked: nothing is asked while no show wants
    /// anything and no file could be replaced.
    pub(super) async fn feed(&mut self) -> Result<bool, Stopped> {
        self.misses = Misses::default();
        if !has_indexer(&self.snap) {
            return Ok(false);
        }
        let now = self.app.series().clock().now();
        let shows = self.app.store().series_with_openings(now).await;
        let shows = shows.reached("read which shows want something")?;
        let shows = shows.unwrap_or_default();
        if shows.is_empty() {
            return Ok(false);
        }
        self.learn().await?;
        let mut wanting = Vec::new();
        for show in shows {
            if self.locations.ready(show.get())
                && let Looked::Watched(hunt) = self.look(show, Named::Wants).await?
                && !hunt.is_content()
            {
                wanting.push(hunt);
            }
        }
        if wanting.is_empty() {
            return Ok(false);
        }
        let request = feed_request();
        let snap = Arc::clone(&self.snap);
        let mut posts: Vec<Post> = Vec::new();
        for indexer in snap
            .settings
            .indexers
            .iter()
            .filter(|indexer| indexer.enabled)
        {
            let only = [indexer.id.get()];
            let searched = self
                .app
                .indexers()
                .search(Search {
                    snap: &snap,
                    request: &request,
                    scope: Scope::Only(&only),
                    who: &self.who,
                })
                .await;
            match searched.found {
                Ok(found) => posts.extend(found.posts),
                Err(failure) => {
                    tracing::debug!(
                        indexer = only[0],
                        status = failure.status,
                        "an indexer's newest releases could not be read"
                    );
                }
            }
        }
        for hunt in wanting {
            self.grab_best(hunt, Named::Wants, &posts, None).await?;
        }
        Ok(true)
    }

    /// Grabs what the show, as `hunt` read it, wants of `posts`: the best release of each episode
    /// or season, as `choose` picks them. A release that none of its copies could be had of is
    /// left out and the rest chosen again, so that the next best is tried in the same step. The
    /// picks of one choice hold no episode twice, each grab is recorded with its job, and the
    /// show is read again, by the same rules, before the next choice, so an episode is never
    /// grabbed twice. Says how many episodes the grabbed releases hold.
    async fn grab_best(
        &mut self,
        mut hunt: Box<Hunt>,
        named: Named,
        posts: &[Post],
        mut rejected: Option<&mut Sample>,
    ) -> Result<Picks, Stopped> {
        let mut failed: HashSet<String> = HashSet::new();
        let mut outcome = Picks::default();
        loop {
            let offers = self.offers(&hunt, named, posts, &failed);
            let picks = self.choose(&hunt, &offers);
            if let Some(sample) = rejected.take() {
                let now = self.app.series().clock().now().secs();
                sample.consider(&hunt.show.wish, &offers, |offer| {
                    choose::assess(&hunt.show, &hunt.wants, offer, now).err()
                });
            }
            if failed.is_empty() && hunt.show.wish.resolution.rules().delay() > 0 {
                let now = self.app.series().clock().now().secs();
                let later = choose::delayed(&hunt.show, &hunt.wants, &offers, now);
                let times: Vec<_> = later
                    .into_iter()
                    .filter_map(|(key, at)| Some((*hunt.episodes.get(&key)?, at)))
                    .collect();
                if !times.is_empty() {
                    outcome.delayed |= self
                        .app
                        .store()
                        .delay_episodes(times)
                        .await
                        .reached("schedule delayed episodes")?
                        .is_some();
                }
            }
            if picks.is_empty() {
                return Ok(outcome);
            }
            let mut unhad = 0;
            for pick in &picks {
                let Some(post) = posts.get(pick.offer) else {
                    continue;
                };
                if self.grab(&hunt, post, pick).await? {
                    outcome.grabbed += u32::try_from(pick.episodes.len()).unwrap_or(u32::MAX);
                } else {
                    failed.extend(post.copies().map(|copy| copy.item.title.clone()));
                    unhad += 1;
                }
            }
            if unhad == 0 {
                return Ok(outcome);
            }
            let Looked::Watched(again) = self.look(hunt.id, named).await? else {
                return Ok(outcome);
            };
            hunt = again;
        }
    }

    /// Grabs the pick, from the first copy of its post that can be had, as a job and the grab
    /// that names it, written together. `false` when no copy could be had or the job could not be
    /// added, and the episodes stay wanted. A release the add path refused, a duplicate that
    /// `no_dupes` discards, is blocked: another fetch of it would be refused the same way.
    async fn grab(&mut self, hunt: &Hunt, post: &Post, pick: &Pick) -> Result<bool, Stopped> {
        let store = self.app.store();
        let mut copies = Vec::new();
        for entry in post.copies() {
            if !(self.misses).may_ask(self.gone, entry.indexer, entry.release) {
                continue;
            }
            if let Some(Some(row)) = store
                .release_by_id(entry.release)
                .await
                .reached("read a release")?
            {
                copies.push(row);
            }
        }
        if copies.is_empty() {
            return Ok(false);
        }
        let category = self.snap.settings.series.category.as_str();
        let for_show = SeriesPick {
            scene: hunt.wants.numbers.scene().clone().into(),
            series: hunt.id,
            quality: pick.quality,
            revision: pick.revision,
            episodes: pick
                .episodes
                .iter()
                .filter_map(|key| hunt.episodes.get(key).copied())
                .collect(),
            grabbed: self.app.series().clock().now(),
        };
        let grabbed = release::grab_first(
            self.app,
            &self.snap,
            &copies,
            Some(category),
            GrabOrigin::Series,
            &self.who,
            Some(LibraryPick::Series(for_show)),
        )
        .await;
        let grabbed = match grabbed {
            Ok(grabbed) => grabbed,
            Err(error) => {
                let title = &post.best().item.title;
                tracing::warn!(show = %hunt.title, release = %title, %error, "a release of a show could not be grabbed");
                let now = self.app.series().clock().now();
                self.misses.note(self.gone, &copies, &error, now);
                if let GrabError::Failed(Refused::NotAdded(reason)) = &error {
                    let reason = format!("not added: {reason}");
                    store
                        .block_series_title(hunt.id, title, &reason, now)
                        .await
                        .reached("block a release")?;
                }
                return Ok(false);
            }
        };
        self.taken.insert(grabbed.release.title.clone());
        self.taken
            .extend(post.copies().map(|copy| copy.item.title.clone()));
        tracing::info!(show = %hunt.title, release = %grabbed.release.title, job = %grabbed.job, "a release of a show was grabbed");
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use fusenet_tv::choose::{ResolutionFilter, SeasonFacts, Wants};
    use fusenet_tv::upgrade::Wish;
    use fusenet_tv::{AirDate, Listed, Numbers};

    use super::*;
    use crate::domain::EpisodeId;

    const SHOW: SeriesId = SeriesId::new(7);

    fn show(tvdb: Option<u32>, tvmaze: Option<u32>) -> Show {
        Show {
            keys: vec!["theoffice".to_owned()],
            doubtful: Vec::new(),
            tvdb,
            tvmaze,
            year: None,
            country: None,
            wish: Wish {
                resolution: ResolutionFilter::Any,
                upgrade: false,
            },
        }
    }

    /// A show whose episodes are `(season, number)` with the row `season * 100 + number`, of
    /// which `wanted` are wanted, and whose seasons have `monitored` episodes and have aired
    /// or not as `aired` says.
    fn hunting(
        episodes: &[(u16, u16)],
        wanted: &[(u16, u16)],
        seasons: &[(u16, u32, bool)],
    ) -> Hunt {
        Hunt {
            id: SHOW,
            title: "The Office".to_owned(),
            other_titles: Vec::new(),
            folder: "The Office (2005)".to_owned(),
            show: show(Some(73244), Some(526)),
            wants: Wants {
                episodes: wanted.iter().copied().collect::<BTreeSet<_>>(),
                held: BTreeMap::new(),
                seasons: seasons
                    .iter()
                    .map(|&(season, monitored, aired)| (season, SeasonFacts { monitored, aired }))
                    .collect(),
                numbers: Numbers::default(),
            },
            sought: wanted.iter().copied().collect(),
            episodes: episodes
                .iter()
                .map(|&(season, number)| {
                    (
                        (season, number),
                        EpisodeId::new(i64::from(season) * 100 + i64::from(number)),
                    )
                })
                .collect::<BTreeMap<_, _>>(),
            blocked: HashSet::new(),
        }
    }

    /// Everything a search asks when each ask is heard and grabs nothing. The seasons `cut` run
    /// out of pages.
    fn asks(scope: SearchScope, hunt: &Hunt, cut: &[u16]) -> Vec<Ask> {
        let mut begun = Begun::default();
        let mut asked = Vec::new();
        while let Some(ask) = next(scope, hunt, &begun) {
            assert!(!asked.contains(&ask), "{ask:?} is asked twice");
            asked.push(ask);
            let deeper = matches!(ask, Ask::Season(season) if cut.contains(&season));
            begun.heard(ask, deeper);
        }
        asked
    }

    #[test]
    fn a_show_is_asked_for_season_by_season_the_seasons_that_want_something() {
        let hunt = hunting(
            &[(1, 1), (1, 2), (2, 1), (3, 1)],
            &[(1, 1), (1, 2), (3, 1)],
            &[(1, 2, true), (2, 1, true), (3, 1, true)],
        );
        assert_eq!(
            asks(SearchScope::Show, &hunt, &[]),
            [Ask::Season(1), Ask::Episode(3, 1)]
        );
        let nothing = hunting(&[(1, 1)], &[], &[(1, 1, true)]);
        assert_eq!(asks(SearchScope::Show, &nothing, &[]), []);
    }

    #[test]
    fn a_season_whose_pages_ran_out_is_asked_for_each_episode_it_still_wants() {
        let all = [(1, 1), (1, 2), (2, 1), (2, 2)];
        let hunt = hunting(&all, &all, &[(1, 2, true), (2, 2, true)]);
        let season_one = [Ask::Season(1), Ask::Episode(1, 1), Ask::Episode(1, 2)];
        assert_eq!(asks(SearchScope::Season(1), &hunt, &[1]), season_one);
        assert_eq!(
            asks(SearchScope::Show, &hunt, &[1]),
            [&season_one[..], &[Ask::Season(2)]].concat()
        );
        let mut begun = Begun::default();
        begun.heard(Ask::Season(1), true);
        let left = hunting(&all, &[(1, 2)], &[(1, 2, true), (2, 2, true)]);
        assert_eq!(
            next(SearchScope::Season(1), &left, &begun),
            Some(Ask::Episode(1, 2)),
            "the first was grabbed meanwhile"
        );
    }

    #[test]
    fn a_season_that_wants_more_than_one_episode_is_one_ask_whether_a_pack_could_be_taken_or_not() {
        let all = [(1, 1), (1, 2), (1, 3)];
        for (what, wanted, seasons) in [
            ("a pack could be taken", &all[..], [(1, 3, true)]),
            (
                "it has an episode to come",
                &[(1, 1), (1, 3)][..],
                [(1, 3, false)],
            ),
            (
                "an episode of it is had",
                &[(1, 1), (1, 3)][..],
                [(1, 3, true)],
            ),
        ] {
            let hunt = hunting(&all, wanted, &seasons);
            assert_eq!(
                asks(SearchScope::Season(1), &hunt, &[]),
                [Ask::Season(1)],
                "{what}"
            );
        }
        let all: Vec<(u16, u16)> = (1..=170).map(|number| (1, number)).collect();
        assert_eq!(
            asks(
                SearchScope::Season(1),
                &hunting(&all, &all, &[(1, 171, false)]),
                &[]
            ),
            [Ask::Season(1)],
            "a season of more episodes than a step asks for is one ask too"
        );
    }

    #[test]
    fn a_season_that_wants_one_episode_asks_for_the_episode_and_one_that_wants_none_for_nothing() {
        let hunt = hunting(
            &[(1, 1), (1, 2), (2, 1)],
            &[(1, 2)],
            &[(1, 2, true), (2, 1, true)],
        );
        assert_eq!(
            asks(SearchScope::Season(1), &hunt, &[]),
            [Ask::Episode(1, 2)]
        );
        assert_eq!(asks(SearchScope::Season(2), &hunt, &[]), []);
        assert_eq!(asks(SearchScope::Season(9), &hunt, &[]), []);
    }

    #[test]
    fn an_ask_is_for_the_episodes_it_names_that_are_wanted() {
        let hunt = hunting(
            &[(1, 1), (1, 2), (2, 1)],
            &[(1, 1), (2, 1)],
            &[(1, 2, true), (2, 1, true)],
        );
        assert_eq!(Ask::Season(1).sought(&hunt), [(1, 1)]);
        assert_eq!(Ask::Season(3).sought(&hunt), []);
        assert_eq!(Ask::Episode(2, 1).sought(&hunt), [(2, 1)]);
        assert_eq!(Ask::Episode(1, 2).sought(&hunt), []);
    }

    #[test]
    fn an_episode_search_asks_for_the_episode_if_it_is_still_wanted() {
        let hunt = hunting(&[(1, 1), (1, 2)], &[(1, 2)], &[(1, 2, true)]);
        assert_eq!(
            asks(SearchScope::Episode(EpisodeId::new(102)), &hunt, &[]),
            [Ask::Episode(1, 2)]
        );
        assert_eq!(
            asks(SearchScope::Episode(EpisodeId::new(101)), &hunt, &[]),
            [],
            "an episode that is had, fetched or not monitored"
        );
        assert_eq!(
            asks(SearchScope::Episode(EpisodeId::new(999)), &hunt, &[]),
            [],
            "an episode the show does not have"
        );
    }

    #[test]
    fn a_show_is_asked_for_by_its_tvdb_id_and_by_its_tvmaze_id_when_it_has_no_other() {
        let by_tvdb = request(&show(Some(73244), Some(526)), "The Office", Ask::Season(2));
        assert_eq!(by_tvdb.function, Function::TvSearch);
        assert_eq!(by_tvdb.categories, [5000]);
        assert_eq!((by_tvdb.ids.tvdb, by_tvdb.ids.tvmaze), (Some(73244), None));
        assert_eq!(by_tvdb.query, None);
        assert_eq!(by_tvdb.season, Some(Season(2)));
        assert_eq!(by_tvdb.episode, None);

        let by_tvmaze = request(&show(None, Some(526)), "The Office", Ask::Episode(1, 3));
        assert_eq!(
            (by_tvmaze.ids.tvdb, by_tvmaze.ids.tvmaze),
            (None, Some(526))
        );
        assert_eq!(by_tvmaze.query, None);
        assert_eq!(by_tvmaze.season, Some(Season(1)));
        assert_eq!(by_tvmaze.episode, Some(Episode::Number(3)));
    }

    #[test]
    fn a_show_with_no_id_is_asked_for_by_its_title() {
        let by_title = request(&show(None, None), "The Office", Ask::Episode(0, 1));
        assert!(by_title.ids.is_empty());
        assert_eq!(by_title.query.as_deref(), Some("The Office"));
        assert_eq!(by_title.season, Some(Season(0)));
    }

    /// What the requests of `ask` say, one text each.
    fn asked_of(hunt: &Hunt, ask: Ask) -> (Vec<String>, bool) {
        let (requests, left_out) = requests(hunt, ask, &ask.sought(hunt));
        let said = requests.iter().map(|request| {
            let what = if request.function == Function::Search {
                "search"
            } else {
                "tvsearch"
            };
            let mut said = format!("{what} {:?}", request.categories);
            for part in [
                request.query.clone(),
                request.ids.tvdb.map(|id| format!("tvdb {id}")),
                request.season.map(|season| format!("season {season}")),
                request.episode.map(|episode| format!("ep {episode}")),
            ] {
                said.extend(part.map(|part| format!(", {part}")));
            }
            said
        });
        (said.collect(), left_out)
    }

    /// `hunt`, numbered by `scheme`, with an episode a week from `from` on.
    fn numbered(mut hunt: Hunt, scheme: Scheme, from: &str) -> Hunt {
        let first = AirDate::parse_iso(from).unwrap();
        let listed = (0..)
            .zip(hunt.episodes.keys())
            .map(|(week, &(season, number))| Listed {
                season,
                number: Some(number),
                airdate: first.plus_days(week * 7),
                aired: None,
            });
        hunt.wants.numbers = Numbers::new(scheme, listed);
        hunt
    }

    #[test]
    fn a_daily_shows_episode_is_asked_for_by_its_day_and_then_by_its_number() {
        let hunt = |wanted: &[(u16, u16)]| {
            let all = [(9, 1), (9, 2), (9, 3), (9, 4)];
            numbered(
                hunting(&all, wanted, &[(9, 4, true)]),
                Scheme::Daily,
                "2023-12-26",
            )
        };
        assert_eq!(
            asked_of(&hunt(&[(9, 3)]), Ask::Episode(9, 3)),
            (
                vec![
                    "tvsearch [5000], tvdb 73244, season 2024, ep 01/09".to_owned(),
                    "tvsearch [5000], tvdb 73244, season 9, ep 3".to_owned(),
                ],
                false
            )
        );
        assert_eq!(
            asked_of(&hunt(&[(9, 1), (9, 2), (9, 3)]), Ask::Season(9)),
            (
                vec![
                    "tvsearch [5000], tvdb 73244, season 2024".to_owned(),
                    "tvsearch [5000], tvdb 73244, season 2023".to_owned(),
                    "tvsearch [5000], tvdb 73244, season 9".to_owned(),
                ],
                false
            ),
            "a year at a time, the latest first"
        );
        let by_year = numbered(
            hunting(
                &[(2024, 1), (2024, 2)],
                &[(2024, 1), (2024, 2)],
                &[(2024, 2, true)],
            ),
            Scheme::Daily,
            "2024-01-02",
        );
        assert_eq!(
            asked_of(&by_year, Ask::Season(2024)).0,
            ["tvsearch [5000], tvdb 73244, season 2024"],
            "a season that is its year is asked for once"
        );
    }

    /// The years that are not asked for leave the search one that has to go on by episode.
    #[test]
    fn a_season_of_many_years_is_asked_for_by_its_last_two() {
        let all: Vec<(u16, u16)> = (1..=120).map(|number| (1, number)).collect();
        let hunt = numbered(
            hunting(&all, &all, &[(1, 120, true)]),
            Scheme::Daily,
            "2021-01-05",
        );
        let (asked, left_out) = asked_of(&hunt, Ask::Season(1));
        assert_eq!(asked.len(), 3, "{asked:?}");
        assert!(left_out);
        assert!(asked[0].ends_with("season 2023") && asked[1].ends_with("season 2022"));
    }

    #[test]
    fn an_anime_is_asked_for_by_its_title_and_its_count_and_then_by_its_number() {
        let all = [(0, 1), (1, 1), (1, 2), (2, 1), (2, 2)];
        let mut hunt = numbered(
            hunting(&all, &[(0, 1), (2, 1)], &[(2, 2, true)]),
            Scheme::Absolute,
            "2023-01-03",
        );
        hunt.title = "Star Kitchen: It's Hot! (2019)".to_owned();
        assert_eq!(
            asked_of(&hunt, Ask::Episode(2, 1)).0,
            [
                "search [5070], Star Kitchen Its Hot 03",
                "tvsearch [5000], tvdb 73244, season 2, ep 1"
            ]
        );
        assert_eq!(
            asked_of(&hunt, Ask::Season(2)).0,
            [
                "search [5070], Star Kitchen Its Hot",
                "tvsearch [5000], tvdb 73244, season 2"
            ]
        );
        assert_eq!(
            asked_of(&hunt, Ask::Episode(0, 1)).0,
            ["tvsearch [5000], tvdb 73244, season 00, ep 1"],
            "a special has no number of the count"
        );
        hunt.title = "!?".to_owned();
        assert_eq!(
            asked_of(&hunt, Ask::Season(2)).0.len(),
            1,
            "no words to ask by"
        );
    }

    /// What an anime costs an indexer: one request while its own title finds it, one more for each of
    /// at most two others, and the one by season. Every other show costs what it did.
    #[test]
    fn an_anime_is_asked_for_by_its_other_titles_after_its_own_and_no_other_show_is() {
        let all = [(1, 1), (1, 2)];
        let hunt = |scheme| {
            let mut hunt = numbered(hunting(&all, &all, &[(1, 2, true)]), scheme, "2024-01-02");
            hunt.other_titles = vec!["Hoshi no Daidokoro".to_owned(), "Kitchen-Star!".to_owned()];
            hunt
        };
        assert_eq!(
            asked_of(&hunt(Scheme::Absolute), Ask::Episode(1, 2)).0,
            [
                "search [5070], The Office 02",
                "search [5070], Hoshi no Daidokoro 02",
                "search [5070], Kitchen Star 02",
                "tvsearch [5000], tvdb 73244, season 1, ep 2"
            ]
        );
        assert_eq!(asked_of(&hunt(Scheme::Absolute), Ask::Season(1)).0.len(), 4);
        for scheme in [Scheme::Seasons, Scheme::Daily] {
            let mut plain = hunt(scheme);
            plain.other_titles.clear();
            for ask in [Ask::Episode(1, 2), Ask::Season(1)] {
                assert_eq!(
                    asked_of(&hunt(scheme), ask),
                    asked_of(&plain, ask),
                    "{scheme}"
                );
            }
        }
    }

    #[test]
    fn the_words_of_a_title_are_what_a_release_name_has_of_it() {
        for (title, words) in [
            ("Star Kitchen", "Star Kitchen"),
            ("Star Kitchen (2019)", "Star Kitchen"),
            ("Star × Kitchen", "Star Kitchen"),
            ("86", "86"),
            ("(2019)", "2019"),
            ("Kaiju No. 8", "Kaiju No 8"),
            ("Chef\u{2019}s Star", "Chefs Star"),
            ("Pokémon", "Pokémon"),
            ("", ""),
        ] {
            assert_eq!(search_words(title).trim(), words, "{title}");
        }
    }

    #[test]
    fn the_feed_reads_the_tv_category_and_nothing_else() {
        let feed = feed_request();
        assert_eq!(feed.function, Function::TvSearch);
        assert_eq!(feed.categories, [5000]);
        assert!(feed.ids.is_empty());
        assert_eq!(
            (feed.query, feed.season, feed.episode, feed.limit),
            (None, None, None, None)
        );
    }

    #[test]
    fn each_part_of_a_split_season_is_asked_for_under_its_scene_number() {
        let wanted = [(1, 1), (1, 2), (1, 3)];
        let mut hunt = hunting(&wanted, &wanted, &[(1, 3, true)]);
        hunt.wants.numbers =
            Numbers::with_scene(Scheme::Seasons, [], "S02E01-02 = S01E02".parse().unwrap());
        let mapped = |ask| request(&hunt.show, &hunt.title, ask);
        assert_eq!(
            requests(&hunt, Ask::Season(1), &wanted),
            (vec![mapped(Ask::Season(1)), mapped(Ask::Season(2))], false)
        );
        assert_eq!(
            requests(&hunt, Ask::Episode(1, 3), &[(1, 3)]),
            (vec![mapped(Ask::Episode(2, 2))], false)
        );
    }
}
