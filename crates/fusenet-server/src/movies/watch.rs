//! The watcher: the one task that finds, grabs and files the watched movies, as
//! [`series::Watch`](crate::series::Watch) does the episodes of the shows.
//!
//! ```text
//!   every minute, and when `Movies::wake` says
//!   step ──► settle ──► refresh ──► searches ──► feed
//!
//!   beside the steps, settle alone when the store's count of job changes moved
//! ```
//!
//! What became of a job is read from its row, never from a notice, so a step that runs after a
//! crash, a restart or a long pause finds the same things to do and does them.

use std::io;
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::task::JoinHandle;

use super::hunt::{Hunter, Searching};
use super::import::{self, Plan};
use super::{MovieError, TmdbError};
use crate::app::AppState;
use crate::collect::files::remove_finished;
use crate::collect::offers::Gone;
use crate::collect::replaced;
use crate::collect::stand::{Has, leaving};
use crate::collect::step::{Failing, Reach, Stopped, has_passed, import_is_due, import_wait, secs};
use crate::domain::{BlockReason, Outcome, Phase, Said, SearchNote, Timestamp};
use crate::store::{LibraryKind, MovieEnd, MovieGrab, Placing};

/// How long the watcher waits for something to wake it before it looks again.
const TICK: Duration = Duration::from_secs(60);

/// How often the watcher reads the store's count of job changes.
const JOB_POLL: Duration = Duration::from_secs(2);

/// What the warning of a movie that its blocks hold says after the movie.
const HELD: &str = "weekly limit reached for blocked releases, so it is grabbed again only \
                    when it is searched for";

/// The warning of a key that TMDB takes no more, until it takes one again.
const KEY_REFUSED: &str = "TMDB refused the key of Settings, Movies.";

/// The watcher of the movies.
pub struct Watch {
    app: AppState,
    tick: Duration,
    /// The warnings already written, so that one that meets the same trouble again does not write
    /// it again.
    said: Mutex<Said>,
}

/// What the steps keep from one to the next.
#[derive(Default)]
struct State {
    /// When the feeds were last read.
    fed: Option<Timestamp>,
    /// The releases the indexers did not have lately.
    gone: Gone,
    /// The searches the last step did not finish.
    searching: Searching,
}

/// A [`Watch`] that steps when it is told to.
pub struct Stepped {
    watch: Watch,
    state: State,
}

impl Stepped {
    /// Runs one step. Says `false` when the store has closed and the server is stopping.
    pub async fn step(&mut self) -> bool {
        self.watch.step(&mut self.state).await.is_ok()
    }
}

impl Watch {
    /// The watcher of the movies `app` holds. It reads the time the movies service reads.
    pub fn new(app: AppState) -> Self {
        Self {
            app,
            tick: TICK,
            said: Mutex::default(),
        }
    }

    /// Starts the task. It ends when the store closes, or when the handle is aborted.
    pub fn spawn(self) -> JoinHandle<()> {
        tokio::spawn(async move { self.run().await })
    }

    /// The watcher with no clock of its own: each step runs when the caller asks for it.
    pub fn stepped(self) -> Stepped {
        Stepped {
            watch: self,
            state: State::default(),
        }
    }

    /// Steps at each tick and wake, and beside that files what finished downloading: a step asks
    /// TMDB and the indexers, and one that is slow to answer holds no import up. It ends
    /// when the store closes.
    async fn run(self) {
        tokio::select! {
            () = self.stepping() => {}
            () = self.filing() => {}
        }
    }

    async fn stepping(&self) {
        let wake = self.app.movies().wake();
        let mut state = State::default();
        while self.step(&mut state).await.is_ok() {
            tokio::select! {
                () = tokio::time::sleep(self.tick) => {}
                () = wake.notified() => {}
            }
        }
    }

    /// Settles at each tick, and within [`JOB_POLL`] of a move of the store's count of job
    /// changes. Reading the count costs nothing. A settle checks pending
    /// manual imports before it reads the live grabs.
    async fn filing(&self) {
        loop {
            let seen = self.app.store().job_changes();
            if self.settle().await.is_err() {
                return;
            }
            let tick = tokio::time::sleep(self.tick);
            tokio::pin!(tick);
            loop {
                tokio::select! {
                    () = &mut tick => break,
                    () = tokio::time::sleep(JOB_POLL) => {
                        if self.app.store().job_changes() != seen {
                            break;
                        }
                    }
                }
            }
        }
    }

    fn now(&self) -> Timestamp {
        self.app.movies().clock().now()
    }

    /// One step. A step that is cut short by a failure of one part goes on with the others, and the
    /// next step finds what was left.
    async fn step(&self, state: &mut State) -> Result<(), Stopped> {
        self.settle().await?;
        self.refresh().await?;
        if let Err(error) = self.app.movies().sync_follows(self.now()).await {
            if error.is_closed() {
                return Err(Stopped);
            }
            tracing::warn!(%error, "could not refresh a movie subscription");
        }
        let library = self.app.movies().library();
        let there = library.locations(self.app.store()).await;
        let Some(there) = there.reached("read where the libraries are")? else {
            return Ok(());
        };
        if !there.any() {
            let text = format!(
                "The library {} is not a folder that is there, so no movie is grabbed.",
                library.root().display()
            );
            // A server that never watched a movie has no category for them yet.
            let watches = self.app.store().watches_any(LibraryKind::Movies).await;
            if watches.reached("read whether anything is watched")? == Some(true) {
                self.say(&text).await?;
            }
            let hunter = Hunter::new(&self.app, &mut state.gone, &mut state.searching, there);
            return hunter.end_asked(SearchNote::NoLibrary).await;
        }
        let mut hunter = Hunter::new(&self.app, &mut state.gone, &mut state.searching, there);
        hunter.backlog().await?;
        hunter.searches().await?;
        let now = self.now();
        let every = self.app.snapshot().settings.movies.rss_every;
        let due = state.fed.is_none_or(|at| has_passed(at, secs(every), now));
        if due && hunter.feed().await? {
            state.fed = Some(now);
        }
        Ok(())
    }

    /// Deals with each live grab whose job has ended: imports a job that completed, unless an
    /// import of it failed and its wait is not over, and blocks the release of one that failed or
    /// that the user took away. Then the files that gave way to those of an import leave the
    /// library.
    async fn settle(&self) -> Result<(), Stopped> {
        let store = self.app.store();
        let kind = crate::store::LibraryKind::Movies;
        let _alone = store.filing(kind).await;
        let Some(waiting) = crate::collect::manual::resume(&self.app, kind)
            .await
            .reached("finish an interrupted manual import")?
        else {
            return Ok(());
        };
        let grabs = store.live_movie_grabs().await;
        let grabs = grabs.reached("read the grabs of the movies")?;
        let now = self.now();
        for grab in grabs.unwrap_or_default() {
            if waiting.contains(&grab.nzo_id) {
                continue;
            }
            let Some(row) = store.job(&grab.nzo_id).await.reached("read a job")? else {
                continue;
            };
            let is_picked = row.as_ref().is_some_and(|row| row.source.is_picked());
            match row.map(|row| row.phase) {
                None => {
                    let end = MovieEnd::Blocked(BlockReason::Removed);
                    self.end(&grab, end, None).await?;
                }
                Some(Phase::Finished(Outcome::Completed { .. }))
                    if !import_is_due(grab.next_try, now) => {}
                Some(Phase::Finished(Outcome::Completed { storage, .. })) => {
                    self.import(&grab, &storage, is_picked).await?;
                }
                Some(Phase::Finished(Outcome::Failed { kind, .. })) => {
                    let end = MovieEnd::Blocked(BlockReason::Failed(Some(kind)));
                    self.end(&grab, end, None).await?;
                }
                Some(_) => {}
            }
        }
        for text in replaced::retire(store, now).await? {
            self.say(&text).await?;
        }
        Ok(())
    }

    /// Settles the grab as `end` says. Says whether it was live, and its job ended.
    async fn end(
        &self,
        grab: &MovieGrab,
        end: MovieEnd,
        subtitles: Option<crate::collect::subtitles::Set>,
    ) -> Result<bool, Stopped> {
        let store = self.app.store();
        let now = self.now();
        let reason = match &end {
            MovieEnd::Blocked(reason) => Some(reason.to_string()),
            _ => None,
        };
        let settled = store
            .settle_movie_with_subtitles(&grab.nzo_id, now, end, subtitles)
            .await;
        if settled.reached("settle a grab")? != Some(true) {
            return Ok(false);
        }
        let Some(reason) = reason else {
            tracing::info!(release = %grab.title, "a release of a movie is imported");
            return Ok(true);
        };
        tracing::info!(release = %grab.title, %reason, "a release of a movie is blocked");
        let held = store.held_movies(now).await;
        let is_held = held
            .reached("read the held movies")?
            .is_some_and(|held| held.contains(&grab.movie));
        if is_held
            && let Some(Some(movie)) = store.movie(grab.movie).await.reached("read a movie")?
        {
            self.say(&format!("{}: {HELD}", movie.title)).await?;
        }
        Ok(true)
    }

    /// Moves the video of the finished job into the library and settles the grab with it. A job
    /// with no video blocks the release. A movie that has a file by now keeps it unless the release
    /// still beats it. One that a person picked on the Search page is filed whatever the movie has. The
    /// job's folder goes when no other video is in it.
    async fn import(
        &self,
        grab: &MovieGrab,
        storage: &Path,
        is_picked: bool,
    ) -> Result<(), Stopped> {
        let movie = self.app.store().movie(grab.movie).await;
        let Some(Some(movie)) = movie.reached("read a movie")? else {
            return Ok(());
        };
        let root = self
            .app
            .movies()
            .library()
            .for_title(self.app.store(), grab.movie.get())
            .await;
        let Some(found) = root.reached("read the movie library")? else {
            return Ok(());
        };
        let library = found.root().to_owned();
        let there = found.is_there(self.app.store()).await;
        let Some(there) = there.reached("read where the libraries are")? else {
            return Ok(());
        };
        if !there {
            let away = import::ImportError::Library(library);
            return self.failed_import(grab, storage, &away).await;
        }
        let Some(mut taken) = leaving(self.app.store(), &library).await? else {
            return Ok(());
        };
        taken.extend(movie.file.as_ref().map(|file| file.path.clone()));
        let held = movie.held();
        let has = movie.file.zip(held).map(|(file, held)| {
            let placed = movie.age.placed;
            Has::beside(
                file.path,
                file.size,
                &held,
                placed,
                &movie.wish,
                (grab.picture, &grab.title),
                grab.grabbed,
            )
        });
        let snapshot = self.app.snapshot();
        let stem = import::custom_stem(
            snapshot.settings.downloads.movie_format.as_ref(),
            &movie.folder,
            &movie.title,
            movie.year,
            movie.tmdb,
            grab.picture.quality,
        );
        let plan = Plan {
            stem,
            library,
            folder: movie.folder,
            storage: storage.to_owned(),
            quality: grab.picture.quality,
            has,
            is_picked,
            taken,
            placing: grab.placing.clone(),
        };
        let (store, job) = (self.app.store().clone(), grab.nzo_id.clone());
        let runtime = tokio::runtime::Handle::current();
        let import = tokio::task::spawn_blocking(move || {
            let claim = |placing: &Placing| {
                let claimed = runtime.block_on(store.claim_movie_place(&job, placing));
                match claimed.map_err(io::Error::other)? {
                    true => Ok(()),
                    false => Err(io::Error::other("nothing waits for it any more")),
                }
            };
            import::import(&plan, &claim)
        });
        let imported = match import.await {
            Ok(Ok(imported)) => imported,
            Ok(Err(error)) => return self.failed_import(grab, storage, &error).await,
            Err(error) => return self.failed_import(grab, storage, &error).await,
        };
        if let Some(MovieEnd::Filed { .. }) = &imported.end {
            let noted = found.note(self.app.store()).await;
            noted.reached("note where a library is")?;
        }
        let none = || MovieEnd::Blocked(BlockReason::NoVideo(movie.title));
        let end = imported.end.unwrap_or_else(none);
        crash_point!("after_library_place");
        if !self.end(grab, end, imported.subtitles).await? {
            return Ok(());
        }
        crash_point!("after_library_settle");
        if imported.folder_goes {
            let storage = storage.to_owned();
            let removed = tokio::task::spawn_blocking(move || remove_finished(&storage)).await;
            if let Ok(Err(error)) = removed {
                tracing::warn!(%error, release = %grab.title, "the finished folder of an imported release could not be removed");
            }
        }
        Ok(())
    }

    /// An import that could not be made: the grab stays live, and is imported again once the wait
    /// that [`import_wait`] gives its count of failures is over.
    async fn failed_import(
        &self,
        grab: &MovieGrab,
        storage: &Path,
        error: &(dyn std::fmt::Display + Sync),
    ) -> Result<(), Stopped> {
        crate::collect::manual::offer(self.app.store(), &grab.nzo_id, storage).await?;
        let next_try = Timestamp::from_secs(self.now().secs() + import_wait(grab.tries));
        self.app
            .store()
            .defer_movie_import(&grab.nzo_id, next_try)
            .await
            .reached("put off an import")?;
        let text = format!("The release {} could not be imported: {error}", grab.title);
        self.say(&text).await
    }

    /// Reads the movies TMDB may have changed since they were read. A key that TMDB does not take
    /// any more and a movie it does not have any more are each said once.
    async fn refresh(&self) -> Result<(), Stopped> {
        let movies = self.app.movies();
        let report = movies.refresh_due(self.now()).await;
        if !report.refreshed.is_empty() {
            self.said().is_over(KEY_REFUSED);
        }
        for (id, error) in report.failed {
            if error.is_closed() {
                return Err(Stopped);
            }
            match error {
                MovieError::Tmdb(TmdbError::KeyRefused) => {
                    self.say(KEY_REFUSED).await?;
                }
                MovieError::Tmdb(TmdbError::NotFound) => {
                    let row = self.app.store().movie(id).await.reached("read a movie")?;
                    if let Some(Some(row)) = row {
                        let text = format!("TMDB has the movie {} no longer.", row.title);
                        self.say(&text).await?;
                    }
                }
                error => {
                    tracing::warn!(movie = %id, %error, "a movie could not be read again from TMDB");
                }
            }
        }
        Ok(())
    }

    fn said(&self) -> MutexGuard<'_, Said> {
        self.said.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Writes `text` down as a `warning` row and a log line, unless it was said lately ([`Said`]).
    async fn say(&self, text: &str) -> Result<(), Stopped> {
        let now = self.now();
        if !self.said().is_news(text, now) {
            return Ok(());
        }
        tracing::warn!("{text}");
        self.app
            .store()
            .add_warning(now, "movies", text)
            .await
            .reached("write a warning")?;
        Ok(())
    }
}
