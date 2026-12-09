//! Watched series: `fusenet serve` follows TV shows the way Sonarr does (`docs/series/plan.md`).
//!
//! [`Series`] is the service the Series pages and the watcher are built on. It knows nothing of
//! indexers or jobs: it holds the shows, their episodes and what each episode is, reads TVmaze
//! for them, and answers the questions the watcher asks of a show (what it wants, which releases
//! are its own).
//!
//! ```text
//!   Series pages ──► add, remove, set_monitored, ask_search, set_library ──┐
//!                    list, detail                                          │
//!   watcher ───────► refresh_due, hunt, the store's grabs ─────────────────┤
//!        ▲                                                                 ▼
//!        └── wake() ◄── ask_search, add of a whole show        Series ──► Store, ConfigWriter
//!                                                                  └────► Tvmaze ──► Outbound
//! ```
//!
//! An episode's state is never stored: [`detail`](Series::detail) works it out from the row, the
//! live grab and the clock (`domain::episode_state`).
//!
//! [`Watch`] is the task that uses the service for what the indexers and the jobs say: it searches,
//! grabs, settles the jobs that ended and files their videos in the library. `watch.rs` is the
//! task and its step, `hunt.rs` the searches, the feed and the grabs, `import.rs` the files.

mod add;
mod error;
mod hunt;
mod import;
mod model;
mod tvmaze;
mod watch;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use tokio::sync::Notify;

pub use add::{REFRESH_EVERY_SECS, REFRESH_PER_CALL, RefreshReport};
pub use error::SeriesError;
pub use model::{EpisodeView, Hunt, ShowDetail, ShowSummary, SpecialView};
pub use tvmaze::{Tvmaze, TvmazeError};
pub use watch::{Stepped, Watch};

use crate::category_dir::{AbsoluteDir, OwnFolders, Refusal};
use crate::config_writer::ConfigWriter;
use crate::domain::{SeriesId, SeriesTarget, Timestamp};
use crate::indexers::Clock;
use crate::outbound::BuildError;
use crate::settings::{Live, set_series_library};
use crate::store::{AcrossRow, Store};

/// The Newznab category a show's downloads are filed under: TV.
const TV_NEWZNAB_CATEGORY: u32 = 5000;

/// How many days ahead the episodes that air soon are listed.
pub const UPCOMING_DAYS: i64 = 14;

/// The watched series of this server. Cloning shares it.
#[derive(Clone)]
pub struct Series {
    inner: Arc<Inner>,
}

struct Inner {
    store: Store,
    live: Arc<Live>,
    writer: ConfigWriter,
    tvmaze: Tvmaze,
    clock: Clock,
    /// Notified when the watcher has something to do now.
    wake: Arc<Notify>,
    /// When the refresh of a show last failed.
    tried: Mutex<HashMap<SeriesId, Timestamp>>,
}

impl Series {
    /// The service on the store, the live settings and the config writer. `clock` is the time it
    /// reads: the system's, or a test's.
    pub fn new(
        store: Store,
        live: Arc<Live>,
        writer: ConfigWriter,
        clock: Clock,
    ) -> Result<Self, BuildError> {
        Ok(Self {
            inner: Arc::new(Inner {
                tvmaze: Tvmaze::new(Arc::clone(&live))?,
                store,
                live,
                writer,
                clock,
                wake: Arc::new(Notify::new()),
                tried: Mutex::default(),
            }),
        })
    }

    /// `[series] library` as the settings are now: the folder the episodes are imported into, if
    /// one is set. A show cannot be added without one.
    pub fn library(&self) -> Option<PathBuf> {
        self.inner.live.snapshot().settings.series.library.clone()
    }

    /// The time the service reads.
    pub fn clock(&self) -> &Clock {
        &self.inner.clock
    }

    /// What the watcher waits on: notified, with a permit that waits for it if it is not waiting
    /// yet, when a search is asked for and when a show is added to be searched.
    pub fn wake(&self) -> Arc<Notify> {
        Arc::clone(&self.inner.wake)
    }

    /// Stops watching the show. Its episodes, grabs, blocks and queued searches go with it. The
    /// files in the library stay where they are.
    pub async fn remove(&self, id: SeriesId) -> Result<(), SeriesError> {
        if self.inner.store.remove_series(id).await? {
            Ok(())
        } else {
            Err(SeriesError::NotFound)
        }
    }

    /// Monitors or stops monitoring a show, a season or an episode. A show's toggle watches the
    /// show or stops, and leaves each episode's own flag as it is: an episode is wanted when both
    /// are on. A season's sets each of its episodes. It searches for nothing:
    /// [`ask_search`](Self::ask_search) does.
    pub async fn set_monitored(&self, target: SeriesTarget, on: bool) -> Result<(), SeriesError> {
        if self.inner.store.set_series_monitored(target, on).await? {
            Ok(())
        } else {
            Err(SeriesError::NotFound)
        }
    }

    /// Asks the watcher to search for what the show, the season or the episode still wants,
    /// and wakes it. The ask is a row of the queue (`Store::queued_series_searches`), so it
    /// survives a restart, and one that waits already is not made twice.
    pub async fn ask_search(&self, target: SeriesTarget) -> Result<(), SeriesError> {
        let now = self.inner.clock.now();
        if self.inner.store.queue_series_search(target, now).await? {
            self.inner.wake.notify_one();
            Ok(())
        } else {
            Err(SeriesError::NotFound)
        }
    }

    /// Sets `[series] library`, the folder the episodes are imported into. The path has to be a
    /// full path of plain folder names to a folder that is there, that the server can make a
    /// file in, and that is not inside the server's own work and data folders (the checks of a
    /// category's folder). The file is written only when it passed, and the setting is live
    /// when this returns.
    pub async fn set_library(&self, path: PathBuf) -> Result<(), SeriesError> {
        let dir = path
            .to_str()
            .and_then(AbsoluteDir::new)
            .ok_or(SeriesError::LibraryPath)?;
        let own = self
            .inner
            .writer
            .inspect(|file| {
                let dirs = crate::settings::Dirs::read(file);
                OwnFolders {
                    work: dirs.work,
                    data: file.data_dir().to_owned(),
                    complete: dirs.complete,
                }
            })
            .await?;
        let probed = {
            let dir = dir.clone();
            tokio::task::spawn_blocking(move || dir.probe(&own)).await
        };
        probed.unwrap_or_else(|_| {
            Err(Refusal::Unreadable {
                path: dir.as_str().to_owned(),
                error: "the check did not finish".to_owned(),
            })
        })?;
        let library = dir.as_str().to_owned();
        self.inner
            .writer
            .edit(move |document| set_series_library(document, &library))
            .await?;
        Ok(())
    }

    /// Every watched show by title, with the counts of its episodes now.
    pub async fn list(&self) -> Result<Vec<ShowSummary>, SeriesError> {
        let now = self.inner.clock.now();
        let counts = self.inner.store.series_counts(now).await?;
        Ok(counts.into_iter().map(ShowSummary::of).collect())
    }

    /// The episodes every watched show wants now, or holds a live grab of: aired, monitored, with
    /// a number and no file, the newest first. `limit` of them from `offset`, and how many there
    /// are.
    pub async fn wanted(
        &self,
        limit: u32,
        offset: u32,
    ) -> Result<(Vec<AcrossRow>, u32), SeriesError> {
        let now = self.inner.clock.now();
        Ok(self.inner.store.wanted_episodes(now, limit, offset).await?)
    }

    /// The monitored episodes of every watched show that air in the next [`UPCOMING_DAYS`] days,
    /// the soonest first.
    pub async fn upcoming(&self) -> Result<Vec<AcrossRow>, SeriesError> {
        let now = self.inner.clock.now();
        let until = Timestamp::from_secs(now.secs() + UPCOMING_DAYS * 86_400);
        Ok(self.inner.store.upcoming_episodes(now, until).await?)
    }

    /// A show with the state of each episode now, by season and number, from one read of the
    /// store. `None` when no such show is watched.
    pub async fn detail(&self, id: SeriesId) -> Result<Option<ShowDetail>, SeriesError> {
        let now = self.inner.clock.now();
        let Some(rows) = self.inner.store.series_episodes(id).await? else {
            return Ok(None);
        };
        Ok(Some(ShowDetail {
            episodes: model::views(&rows, now),
            specials: model::special_views(&rows, now),
            show: rows.series,
        }))
    }

    /// What the watcher needs to look for the episodes of the show (see [`Hunt`]): what it wants
    /// now, the show as the choice of a release reads it, the row of each episode by season and
    /// number, and the release titles that are blocked.
    pub async fn hunt(&self, id: SeriesId) -> Result<Hunt, SeriesError> {
        let now = self.inner.clock.now();
        let rows = self
            .inner
            .store
            .series_episodes(id)
            .await?
            .ok_or(SeriesError::NotFound)?;
        let blocked = self.inner.store.blocked_series_titles(id).await?;
        Ok(Hunt::of(&rows, blocked, now))
    }
}
