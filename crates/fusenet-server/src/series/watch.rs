//! The watcher: the one task that finds, grabs and files the episodes of the watched shows (the
//! Watcher section of `docs/series/plan.md`).
//!
//! ```text
//!   every minute, and when `Series::wake` says           ┌────────────────────────────────────┐
//!                                                        │ settle   a live grab's job ended:  │
//!   step ──► settle ──► refresh ──► searches ──► feed    │          import it, or block it   │
//!                                                        │ refresh  shows TVmaze changed      │
//!   beside the steps, settle alone when the store's count│ searches the ones due, then the    │
//!   of job changes moved                                 │          queue of searches         │
//!                                                        │ feed     every rss_every           │
//!                                                        └────────────────────────────────────┘
//! ```
//!
//! The watcher learns what became of a job by reading its row, never from a notice, so a step
//! that runs after a crash, a restart or a long pause finds the same things to do and does them.
//! The count of job changes only says when to read the rows again sooner.

use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::runtime::Handle;
use tokio::task::JoinHandle;

use super::hunt::{Hunter, Searching};
use super::import::{self, Plan};
use crate::app::AppState;
use crate::collect::files::remove_finished;
use crate::collect::offers::Gone;
use crate::collect::replaced;
use crate::collect::stand::leaving;
use crate::collect::step::{Failing, Reach, Stopped, has_passed, import_is_due, import_wait, secs};
use crate::domain::{
    Asker, BlockReason, Outcome, Phase, Said, SearchNote, SeriesTarget, Timestamp,
};
use crate::store::{LibraryKind, Placing, SeriesGrab, Settlement};

/// How long the watcher waits for something to wake it before it looks again.
const TICK: Duration = Duration::from_secs(60);

/// How often the watcher reads the store's count of job changes, to settle a
/// job that ended without waiting for the next step.
const JOB_POLL: Duration = Duration::from_secs(2);

/// What the warning of an episode that its blocks hold says after the show and the episode.
const HELD: &str = "weekly limit reached for blocked releases, so it is grabbed again only \
                    when it is searched for";

/// The watcher of the shows.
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
    /// The watcher of the shows `app` holds. It reads the time the series service reads.
    pub fn new(app: AppState) -> Self {
        Self {
            app,
            tick: TICK,
            said: Mutex::default(),
        }
    }

    /// Looks every `tick` instead of every minute.
    #[must_use]
    pub fn every(mut self, tick: Duration) -> Self {
        self.tick = tick;
        self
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
    /// TVmaze and the indexers, and one that is slow to answer holds no import up. It ends
    /// when the store closes.
    async fn run(self) {
        tokio::select! {
            () = self.stepping() => {}
            () = self.filing() => {}
        }
    }

    async fn stepping(&self) {
        let wake = self.app.series().wake();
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

    /// One step. A step that is cut short by a failure of one part goes on with the others, and
    /// the next step finds what was left.
    async fn step(&self, state: &mut State) -> Result<(), Stopped> {
        self.settle().await?;
        self.refresh().await?;
        let library = self.app.series().library();
        let there = library.locations(self.app.store()).await;
        let Some(there) = there.reached("read where the libraries are")? else {
            return Ok(());
        };
        if !there.any() {
            let text = format!(
                "The library {} is not a folder that is there, so no episode is grabbed.",
                library.root().display()
            );
            // A server that never watched a show has no category for them yet.
            let watches = self.app.store().watches_any(LibraryKind::Series).await;
            if watches.reached("read whether anything is watched")? == Some(true) {
                self.say(&text).await?;
            }
            let hunter = Hunter::new(&self.app, &mut state.gone, &mut state.searching, there);
            return hunter.end_asked(SearchNote::NoLibrary).await;
        }
        let mut hunter = Hunter::new(&self.app, &mut state.gone, &mut state.searching, there);
        hunter.backlog().await?;
        hunter.searches().await?;
        let now = self.app.series().clock().now();
        let every = self.app.snapshot().settings.series.rss_every;
        let due = state.fed.is_none_or(|at| has_passed(at, secs(every), now));
        if due && hunter.feed().await? {
            state.fed = Some(now);
        }
        Ok(())
    }

    /// Deals with each live grab whose job has ended: imports a job that completed, unless an
    /// import of it failed and its wait is not over, and blocks the release of one that failed or
    /// that the user took away. Then the files that gave way to those of an import leave the library.
    async fn settle(&self) -> Result<(), Stopped> {
        let store = self.app.store();
        let kind = crate::store::LibraryKind::Series;
        let _alone = store.filing(kind).await;
        let Some(waiting) = crate::collect::manual::resume(&self.app, kind)
            .await
            .reached("finish an interrupted manual import")?
        else {
            return Ok(());
        };
        let Some(grabs) = store
            .live_series_grabs()
            .await
            .reached("read the grabs of the shows")?
        else {
            return Ok(());
        };
        let now = self.app.series().clock().now();
        for grab in grabs {
            if waiting.contains(&grab.nzo_id) {
                continue;
            }
            let Some(row) = store.job(&grab.nzo_id).await.reached("read a job")? else {
                continue;
            };
            let is_picked = row.as_ref().is_some_and(|row| row.source.is_picked());
            match row.map(|row| row.phase) {
                None => self.block(&grab, BlockReason::Removed).await?,
                Some(Phase::Finished(Outcome::Completed { .. }))
                    if !import_is_due(grab.next_try, now) => {}
                Some(Phase::Finished(Outcome::Completed { storage, .. })) => {
                    self.import(&grab, &storage, is_picked).await?;
                }
                Some(Phase::Finished(Outcome::Failed { kind, .. })) => {
                    self.block(&grab, BlockReason::Failed(Some(kind))).await?;
                }
                Some(_) => {}
            }
        }
        for text in replaced::retire(store, now).await? {
            self.say(&text).await?;
        }
        Ok(())
    }

    /// Settles the grab with a block of its release, which wants its episodes again.
    async fn block(&self, grab: &SeriesGrab, reason: BlockReason) -> Result<(), Stopped> {
        let now = self.app.series().clock().now();
        let settlement = Settlement {
            block: Some(reason.clone()),
            ..Settlement::default()
        };
        let settled = self
            .app
            .store()
            .settle_series_grab(&grab.nzo_id, now, settlement)
            .await
            .reached("settle a grab")?;
        if settled == Some(true) {
            tracing::info!(release = %grab.title, %reason, "a release of a show is blocked");
            self.say_held(grab).await?;
        }
        Ok(())
    }

    /// Says, once, of each episode of the grab that its blocks now hold (see
    /// `Store::held_series_episodes`), that only a search of it grabs it again.
    async fn say_held(&self, grab: &SeriesGrab) -> Result<(), Stopped> {
        let store = self.app.store();
        let now = self.app.series().clock().now();
        let Some(held) = store
            .held_series_episodes(grab.series, now)
            .await
            .reached("read the held episodes of a show")?
        else {
            return Ok(());
        };
        if !grab.episodes.iter().any(|episode| held.contains(episode)) {
            return Ok(());
        }
        let Some(Some(rows)) = store
            .series_episodes(grab.series)
            .await
            .reached("read a show")?
        else {
            return Ok(());
        };
        for episode in rows
            .episodes
            .iter()
            .filter(|episode| grab.episodes.contains(&episode.id) && held.contains(&episode.id))
        {
            let text = format!(
                "{} S{:02}E{:02}: {HELD}",
                rows.series.title, episode.season, episode.number
            );
            self.say(&text).await?;
        }
        Ok(())
    }

    /// Moves the videos of the finished job into the library and settles the grab with the files
    /// they became. An episode that has a file by now keeps it unless the release still beats it. A
    /// release that a person picked on the Search page is filed whatever the episode has. An episode of
    /// the grab that had no video stays wanted, and the release is blocked for it. The job's folder goes when every video in it was imported.
    async fn import(
        &self,
        grab: &SeriesGrab,
        storage: &Path,
        is_picked: bool,
    ) -> Result<(), Stopped> {
        let series = self.app.series();
        let Some(Some(rows)) = self
            .app
            .store()
            .series_episodes(grab.series)
            .await
            .reached("read a show")?
        else {
            return Ok(());
        };
        let root = series
            .library()
            .for_title(self.app.store(), grab.series.get())
            .await;
        let Some(library) = root.reached("read the series library")? else {
            return Ok(());
        };
        let root = library.root().to_owned();
        let there = library.is_there(self.app.store()).await;
        let Some(there) = there.reached("read where the libraries are")? else {
            return Ok(());
        };
        if !there {
            let away = import::ImportError::Library(root);
            return self.failed_import(grab, storage, &away).await;
        }
        let Some(leaving) = leaving(self.app.store(), &root).await? else {
            return Ok(());
        };
        let plan = Plan {
            format: self
                .app
                .snapshot()
                .settings
                .downloads
                .episode_format
                .clone(),
            taken: (rows.episodes.iter())
                .filter_map(|episode| Some(episode.file.as_ref()?.path.clone()))
                .chain(leaving)
                .collect(),
            library: root,
            folder: rows.series.folder.clone(),
            storage: storage.to_owned(),
            quality: grab.quality,
            placing: grab.placing.clone(),
            parts: import::parts(&rows, grab),
            is_picked,
            naming: import::naming(&rows, grab),
        };
        let (runtime, noting) = (Handle::current(), self.app.store().clone());
        let job = grab.nzo_id.clone();
        let note = move |placing: &[Placing]| {
            let live = runtime.block_on(noting.note_series_placing(&job, placing))?;
            live.then_some(()).ok_or(import::ImportError::Settled)
        };
        let importing = tokio::task::spawn_blocking(move || import::import(&plan, note));
        let imported = match importing.await {
            Ok(Ok(imported)) => imported,
            Ok(Err(error)) => return self.failed_import(grab, storage, &error).await,
            Err(error) => return self.failed_import(grab, storage, &error).await,
        };
        if !imported.files.is_empty() {
            let noted = library.note(self.app.store()).await;
            noted.reached("note where a library is")?;
        }
        let block = (!imported.missing.is_empty()).then(|| {
            let codes: Vec<String> = imported
                .missing
                .iter()
                .map(|(season, number)| format!("S{season:02}E{number:02}"))
                .collect();
            BlockReason::NoVideo(codes.join(", "))
        });
        if block.is_some() && imported.leftover {
            crate::collect::manual::offer(self.app.store(), &grab.nzo_id, storage).await?;
        }
        let folder_goes = imported.folder_goes();
        crash_point!("after_library_place");
        let now = series.clock().now();
        let settled = self
            .app
            .store()
            .settle_series_with_subtitles(
                &grab.nzo_id,
                now,
                Settlement {
                    files: imported.files,
                    found: imported.found,
                    replaced: imported.replaced,
                    changed: imported.changed,
                    block: block.clone(),
                },
                imported.subtitles,
            )
            .await
            .reached("settle a grab")?;
        if settled != Some(true) {
            return Ok(());
        }
        crash_point!("after_library_settle");
        match &block {
            Some(reason) => {
                tracing::info!(release = %grab.title, %reason, "a release of a show is blocked");
                self.say_held(grab).await?;
            }
            None => tracing::info!(release = %grab.title, "a release of a show is imported"),
        }
        if folder_goes {
            let storage = storage.to_owned();
            let removed = tokio::task::spawn_blocking(move || remove_finished(&storage)).await;
            if let Ok(Err(error)) = removed {
                tracing::warn!(%error, release = %grab.title, "the finished folder of an imported release could not be removed");
            }
        }
        Ok(())
    }

    /// An import that could not be made: the grab stays live, and is imported again once the
    /// wait that [`import_wait`] gives its count of failures is over.
    async fn failed_import(
        &self,
        grab: &SeriesGrab,
        storage: &Path,
        error: &(dyn std::fmt::Display + Sync),
    ) -> Result<(), Stopped> {
        crate::collect::manual::offer(self.app.store(), &grab.nzo_id, storage).await?;
        let wait = import_wait(grab.tries);
        let next_try = Timestamp::from_secs(self.app.series().clock().now().secs() + wait);
        self.app
            .store()
            .defer_series_import(&grab.nzo_id, next_try)
            .await
            .reached("put off an import")?;
        self.say(&format!(
            "The release {} could not be imported: {error}",
            grab.title
        ))
        .await
    }

    /// Reads the shows TVmaze may have changed since they were read. A show that gained episodes
    /// is searched for again.
    async fn refresh(&self) -> Result<(), Stopped> {
        let series = self.app.series();
        let report = series.refresh_due(series.clock().now()).await;
        for (id, error) in report.failed {
            if error.is_closed() {
                return Err(Stopped);
            }
            tracing::warn!(show = %id, %error, "a show could not be read again from TVmaze");
        }
        for (id, refreshed) in report.refreshed {
            if refreshed.added > 0 {
                let target = SeriesTarget::Show(id);
                self.app
                    .store()
                    .queue_series_search(target, series.clock().now(), Asker::Watcher)
                    .await
                    .reached("ask for a search of a show")?;
            }
        }
        Ok(())
    }

    fn said(&self) -> MutexGuard<'_, Said> {
        self.said.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Writes `text` down as a `warning` row and a log line, unless it was said lately ([`Said`]).
    async fn say(&self, text: &str) -> Result<(), Stopped> {
        let now = self.app.series().clock().now();
        if !self.said().is_news(text, now) {
            return Ok(());
        }
        tracing::warn!("{text}");
        self.app
            .store()
            .add_warning(now, "series", text)
            .await
            .reached("write a warning")?;
        Ok(())
    }
}
