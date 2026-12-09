//! The watcher: the one task that finds, grabs and files the episodes of the watched shows (the
//! Watcher section of `docs/series/plan.md`).
//!
//! ```text
//!   every minute, and when `Series::wake` says           ┌────────────────────────────────────┐
//!                                                        │ settle   a live grab's job ended:  │
//!   step ──► settle ──► refresh ──► searches ──► feed    │          import it, or block it   │
//!                                                        │ refresh  shows TVmaze changed      │
//!   between steps, while a grab is live, settle alone    │ searches the ones due, then the    │
//!   when the store's count of job changes moves          │          queue of searches         │
//!                                                        │ feed     every rss_every           │
//!                                                        └────────────────────────────────────┘
//! ```
//!
//! The watcher learns what became of a job by reading its row, never from a notice, so a step
//! that runs after a crash, a restart or a long pause finds the same things to do and does them.
//! The count of job changes only says when to read the rows again sooner.

use std::collections::HashSet;
use std::path::Path;
use std::time::Duration;

use tokio::task::JoinHandle;

use super::SeriesError;
use super::hunt::Hunter;
use super::import::{self, Part, Plan};
use crate::app::AppState;
use crate::domain::{Outcome, Phase, SeriesTarget, Timestamp};
use crate::store::{SeriesGrab, Settlement, StoreError};

/// How long the watcher waits for something to wake it before it looks again.
const TICK: Duration = Duration::from_secs(60);

/// How often the watcher reads the store's count of job changes between its steps while a grab
/// is live, to settle a job that ended without waiting for the next step.
const JOB_POLL: Duration = Duration::from_secs(2);

/// The longest reason a block of a release is given, in characters.
const MAX_REASON_CHARS: usize = 200;

/// What the warning of an episode that its blocks hold says after the show and the episode.
const HELD: &str = "five of its releases were blocked in a week, so it is grabbed again only \
                    when it is searched for";

/// How long the watcher waits before it tries an import again after the first failure, the
/// second and so on, in seconds. The last wait is kept for every failure after.
const IMPORT_WAITS: [i64; 5] = [60, 300, 900, 3_600, 21_600];

/// The store has closed: the server is stopping, and so does the watcher.
#[derive(Debug)]
pub(super) struct Stopped;

/// What a call of the store or of the service gives, as the watcher needs it: the value, or
/// nothing after saying why there is none, or [`Stopped`] when the store has closed.
pub(super) trait Reach<T> {
    fn reached(self, what: &str) -> Result<Option<T>, Stopped>;
}

impl<T, E: Into<SeriesError>> Reach<T> for Result<T, E> {
    fn reached(self, what: &str) -> Result<Option<T>, Stopped> {
        match self.map_err(Into::into) {
            Ok(value) => Ok(Some(value)),
            Err(SeriesError::Store(StoreError::Closed)) => Err(Stopped),
            Err(error) => {
                tracing::warn!(%error, "could not {what}");
                Ok(None)
            }
        }
    }
}

/// The watcher of the shows.
pub struct Watch {
    app: AppState,
    tick: Duration,
}

/// What a watcher keeps between its steps.
#[derive(Default)]
struct State {
    /// When the feeds were last read.
    fed: Option<Timestamp>,
    /// Whether a grab was live when the grabs were last read.
    live: bool,
    /// The warnings already written, so that a step that meets the same trouble again does not
    /// write it again.
    said: HashSet<String>,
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
        Self { app, tick: TICK }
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

    /// Steps, then waits for the tick or a wake. While a grab is live it also reads the store's
    /// count of job changes every [`JOB_POLL`], and settles alone when the count moved, so a job
    /// that ended is imported or blocked within seconds instead of at the next step.
    async fn run(self) {
        let wake = self.app.series().wake();
        let mut state = State::default();
        loop {
            let mut seen = self.app.store().job_changes();
            if self.step(&mut state).await.is_err() {
                return;
            }
            let tick = tokio::time::sleep(self.tick);
            tokio::pin!(tick);
            loop {
                tokio::select! {
                    () = &mut tick => break,
                    () = wake.notified() => break,
                    () = tokio::time::sleep(JOB_POLL), if state.live => {
                        let changes = self.app.store().job_changes();
                        if changes != seen {
                            seen = changes;
                            if self.settle(&mut state).await.is_err() {
                                return;
                            }
                        }
                    }
                }
            }
        }
    }

    /// One step. A step that is cut short by a failure of one part goes on with the others, and
    /// the next step finds what was left.
    async fn step(&self, state: &mut State) -> Result<(), Stopped> {
        self.settle(state).await?;
        self.refresh().await?;
        let mut hunter = Hunter::new(&self.app).await?;
        hunter.backlog().await?;
        hunter.searches().await?;
        let now = self.app.series().clock().now();
        let every = self.app.snapshot().settings.series.rss_every;
        let due = state
            .fed
            .is_none_or(|at| now.secs().saturating_sub(at.secs()) >= secs(every));
        if due && hunter.feed().await? {
            state.fed = Some(now);
        }
        Ok(())
    }

    /// Deals with each live grab whose job has ended: imports a job that completed, unless an
    /// import of it failed and its wait is not over, and blocks the release of one that failed or
    /// that the user took away.
    async fn settle(&self, state: &mut State) -> Result<(), Stopped> {
        let store = self.app.store();
        let Some(grabs) = store
            .live_series_grabs()
            .await
            .reached("read the grabs of the shows")?
        else {
            return Ok(());
        };
        state.live = !grabs.is_empty();
        let now = self.app.series().clock().now();
        for grab in grabs {
            let Some(row) = store.job(&grab.nzo_id).await.reached("read a job")? else {
                continue;
            };
            match row.map(|row| row.phase) {
                None => self.block(state, &grab, "removed").await?,
                Some(Phase::Finished(Outcome::Completed { .. }))
                    if grab.next_try.is_some_and(|at| at > now) => {}
                Some(Phase::Finished(Outcome::Completed { nzb, storage, .. })) => {
                    self.import(state, &grab, &storage, &nzb.target.output_dir)
                        .await?;
                }
                Some(Phase::Finished(Outcome::Failed { message, .. })) => {
                    self.block(state, &grab, &format!("failed: {}", shortened(&message)))
                        .await?;
                }
                Some(_) => {}
            }
        }
        Ok(())
    }

    /// Settles the grab with a block of its release, which wants its episodes again.
    async fn block(
        &self,
        state: &mut State,
        grab: &SeriesGrab,
        reason: &str,
    ) -> Result<(), Stopped> {
        let now = self.app.series().clock().now();
        let settlement = Settlement {
            files: Vec::new(),
            block: Some(reason.to_owned()),
        };
        let settled = self
            .app
            .store()
            .settle_series_grab(&grab.nzo_id, now, settlement)
            .await
            .reached("settle a grab")?;
        if settled == Some(true) {
            tracing::info!(release = %grab.title, reason, "a release of a show is blocked");
            self.say_held(state, grab).await?;
        }
        Ok(())
    }

    /// Says, once, of each episode of the grab that its blocks now hold (see
    /// `Store::held_series_episodes`), that only a search of it grabs it again.
    async fn say_held(&self, state: &mut State, grab: &SeriesGrab) -> Result<(), Stopped> {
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
            self.say(state, &text).await?;
        }
        Ok(())
    }

    /// Moves the videos of the finished job into the library and settles the grab with the files
    /// they became. An episode of the grab that had no video stays wanted, and the release is
    /// blocked for it. The job's folder goes when every video in it was imported.
    async fn import(
        &self,
        state: &mut State,
        grab: &SeriesGrab,
        storage: &Path,
        output_dir: &Path,
    ) -> Result<(), Stopped> {
        let series = self.app.series();
        let Some(library) = series.library() else {
            return self
                .say(
                    state,
                    "A watched show's download finished, and no library folder is set.",
                )
                .await;
        };
        let Some(Some(rows)) = self
            .app
            .store()
            .series_episodes(grab.series)
            .await
            .reached("read a show")?
        else {
            return Ok(());
        };
        let parts: Vec<Part> = rows
            .episodes
            .iter()
            .filter(|episode| grab.episodes.contains(&episode.id))
            .map(|episode| Part {
                id: episode.id,
                season: episode.season,
                number: episode.number,
                title: episode.title.clone(),
            })
            .collect();
        let plan = Plan {
            library: library.clone(),
            folder: rows.series.folder.clone(),
            storage: storage.to_owned(),
            quality: grab.quality,
            parts,
        };
        let imported = match tokio::task::spawn_blocking(move || import::import(&plan)).await {
            Ok(Ok(imported)) => imported,
            Ok(Err(error)) => return self.failed_import(state, grab, &error).await,
            Err(error) => return self.failed_import(state, grab, &error).await,
        };
        let block = (!imported.missing.is_empty()).then(|| {
            let codes: Vec<String> = imported
                .missing
                .iter()
                .map(|(season, number)| format!("S{season:02}E{number:02}"))
                .collect();
            format!("no video for {}", codes.join(", "))
        });
        let folder_goes = imported.folder_goes();
        let now = series.clock().now();
        let settled = self
            .app
            .store()
            .settle_series_grab(
                &grab.nzo_id,
                now,
                Settlement {
                    files: imported.files,
                    block: block.clone(),
                },
            )
            .await
            .reached("settle a grab")?;
        if settled != Some(true) {
            return Ok(());
        }
        match &block {
            Some(reason) => {
                tracing::info!(release = %grab.title, reason, "a release of a show is blocked");
                self.say_held(state, grab).await?;
            }
            None => tracing::info!(release = %grab.title, "a release of a show is imported"),
        }
        if folder_goes {
            let storage = storage.to_owned();
            let output_dir = output_dir.to_owned();
            let removed = tokio::task::spawn_blocking(move || {
                import::remove_finished(&storage, &output_dir, &library)
            })
            .await;
            if let Ok(Err(error)) = removed {
                tracing::warn!(%error, release = %grab.title, "the finished folder of an imported release could not be removed");
            }
        }
        Ok(())
    }

    /// An import that could not be made: the grab stays live, and is imported again once the
    /// wait that [`IMPORT_WAITS`] gives its count of failures is over.
    async fn failed_import(
        &self,
        state: &mut State,
        grab: &SeriesGrab,
        error: &(dyn std::fmt::Display + Sync),
    ) -> Result<(), Stopped> {
        let wait = import_wait(grab.tries);
        let next_try = Timestamp::from_secs(self.app.series().clock().now().secs() + wait);
        self.app
            .store()
            .defer_series_import(&grab.nzo_id, next_try)
            .await
            .reached("put off an import")?;
        self.say(
            state,
            &format!("The release {} could not be imported: {error}", grab.title),
        )
        .await
    }

    /// Reads the shows TVmaze may have changed since they were read. A show that gained episodes
    /// is searched for again.
    async fn refresh(&self) -> Result<(), Stopped> {
        let series = self.app.series();
        let report = series.refresh_due(series.clock().now()).await;
        for (id, error) in report.failed {
            if matches!(error, SeriesError::Store(StoreError::Closed)) {
                return Err(Stopped);
            }
            tracing::warn!(show = %id, %error, "a show could not be read again from TVmaze");
        }
        for (id, refreshed) in report.refreshed {
            if refreshed.added > 0 {
                series
                    .ask_search(SeriesTarget::Show(id))
                    .await
                    .reached("ask for a search of a show")?;
            }
        }
        Ok(())
    }

    /// Writes `text` down as a `warning` row and a log line, unless it was written before.
    async fn say(&self, state: &mut State, text: &str) -> Result<(), Stopped> {
        if !state.said.insert(text.to_owned()) {
            return Ok(());
        }
        tracing::warn!("{text}");
        self.app
            .store()
            .add_warning(self.app.series().clock().now(), "series", text)
            .await
            .reached("write a warning")?;
        Ok(())
    }
}

/// How long to wait after an import of a grab that had failed `tries` times before failed again.
fn import_wait(tries: u32) -> i64 {
    let last = IMPORT_WAITS.len() - 1;
    IMPORT_WAITS[usize::try_from(tries).map_or(last, |tries| tries.min(last))]
}

/// `every` in whole seconds, as the clock counts.
fn secs(every: Duration) -> i64 {
    i64::try_from(every.as_secs()).unwrap_or(i64::MAX)
}

/// `message` cut to the length a reason may have, on one line.
fn shortened(message: &str) -> String {
    let line = message.lines().next().unwrap_or_default().trim();
    let mut cut: String = line.chars().take(MAX_REASON_CHARS).collect();
    if line.chars().count() > MAX_REASON_CHARS {
        cut.push_str("...");
    }
    cut
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reason_is_the_first_line_and_not_longer_than_it_may_be() {
        assert_eq!(shortened("no article was found"), "no article was found");
        assert_eq!(shortened("first\nsecond"), "first");
        assert_eq!(shortened("  padded \n"), "padded");
        assert_eq!(shortened(""), "");
        let long = "é".repeat(MAX_REASON_CHARS + 50);
        let cut = shortened(&long);
        assert_eq!(cut.chars().count(), MAX_REASON_CHARS + 3);
        assert!(cut.ends_with("..."));
        assert_eq!(
            shortened(&"x".repeat(MAX_REASON_CHARS)).len(),
            MAX_REASON_CHARS
        );
    }

    #[test]
    fn an_import_waits_a_minute_then_five_fifteen_sixty_minutes_and_six_hours_for_good() {
        let waits: Vec<i64> = (0..8).map(import_wait).collect();
        assert_eq!(waits, [60, 300, 900, 3_600, 21_600, 21_600, 21_600, 21_600]);
        assert_eq!(import_wait(u32::MAX), 21_600);
    }

    #[test]
    fn every_is_counted_in_whole_seconds() {
        assert_eq!(secs(Duration::from_secs(900)), 900);
        assert_eq!(secs(Duration::from_millis(1_999)), 1);
        assert_eq!(secs(Duration::MAX), i64::MAX);
    }
}
