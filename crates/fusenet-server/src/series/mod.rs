//! Watched series: `fusenet serve` follows TV shows the way Sonarr does (`docs/series/plan.md`).
//!
//! [`Series`] is the service the Series pages and the watcher are built on. It knows nothing of
//! indexers or jobs: it holds the shows, their episodes and what each episode is, reads TVmaze
//! for them, and answers the questions the watcher asks of a show (what it wants, which releases
//! are its own).
//!
//! ```text
//!   Series pages ──► add, remove, set_monitored, set_wish, replace, ──────┐
//!                    set_numbering, ask_search, set_category, list, detail │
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
//! grabs, settles the jobs that ended, files their videos in the library and retires the files that
//! gave way. `watch.rs` is the
//! task and its step, `hunt.rs` the searches, the feed and the grabs, `import.rs` the files.

mod add;
mod error;
mod hunt;
pub(crate) mod import;
mod model;
mod pick;
mod request;
mod titles;
mod tvmaze;
mod watch;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use fusenet_tv::Scheme;
use fusenet_tv::title::key;
use fusenet_tv::tvmaze::MAX_TITLE_BYTES;
use fusenet_tv::upgrade::Wish;
use tokio::sync::Notify;

pub use add::{REFRESH_EVERY_SECS, REFRESH_PER_CALL, RefreshReport};
pub use error::SeriesError;
pub use model::{EpisodeView, Hunt, ShowDetail, ShowOfJob, ShowSummary, SpecialView, Wanted};
pub use request::{Found, Request};
pub use titles::{Standing, TitleView};
pub use tvmaze::{Tvmaze, TvmazeError};
pub use watch::{Stepped, Watch};

pub use model::wish;

use model::Named;
use titles::Names;

use crate::collect::Library;
use crate::collect::files::{Seen, look};
use crate::collect::offers::has_indexer;
use crate::config_writer::ConfigWriter;
use crate::domain::{
    Asker, EpisodeId, JobRow, NzoId, SearchId, SeriesId, SeriesTarget, Timestamp, TitleId,
};
use crate::indexers::Clock;
use crate::outbound::BuildError;
use crate::settings::{Live, set_series_category};
use crate::store::{AcrossRow, LibraryKind, ReplaceAsked, Store};

/// The Newznab category a show's downloads are filed under: TV.
const TV_NEWZNAB_CATEGORY: u32 = 5000;

/// The Newznab category of anime.
const ANIME_NEWZNAB_CATEGORY: u32 = 5070;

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
    /// When the other titles of a show were last asked for in vain.
    untitled: Mutex<HashMap<SeriesId, Timestamp>>,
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
                untitled: Mutex::default(),
            }),
        })
    }

    /// The library as the settings are now: the folder of the series category.
    pub fn library(&self) -> Library {
        let snapshot = self.inner.live.snapshot();
        Library::of(
            &snapshot,
            LibraryKind::Series,
            &snapshot.settings.series.category,
        )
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

    /// Wants the show as `wish` says from now on. It says what later grabs may be of, and whether
    /// they replace the files of the last days: every file stays until a better one is here, and
    /// nothing is searched for because of it.
    pub async fn set_wish(&self, id: SeriesId, wish: Wish) -> Result<(), SeriesError> {
        if self.inner.store.set_series_wish(id, wish).await? {
            Ok(())
        } else {
            Err(SeriesError::NotFound)
        }
    }

    /// Numbers the show by `scheme` from now on: how the names of its releases are read, and how the
    /// indexers are asked for them. What the show has and what is being fetched for it stays, and
    /// nothing is searched for because of it. The watcher is woken, to read a show that is counted
    /// from TVmaze again.
    pub async fn set_numbering(&self, id: SeriesId, scheme: Scheme) -> Result<(), SeriesError> {
        if self.inner.store.set_series_numbering(id, scheme).await? {
            self.inner.wake.notify_one();
            Ok(())
        } else {
            Err(SeriesError::NotFound)
        }
    }

    /// The other titles of the show, in the order they came. Read apart from
    /// [`detail`](Self::detail), as what a title is good for depends on every watched show.
    pub async fn titles(&self, id: SeriesId) -> Result<Vec<TitleView>, SeriesError> {
        let store = &self.inner.store;
        let show = store.series(id).await?.ok_or(SeriesError::NotFound)?;
        let named = store.named_shows().await?;
        let others = named.iter().find(|named| named.id == id);
        let others = others.map_or(&[][..], |named| &named.others);
        Ok(titles::views(&show, others, &Names::of(&named)))
    }

    /// Finds the show by `title` too from now on, whatever TVmaze says later. Nothing is searched
    /// for because of it. Refused with [`SeriesError::NotATitle`] when it has no letter or digit, or
    /// is over [`MAX_TITLE_BYTES`].
    pub async fn add_title(&self, id: SeriesId, title: &str) -> Result<(), SeriesError> {
        let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
        if key(&title).is_empty() || title.len() > MAX_TITLE_BYTES {
            return Err(SeriesError::NotATitle);
        }
        if self.inner.store.add_series_title(id, title).await? {
            Ok(())
        } else {
            Err(SeriesError::NotFound)
        }
    }

    /// Finds the show by the title no more, whatever TVmaze says later. What came of it stays.
    pub async fn remove_title(&self, id: SeriesId, title: TitleId) -> Result<(), SeriesError> {
        if self.inner.store.remove_series_title(id, title).await? {
            Ok(())
        } else {
            Err(SeriesError::NotFound)
        }
    }

    /// Asks for another file in the place of the one the episode has, and searches for it now: the
    /// release that file came from is never taken again, and the file stays until another is in the
    /// library. Asked twice it is one ask. Refused with [`SeriesError::Fetching`] while a release
    /// of the episode is being fetched, and with [`SeriesError::NoIndexer`] when none is on.
    pub async fn replace(&self, id: SeriesId, episode: EpisodeId) -> Result<(), SeriesError> {
        if !has_indexer(&self.inner.live.snapshot()) {
            return Err(SeriesError::NoIndexer);
        }
        let store = &self.inner.store;
        let Some(path) = store.episode_file_path(id, episode).await? else {
            return Err(SeriesError::NotFound);
        };
        let at = self
            .library()
            .for_title(store, id.get())
            .await?
            .root()
            .join(path);
        let seen = tokio::task::spawn_blocking(move || look(&at)).await;
        let size = match seen {
            Ok(Ok(Seen::File(size))) => Some(size),
            _ => None,
        };
        let now = self.inner.clock.now();
        match store.ask_replace(id, episode, size, now).await? {
            ReplaceAsked::Asked => {
                self.inner.wake.notify_one();
                Ok(())
            }
            ReplaceAsked::Fetching => Err(SeriesError::Fetching),
            ReplaceAsked::NoFile => Err(SeriesError::NotFound),
        }
    }

    /// Restores the previous file if this episode still has its upgrade.
    pub async fn undo_upgrade(
        &self,
        id: SeriesId,
        episode: EpisodeId,
        replaced: i64,
    ) -> Result<bool, SeriesError> {
        Ok(crate::collect::replaced::undo(
            &self.inner.store,
            self.library(),
            crate::store::Owner::Episode(id, episode),
            replaced,
            self.clock().clone(),
        )
        .await?)
    }

    /// Keeps the file the episode has, whatever [`replace`](Self::replace) asked for.
    pub async fn keep(&self, id: SeriesId, episode: EpisodeId) -> Result<(), SeriesError> {
        if self.inner.store.keep_file(id, episode).await? {
            Ok(())
        } else {
            Err(SeriesError::NotFound)
        }
    }

    /// Asks the watcher to search for what `target` names, and wakes it: an episode, whether it
    /// is monitored, held or its releases blocked; the monitored episodes of a season, or all of
    /// one that has none; what a show wants. No monitor flag changes, and what is here, is being
    /// fetched or has not aired is not searched for. The ask is a row of the queue (`Store::queued_series_searches`), so it
    /// survives a restart, and one that waits already is not made twice. This is a person's ask
    /// ([`Asker::Person`]): it always ends, and with no indexer on it is refused with
    /// [`SeriesError::NoIndexer`] and queues nothing. Says which row it is.
    pub async fn ask_search(&self, target: SeriesTarget) -> Result<SearchId, SeriesError> {
        if !has_indexer(&self.inner.live.snapshot()) {
            return Err(SeriesError::NoIndexer);
        }
        let now = self.inner.clock.now();
        let store = &self.inner.store;
        let search = store
            .queue_series_search(target, now, Asker::Person)
            .await?;
        let search = search.ok_or(SeriesError::NotFound)?;
        self.inner.wake.notify_one();
        Ok(search)
    }

    /// Sets `[series] category`, whose folder is the library, to the category the file names
    /// `name` in any case. Refused with [`SeriesError::NoCategory`] for a name the file has no
    /// category of. The setting is live when this returns.
    pub async fn set_category(&self, name: &str) -> Result<(), SeriesError> {
        let wanted = name.trim().to_owned();
        let named = self
            .inner
            .live
            .snapshot()
            .settings
            .categories
            .iter()
            .find(|have| have.name != "*" && have.name.eq_ignore_ascii_case(&wanted))
            .map(|have| have.name.clone())
            .ok_or(SeriesError::NoCategory)?;
        self.inner
            .writer
            .edit(move |document| set_series_category(document, &named))
            .await?;
        Ok(())
    }

    /// Every watched show by title, with the counts of its episodes now.
    pub async fn list(&self) -> Result<Vec<ShowSummary>, SeriesError> {
        let now = self.inner.clock.now();
        let counts = self.inner.store.series_counts(now).await?;
        Ok(counts.into_iter().map(ShowSummary::of).collect())
    }

    /// The watched shows that want an episode now (aired, monitored, with a number, no file and no
    /// live grab), `limit` of them from `offset`: the one whose newest wanted episode aired last
    /// first, each with the episodes it wants.
    pub async fn wanted(&self, limit: u32, offset: u32) -> Result<Wanted, SeriesError> {
        let now = self.inner.clock.now();
        let found = self.inner.store.wanted_shows(now, limit, offset).await?;
        let mut shows = Vec::with_capacity(found.shows.len());
        for id in found.shows {
            let rows = self.inner.store.series_missing(id, now).await?;
            shows.extend(rows.map(|rows| ShowDetail::of(rows, now)));
        }
        Ok(Wanted {
            shows,
            shows_in_all: found.shows_in_all,
            episodes: found.episodes,
        })
    }

    /// The monitored episodes of every watched show that air in the next [`UPCOMING_DAYS`] days,
    /// the soonest first.
    pub async fn upcoming(&self) -> Result<Vec<AcrossRow>, SeriesError> {
        let now = self.inner.clock.now();
        let until = Timestamp::from_secs(now.secs() + UPCOMING_DAYS * 86_400);
        Ok(self.inner.store.upcoming_episodes(now, until).await?)
    }

    /// A show with the state of each episode now, by season and number, and what became of the
    /// last search of the show, each season and each episode, from one read of the store. `None` when no such show is watched.
    pub async fn detail(&self, id: SeriesId) -> Result<Option<ShowDetail>, SeriesError> {
        let now = self.inner.clock.now();
        let rows = self.inner.store.series_episodes(id).await?;
        Ok(rows.map(|rows| ShowDetail::of(rows, now)))
    }

    /// The show that each of `jobs` was grabbed for, by the watcher or by a person, from one read of
    /// the store, or none when none of them can be one. A read that fails is logged, and
    /// finds nothing: the jobs are listed without their shows.
    pub async fn shows_of(&self, jobs: &[JobRow]) -> HashMap<NzoId, ShowOfJob> {
        let grabbed: Vec<NzoId> = jobs
            .iter()
            .filter(|job| job.source.is_series_grab() || job.source.is_picked())
            .map(|job| job.nzo_id.clone())
            .collect();
        if grabbed.is_empty() {
            return HashMap::new();
        }
        let found = self
            .inner
            .store
            .series_of_jobs(grabbed)
            .await
            .unwrap_or_else(|error| {
                tracing::warn!(%error, "the shows of the jobs could not be read");
                HashMap::new()
            });
        found
            .into_iter()
            .map(|(job, (series, title, episode))| {
                let show = ShowOfJob {
                    series,
                    title,
                    episode,
                };
                (job, show)
            })
            .collect()
    }

    /// What the watcher needs to look for the episodes of the show (see [`Hunt`]): what it wants
    /// now, the show as the choice of a release reads it, the row of each episode by season and
    /// number, and the release titles that are blocked.
    pub async fn hunt(&self, id: SeriesId) -> Result<Hunt, SeriesError> {
        self.hunt_for(id, Named::Wants, &self.names().await?).await
    }

    /// Who has each title now.
    async fn names(&self) -> Result<Names, SeriesError> {
        Ok(Names::of(&self.inner.store.named_shows().await?))
    }

    /// [`hunt`](Self::hunt) for the episodes the rules of `named` say, where `names` says which
    /// titles other shows have.
    async fn hunt_for(
        &self,
        id: SeriesId,
        named: Named,
        names: &Names,
    ) -> Result<Hunt, SeriesError> {
        let now = self.inner.clock.now();
        let rows = self
            .inner
            .store
            .series_episodes(id)
            .await?
            .ok_or(SeriesError::NotFound)?;
        let blocked = self.inner.store.blocked_series_titles(id).await?;
        Ok(Hunt::of(&rows, names, blocked, now, named))
    }
}
