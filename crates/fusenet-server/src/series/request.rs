//! What an app asks of the shows on somebody's behalf: a show by its TheTVDB id, and seasons of it.
//! Every ask can be made twice, and by two at once, and what it adds is there once.

use fusenet_tv::Scheme;
use fusenet_tv::tvmaze::Show;
use fusenet_tv::upgrade::Wish;

use super::{Series, SeriesError, TvmazeError};
use crate::domain::{AddHow, EpisodeId, Monitor, SeasonsAsked, SeriesId};
use crate::store::{SeasonsTaken, SeriesSeasons};

/// A show that TheTVDB has a number for.
#[derive(Debug, Clone)]
pub enum Found {
    /// It is watched.
    Watched(SeriesId),
    /// It is not, and TVmaze says this of it.
    Unwatched(Box<Show>),
}

/// A show that is asked for.
#[derive(Debug, Clone)]
pub struct Request {
    /// Its number on TheTVDB.
    pub tvdb: u32,
    /// What it is wanted in, if it is not watched yet.
    pub wish: Wish,
    /// How its releases number its episodes, when that is known better than TVmaze tells.
    pub numbering: Option<Scheme>,
    /// The seasons wanted of it.
    pub seasons: SeasonsAsked,
}

impl Series {
    /// The show TheTVDB knows as `tvdb`. A watched one is found without a call, unless TVmaze stopped
    /// giving it the number: the number may be another show's by now. TVmaze is asked for any other, by
    /// the number and never by a name. Refused with [`SeriesError::TwoShows`] when two have it.
    pub async fn by_tvdb(&self, tvdb: u32) -> Result<Found, SeriesError> {
        let store = &self.inner.store;
        let have = store.series_by_tvdb(tvdb).await?;
        if let [one, other, ..] = have.as_slice() {
            let (one, other) = (one.title.clone(), other.title.clone());
            return Err(SeriesError::TwoShows(one, other));
        }
        let have = have.first();
        if let Some(show) = have.filter(|show| !show.tvdb_kept) {
            return Ok(Found::Watched(show.id));
        }
        let show = match (self.inner.tvmaze.show_by_tvdb(tvdb).await, have) {
            (Ok(show), _) => show,
            // Nobody else has it.
            (Err(TvmazeError::NotFound), Some(show)) => return Ok(Found::Watched(show.id)),
            (Err(error), _) => return Err(error.into()),
        };
        let Some(watched) = store.series_by_tvmaze(show.id).await? else {
            return Ok(Found::Unwatched(Box::new(show)));
        };
        // It was stored before TVmaze knew its number, or while TVmaze had forgotten it.
        store
            .refresh_series(watched.id, show, self.inner.clock.now())
            .await?;
        Ok(Found::Watched(watched.id))
    }

    /// Watches the show for the seasons asked for, and says whether it is new. Of a show that is
    /// watched already, they are monitored with what it had ([`ask_seasons`](Self::ask_seasons)).
    /// Refused when the show has none of the seasons, or when the library is away.
    pub async fn request(&self, request: Request) -> Result<(SeriesId, bool), SeriesError> {
        self.request_in(request, None).await
    }

    pub(crate) async fn request_in(
        &self,
        request: Request,
        root: Option<crate::store::Root>,
    ) -> Result<(SeriesId, bool), SeriesError> {
        let mut show = match self.by_tvdb(request.tvdb).await? {
            Found::Watched(id) => {
                self.ask_seasons(id, request.seasons).await?;
                return Ok((id, false));
            }
            Found::Unwatched(show) => *show,
        };
        let mut has: Vec<u16> = (show.episodes.iter())
            .filter(|episode| episode.number.is_some())
            .map(|episode| episode.season)
            .collect();
        has.sort_unstable();
        has.dedup();
        if !(has.iter()).any(|season| request.seasons.seasons.contains(season)) {
            return Err(SeriesError::NoSuchSeason(has));
        }
        self.make_category().await?;
        let library = self.library().at(root.as_ref().map(|r| r.path.as_str()));
        if !library.is_there(&self.inner.store).await? {
            return Err(SeriesError::LibraryAway(library.root().to_owned()));
        }
        if let Some(scheme) = request.numbering {
            show.numbering = scheme;
        }
        let how = AddHow {
            wish: request.wish,
            monitor: Monitor::Seasons(request.seasons.clone()),
        };
        match self.watch(show, how, root).await {
            Ok(id) => Ok((id, true)),
            Err(SeriesError::Already(id)) => {
                self.ask_seasons(id, request.seasons).await?;
                Ok((id, false))
            }
            Err(error) => Err(error),
        }
    }

    /// Monitors seasons of a watched show, beside what it is monitored for. One that was not watched
    /// is from now on, for these seasons alone.
    pub async fn ask_seasons(&self, id: SeriesId, asked: SeasonsAsked) -> Result<(), SeriesError> {
        let now = self.inner.clock.now();
        match self.inner.store.ask_seasons(id, asked, now).await? {
            SeasonsTaken::Taken => {
                self.inner.wake.notify_one();
                Ok(())
            }
            SeasonsTaken::NoSuch(has) => Err(SeriesError::NoSuchSeason(has)),
            SeasonsTaken::NoShow => Err(SeriesError::NotFound),
        }
    }

    /// Monitors the episodes, of whatever shows they are, or stops.
    pub async fn set_episodes_monitored(
        &self,
        episodes: Vec<EpisodeId>,
        on: bool,
    ) -> Result<(), SeriesError> {
        let store = &self.inner.store;
        Ok(store.set_episodes_monitored(episodes, on).await?)
    }

    /// Every watched show with what each of its seasons has now.
    pub async fn by_season(&self) -> Result<Vec<SeriesSeasons>, SeriesError> {
        let now = self.inner.clock.now();
        Ok(self.inner.store.series_seasons(None, now).await?)
    }

    /// The show with what each of its seasons has now. `None` when no such show is watched.
    pub async fn seasons(&self, id: SeriesId) -> Result<Option<SeriesSeasons>, SeriesError> {
        let now = self.inner.clock.now();
        let mut found = self.inner.store.series_seasons(Some(id), now).await?;
        Ok(found.pop())
    }
}
