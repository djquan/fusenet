//! Looking for the wanted movies: the queue of searches and the indexers' newest movie releases,
//! and the grab of what [`choose`](fusenet_tv::movie::choose) picks from them.
//!
//! A search asks for the movie by its ids, then by its title and year, and then by its title in its
//! own language, until one ask finds a release that is grabbed. An indexer that knows no ids, or
//! knows this release under none, is reached by the title. Each ask reads the answer a page at a
//! time, up to [`PAGES_PER_ASK`], until something on it can be taken that is as wanted. A search that
//! an indexer had ten releases in vain for goes on behind them in the next step ([`Misses`]).
//!
//! A movie that has a file is looked for too, while a better one may replace it
//! (`docs/features/plan.md`, Upgrades and Replace): the feed serves every one of these, a search
//! only one whose file is below what is wanted or that a person asked another file for.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use fusenet_newznab::{Function, Request};
use fusenet_tv::movie::{self, Listed, Pick, Wanted};
use fusenet_tv::tmdb::imdb_number;
use fusenet_tv::upgrade::Held;

use super::{MovieError, MovieView};
use crate::app::AppState;
use crate::collect::decisions::Sample;
use crate::collect::history::History;
use crate::collect::offers::{Gone, Misses, has_indexer, offers, taken_since};
use crate::collect::step::{Picks, Reach, Stopped};
use crate::domain::{Asker, GrabOrigin, MovieId, MovieState, SearchNote, Timestamp};
use crate::indexers::Who;
use crate::indexers::aggregate::{Post, Scope, Search};
use crate::release::{self, GrabError, Refused};
use crate::settings::Snapshot;
use crate::store::{LibraryPick, MoviePick, MovieRow, MovieSearch};

/// The Newznab category movies are listed under.
const MOVIES_NEWZNAB_CATEGORY: u32 = 2000;

/// How many times one step asks the indexers before it begins no other search: each page of an
/// answer is one ask.
const ASKS_PER_STEP: usize = 20;

/// How many pages of an answer one ask reads at most.
const PAGES_PER_ASK: usize = 5;

/// How many searches of the queue are read at a time.
const QUEUE_READ: u32 = 100;

/// The movie as the choice of a release reads it.
pub(super) fn wanted(row: &MovieRow) -> Wanted {
    Wanted {
        tmdb: row.tmdb,
        imdb: row.imdb.as_deref().and_then(imdb_number),
        titles: std::iter::once(&row.title)
            .chain(&row.original)
            .cloned()
            .collect(),
        year: row.year,
        year_was: row.year_was,
        foreign: row.original.is_some(),
        wish: row.wish.clone(),
    }
}

/// What a search asks the indexers for, in turn: the movie by its ids, then by its name and year,
/// then by its name in its own language.
fn requests(row: &MovieRow) -> Vec<Request> {
    let mut by_id = feed_request();
    by_id.ids.tmdb = Some(row.tmdb);
    by_id.ids.imdb = row.imdb.as_deref().and_then(imdb_number);
    let mut asks = vec![by_id];
    for title in std::iter::once(&row.title).chain(&row.original) {
        let Some(words) = search_words(title) else {
            continue;
        };
        let mut by_name = feed_request();
        by_name.function = Function::Search;
        by_name.query = Some(match row.year {
            Some(year) => format!("{words} {year}"),
            None => words,
        });
        if !asks.contains(&by_name) {
            asks.push(by_name);
        }
    }
    asks
}

/// A title as an indexer searches for it: `Spider Man No Way Home`, `Oceans Eleven`. `None` when it
/// leaves nothing.
fn search_words(title: &str) -> Option<String> {
    let plain = title
        .replace('&', " and ")
        .replace(['\'', '\u{2019}', '\u{2018}', '`'], "");
    let words: Vec<&str> = plain
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    (!words.is_empty()).then(|| words.join(" "))
}

/// The request that reads an indexer's newest movie releases.
fn feed_request() -> Request {
    let mut request = Request::new(Function::Movie);
    request.categories = vec![MOVIES_NEWZNAB_CATEGORY];
    request
}

/// A movie that is looked for, and the releases it may not have.
struct Hunt {
    id: MovieId,
    title: String,
    wanted: Wanted,
    /// The file it has, which a release has to beat.
    held: Option<Held>,
    /// The release names it may not have: those that are taken, and for the watcher those that are
    /// blocked for it.
    out: HashSet<String>,
    /// The blocked ones, when a person searches: one is taken when there is no other.
    last_resort: HashSet<String>,
}

/// The searches that wait for the next step, by their movie, with what they asked for in vain.
pub(super) type Searching = HashMap<MovieId, Misses>;

/// What came of a search of the queue.
enum Ran {
    /// It is over, and out of the queue.
    Over,
    /// It stays in the queue and goes on in the next step.
    Later,
    /// It stays in the queue, and no more searches are run in this step.
    Wait,
}

/// What came of one ask.
enum Answer {
    /// Some indexer answered.
    Heard(Vec<Post>),
    /// No indexer answered, and none refused the request, which is an answer.
    Silence,
}

/// One step's looking: what it has asked and what it has grabbed.
pub(super) struct Hunter<'a> {
    locations: crate::collect::Locations,
    app: &'a AppState,
    snap: Arc<Snapshot>,
    who: Who,
    /// The names of the releases that were grabbed for a movie lately, and those this step grabs:
    /// no movie takes a release another has. Read by [`learn`](Self::learn).
    taken: HashSet<String>,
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
        gone.forget(app.movies().clock().now());
        Self {
            app,
            locations,
            snap: app.snapshot(),
            who: Who::default(),
            taken: HashSet::new(),
            learnt: false,
            history: History::default(),
            gone,
            misses: Misses::default(),
            searching,
        }
    }

    /// Reads what was grabbed lately, once, before the first movie is looked at: most steps look at
    /// none.
    async fn learn(&mut self) -> Result<(), Stopped> {
        if self.learnt {
            return Ok(());
        }
        let since = taken_since(self.now());
        let taken = self.app.store().movie_grab_titles(since, None).await;
        let taken = taken.reached("read the grabs of the movies")?;
        self.taken = taken.unwrap_or_default();
        self.history = self
            .app
            .store()
            .release_history(self.app.movies().clock().now())
            .await;
        self.learnt = true;
        Ok(())
    }

    fn now(&self) -> Timestamp {
        self.app.movies().clock().now()
    }

    /// Queues the searches that the schedule says are due (`Store::queue_due_movie_searches`). With
    /// no indexer enabled nothing is queued.
    pub(super) async fn backlog(&self) -> Result<(), Stopped> {
        if !has_indexer(&self.snap) {
            return Ok(());
        }
        let limit = u32::try_from(ASKS_PER_STEP).unwrap_or(u32::MAX);
        self.app
            .store()
            .queue_due_movie_searches_in(self.now(), limit, Some(self.locations.online.clone()))
            .await
            .reached("queue the searches that are due")?;
        Ok(())
    }

    /// Runs the searches of the queue, those of a person first and then the oldest, until the queue
    /// is empty, the step has asked the indexers [`ASKS_PER_STEP`] times, or no indexer answers one
    /// of the watcher's. With no indexer enabled those of a person end unanswered, and the
    /// watcher's are left as they are.
    pub(super) async fn searches(&mut self) -> Result<(), Stopped> {
        if !has_indexer(&self.snap) {
            return self.end_asked(SearchNote::NoIndexerAnswered).await;
        }
        let mut asked = 0;
        let mut later = HashSet::new();
        loop {
            let limit = QUEUE_READ.saturating_add(u32::try_from(later.len()).unwrap_or(u32::MAX));
            let queue = self.app.store().queued_movie_searches(limit).await;
            let mut queue = queue
                .reached("read the queue of searches")?
                .unwrap_or_default();
            queue.retain(|search| !later.contains(&search.id));
            if queue.is_empty() {
                if later.is_empty() {
                    self.searching.clear();
                }
                return Ok(());
            }
            self.learn().await?;
            for search in queue {
                if asked >= ASKS_PER_STEP {
                    return Ok(());
                }
                let (id, movie) = (search.id, search.movie);
                self.misses = self.searching.remove(&movie).unwrap_or_default();
                let ran = self.run(search, &mut asked).await?;
                if !matches!(ran, Ran::Over) {
                    self.searching.insert(movie, self.misses.next_step());
                }
                match ran {
                    Ran::Over => {}
                    Ran::Later => {
                        later.insert(id);
                    }
                    Ran::Wait => return Ok(()),
                }
            }
        }
    }

    /// Ends the searches a person asked for, as the hunter of the shows does.
    pub(super) async fn end_asked(&self, note: SearchNote) -> Result<(), Stopped> {
        loop {
            let queue = self.app.store().queued_movie_searches(QUEUE_READ).await;
            let queue = queue.reached("read the queue of searches")?;
            let asked = queue.unwrap_or_default().into_iter();
            let mut asked = asked
                .filter(|search| search.asker == Asker::Person)
                .peekable();
            if asked.peek().is_none() {
                return Ok(());
            }
            for search in asked {
                if let Ran::Wait = self.over(search, Some(note), None).await? {
                    return Ok(());
                }
            }
        }
    }

    /// The movie as it is looked for, if it is: one that is wanted, or for a person any that has no
    /// file and is not being fetched, or one whose file may give way. A person's search takes a
    /// blocked release when there is no other, but never in the place of a file: the file's own is
    /// one of them.
    async fn look(&self, view: &MovieView, asker: Asker) -> Result<Option<Hunt>, Stopped> {
        let store = self.app.store();
        let row = &view.movie;
        let person = asker == Asker::Person;
        let held = view.may_give_way(asker, self.now());
        let is_looked_for = match view.state {
            MovieState::Wanted => true,
            MovieState::Have(_) => held.is_some(),
            MovieState::Grabbed(_) => false,
            _ => person,
        };
        if !is_looked_for {
            return Ok(None);
        }
        let blocked = store.blocked_movie_titles(row.id).await;
        let Some(blocked) = blocked.reached("read the blocks of a movie")? else {
            return Ok(None);
        };
        let (out, last_resort) = if person {
            let since = taken_since(self.now());
            let taken = store.movie_grab_titles(since, Some(row.id)).await;
            let Some(taken) = taken.reached("read the grabs of the movies")? else {
                return Ok(None);
            };
            match held {
                Some(_) => (taken.into_iter().chain(blocked).collect(), HashSet::new()),
                None => (taken, blocked),
            }
        } else {
            let out = blocked.into_iter().chain(self.taken.iter().cloned());
            (out.collect(), HashSet::new())
        };
        Ok(Some(Hunt {
            id: row.id,
            title: row.title.clone(),
            wanted: wanted(row),
            held,
            out,
            last_resort,
        }))
    }

    async fn run(&mut self, search: MovieSearch, asked: &mut usize) -> Result<Ran, Stopped> {
        if !self.locations.ready(search.movie.get()) {
            return self.over(search, Some(SearchNote::NoLibrary), None).await;
        }
        let view = match self.app.movies().detail(search.movie).await {
            Ok(Some(view)) => view,
            Ok(None) => {
                return self
                    .over(search, Some(SearchNote::NothingWanted), None)
                    .await;
            }
            Err(error) => {
                Err::<(), MovieError>(error).reached("read a movie")?;
                return Ok(Ran::Wait);
            }
        };
        let hunt = match self.look(&view, search.asker).await? {
            Some(hunt) if hunt.held.is_none() || view.seeks_better(search.asker, self.now()) => {
                hunt
            }
            _ => {
                return self
                    .over(search, Some(SearchNote::NothingWanted), None)
                    .await;
            }
        };
        let mut heard = false;
        let mut found = Vec::new();
        let mut delayed = false;
        let mut rejected = Sample::default();
        for request in requests(&view.movie) {
            let posts = match self.ask(&hunt, request, asked).await? {
                Answer::Heard(posts) => posts,
                Answer::Silence => continue,
            };
            if !heard {
                heard = true;
                self.app
                    .store()
                    .mark_movie_searched(hunt.id, self.now())
                    .await
                    .reached("mark a movie searched")?;
            }
            let offered = offers(&posts, |_| false);
            let now = self.now().secs();
            rejected.consider(&hunt.wanted.wish, &offered, |offer| {
                movie::assess(&hunt.wanted, hunt.held.as_ref(), offer, now).err()
            });
            let picks = self
                .grab_listed(&hunt, &movie::read(&offered), &posts)
                .await?;
            delayed |= picks.delayed;
            if picks.grabbed > 0 {
                return self.over(search, None, rejected.json()).await;
            }
            // A reason that says "only" must hold across both id and title searches.
            if hunt.held.is_none() {
                found.extend(offered);
            }
        }
        match (heard, search.asker) {
            (true, _) if self.misses.goes_on() => Ok(Ran::Later),
            (true, _) if delayed => {
                self.over(search, Some(SearchNote::MinimumAge), rejected.json())
                    .await
            }
            (true, _) => {
                let note = match movie::refused(&hunt.wanted, &found) {
                    Some(movie::Refused::Resolution) => SearchNote::OtherResolutions,
                    Some(movie::Refused::Leaked) => SearchNote::OnlyLeaks,
                    None => SearchNote::NothingFound,
                };
                self.over(search, Some(note), rejected.json()).await
            }
            (false, Asker::Person) => {
                self.over(search, Some(SearchNote::NoIndexerAnswered), rejected.json())
                    .await
            }
            (false, Asker::Watcher) => Ok(Ran::Wait),
        }
    }

    /// Takes the search out of the queue, with why it grabbed nothing.
    async fn over(
        &self,
        search: MovieSearch,
        note: Option<SearchNote>,
        rejected: Option<String>,
    ) -> Result<Ran, Stopped> {
        let finished = self
            .app
            .store()
            .record_movie_search(search.id, self.now(), note, rejected)
            .await;
        Ok(match finished.reached("finish a search")? {
            Some(_) => Ran::Over,
            None => Ran::Wait,
        })
    }

    /// The releases the indexers list for `request`, a page at a time, until the movie can have one
    /// of them that is of the wanted resolution or the indexers have no more, up to
    /// [`PAGES_PER_ASK`].
    async fn ask(
        &self,
        hunt: &Hunt,
        mut request: Request,
        asked: &mut usize,
    ) -> Result<Answer, Stopped> {
        let mut posts: Vec<Post> = Vec::new();
        for page in 0..PAGES_PER_ASK {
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
                Err(failure) => {
                    tracing::debug!(movie = %hunt.title, status = failure.status, page, "no indexer answered a search");
                    let mut failures = searched.failed.iter();
                    if page == 0 && !failures.any(|(_, failure)| failure.refuses_request()) {
                        return Ok(Answer::Silence);
                    }
                    break;
                }
            };
            let more = found.has_more();
            posts.extend(found.posts);
            let listed = offers(&posts, |_| false);
            let pick = self.pick(hunt, &movie::read(&listed), &posts, &HashSet::new());
            let wanted = &hunt.wanted.wish.resolution;
            let as_wanted = |pick: Pick| !wanted.below(pick.picture.quality.resolution);
            if !more || pick.is_some_and(as_wanted) {
                break;
            }
        }
        Ok(Answer::Heard(posts))
    }

    fn excluded(
        &self,
        hunt: &Hunt,
        posts: &[Post],
        index: usize,
        blocked: &HashSet<String>,
    ) -> bool {
        posts.get(index).is_none_or(|post| {
            self.misses.lack(self.gone, post)
                || post.copies().any(|copy| {
                    let title = &copy.item.title;
                    hunt.out.contains(title) || blocked.contains(title)
                })
        })
    }

    /// The release of `posts` the movie takes, without those that `failed`. `listed` is what the
    /// posts' names read as.
    fn pick(
        &self,
        hunt: &Hunt,
        listed: &[Listed<'_>],
        posts: &[Post],
        failed: &HashSet<usize>,
    ) -> Option<Pick> {
        let without = |last_resort: &HashSet<String>| {
            let is_out = |index: usize| {
                failed.contains(&index) || self.excluded(hunt, posts, index, last_resort)
            };
            movie::choose_listed_with_history(
                &hunt.wanted,
                hunt.held.as_ref(),
                listed,
                is_out,
                self.now().secs(),
                |offer| self.history.score(offer),
            )
        };
        without(&hunt.last_resort).or_else(|| without(&HashSet::new()))
    }

    /// Reads each enabled indexer's newest movie releases and grabs, for every movie that is wanted
    /// or whose file may give way, the best of them. Says whether the indexers were asked: nothing
    /// is asked while there is no such movie.
    pub(super) async fn feed(&mut self) -> Result<bool, Stopped> {
        self.misses = Misses::default();
        if !has_indexer(&self.snap) {
            return Ok(false);
        }
        let open = self.app.store().movies_have_openings(self.now()).await;
        let open = open.reached("read whether a movie is wanted")?;
        if open != Some(true) {
            return Ok(false);
        }
        self.learn().await?;
        let movies = self.app.movies().list().await.reached("list the movies")?;
        let held = self.app.store().held_movies(self.now()).await;
        let held = held.reached("read the held movies")?;
        let (Some(movies), Some(held)) = (movies, held) else {
            return Ok(false);
        };
        let now = self.now();
        let wanted: Vec<MovieView> = movies
            .into_iter()
            .filter(|v| self.locations.ready(v.movie.id.get()))
            .filter(|view| {
                let is_open = view.state == MovieState::Wanted
                    || view.may_give_way(Asker::Watcher, now).is_some();
                is_open && !held.contains(&view.movie.id)
            })
            .collect();
        if wanted.is_empty() {
            return Ok(false);
        }
        let request = feed_request();
        let snap = Arc::clone(&self.snap);
        let mut posts: Vec<Post> = Vec::new();
        let enabled = snap.settings.indexers.iter().filter(|one| one.enabled);
        for indexer in enabled {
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
        let offers = offers(&posts, |_| false);
        let listed = movie::read(&offers);
        for view in wanted {
            if let Some(hunt) = self.look(&view, Asker::Watcher).await? {
                self.grab_listed(&hunt, &listed, &posts).await?;
            }
        }
        Ok(true)
    }

    /// Grabs the best release of `posts` for the movie. One that none of its copies could be had of
    /// is left out and the next best tried. Says whether one was grabbed.
    async fn grab_listed(
        &mut self,
        hunt: &Hunt,
        listed: &[Listed<'_>],
        posts: &[Post],
    ) -> Result<Picks, Stopped> {
        let mut outcome = Picks::default();
        let blocked = |index| self.excluded(hunt, posts, index, &hunt.last_resort);
        if let Some(at) = movie::delayed(
            &hunt.wanted,
            hunt.held.as_ref(),
            listed,
            blocked,
            self.now().secs(),
        ) {
            outcome.delayed = self
                .app
                .store()
                .delay_movie(hunt.id, at)
                .await
                .reached("schedule a delayed movie")?
                .is_some();
        }
        let mut failed = HashSet::new();
        while let Some(pick) = self.pick(hunt, listed, posts, &failed) {
            if let Some(post) = posts.get(pick.offer)
                && self.grab(hunt, post, pick).await?
            {
                outcome.grabbed = 1;
                return Ok(outcome);
            }
            failed.insert(pick.offer);
        }
        Ok(outcome)
    }

    /// Grabs the pick, from the first copy of its post that can be had, as a job and the grab that
    /// names it, written together. `false` when no copy could be had or the job could not be added.
    /// A release the add path refused, a duplicate that `no_dupes` discards, is blocked: another
    /// fetch of it would be refused the same way.
    async fn grab(&mut self, hunt: &Hunt, post: &Post, pick: Pick) -> Result<bool, Stopped> {
        let store = self.app.store();
        let mut copies = Vec::new();
        for entry in post.copies() {
            if !(self.misses).may_ask(self.gone, entry.indexer, entry.release) {
                continue;
            }
            let row = store.release_by_id(entry.release).await;
            if let Some(Some(row)) = row.reached("read a release")? {
                copies.push(row);
            }
        }
        if copies.is_empty() {
            return Ok(false);
        }
        let now = self.now();
        let grabbed = release::grab_first(
            self.app,
            &self.snap,
            &copies,
            Some(self.snap.settings.movies.category.as_str()),
            GrabOrigin::Movie,
            &self.who,
            Some(LibraryPick::Movie(MoviePick {
                movie: hunt.id,
                quality: pick.picture.quality,
                revision: pick.picture.revision,
                grabbed: now,
            })),
        )
        .await;
        let grabbed = match grabbed {
            Ok(grabbed) => grabbed,
            Err(error) => {
                self.misses.note(self.gone, &copies, &error, now);
                let title = &post.best().item.title;
                tracing::warn!(movie = %hunt.title, release = %title, %error, "a release of a movie could not be grabbed");
                if let GrabError::Failed(Refused::NotAdded(reason)) = &error {
                    let reason = format!("not added: {reason}");
                    store
                        .block_movie_title(hunt.id, title, &reason, now)
                        .await
                        .reached("block a release")?;
                }
                return Ok(false);
            }
        };
        self.taken.insert(grabbed.release.title.clone());
        let copies = post.copies().map(|copy| copy.item.title.clone());
        self.taken.extend(copies);
        tracing::info!(movie = %hunt.title, release = %grabbed.release.title, job = %grabbed.job, "a release of a movie was grabbed");
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_title_is_searched_for_by_its_words() {
        for (title, words) in [
            ("Spider-Man: No Way Home", Some("Spider Man No Way Home")),
            ("Ocean's Eleven", Some("Oceans Eleven")),
            ("Fast & Furious", Some("Fast and Furious")),
            ("Amélie", Some("Amélie")),
            ("?!", None),
        ] {
            assert_eq!(search_words(title).as_deref(), words, "{title}");
        }
    }
}
