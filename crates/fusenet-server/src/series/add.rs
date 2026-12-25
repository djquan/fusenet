//! Looking a show up, adding it, and keeping its episodes current.

use std::collections::HashMap;

use fusenet_tv::tvmaze::{Show, ShowHit};

use super::{Series, SeriesError, TvmazeError, import};
use crate::collect::step::has_passed;
use crate::domain::{AddHow, SeriesId, Timestamp};
use crate::settings::ensure_category;
use crate::store::{NewSeries, OnDisk, Refreshed, SeriesAdded};

/// A show is read from TVmaze again when it was last read this long ago.
pub const REFRESH_EVERY_SECS: i64 = 12 * 3600;
/// A show whose refresh failed is not tried again for this long.
const RETRY_AFTER_SECS: i64 = 15 * 60;
/// How many shows one [`Series::refresh_due`] reads, three calls each, so TVmaze's limit of 20 calls
/// in 10 seconds holds two of them in a row.
pub const REFRESH_PER_CALL: usize = 3;
/// The longest a search is, in bytes, before TVmaze is asked.
const MAX_QUERY_BYTES: usize = 200;

/// What [`Series::refresh_due`] did.
#[derive(Debug, Default)]
pub struct RefreshReport {
    /// The shows that were read, with what changed in each.
    pub refreshed: Vec<(SeriesId, Refreshed)>,
    /// The shows whose refresh failed, with why.
    pub failed: Vec<(SeriesId, SeriesError)>,
}

impl Series {
    /// The shows TVmaze finds for `q`, best first. A search of nothing finds nothing, without a
    /// call.
    pub async fn lookup(&self, q: &str) -> Result<Vec<ShowHit>, SeriesError> {
        let q = q.trim();
        if q.is_empty() {
            return Ok(Vec::new());
        }
        let q = truncated(q, MAX_QUERY_BYTES);
        Ok(self.inner.tvmaze.search(q).await?)
    }

    /// Watches the show TVmaze knows as `tvmaze`, as `how` says. It reads the show and all its
    /// episodes from TVmaze, makes the category of the show's downloads if the file has none, and
    /// stores the show in one commit. An episode that has a file under its own name in the show's
    /// folder of the library is stored with it, by the rules an import finds one by: the show was
    /// watched before, or the library is older than fusenet. No file is changed. A show added
    /// with [`Monitor::All`] has a search of the
    /// whole show queued, and the watcher woken.
    ///
    /// The category is made with no Newznab categories: its folder is the library, and a grab
    /// that names no category must not land there unfiled.
    ///
    /// Refused with [`SeriesError::Already`] when the show is watched.
    pub async fn add(&self, tvmaze: u32, how: AddHow) -> Result<SeriesId, SeriesError> {
        self.add_in(tvmaze, how, None).await
    }

    pub(crate) async fn add_in(
        &self,
        tvmaze: u32,
        how: AddHow,
        root: Option<crate::store::Root>,
    ) -> Result<SeriesId, SeriesError> {
        if let Some(have) = self.inner.store.series_by_tvmaze(tvmaze).await? {
            return Err(SeriesError::Already(have.id));
        }
        let show = self.inner.tvmaze.show(tvmaze).await?;
        self.make_category().await?;
        self.watch(show, how, root).await
    }

    /// Makes the category of the shows' downloads if the file has none.
    pub(super) async fn make_category(&self) -> Result<(), SeriesError> {
        let snapshot = self.inner.live.snapshot();
        let settings = &snapshot.settings;
        let category = &settings.series.category;
        if !settings
            .categories
            .iter()
            .any(|have| have.name.eq_ignore_ascii_case(category))
        {
            let name = category.clone();
            self.inner
                .writer
                .edit(move |document| ensure_category(document, &name, &[]))
                .await?;
        }
        Ok(())
    }

    /// Stores the show that TVmaze says is `show`, with what the library has of it.
    pub(super) async fn watch(
        &self,
        show: Show,
        how: AddHow,
        root: Option<crate::store::Root>,
    ) -> Result<SeriesId, SeriesError> {
        let library = self.library().at(root.as_ref().map(|r| r.path.as_str()));
        let folder = library_folder(&show);
        let mut on_disk = self.on_disk(&library, &show, folder.clone()).await;
        loop {
            let new = NewSeries {
                folder: folder.clone(),
                show: show.clone(),
                on_disk: Some(on_disk),
                wish: how.wish.clone(),
                monitor: how.monitor.clone(),
                now: self.inner.clock.now(),
            };
            match self
                .inner
                .store
                .add_series_in(new, root.as_ref().map(|r| r.id), true)
                .await?
            {
                SeriesAdded::Created(id) => {
                    self.note_titles(id, &show, self.inner.clock.now());
                    if how.monitor.searches() {
                        self.inner.wake.notify_one();
                    }
                    return Ok(id);
                }
                SeriesAdded::Existing(id) => return Err(SeriesError::Already(id)),
                SeriesAdded::Elsewhere(folder) => {
                    on_disk = self.on_disk(&library, &show, folder).await
                }
            }
        }
    }

    /// The files the library has for the numbered episodes of the show in `folder`, read off the
    /// async runtime.
    async fn on_disk(
        &self,
        library: &crate::collect::Library,
        show: &Show,
        folder: String,
    ) -> OnDisk {
        let library = library.root().to_owned();
        let episodes = show
            .episodes
            .iter()
            .filter_map(|episode| Some((episode.season, episode.number?)))
            .collect();
        let of = folder.clone();
        let custom = self
            .inner
            .live
            .snapshot()
            .settings
            .downloads
            .episode_format
            .is_some();
        let files =
            tokio::task::spawn_blocking(move || import::on_disk(&library, &of, &episodes, custom))
                .await;
        OnDisk {
            folder,
            files: files.unwrap_or_else(|error| {
                tracing::warn!(%error, "the files a new show has in the library could not be read");
                HashMap::new()
            }),
        }
    }

    /// Reads the show from TVmaze again and brings its stored episodes in step: a new episode is
    /// added, taking the show's monitor flag, a changed title or air date is taken, and an
    /// episode TVmaze no longer lists is dropped unless it has a file. Nothing changes when
    /// TVmaze gives no answer.
    pub async fn refresh(&self, id: SeriesId) -> Result<Refreshed, SeriesError> {
        self.refresh_at(id, self.inner.clock.now()).await
    }

    /// [`refresh`](Self::refresh) for each show last read 12 hours before `now` or more, or
    /// never, and for each whose other titles could not be read 15 minutes ago: the least recently
    /// read first, at most [`REFRESH_PER_CALL`] in one call. It stops at the first
    /// failure that says TVmaze cannot be asked now (unreachable, too many requests, an error
    /// status), and a show whose refresh failed is left alone for 15 minutes, so a watcher that
    /// calls this every minute asks TVmaze for nothing in between.
    pub async fn refresh_due(&self, now: Timestamp) -> RefreshReport {
        let mut report = RefreshReport::default();
        let by = Timestamp::from_secs(now.secs() - REFRESH_EVERY_SECS);
        let due = match self.inner.store.series_read_by(by, now).await {
            Ok(due) => due,
            Err(error) => {
                tracing::warn!(%error, "could not list the shows that are due for a refresh");
                return report;
            }
        };
        let due: Vec<SeriesId> = {
            let mut tried = lock(&self.inner.tried);
            tried.retain(|_, at| !has_passed(*at, RETRY_AFTER_SECS, now));
            let mut untitled: Vec<SeriesId> = (lock(&self.inner.untitled).iter())
                .filter(|(id, at)| has_passed(**at, RETRY_AFTER_SECS, now) && !due.contains(id))
                .map(|(id, _)| *id)
                .collect();
            untitled.sort_unstable();
            due.into_iter()
                .chain(untitled)
                .filter(|id| !tried.contains_key(id))
                .take(REFRESH_PER_CALL)
                .collect()
        };
        for id in due {
            match self.refresh_at(id, now).await {
                Ok(refreshed) => report.refreshed.push((id, refreshed)),
                Err(error) => {
                    lock(&self.inner.tried).insert(id, now);
                    let down = matches!(
                        error,
                        SeriesError::Tvmaze(
                            TvmazeError::Unreachable(_)
                                | TvmazeError::RateLimited
                                | TvmazeError::Status(_)
                        )
                    );
                    report.failed.push((id, error));
                    if down {
                        break;
                    }
                }
            }
        }
        report
    }

    async fn refresh_at(&self, id: SeriesId, now: Timestamp) -> Result<Refreshed, SeriesError> {
        let row = self.inner.store.series(id).await?;
        let Some(row) = row else {
            lock(&self.inner.untitled).remove(&id);
            return Err(SeriesError::NotFound);
        };
        let show = match self.inner.tvmaze.show(row.tvmaze).await {
            Ok(show) => show,
            Err(error) => {
                if matches!(error, TvmazeError::NotFound) {
                    self.inner.store.keep_series_tvdb(id).await?;
                }
                return Err(error.into());
            }
        };
        self.note_titles(id, &show, now);
        let refreshed = self
            .inner
            .store
            .refresh_series(id, show, now)
            .await?
            .ok_or(SeriesError::NotFound)?;
        lock(&self.inner.tried).remove(&id);
        Ok(refreshed)
    }
}

impl Series {
    /// Remembers whether the other titles of the show were read, so that the next
    /// [`refresh_due`](Self::refresh_due) after a wait reads those that were not.
    fn note_titles(&self, id: SeriesId, show: &Show, now: Timestamp) {
        let mut untitled = lock(&self.inner.untitled);
        if show.titles.is_none() {
            untitled.insert(id, now);
        } else {
            untitled.remove(&id);
        }
    }
}

fn lock<K, V>(mutex: &std::sync::Mutex<HashMap<K, V>>) -> std::sync::MutexGuard<'_, HashMap<K, V>> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// `q` cut to at most `max` bytes at a character boundary.
fn truncated(q: &str, max: usize) -> &str {
    let mut end = q.len().min(max);
    while !q.is_char_boundary(end) {
        end -= 1;
    }
    &q[..end]
}

/// The folder of the library a show is kept in: `Title (Year)`, or `Title` when TVmaze dates no
/// premiere. It is made safe the way the engine makes a job's folder (`folder_name`), and the
/// year is kept when the title is cut to fit. A title that leaves nothing is `Show <id>`.
pub(super) fn library_folder(show: &Show) -> String {
    let fallback = || format!("Show {}", show.id);
    let year = show
        .premiered
        .map(|date| format!(" ({})", date.year()))
        .unwrap_or_default();
    let mut title = fusenet::folder_name(&show.name).unwrap_or_else(fallback);
    while title.len() + year.len() > fusenet::MAX_FOLDER_BYTES {
        title.pop();
    }
    fusenet::folder_name(&format!("{}{year}", title.trim_end())).unwrap_or_else(fallback)
}

impl Series {
    /// Adopt a reviewed directory verbatim. Never silently switch to a different
    /// directory if another title won the race for this one.
    pub(crate) async fn adopt(
        &self,
        review: crate::collect::scan::Review,
        tvmaze: u32,
        disk: OnDisk,
        how: AddHow,
    ) -> Result<SeriesId, SeriesError> {
        let show = self.inner.tvmaze.show(tvmaze).await?;
        if show.id != tvmaze {
            return Err(SeriesError::NotFound);
        }
        self.adopt_show(review, show, disk, how).await
    }

    pub(crate) async fn adopt_show(
        &self,
        review: crate::collect::scan::Review,
        show: Show,
        disk: OnDisk,
        how: AddHow,
    ) -> Result<SeriesId, SeriesError> {
        let available: std::collections::HashSet<_> = show
            .episodes
            .iter()
            .filter_map(|episode| Some((episode.season, episode.number?)))
            .collect();
        if disk.files.keys().any(|key| !available.contains(key)) {
            return Err(SeriesError::NotFound);
        }
        self.make_category().await?;
        let root_id = review.root_id;
        if !review.unchanged(self.library().root()).await {
            return Err(SeriesError::LibraryChanged);
        }
        let now = self.inner.clock.now();
        let new = NewSeries {
            folder: disk.folder.clone(),
            show: show.clone(),
            on_disk: Some(disk),
            wish: how.wish,
            monitor: how.monitor,
            now,
        };
        let monitored = !matches!(new.monitor, crate::domain::Monitor::None);
        match self
            .inner
            .store
            .add_series_in(new, root_id, monitored)
            .await?
        {
            SeriesAdded::Created(id) => {
                self.note_titles(id, &show, now);
                Ok(id)
            }
            SeriesAdded::Existing(id) => Err(SeriesError::Already(id)),
            SeriesAdded::Elsewhere(_) => Err(SeriesError::NotFound),
        }
    }
}

#[cfg(test)]
mod tests {
    use fusenet_tv::AirDate;

    use super::*;

    fn show(name: &str, premiered: Option<(u16, u8, u8)>) -> Show {
        Show {
            details: Default::default(),
            id: 7,
            name: name.to_owned(),
            url: None,
            premiered: premiered.and_then(|(y, m, d)| AirDate::new(y, m, d)),
            status: None,
            network: None,
            country: None,
            tvdb: None,
            imdb: None,
            numbering: fusenet_tv::Scheme::Seasons,
            episodes: Vec::new(),
            titles: None,
        }
    }

    #[test]
    fn the_folder_is_the_title_and_the_year_of_the_premiere() {
        assert_eq!(
            library_folder(&show("The Office", Some((2005, 3, 24)))),
            "The Office (2005)"
        );
        assert_eq!(library_folder(&show("The Office", None)), "The Office");
    }

    #[test]
    fn a_title_is_made_a_safe_folder_name() {
        assert_eq!(
            library_folder(&show("AC/DC: Live\u{7}", Some((2020, 1, 1)))),
            "AC_DC: Live_ (2020)"
        );
        assert_eq!(
            library_folder(&show("..", Some((2020, 1, 1)))),
            "Show 7 (2020)"
        );
        assert_eq!(library_folder(&show("///", None)), "Show 7");
        assert_eq!(library_folder(&show("  Padded  ", None)), "Padded");
    }

    #[test]
    fn a_title_that_is_too_long_is_cut_and_the_year_stays() {
        let folder = library_folder(&show(&"é".repeat(300), Some((2013, 9, 24))));
        assert!(folder.ends_with(" (2013)"), "{folder}");
        assert!(
            folder.len() <= fusenet::MAX_FOLDER_BYTES,
            "{}",
            folder.len()
        );
        assert!(folder.starts_with('é'));
    }

    #[test]
    fn a_search_is_cut_at_a_character() {
        assert_eq!(truncated("abc", 200), "abc");
        assert_eq!(truncated("abcdef", 3), "abc");
        assert_eq!(truncated("aé", 2), "a", "é takes bytes 1 and 2");
        assert_eq!(truncated("é", 0), "");
    }
}
