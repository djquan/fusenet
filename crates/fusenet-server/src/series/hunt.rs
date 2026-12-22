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
//! A search asks for a season that wants more than one episode, and for the episode otherwise. It
//! reads the indexers' answer a page at a time, the newest releases first, while an episode it
//! wants is not on the pages read and more pages are there, up to [`PAGES_PER_SEARCH`]. A season
//! whose answer ran past that, with releases of the show numbered by episode or season on its
//! pages, is asked for each episode it still wants; a show whose releases are all dated (a talk
//! show) is asked for no episode, as no dated release is taken. A search of a show asks for each
//! season that wants something, and is one search with one result. A step asks the indexers at
//! most [`SEARCHES_PER_STEP`] times, a page being one ask; a search that the step's asks ran out
//! on goes on in the next step, from the ask that was cut short.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use fusenet_newznab::{Episode, Function, Request, Season};
use fusenet_tv::choose::{self, Offer, Pick, Show, Wants};

use super::model::Named;
use super::watch::{Reach, Stopped};
use super::{Hunt, SeriesError, TV_NEWZNAB_CATEGORY};
use crate::app::AppState;
use crate::domain::{Asker, GrabOrigin, SearchNote, SeriesId, Timestamp};
use crate::indexers::Who;
use crate::indexers::aggregate::{Post, Scope, Search};
use crate::release::{self, GrabError, Refused};
use crate::settings::Snapshot;
use crate::store::{SearchScope, SeriesPick, SeriesSearch};

/// How many times one step asks the indexers for a search: each page of an answer is one ask.
pub(super) const SEARCHES_PER_STEP: usize = 20;

/// How many pages of an answer one search reads at most.
const PAGES_PER_SEARCH: usize = 5;

/// How many searches of the queue are read at a time.
const QUEUE_READ: u32 = 100;

/// How long a release that was grabbed for a show is taken: a release that two shows' names both
/// fit is never grabbed again for the other while the feeds still list it.
const TAKEN_FOR_SECS: i64 = 14 * 86_400;

/// Since when a release that was grabbed is taken at `now`.
fn taken_since(now: Timestamp) -> Timestamp {
    Timestamp::from_secs(now.secs() - TAKEN_FOR_SECS)
}

/// How long a release its indexer did not have is not asked for again. It costs one of the
/// indexer's grabs each time, and a feed may list it for days.
const GONE_FOR_SECS: i64 = 86_400;

/// The releases that their indexers did not have, by row, each with when it was asked for.
pub(super) type Gone = HashMap<i64, Timestamp>;

/// Whether any indexer is on, to be asked.
pub(super) fn has_indexer(snapshot: &Snapshot) -> bool {
    let mut indexers = snapshot.settings.indexers.iter();
    indexers.any(|indexer| indexer.enabled)
}

/// One search of the indexers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Ask {
    /// Everything of one season.
    Season(u16),
    /// One episode: its season and its number.
    Episode(u16, u16),
}

impl Ask {
    /// The episodes of `wants` that the ask is for.
    fn wanted(self, wants: &Wants) -> Vec<(u16, u16)> {
        match self {
            Self::Season(season) => wants.in_season(season),
            Self::Episode(season, number) => wants
                .episodes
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
    /// The episodes that the releases it grabbed hold.
    grabbed: u32,
}

impl Begun {
    /// Notes what came of `ask`.
    fn heard(&mut self, ask: Ask, grabbed: u32, deeper: bool) {
        self.grabbed += grabbed;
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

/// What the search `scope` of the show asks next, from what the show wants now and what the
/// search has asked. A show is asked for season by season, each season that wants something. A
/// season that wants one episode is asked for that episode, and one that wants more as a whole;
/// when its pages ran out, each episode it still wants is asked for too. `None` once nothing is
/// left to ask.
fn next(scope: SearchScope, hunt: &Hunt, begun: &Begun) -> Option<Ask> {
    let wants = &hunt.wants;
    let seasons: BTreeSet<u16> = match scope {
        SearchScope::Show => wants.episodes.iter().map(|(season, _)| *season).collect(),
        SearchScope::Season(season) => [season].into(),
        SearchScope::Episode(episode) => {
            let (key, _) = hunt.episodes.iter().find(|(_, id)| **id == episode)?;
            let left = wants.episodes.contains(key) && !begun.episodes.contains(key);
            return left.then_some(Ask::Episode(key.0, key.1));
        }
    };
    seasons.into_iter().find_map(|season| {
        let wanted = wants.in_season(season);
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

/// The request that reads an indexer's newest TV releases.
pub(super) fn feed_request() -> Request {
    let mut request = Request::new(Function::TvSearch);
    request.categories = vec![TV_NEWZNAB_CATEGORY];
    request
}

/// The posts as `choose` reads them, one offer for each, in the same order. A post is blocked
/// when `is_blocked` says so of the title of any of its copies.
pub(super) fn offers(posts: &[Post], is_blocked: impl Fn(&str) -> bool) -> Vec<Offer> {
    posts
        .iter()
        .map(|post| {
            let best = post.best();
            Offer {
                indexer: best.indexer,
                priority: best.priority,
                guid: best.item.guid.clone(),
                title: best.item.title.clone(),
                size: best.item.size.unwrap_or(0),
                posted: best.item.posted,
                tvdb: best.item.ids.tvdb,
                tvmaze: best.item.ids.tvmaze,
                blocked: post.copies().any(|copy| is_blocked(&copy.item.title)),
            }
        })
        .collect()
}

/// What came of asking the indexers.
enum Answer {
    /// Some indexer answered, and the releases grabbed of what they listed hold this many
    /// episodes. `deeper`
    /// when a search of each episode asked for could find what the pages read lack: the pages
    /// ended before every episode was on them (the search read [`PAGES_PER_SEARCH`], or a later
    /// page had no answer), and they held releases of the show numbered by episode or season,
    /// which [`choose`] can take.
    Heard { grabbed: u32, deeper: bool },
    /// The step's asks ran out before the search had read what it needs. Nothing was grabbed.
    Postponed,
    /// No indexer answered the first page, and none refused the request, which is an answer.
    Silence,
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
    /// It stays in the queue, and no more searches are run in this step.
    Wait,
}

/// One step's looking: what it has asked and what it has grabbed.
pub(super) struct Hunter<'a> {
    app: &'a AppState,
    snap: Arc<Snapshot>,
    who: Who,
    /// The titles of the releases that were grabbed for a show lately, and those this step grabs:
    /// no show takes a release another has.
    taken: HashSet<String>,
    gone: &'a mut Gone,
    searching: &'a mut Searching,
}

impl<'a> Hunter<'a> {
    pub(super) async fn new(
        app: &'a AppState,
        gone: &'a mut Gone,
        searching: &'a mut Searching,
    ) -> Result<Self, Stopped> {
        let now = app.series().clock().now();
        gone.retain(|_, asked| asked.secs() + GONE_FOR_SECS > now.secs());
        let taken = app
            .store()
            .series_grab_titles(taken_since(now), None)
            .await
            .reached("read the grabs of the shows")?
            .unwrap_or_default();
        Ok(Self {
            app,
            snap: app.snapshot(),
            who: Who::default(),
            taken,
            gone,
            searching,
        })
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
            .queue_due_series_searches(now, limit)
            .await
            .reached("queue the searches that are due")?;
        Ok(())
    }

    /// Runs the searches of the queue, those of a person first and then the oldest, until the
    /// queue is empty, the step has asked the indexers [`SEARCHES_PER_STEP`] times, or no
    /// indexer answers one of the watcher's. With no indexer enabled those of a person end
    /// unanswered, and the watcher's are left as they are.
    pub(super) async fn searches(&mut self) -> Result<(), Stopped> {
        let answerable = has_indexer(&self.snap);
        let mut asked = 0;
        loop {
            let Some(queue) = self
                .app
                .store()
                .queued_series_searches(QUEUE_READ)
                .await
                .reached("read the queue of searches")?
            else {
                return Ok(());
            };
            if queue.is_empty() {
                self.searching.clear();
                return Ok(());
            }
            for search in queue {
                if !answerable {
                    match search.asker {
                        Asker::Person => {
                            let note = SearchNote::NoIndexerAnswered;
                            self.over(&search, 0, Some(note)).await?
                        }
                        Asker::Watcher => return Ok(()),
                    };
                    continue;
                }
                if let Ran::Wait = self.run(search, &mut asked).await? {
                    return Ok(());
                }
            }
        }
    }

    /// The show and what is looked for in it now by the rules of `named`. An episode a person
    /// named is looked for whatever became of its releases: it is not held, and the releases it
    /// may not have are only those another show has and those being fetched. Every other look
    /// leaves out the held episodes and the blocked releases.
    async fn look(&self, series: SeriesId, named: Named) -> Result<Looked, Stopped> {
        let mut hunt = match self.app.series().hunt_for(series, named).await {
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
            hunt.blocked = taken;
        } else {
            let held = store.held_series_episodes(series, now).await;
            let Some(held) = held.reached("read the held episodes of a show")? else {
                return Ok(Looked::Unreadable);
            };
            let episodes = &hunt.episodes;
            hunt.wants
                .episodes
                .retain(|key| episodes.get(key).is_none_or(|id| !held.contains(id)));
        }
        Ok(Looked::Watched(hunt))
    }

    /// Asks for each part of the search in turn, until nothing it names is left to ask for, the
    /// step's asks run out, or no indexer answers. A search that waits keeps what it has done,
    /// and goes on from there in the next step.
    async fn run(&mut self, search: SeriesSearch, asked: &mut usize) -> Result<Ran, Stopped> {
        let named = named(&search);
        let key = (search.series, search.scope, search.asked);
        let mut begun = self.searching.remove(&key).unwrap_or_default();
        let note = loop {
            let hunt = match self.look(search.series, named).await? {
                Looked::Watched(hunt) => hunt,
                Looked::Gone => break Some(SearchNote::NothingWanted),
                Looked::Unreadable => {
                    self.searching.insert(key, begun);
                    return Ok(Ran::Wait);
                }
            };
            let Some(ask) = next(search.scope, &hunt, &begun) else {
                break if begun.grabbed > 0 {
                    None
                } else if begun.seasons.is_empty() {
                    Some(SearchNote::NothingWanted)
                } else {
                    Some(SearchNote::NothingFound)
                };
            };
            match self.ask(hunt, named, ask, asked).await? {
                Answer::Heard { grabbed, deeper } => begun.heard(ask, grabbed, deeper),
                Answer::Silence if search.asker == Asker::Person => {
                    break Some(SearchNote::NoIndexerAnswered);
                }
                Answer::Postponed | Answer::Silence => {
                    self.searching.insert(key, begun);
                    return Ok(Ran::Wait);
                }
            }
        };
        self.over(&search, begun.grabbed, note).await
    }

    /// Takes the search out of the queue, with the episodes it grabbed and why it grabbed none or
    /// not all. A search whose row is gone, of a show that was removed, is over all the same.
    async fn over(
        &self,
        search: &SeriesSearch,
        grabbed: u32,
        note: Option<SearchNote>,
    ) -> Result<Ran, Stopped> {
        let now = self.app.series().clock().now();
        let finished = self
            .app
            .store()
            .finish_series_search(search.id, now, grabbed, note)
            .await;
        Ok(match finished.reached("finish a search")? {
            Some(_) => Ran::Over,
            None => Ran::Wait,
        })
    }

    /// Asks the indexers for `ask` of the show as `hunt` read it, a page at a time, and grabs
    /// what is chosen of every page read. A page is read while an episode the ask is for has no
    /// pick on the pages before it and the indexers have more, up to [`PAGES_PER_SEARCH`], and
    /// each page is one of the step's `asked`.
    async fn ask(
        &mut self,
        hunt: Box<Hunt>,
        named: Named,
        ask: Ask,
        asked: &mut usize,
    ) -> Result<Answer, Stopped> {
        let wanted = ask.wanted(&hunt.wants);
        if wanted.is_empty() {
            return Ok(Answer::Heard {
                grabbed: 0,
                deeper: false,
            });
        }
        let mut request = request(&hunt.show, &hunt.title, ask);
        let mut posts: Vec<Post> = Vec::new();
        let mut cut = true;
        for page in 0..PAGES_PER_SEARCH {
            if *asked >= SEARCHES_PER_STEP {
                return Ok(Answer::Postponed);
            }
            *asked += 1;
            request.offset = Some(u32::try_from(posts.len()).unwrap_or(u32::MAX));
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
                Err(_)
                    if page == 0
                        && searched
                            .failed
                            .iter()
                            .any(|(_, failure)| failure.refuses_request()) =>
                {
                    self.mark_searched(&hunt, &wanted).await?;
                    return Ok(Answer::Heard {
                        grabbed: 0,
                        deeper: false,
                    });
                }
                Err(failure) if page == 0 => {
                    tracing::debug!(show = %hunt.title, status = failure.status, "no indexer answered a search");
                    return Ok(Answer::Silence);
                }
                Err(failure) => {
                    tracing::debug!(show = %hunt.title, status = failure.status, page, "no indexer answered a later page of a search");
                    break;
                }
            };
            if page == 0 {
                self.mark_searched(&hunt, &wanted).await?;
            }
            let more = !found.complete && !found.posts.is_empty();
            posts.extend(found.posts);
            if !more || self.picked(&hunt, named, &posts, &wanted) {
                cut = false;
                break;
            }
        }
        let deeper = cut
            && offers(&posts, |_| false)
                .iter()
                .any(|offer| choose::is_numbered_release(&hunt.show, offer));
        let grabbed = self.grab_best(hunt, named, &posts).await?;
        Ok(Answer::Heard { grabbed, deeper })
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

    /// Whether the choice of `posts` for the show has a pick for each of `wanted`.
    fn picked(&self, hunt: &Hunt, named: Named, posts: &[Post], wanted: &[(u16, u16)]) -> bool {
        let offers = offers(posts, |title| self.is_out(hunt, named, title));
        let picked: HashSet<(u16, u16)> = choose::choose(&hunt.show, &hunt.wants, &offers)
            .into_iter()
            .flat_map(|pick| pick.episodes)
            .collect();
        wanted.iter().all(|key| picked.contains(key))
    }

    /// Reads each enabled indexer's newest TV releases and grabs, for every show, what it wants of
    /// them. Says whether the indexers were asked: nothing is asked while no show wants anything.
    pub(super) async fn feed(&mut self) -> Result<bool, Stopped> {
        if !has_indexer(&self.snap) {
            return Ok(false);
        }
        let Some(shows) = self.app.series().list().await.reached("list the shows")? else {
            return Ok(false);
        };
        let mut wanting = Vec::new();
        for show in shows {
            if let Looked::Watched(hunt) = self.look(show.id, Named::Wants).await?
                && !hunt.wants.episodes.is_empty()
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
            self.grab_best(hunt, Named::Wants, &posts).await?;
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
    ) -> Result<u32, Stopped> {
        let mut failed: HashSet<String> = HashSet::new();
        let mut grabbed = 0;
        loop {
            let offers = offers(posts, |title| {
                self.is_out(&hunt, named, title) || failed.contains(title)
            });
            let picks = choose::choose(&hunt.show, &hunt.wants, &offers);
            if picks.is_empty() {
                return Ok(grabbed);
            }
            let mut unhad = 0;
            for pick in &picks {
                let Some(post) = posts.get(pick.offer) else {
                    continue;
                };
                if self.grab(&hunt, post, pick).await? {
                    grabbed += u32::try_from(pick.episodes.len()).unwrap_or(u32::MAX);
                } else {
                    failed.extend(post.copies().map(|copy| copy.item.title.clone()));
                    unhad += 1;
                }
            }
            if unhad == 0 {
                return Ok(grabbed);
            }
            let Looked::Watched(again) = self.look(hunt.id, named).await? else {
                return Ok(grabbed);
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
            if self.gone.contains_key(&entry.release) {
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
            series: hunt.id,
            quality: pick.quality,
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
            Some(for_show),
        )
        .await;
        let grabbed = match grabbed {
            Ok(grabbed) => grabbed,
            Err(error) => {
                let title = &post.best().item.title;
                tracing::warn!(show = %hunt.title, release = %title, %error, "a release of a show could not be grabbed");
                let now = self.app.series().clock().now();
                match &error {
                    GrabError::Failed(Refused::NotAdded(reason)) => {
                        store
                            .block_series_title(
                                hunt.id,
                                title,
                                &format!("not added: {reason}"),
                                now,
                            )
                            .await
                            .reached("block a release")?;
                    }
                    GrabError::Failed(Refused::Sources(sources)) => {
                        let gone = copies
                            .iter()
                            .zip(sources)
                            .filter(|(_, source)| source.failure.release_is_gone())
                            .map(|(copy, _)| (copy.id, now));
                        self.gone.extend(gone);
                    }
                    GrabError::Unknown | GrabError::Store(_) => {}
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

    use super::*;
    use crate::domain::EpisodeId;

    const SHOW: SeriesId = SeriesId::new(7);

    fn show(tvdb: Option<u32>, tvmaze: Option<u32>) -> Show {
        Show {
            keys: vec!["theoffice".to_owned()],
            tvdb,
            tvmaze,
            year: None,
            country: None,
            resolution: ResolutionFilter::Any,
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
            folder: "The Office (2005)".to_owned(),
            show: show(Some(73244), Some(526)),
            wants: Wants {
                episodes: wanted.iter().copied().collect::<BTreeSet<_>>(),
                seasons: seasons
                    .iter()
                    .map(|&(season, monitored, aired)| (season, SeasonFacts { monitored, aired }))
                    .collect(),
            },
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
            begun.heard(ask, 0, deeper);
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
        begun.heard(Ask::Season(1), 1, true);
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
        assert_eq!(Ask::Season(1).wanted(&hunt.wants), [(1, 1)]);
        assert_eq!(Ask::Season(3).wanted(&hunt.wants), []);
        assert_eq!(Ask::Episode(2, 1).wanted(&hunt.wants), [(2, 1)]);
        assert_eq!(Ask::Episode(1, 2).wanted(&hunt.wants), []);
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
}
