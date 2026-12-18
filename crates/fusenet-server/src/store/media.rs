//! The TV library tables.
//!
//! A write runs on the writer thread, inside the command's savepoint, so a series and its
//! seasons and episodes commit together or not at all. Reads use the read pool.

use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, Row, params};

use super::{Store, StoreError};
use crate::category_dir::AbsoluteDir;
use crate::config_edit::RelativeDir;
use crate::domain::media::{
    Episode, EpisodeFile, MonitorKind, NewEpisodeFile, NewSeason, NewSeries, Quality, QualityItem,
    QualityProfile, RootFolder, Season, Series, SeriesDetail,
};

const SERIES_COLUMNS: &str = "id, tmdb_id, title, sort_title, root_folder_id, path_relative, \
     profile_id, monitor, added_secs";

pub(super) const EPISODE_COLUMNS: &str =
    "id, series_id, season_id, season_number, episode_number, title, air_date_secs, monitored";

impl Store {
    pub(crate) async fn has_series(&self) -> Result<bool, StoreError> {
        self.inner
            .readers
            .read(|conn| {
                Ok(conn.query_row("SELECT EXISTS (SELECT 1 FROM series)", [], |r| r.get(0))?)
            })
            .await
    }

    pub(crate) async fn calendar(&self, start: i64, end: i64) -> Result<Vec<Episode>, StoreError> {
        self.inner
            .readers
            .read(move |conn| {
                let sql = format!(
                    "SELECT {EPISODE_COLUMNS} FROM episode
                               WHERE monitored=1 AND air_date_secs>=?1 AND air_date_secs<?2
                               ORDER BY air_date_secs, series_id, season_number, episode_number"
                );
                let mut stmt = conn.prepare(&sql)?;
                let rows = stmt.query_map([start, end], read_episode)?;
                Ok(rows.collect::<Result<Vec<_>, _>>()?)
            })
            .await
    }

    /// Monitored episodes, total episodes and next air date for each non-empty series.
    pub(crate) async fn series_coverage(
        &self,
        now: i64,
    ) -> Result<std::collections::HashMap<i64, (i64, i64, Option<i64>)>, StoreError> {
        self.inner
            .readers
            .read(move |conn| {
                let mut stmt = conn.prepare(
                    "SELECT series_id, sum(monitored), count(*),
                        min(CASE WHEN monitored AND air_date_secs>?1 THEN air_date_secs END)
                 FROM episode GROUP BY series_id",
                )?;
                let rows = stmt.query_map([now], |r| {
                    Ok((r.get(0)?, (r.get(1)?, r.get(2)?, r.get(3)?)))
                })?;
                Ok(rows.collect::<Result<_, _>>()?)
            })
            .await
    }

    /// Stores `path` as a root folder and returns the row.
    ///
    /// `path` has to be an absolute path of plain folder names, the same shape as a category's
    /// full path. A trailing slash is dropped. A path already stored is an error.
    pub async fn add_root_folder(&self, path: &Path) -> Result<RootFolder, StoreError> {
        let path = root_folder_path(path)?;
        self.sql(move |conn| insert_root_folder(conn, &path)).await
    }

    /// Stores the profile named "Any" when it is missing, and returns the stored row.
    ///
    /// A later call returns that row and does not write it again, so a cutoff changed after
    /// the first call stays changed.
    pub async fn add_default_quality_profile(&self) -> Result<QualityProfile, StoreError> {
        self.sql(insert_any).await
    }

    /// Stores a series and its seasons and episodes in one transaction, and returns them.
    ///
    /// The root folder and the profile have to already be stored. A duplicate TMDB id, season
    /// number or episode number leaves nothing from this call.
    pub async fn add_series(&self, series: NewSeries) -> Result<SeriesDetail, StoreError> {
        let path_relative = plain_relative(&series.path_relative, "a series path")?;
        let series = NewSeries {
            path_relative,
            ..series
        };
        self.sql(move |conn| insert_series(conn, &series)).await
    }

    /// The series with this TMDB id, or none when the library has no such row.
    pub async fn series_by_tmdb(&self, tmdb_id: u32) -> Result<Option<SeriesDetail>, StoreError> {
        self.inner
            .readers
            .read(move |conn| load_series_by_tmdb(conn, tmdb_id))
            .await
    }

    /// Writes episode titles and air dates from `seasons` onto the series with this TMDB id.
    ///
    /// The series title, folder and monitor stay as stored. An episode that is already stored
    /// keeps its monitored flag. A new episode takes the flag in `seasons`. A season that is
    /// already stored keeps its flag. A new season takes the flag in `seasons`. Nothing is
    /// removed. A series that is not stored is [`StoreError::NoSuchSeries`].
    pub async fn refresh_series(
        &self,
        tmdb_id: u32,
        seasons: Vec<NewSeason>,
    ) -> Result<SeriesDetail, StoreError> {
        self.sql(move |conn| refresh_series(conn, tmdb_id, &seasons))
            .await
    }

    /// Sets how the series monitors episodes, and resets every season and episode to match.
    ///
    /// [`MonitorKind::All`] monitors all of them. [`MonitorKind::None`] monitors none.
    /// [`MonitorKind::Future`] monitors an episode only when [`MonitorKind::monitors_episode`]
    /// says so for `now_secs`, and a season when one of its episodes is monitored.
    pub async fn set_series_monitor(
        &self,
        id: i64,
        monitor: MonitorKind,
        now_secs: i64,
    ) -> Result<(), StoreError> {
        self.sql(move |conn| apply_series_monitor(conn, id, monitor, now_secs))
            .await
    }

    /// Sets whether one episode is monitored.
    ///
    /// The series' monitor and the season's flag stay as they are.
    pub async fn set_episode_monitor(&self, id: i64, monitored: bool) -> Result<(), StoreError> {
        self.sql(move |conn| apply_episode_monitor(conn, id, monitored))
            .await
    }

    /// Stores a file for an episode that belongs to `file.series_id`.
    pub async fn add_episode_file(&self, file: NewEpisodeFile) -> Result<EpisodeFile, StoreError> {
        let relative_path = plain_relative(&file.relative_path, "an episode file")?;
        let size = stored_size(file.size)?;
        let file = NewEpisodeFile {
            relative_path,
            ..file
        };
        self.sql(move |conn| insert_episode_file(conn, &file, size))
            .await
    }

    /// Every root folder, in id order.
    pub async fn root_folders(&self) -> Result<Vec<RootFolder>, StoreError> {
        self.inner.readers.read(root_folders).await
    }

    /// Every quality profile, in id order, each with its qualities in position order.
    pub async fn quality_profiles(&self) -> Result<Vec<QualityProfile>, StoreError> {
        self.inner.readers.read(quality_profiles).await
    }

    /// Every series, ordered by sort title without regard to case, then by id.
    pub async fn list_series(&self) -> Result<Vec<Series>, StoreError> {
        self.inner.readers.read(list_series_rows).await
    }

    /// One series with its seasons and episodes, or none when `id` is not stored.
    pub async fn series_detail(&self, id: i64) -> Result<Option<SeriesDetail>, StoreError> {
        self.inner
            .readers
            .read(move |conn| load_series(conn, id))
            .await
    }

    /// Monitored episodes that have no file and have already aired, or have no air date.
    ///
    /// This is [`Episode::is_wanted`]. `now_secs` is the clock. An episode airing at that
    /// second is included. Ordered by series, season, episode, then id.
    pub async fn list_wanted(&self, now_secs: i64) -> Result<Vec<Episode>, StoreError> {
        self.inner
            .readers
            .read(move |conn| wanted_rows(conn, now_secs))
            .await
    }
}

fn root_folder_path(path: &Path) -> Result<String, StoreError> {
    let Some(text) = path.to_str() else {
        return Err(StoreError::Unrepresentable("a root folder path"));
    };
    match AbsoluteDir::new(text) {
        Some(dir) => Ok(dir.as_str().to_owned()),
        None => Err(StoreError::MediaPath {
            kind: "a root folder",
            need: "an absolute path of plain folder names",
        }),
    }
}

fn plain_relative(text: &str, kind: &'static str) -> Result<String, StoreError> {
    match RelativeDir::new(text) {
        Some(dir) => Ok(dir.as_str().to_owned()),
        None => Err(StoreError::MediaPath {
            kind,
            need: "folder names under its root",
        }),
    }
}

fn stored_size(size: u64) -> Result<i64, StoreError> {
    i64::try_from(size).map_err(|_| StoreError::Unrepresentable("episode file size"))
}

fn exactly_one(changed: usize, kind: &'static str, id: i64) -> Result<(), StoreError> {
    if changed == 1 {
        Ok(())
    } else {
        Err(StoreError::NoSuchMedia { kind, id })
    }
}

fn insert_root_folder(conn: &Connection, path: &str) -> Result<RootFolder, StoreError> {
    conn.execute("INSERT INTO root_folder (path) VALUES (?1)", [path])?;
    load_root(conn, conn.last_insert_rowid())
}

fn load_root(conn: &Connection, id: i64) -> Result<RootFolder, StoreError> {
    let path: String =
        conn.query_row("SELECT path FROM root_folder WHERE id = ?1", [id], |row| {
            row.get(0)
        })?;
    Ok(RootFolder {
        id,
        path: PathBuf::from(path),
    })
}

fn root_folders(conn: &Connection) -> Result<Vec<RootFolder>, StoreError> {
    let mut statement = conn.prepare("SELECT id, path FROM root_folder ORDER BY id")?;
    let rows = statement.query_map([], |row| {
        Ok(RootFolder {
            id: row.get(0)?,
            path: PathBuf::from(row.get::<_, String>(1)?),
        })
    })?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

fn insert_any(conn: &Connection) -> Result<QualityProfile, StoreError> {
    if let Some(id) = any_id(conn)? {
        return load_profile(conn, id);
    }
    let template = QualityProfile::any(0);
    conn.execute(
        "INSERT INTO quality_profile (name, cutoff) VALUES (?1, ?2)",
        params![template.name, template.cutoff.as_str()],
    )?;
    let id = conn.last_insert_rowid();
    insert_items(conn, id, &template.items)?;
    load_profile(conn, id)
}

fn any_id(conn: &Connection) -> Result<Option<i64>, StoreError> {
    Ok(conn
        .query_row(
            "SELECT id FROM quality_profile WHERE name = ?1",
            [QualityProfile::ANY_NAME],
            |row| row.get(0),
        )
        .optional()?)
}

fn insert_items(
    conn: &Connection,
    profile_id: i64,
    items: &[QualityItem],
) -> Result<(), StoreError> {
    let mut statement = conn.prepare(
        "INSERT INTO quality_item (profile_id, position, quality, allowed) \
         VALUES (?1, ?2, ?3, ?4)",
    )?;
    for (position, item) in items.iter().enumerate() {
        let position = i64::try_from(position)
            .map_err(|_| StoreError::Unrepresentable("a quality position"))?;
        statement.execute(params![
            profile_id,
            position,
            item.quality.as_str(),
            item.allowed
        ])?;
    }
    Ok(())
}

fn quality_profiles(conn: &Connection) -> Result<Vec<QualityProfile>, StoreError> {
    let mut statement = conn.prepare("SELECT id FROM quality_profile ORDER BY id")?;
    let ids = statement
        .query_map([], |row| row.get(0))?
        .collect::<Result<Vec<i64>, _>>()?;
    ids.into_iter().map(|id| load_profile(conn, id)).collect()
}

fn load_profile(conn: &Connection, id: i64) -> Result<QualityProfile, StoreError> {
    let (name, cutoff): (String, String) = conn.query_row(
        "SELECT name, cutoff FROM quality_profile WHERE id = ?1",
        [id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    Ok(QualityProfile {
        id,
        name,
        cutoff: parse_quality(cutoff, "quality_profile", id, "cutoff")?,
        items: load_items(conn, id)?,
    })
}

fn load_items(conn: &Connection, profile_id: i64) -> Result<Vec<QualityItem>, StoreError> {
    let mut statement = conn.prepare(
        "SELECT quality, allowed FROM quality_item WHERE profile_id = ?1 ORDER BY position",
    )?;
    let rows = statement.query_map([profile_id], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?))
    })?;
    let mut items = Vec::new();
    for row in rows {
        let (quality, allowed) = row?;
        items.push(QualityItem {
            quality: parse_quality(quality, "quality_item", profile_id, "quality")?,
            allowed,
        });
    }
    Ok(items)
}

pub(super) fn parse_quality(
    text: String,
    table: &'static str,
    id: i64,
    column: &'static str,
) -> Result<Quality, StoreError> {
    Quality::parse(&text).ok_or(StoreError::CorruptMedia {
        table,
        id,
        column,
        value: text,
    })
}

fn insert_series(conn: &Connection, series: &NewSeries) -> Result<SeriesDetail, StoreError> {
    conn.execute(
        "INSERT INTO series (tmdb_id, title, sort_title, root_folder_id, path_relative, \
         profile_id, monitor, added_secs) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            series.tmdb_id,
            series.title,
            series.sort_title,
            series.root_folder_id,
            series.path_relative,
            series.profile_id,
            series.monitor.as_str(),
            series.added_secs,
        ],
    )?;
    let series_id = conn.last_insert_rowid();
    for season in &series.seasons {
        conn.execute(
            "INSERT INTO season (series_id, number, monitored) VALUES (?1, ?2, ?3)",
            params![series_id, season.number, season.monitored],
        )?;
        let season_id = conn.last_insert_rowid();
        for episode in &season.episodes {
            conn.execute(
                "INSERT INTO episode (series_id, season_id, season_number, episode_number, \
                 title, air_date_secs, monitored) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    series_id,
                    season_id,
                    season.number,
                    episode.episode_number,
                    episode.title,
                    episode.air_date_secs,
                    episode.monitored,
                ],
            )?;
        }
    }
    load_series(conn, series_id)?.ok_or(StoreError::CorruptMedia {
        table: "series",
        id: series_id,
        column: "id",
        value: series_id.to_string(),
    })
}

fn apply_series_monitor(
    conn: &Connection,
    id: i64,
    monitor: MonitorKind,
    now_secs: i64,
) -> Result<(), StoreError> {
    let changed = conn.execute(
        "UPDATE series SET monitor = ?1 WHERE id = ?2",
        params![monitor.as_str(), id],
    )?;
    exactly_one(changed, "series", id)?;
    match monitor {
        MonitorKind::All => {
            conn.execute(
                "UPDATE episode SET monitored = 1 WHERE series_id = ?1",
                [id],
            )?;
            conn.execute("UPDATE season SET monitored = 1 WHERE series_id = ?1", [id])?;
        }
        MonitorKind::None => {
            conn.execute(
                "UPDATE episode SET monitored = 0 WHERE series_id = ?1",
                [id],
            )?;
            conn.execute("UPDATE season SET monitored = 0 WHERE series_id = ?1", [id])?;
        }
        MonitorKind::Future => {
            conn.execute(
                "UPDATE episode SET monitored = \
                 (air_date_secs IS NOT NULL AND air_date_secs > ?1) WHERE series_id = ?2",
                params![now_secs, id],
            )?;
            conn.execute(
                "UPDATE season SET monitored = EXISTS ( \
                    SELECT 1 FROM episode \
                    WHERE episode.season_id = season.id AND episode.monitored = 1 \
                 ) WHERE series_id = ?1",
                [id],
            )?;
        }
    }
    Ok(())
}

fn apply_episode_monitor(conn: &Connection, id: i64, monitored: bool) -> Result<(), StoreError> {
    let changed = conn.execute(
        "UPDATE episode SET monitored = ?1 WHERE id = ?2",
        params![monitored, id],
    )?;
    exactly_one(changed, "episode", id)
}

pub(super) fn insert_episode_file(
    conn: &Connection,
    file: &NewEpisodeFile,
    size: i64,
) -> Result<EpisodeFile, StoreError> {
    let changed = conn.execute(
        "INSERT INTO episode_file (series_id, episode_id, relative_path, quality, size) \
         SELECT ?1, id, ?3, ?4, ?5 FROM episode WHERE id = ?2 AND series_id = ?1",
        params![
            file.series_id,
            file.episode_id,
            file.relative_path,
            file.quality.as_str(),
            size,
        ],
    )?;
    exactly_one(changed, "episode", file.episode_id)?;
    load_episode_file(conn, conn.last_insert_rowid())
}

fn load_episode_file(conn: &Connection, id: i64) -> Result<EpisodeFile, StoreError> {
    let (series_id, episode_id, relative_path, quality, size): (i64, i64, String, String, i64) =
        conn.query_row(
            "SELECT series_id, episode_id, relative_path, quality, size \
             FROM episode_file WHERE id = ?1",
            [id],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )?;
    let size = u64::try_from(size).map_err(|_| StoreError::CorruptMedia {
        table: "episode_file",
        id,
        column: "size",
        value: size.to_string(),
    })?;
    Ok(EpisodeFile {
        id,
        series_id,
        episode_id,
        relative_path,
        quality: parse_quality(quality, "episode_file", id, "quality")?,
        size,
    })
}

fn list_series_rows(conn: &Connection) -> Result<Vec<Series>, StoreError> {
    let mut statement = conn.prepare(&format!(
        "SELECT {SERIES_COLUMNS} FROM series ORDER BY sort_title COLLATE NOCASE, id"
    ))?;
    let rows = statement.query_map([], read_raw_series)?;
    let mut series = Vec::new();
    for row in rows {
        series.push(series_from_raw(row?)?);
    }
    Ok(series)
}

fn load_series_by_tmdb(
    conn: &Connection,
    tmdb_id: u32,
) -> Result<Option<SeriesDetail>, StoreError> {
    let id: Option<i64> = conn
        .query_row(
            "SELECT id FROM series WHERE tmdb_id = ?1",
            [tmdb_id],
            |row| row.get(0),
        )
        .optional()?;
    match id {
        Some(id) => load_series(conn, id),
        None => Ok(None),
    }
}

fn refresh_series(
    conn: &Connection,
    tmdb_id: u32,
    seasons: &[NewSeason],
) -> Result<SeriesDetail, StoreError> {
    let series_id: Option<i64> = conn
        .query_row(
            "SELECT id FROM series WHERE tmdb_id = ?1",
            [tmdb_id],
            |row| row.get(0),
        )
        .optional()?;
    let Some(series_id) = series_id else {
        return Err(StoreError::NoSuchSeries(tmdb_id));
    };
    for season in seasons {
        let season_id: Option<i64> = conn
            .query_row(
                "SELECT id FROM season WHERE series_id = ?1 AND number = ?2",
                params![series_id, season.number],
                |row| row.get(0),
            )
            .optional()?;
        let season_id = match season_id {
            Some(id) => id,
            None => {
                conn.execute(
                    "INSERT INTO season (series_id, number, monitored) VALUES (?1, ?2, ?3)",
                    params![series_id, season.number, season.monitored],
                )?;
                conn.last_insert_rowid()
            }
        };
        for episode in &season.episodes {
            let existing: Option<i64> = conn
                .query_row(
                    "SELECT id FROM episode WHERE series_id = ?1 AND season_number = ?2 \
                     AND episode_number = ?3",
                    params![series_id, season.number, episode.episode_number],
                    |row| row.get(0),
                )
                .optional()?;
            match existing {
                Some(id) => {
                    conn.execute(
                        "UPDATE episode SET title = ?1, air_date_secs = ?2 WHERE id = ?3",
                        params![episode.title, episode.air_date_secs, id],
                    )?;
                }
                None => {
                    conn.execute(
                        "INSERT INTO episode (series_id, season_id, season_number, \
                         episode_number, title, air_date_secs, monitored) \
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                        params![
                            series_id,
                            season_id,
                            season.number,
                            episode.episode_number,
                            episode.title,
                            episode.air_date_secs,
                            episode.monitored,
                        ],
                    )?;
                }
            }
        }
    }
    load_series(conn, series_id)?.ok_or(StoreError::CorruptMedia {
        table: "series",
        id: series_id,
        column: "id",
        value: series_id.to_string(),
    })
}

fn load_series(conn: &Connection, id: i64) -> Result<Option<SeriesDetail>, StoreError> {
    let Some(series) = one_series(conn, id)? else {
        return Ok(None);
    };
    Ok(Some(SeriesDetail {
        series,
        seasons: seasons_of(conn, id)?,
        episodes: episodes_of(conn, id)?,
    }))
}

fn one_series(conn: &Connection, id: i64) -> Result<Option<Series>, StoreError> {
    let raw = conn
        .prepare(&format!(
            "SELECT {SERIES_COLUMNS} FROM series WHERE id = ?1"
        ))?
        .query_row([id], read_raw_series)
        .optional()?;
    raw.map(series_from_raw).transpose()
}

struct RawSeries {
    id: i64,
    tmdb_id: u32,
    title: String,
    sort_title: String,
    root_folder_id: i64,
    path_relative: String,
    profile_id: i64,
    monitor: String,
    added_secs: i64,
}

fn read_raw_series(row: &Row<'_>) -> rusqlite::Result<RawSeries> {
    Ok(RawSeries {
        id: row.get(0)?,
        tmdb_id: row.get(1)?,
        title: row.get(2)?,
        sort_title: row.get(3)?,
        root_folder_id: row.get(4)?,
        path_relative: row.get(5)?,
        profile_id: row.get(6)?,
        monitor: row.get(7)?,
        added_secs: row.get(8)?,
    })
}

fn series_from_raw(raw: RawSeries) -> Result<Series, StoreError> {
    let monitor = MonitorKind::parse(&raw.monitor).ok_or(StoreError::CorruptMedia {
        table: "series",
        id: raw.id,
        column: "monitor",
        value: raw.monitor,
    })?;
    Ok(Series {
        id: raw.id,
        tmdb_id: raw.tmdb_id,
        title: raw.title,
        sort_title: raw.sort_title,
        root_folder_id: raw.root_folder_id,
        path_relative: raw.path_relative,
        profile_id: raw.profile_id,
        monitor,
        added_secs: raw.added_secs,
    })
}

fn seasons_of(conn: &Connection, series_id: i64) -> Result<Vec<Season>, StoreError> {
    let mut statement = conn.prepare(
        "SELECT id, series_id, number, monitored FROM season \
         WHERE series_id = ?1 ORDER BY number, id",
    )?;
    let rows = statement.query_map([series_id], |row| {
        Ok(Season {
            id: row.get(0)?,
            series_id: row.get(1)?,
            number: row.get(2)?,
            monitored: row.get(3)?,
        })
    })?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

fn episodes_of(conn: &Connection, series_id: i64) -> Result<Vec<Episode>, StoreError> {
    let sql = format!(
        "SELECT {EPISODE_COLUMNS} FROM episode WHERE series_id = ?1 \
         ORDER BY season_number, episode_number, id"
    );
    let mut statement = conn.prepare(&sql)?;
    let rows = statement.query_map([series_id], read_episode)?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

/// [`Episode::is_wanted`], with a file when an `episode_file` row exists.
fn wanted_rows(conn: &Connection, now_secs: i64) -> Result<Vec<Episode>, StoreError> {
    let sql = format!(
        "SELECT {EPISODE_COLUMNS} FROM episode \
         WHERE monitored = 1 \
           AND (air_date_secs IS NULL OR air_date_secs <= ?1) \
           AND NOT EXISTS ( \
             SELECT 1 FROM episode_file WHERE episode_file.episode_id = episode.id) \
         ORDER BY series_id, season_number, episode_number, id"
    );
    let mut statement = conn.prepare(&sql)?;
    let rows = statement.query_map([now_secs], read_episode)?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

pub(super) fn read_episode(row: &Row<'_>) -> rusqlite::Result<Episode> {
    Ok(Episode {
        id: row.get(0)?,
        series_id: row.get(1)?,
        season_id: row.get(2)?,
        season_number: row.get(3)?,
        episode_number: row.get(4)?,
        title: row.get(5)?,
        air_date_secs: row.get(6)?,
        monitored: row.get(7)?,
    })
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    use std::path::{Path, PathBuf};

    use rusqlite::Connection;

    use super::super::migrate;
    use crate::domain::media::{
        Episode, MonitorKind, NewEpisode, NewEpisodeFile, NewSeason, NewSeries, Quality,
        QualityProfile, SeriesDetail,
    };
    use crate::store::testing::TempDir;
    use crate::store::{DataDirLock, Store, StoreError};

    const NOW: i64 = 1_700_000_000;

    struct Rig {
        store: Store,
        dir: TempDir,
    }

    impl Rig {
        async fn open(name: &str) -> Self {
            let dir = TempDir::new(name);
            let store = Store::open(DataDirLock::acquire(dir.path()).unwrap()).unwrap();
            Self { store, dir }
        }

        async fn seeded(&self) -> (crate::domain::RootFolder, QualityProfile, SeriesDetail) {
            let root = self
                .store
                .add_root_folder(Path::new("/media/tv/"))
                .await
                .unwrap();
            assert_eq!(root.path, PathBuf::from("/media/tv"));
            let profile = self.store.add_default_quality_profile().await.unwrap();
            let detail = self
                .store
                .add_series(sample(root.id, profile.id))
                .await
                .unwrap();
            (root, profile, detail)
        }
    }

    #[tokio::test]
    async fn calendar_is_half_open_and_coverage_counts_only_monitored_episodes() {
        let rig = Rig::open("library-calendar").await;
        let (_, _, detail) = rig.seeded().await;
        let days = rig.store.calendar(NOW - 86400, NOW + 86400).await.unwrap();
        assert_eq!(titles(&days), ["Pilot", "Filed", "Still"]);
        let counts = rig.store.series_coverage(NOW).await.unwrap();
        assert_eq!(counts[&detail.series.id], (5, 6, Some(NOW + 86400)));
        rig.store
            .set_episode_monitor(days[0].id, false)
            .await
            .unwrap();
        assert_eq!(
            titles(&rig.store.calendar(NOW - 86400, NOW).await.unwrap()),
            ["Filed"]
        );
    }

    fn episode(number: u32, title: &str, air: Option<i64>, monitored: bool) -> NewEpisode {
        NewEpisode {
            episode_number: number,
            title: title.to_owned(),
            air_date_secs: air,
            monitored,
        }
    }

    fn sample(root_folder_id: i64, profile_id: i64) -> NewSeries {
        NewSeries {
            tmdb_id: 1399,
            title: "The Show".to_owned(),
            sort_title: "show".to_owned(),
            root_folder_id,
            path_relative: "The Show".to_owned(),
            profile_id,
            monitor: MonitorKind::All,
            added_secs: NOW,
            seasons: vec![
                NewSeason {
                    number: 1,
                    monitored: true,
                    episodes: vec![
                        episode(1, "Pilot", Some(NOW - 86_400), true),
                        episode(2, "Undated", None, true),
                        episode(3, "Later", Some(NOW + 86_400), true),
                        episode(4, "Skipped", Some(NOW - 86_400), false),
                    ],
                },
                NewSeason {
                    number: 2,
                    monitored: true,
                    episodes: vec![
                        episode(1, "Filed", Some(NOW - 10), true),
                        episode(2, "Still", Some(NOW), true),
                    ],
                },
            ],
        }
    }

    fn titles(episodes: &[Episode]) -> Vec<&str> {
        episodes
            .iter()
            .map(|episode| episode.title.as_str())
            .collect()
    }

    fn named<'a>(detail: &'a SeriesDetail, title: &str) -> &'a Episode {
        detail
            .episodes
            .iter()
            .find(|episode| episode.title == title)
            .unwrap_or_else(|| panic!("missing {title}"))
    }

    async fn user_version(store: &Store) -> i64 {
        store
            .sql(|conn| {
                conn.pragma_query_value(None, "user_version", |row| row.get(0))
                    .map_err(StoreError::from)
            })
            .await
            .unwrap()
    }

    async fn count(store: &Store, table: &'static str) -> i64 {
        store
            .sql(move |conn| {
                let sql = format!("SELECT COUNT(*) FROM {table}");
                conn.query_row(&sql, [], |row| row.get(0))
                    .map_err(StoreError::from)
            })
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn a_permanent_refusal_survives_restart_while_interrupted_reservations_expire() {
        let rig = Rig::open("episode-refused").await;
        let (_, _, detail) = rig.seeded().await;
        let id = detail.episodes[0].id;
        assert!(
            rig.store
                .reserve_grab(id, 7, Quality::Web1080, "taken down".into())
                .await
                .unwrap()
        );
        rig.store.failed_grab(id, 7).await.unwrap();
        rig.store.cancel_grab(id, 7).await.unwrap();
        assert!(
            rig.store
                .reserve_grab(id, 8, Quality::Web720, "interrupted".into())
                .await
                .unwrap()
        );
        rig.store.shutdown().await.unwrap();
        drop(rig.store);
        let store = Store::open(DataDirLock::acquire(rig.dir.path()).unwrap()).unwrap();
        let grabs = store.media_grabs().await.unwrap();
        assert_eq!(grabs.len(), 1);
        assert_eq!(grabs[0].state, crate::store::GrabState::Failed);
        assert_eq!(grabs[0].job, None);
        assert_eq!(grabs[0].release_id, 7);
        assert!(
            store
                .reserve_grab(id, 8, Quality::Web720, "fallback".into())
                .await
                .unwrap()
        );
    }

    #[tokio::test]
    async fn a_grab_reserves_once_and_import_recovers_without_overwriting() {
        use crate::media::import;
        use crate::store::GrabState;
        use std::fs;
        use std::os::unix::fs::PermissionsExt;
        let rig = Rig::open("episode-import").await;
        let root = rig.store.add_root_folder(rig.dir.path()).await.unwrap();
        let profile = rig.store.add_default_quality_profile().await.unwrap();
        let detail = rig
            .store
            .add_series(sample(root.id, profile.id))
            .await
            .unwrap();
        let id = detail.episodes[0].id;
        assert_eq!(rig.store.automation().await.unwrap(), (0, false));
        rig.store.set_automation(25, true).await.unwrap();
        for n in 1..=21 {
            rig.store.record_episode_search(id, n).await.unwrap();
        }
        let searches = rig.store.episode_searches(id).await.unwrap();
        assert_eq!(searches.len(), 20);
        assert_eq!(searches[0].1, 21);
        assert!(
            rig.store
                .reserve_grab(id, 7, Quality::Web1080, "test".into())
                .await
                .unwrap()
        );
        assert!(
            !rig.store
                .reserve_grab(id, 8, Quality::Web1080, "second".into())
                .await
                .unwrap()
        );
        let from = rig.dir.path().join("finished");
        fs::create_dir(&from).unwrap();
        fs::write(from.join("video.mkv"), b"the episode").unwrap();
        let target = rig.dir.path().join("The Show/Season 01/S01E01.mkv");
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(&target, b"existing").unwrap();
        use crate::domain::{
            CategoryName, GrabOrigin, NzoId, Pp, Priority, ReleaseLink, Source, Target, Timestamp,
        };
        use crate::store::NewJob;
        rig.store
            .sql(|conn| {
                conn.execute(
                    "INSERT INTO release (id,indexer_id,guid,title,last_seen,upstream_url)
                VALUES (7,1,'guid','test',1,'https://example.test')",
                    [],
                )?;
                Ok(())
            })
            .await
            .unwrap();
        let nzo = NzoId::generate().unwrap();
        let job = NewJob {
            nzo_id: nzo.clone(),
            name: "video".into(),
            category: CategoryName::none(),
            priority: Priority::Normal,
            pp: Pp::UnpackDelete,
            paused: false,
            script: None,
            passwords: vec![],
            source: Source::Grab {
                origin: GrabOrigin::Ui,
            },
            target: Target {
                output_dir: rig.dir.path().to_owned(),
                folder: "video".into(),
            },
            bytes_total: 11,
            files_total: 1,
            added: Timestamp::now(),
            dupes: Default::default(),
            nzb: rig.store.stage(b"test").await.unwrap(),
        };
        let release = ReleaseLink {
            id: Some(7),
            indexer: "one".into(),
            title: "test".into(),
        };
        rig.store
            .add_linked_job(job, Some((release, Some(id))))
            .await
            .unwrap();
        assert_eq!(
            rig.store.media_grabs().await.unwrap()[0].state,
            GrabState::Downloading
        );
        assert_eq!(
            rig.store
                .episode_links(vec![nzo.to_string()])
                .await
                .unwrap()[nzo.as_str()],
            (id, "S01E01".to_owned())
        );
        assert!(rig.store.ready_imports().await.unwrap().is_empty());
        rig.store.sql(move|conn|{
            conn.execute("UPDATE job SET phase='finished',outcome='completed',storage=?1 WHERE nzo_id=?2",
                [from.to_str().unwrap(),nzo.as_str()])?;
            Ok(())
        }).await.unwrap();
        assert_eq!(rig.store.ready_imports().await.unwrap(), [id]);
        assert!(import::run(&rig.store, id, None).await.is_err());
        assert_eq!(fs::read(&target).unwrap(), b"existing");
        assert_eq!(
            rig.store.media_grabs().await.unwrap()[0].state,
            GrabState::Blocked
        );
        rig.store.shutdown().await.unwrap();
        drop(rig.store);
        let store = Store::open(DataDirLock::acquire(rig.dir.path()).unwrap()).unwrap();
        assert_eq!(store.automation().await.unwrap(), (25, true));
        fs::remove_file(&target).unwrap();
        for _ in 0..2 {
            import::run(&store, id, Some("0750".parse().unwrap()))
                .await
                .unwrap();
        }
        assert_eq!(fs::read(&target).unwrap(), b"the episode");
        assert_eq!(
            fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o640
        );
        assert_eq!(count(&store, "episode_file").await, 1);
        assert!(
            !store
                .list_wanted(NOW)
                .await
                .unwrap()
                .iter()
                .any(|ep| ep.id == id)
        );
        assert_eq!(
            store.media_grabs().await.unwrap()[0].state,
            GrabState::Imported
        );
        assert!(import::missing_files(&store).await.unwrap().is_empty());
        fs::remove_file(target).unwrap();
        assert_eq!(import::missing_files(&store).await.unwrap()[0].0, id);
    }

    #[tokio::test]
    async fn a_series_round_trips_and_wanted_tracks_monitor_files_and_air_dates() {
        let rig = Rig::open("media-round-trip").await;
        assert!(rig.store.list_series().await.unwrap().is_empty());
        assert!(rig.store.list_wanted(NOW).await.unwrap().is_empty());

        let (root, profile, detail) = rig.seeded().await;
        assert_eq!(profile, QualityProfile::any(profile.id));
        assert_eq!(rig.store.root_folders().await.unwrap(), vec![root.clone()]);
        assert_eq!(
            rig.store.quality_profiles().await.unwrap(),
            vec![profile.clone()]
        );
        assert_eq!(detail.series.tmdb_id, 1399);
        assert_eq!(detail.series.title, "The Show");
        assert_eq!(detail.series.sort_title, "show");
        assert_eq!(detail.series.path_relative, "The Show");
        assert_eq!(detail.series.root_folder_id, root.id);
        assert_eq!(detail.series.profile_id, profile.id);
        assert_eq!(detail.series.monitor, MonitorKind::All);
        assert_eq!(detail.series.added_secs, NOW);
        assert_eq!(detail.seasons.len(), 2);
        assert_eq!(detail.episodes.len(), 6);
        assert!(
            detail
                .seasons
                .iter()
                .all(|season| season.series_id == detail.series.id)
        );
        assert!(
            detail
                .episodes
                .iter()
                .all(|episode| episode.series_id == detail.series.id)
        );
        assert_eq!(named(&detail, "Pilot").season_id, detail.seasons[0].id);
        assert_eq!(named(&detail, "Pilot").season_number, 1);
        assert_eq!(named(&detail, "Filed").season_id, detail.seasons[1].id);
        assert_eq!(named(&detail, "Filed").season_number, 2);
        assert_eq!(
            titles(&detail.episodes),
            ["Pilot", "Undated", "Later", "Skipped", "Filed", "Still"]
        );
        assert_eq!(
            rig.store
                .series_detail(detail.series.id)
                .await
                .unwrap()
                .as_ref(),
            Some(&detail)
        );
        assert!(rig.store.series_detail(0).await.unwrap().is_none());

        let other = rig
            .store
            .add_series(NewSeries {
                tmdb_id: 100,
                title: "Aardvark".to_owned(),
                sort_title: "aardvark".to_owned(),
                root_folder_id: root.id,
                path_relative: "Aardvark".to_owned(),
                profile_id: profile.id,
                monitor: MonitorKind::None,
                added_secs: NOW - 10,
                seasons: vec![],
            })
            .await
            .unwrap();
        assert!(other.episodes.is_empty());
        let titles_listed: Vec<_> = rig
            .store
            .list_series()
            .await
            .unwrap()
            .into_iter()
            .map(|series| series.title)
            .collect();
        assert_eq!(titles_listed, ["Aardvark", "The Show"]);

        assert_eq!(
            titles(&rig.store.list_wanted(NOW).await.unwrap()),
            ["Pilot", "Undated", "Filed", "Still"]
        );

        let pilot = named(&detail, "Pilot").id;
        let missing = rig
            .store
            .set_series_monitor(detail.series.id + 50, MonitorKind::None, NOW)
            .await
            .unwrap_err();
        assert!(
            matches!(missing, StoreError::NoSuchMedia { kind: "series", id } if id == detail.series.id + 50),
            "{missing:?}"
        );
        let missing = rig
            .store
            .set_episode_monitor(pilot + 50, false)
            .await
            .unwrap_err();
        assert!(
            matches!(
                missing,
                StoreError::NoSuchMedia {
                    kind: "episode",
                    ..
                }
            ),
            "{missing:?}"
        );

        let bad_file = rig
            .store
            .add_episode_file(NewEpisodeFile {
                series_id: detail.series.id,
                episode_id: named(&detail, "Filed").id,
                relative_path: "../nope.mkv".to_owned(),
                quality: Quality::Web1080,
                size: 1,
            })
            .await
            .unwrap_err();
        assert!(
            matches!(
                bad_file,
                StoreError::MediaPath {
                    kind: "an episode file",
                    ..
                }
            ),
            "{bad_file:?}"
        );
        let huge = rig
            .store
            .add_episode_file(NewEpisodeFile {
                series_id: detail.series.id,
                episode_id: named(&detail, "Filed").id,
                relative_path: "Season 02/Filed.mkv".to_owned(),
                quality: Quality::Web1080,
                size: u64::MAX,
            })
            .await
            .unwrap_err();
        assert!(
            matches!(huge, StoreError::Unrepresentable("episode file size")),
            "{huge:?}"
        );
        let wrong_series = rig
            .store
            .add_episode_file(NewEpisodeFile {
                series_id: other.series.id,
                episode_id: named(&detail, "Filed").id,
                relative_path: "Season 02/Filed.mkv".to_owned(),
                quality: Quality::Web1080,
                size: 1,
            })
            .await
            .unwrap_err();
        assert!(
            matches!(wrong_series, StoreError::NoSuchMedia { kind: "episode", id } if id == named(&detail, "Filed").id),
            "{wrong_series:?}"
        );
        assert_eq!(
            titles(&rig.store.list_wanted(NOW).await.unwrap()),
            ["Pilot", "Undated", "Filed", "Still"]
        );

        let file = rig
            .store
            .add_episode_file(NewEpisodeFile {
                series_id: detail.series.id,
                episode_id: named(&detail, "Filed").id,
                relative_path: "Season 02/Filed.mkv".to_owned(),
                quality: Quality::Web1080,
                size: 1_000,
            })
            .await
            .unwrap();
        assert_eq!(file.relative_path, "Season 02/Filed.mkv");
        assert_eq!(file.quality, Quality::Web1080);
        assert_eq!(file.size, 1_000);
        assert_eq!(file.series_id, detail.series.id);
        assert_eq!(file.episode_id, named(&detail, "Filed").id);
        assert_eq!(
            titles(&rig.store.list_wanted(NOW).await.unwrap()),
            ["Pilot", "Undated", "Still"]
        );

        rig.store.set_episode_monitor(pilot, false).await.unwrap();
        let after = rig
            .store
            .series_detail(detail.series.id)
            .await
            .unwrap()
            .unwrap();
        assert!(!named(&after, "Pilot").monitored);
        assert_eq!(after.series.monitor, MonitorKind::All);
        assert!(after.seasons.iter().all(|season| season.monitored));
        assert_eq!(
            titles(&rig.store.list_wanted(NOW).await.unwrap()),
            ["Undated", "Still"]
        );

        rig.store
            .set_series_monitor(detail.series.id, MonitorKind::None, NOW)
            .await
            .unwrap();
        let cleared = rig
            .store
            .series_detail(detail.series.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(cleared.series.monitor, MonitorKind::None);
        assert!(cleared.episodes.iter().all(|episode| !episode.monitored));
        assert!(cleared.seasons.iter().all(|season| !season.monitored));
        assert!(rig.store.list_wanted(NOW).await.unwrap().is_empty());

        rig.store
            .set_series_monitor(detail.series.id, MonitorKind::All, NOW)
            .await
            .unwrap();
        let all = rig
            .store
            .series_detail(detail.series.id)
            .await
            .unwrap()
            .unwrap();
        assert!(all.episodes.iter().all(|episode| episode.monitored));
        assert!(all.seasons.iter().all(|season| season.monitored));
        assert_eq!(
            titles(&rig.store.list_wanted(NOW).await.unwrap()),
            ["Pilot", "Undated", "Skipped", "Still"]
        );

        rig.store
            .set_series_monitor(detail.series.id, MonitorKind::Future, NOW)
            .await
            .unwrap();
        let future = rig
            .store
            .series_detail(detail.series.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(future.series.monitor, MonitorKind::Future);
        for episode in &future.episodes {
            assert_eq!(
                episode.monitored,
                MonitorKind::Future.monitors_episode(episode.air_date_secs, NOW),
                "{}",
                episode.title
            );
        }
        assert!(named(&future, "Later").monitored);
        assert!(!named(&future, "Pilot").monitored);
        assert!(!named(&future, "Undated").monitored);
        assert!(future.seasons[0].monitored, "season 1 still has Later");
        assert!(!future.seasons[1].monitored);
        assert!(rig.store.list_wanted(NOW).await.unwrap().is_empty());

        let undated = named(&future, "Undated").id;
        rig.store.set_episode_monitor(undated, true).await.unwrap();
        let mixed = rig
            .store
            .series_detail(detail.series.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(mixed.series.monitor, MonitorKind::Future);
        assert!(named(&mixed, "Undated").monitored);
        assert_eq!(
            titles(&rig.store.list_wanted(NOW).await.unwrap()),
            ["Undated"]
        );
    }

    #[tokio::test]
    async fn the_any_profile_is_stored_once_and_a_second_call_returns_the_row() {
        let rig = Rig::open("media-any").await;
        let first = rig.store.add_default_quality_profile().await.unwrap();
        assert_eq!(first, QualityProfile::any(first.id));
        let id = first.id;
        rig.store
            .sql(move |conn| {
                conn.execute(
                    "UPDATE quality_profile SET cutoff = 'web_2160' WHERE id = ?1",
                    [id],
                )?;
                Ok(())
            })
            .await
            .unwrap();
        let second = rig.store.add_default_quality_profile().await.unwrap();
        assert_eq!(second.id, first.id);
        assert_eq!(second.cutoff, Quality::Web2160);
        assert_eq!(second.items, first.items);
    }

    #[tokio::test]
    async fn a_root_folder_that_is_not_a_plain_absolute_path_is_refused() {
        let rig = Rig::open("media-path").await;
        for path in ["tv", "tv/show", "/media/../tv", "/", "/media/tv//", ""] {
            let error = rig
                .store
                .add_root_folder(Path::new(path))
                .await
                .unwrap_err();
            assert!(
                matches!(
                    error,
                    StoreError::MediaPath {
                        kind: "a root folder",
                        ..
                    }
                ),
                "{path}: {error:?}"
            );
        }
        let bytes = OsStr::from_bytes(b"/media/\xff");
        let error = rig
            .store
            .add_root_folder(Path::new(bytes))
            .await
            .unwrap_err();
        assert!(
            matches!(error, StoreError::Unrepresentable("a root folder path")),
            "{error:?}"
        );
        let root = rig
            .store
            .add_root_folder(Path::new("/media/tv"))
            .await
            .unwrap();
        let again = rig
            .store
            .add_root_folder(Path::new("/media/tv"))
            .await
            .unwrap_err();
        assert!(matches!(again, StoreError::Sqlite(_)), "{again:?}");
        assert_eq!(rig.store.root_folders().await.unwrap(), vec![root]);
    }

    #[tokio::test]
    async fn a_refused_series_leaves_what_was_already_stored() {
        let rig = Rig::open("media-refuse").await;
        let root = rig
            .store
            .add_root_folder(Path::new("/media/tv"))
            .await
            .unwrap();
        let profile = rig.store.add_default_quality_profile().await.unwrap();

        for path in ["", "/Show", "../Show", "Show/../x", "Show\\x", "Show/./x"] {
            let mut series = sample(root.id, profile.id);
            series.path_relative = path.to_owned();
            let error = rig.store.add_series(series).await.unwrap_err();
            assert!(
                matches!(
                    error,
                    StoreError::MediaPath {
                        kind: "a series path",
                        ..
                    }
                ),
                "{path}: {error:?}"
            );
        }
        assert_eq!(count(&rig.store, "series").await, 0);

        let mut series = sample(root.id, profile.id);
        series.seasons[0].episodes[0].episode_number = series.seasons[0].episodes[1].episode_number;
        let error = rig.store.add_series(series).await.unwrap_err();
        assert!(matches!(error, StoreError::Sqlite(_)), "{error:?}");
        assert_eq!(count(&rig.store, "series").await, 0);
        assert_eq!(count(&rig.store, "season").await, 0);
        assert_eq!(count(&rig.store, "episode").await, 0);
        assert_eq!(rig.store.root_folders().await.unwrap().len(), 1);
        assert_eq!(rig.store.quality_profiles().await.unwrap().len(), 1);

        let error = rig
            .store
            .add_series(sample(root.id + 99, profile.id))
            .await
            .unwrap_err();
        assert!(matches!(error, StoreError::Sqlite(_)), "{error:?}");
        assert_eq!(count(&rig.store, "series").await, 0);

        let stored = rig
            .store
            .add_series(sample(root.id, profile.id))
            .await
            .unwrap();
        let error = rig
            .store
            .add_series(sample(root.id, profile.id))
            .await
            .unwrap_err();
        assert!(matches!(error, StoreError::Sqlite(_)), "{error:?}");
        let listed = rig.store.list_series().await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, stored.series.id);
    }

    #[tokio::test]
    async fn the_writer_refuses_a_quality_or_a_child_the_schema_does_not_allow() {
        let rig = Rig::open("media-check").await;
        let quality = rig
            .store
            .sql(|conn| {
                conn.execute(
                    "INSERT INTO quality_profile (name, cutoff) VALUES ('Odd', 'dvd')",
                    [],
                )?;
                Ok(())
            })
            .await;
        assert!(quality.is_err(), "cutoff is one of the fixed qualities");
        assert!(rig.store.quality_profiles().await.unwrap().is_empty());

        let child = rig
            .store
            .sql(|conn| {
                conn.execute(
                    "INSERT INTO episode (series_id, season_id, season_number, episode_number, \
                     title, monitored) VALUES (1, 1, 1, 1, 'x', 1)",
                    [],
                )?;
                Ok(())
            })
            .await;
        assert!(child.is_err(), "an episode needs a series and a season");
        assert_eq!(count(&rig.store, "episode").await, 0);
    }

    #[tokio::test]
    async fn a_database_at_version_10_gains_the_media_tables_and_keeps_its_job() {
        let dir = TempDir::new("media-v10");
        let db = dir.path().join("fusenet.db");
        let mut conn = Connection::open(&db).unwrap();
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        migrate::migrate(
            &mut conn,
            &migrate::MIGRATIONS[..10],
            &dir.path().join("old-backups"),
        )
        .unwrap();
        let version: u32 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, 10);
        conn.execute(
            "INSERT INTO job (nzo_id, name, priority, position, pp, source, added, phase) \
             VALUES ('SABnzbd_nzo_aaaaaaaa', 'kept', 0, 1, 3, 'upload', 1, 'grabbing')",
            [],
        )
        .unwrap();
        drop(conn);

        let store = Store::open(DataDirLock::acquire(dir.path()).unwrap()).unwrap();
        assert_eq!(user_version(&store).await, 12);
        assert!(store.list_series().await.unwrap().is_empty());
        assert!(store.list_wanted(NOW).await.unwrap().is_empty());
        store.shutdown().await.unwrap();

        let conn = Connection::open(&db).unwrap();
        let jobs: i64 = conn
            .query_row("SELECT COUNT(*) FROM job WHERE name = 'kept'", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(jobs, 1);
        let series: String = conn
            .query_row(
                "SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'series'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(series, "series");
    }

    #[tokio::test]
    async fn a_library_survives_closing_the_store_and_opening_it_again() {
        let rig = Rig::open("media-reopen").await;
        let (root, profile, detail) = rig.seeded().await;
        rig.store
            .add_episode_file(NewEpisodeFile {
                series_id: detail.series.id,
                episode_id: named(&detail, "Filed").id,
                relative_path: "Season 02/Filed.mkv".to_owned(),
                quality: Quality::Web1080,
                size: 1_000,
            })
            .await
            .unwrap();
        let wanted = rig.store.list_wanted(NOW).await.unwrap();
        assert_eq!(titles(&wanted), ["Pilot", "Undated", "Still"]);
        let series = rig.store.list_series().await.unwrap();
        assert_eq!(user_version(&rig.store).await, 12);
        rig.store.shutdown().await.unwrap();

        let store = Store::open(DataDirLock::acquire(rig.dir.path()).unwrap()).unwrap();
        assert_eq!(user_version(&store).await, 12);
        assert_eq!(store.root_folders().await.unwrap(), vec![root]);
        assert_eq!(store.quality_profiles().await.unwrap(), vec![profile]);
        assert_eq!(store.list_series().await.unwrap(), series);
        assert_eq!(
            store.series_detail(detail.series.id).await.unwrap(),
            Some(detail)
        );
        assert_eq!(store.list_wanted(NOW).await.unwrap(), wanted);
    }

    #[tokio::test]
    async fn a_refresh_updates_titles_and_air_dates_and_keeps_a_cleared_episode_unmonitored() {
        let rig = Rig::open("media-refresh").await;
        let (_, _, detail) = rig.seeded().await;
        rig.store
            .set_episode_monitor(named(&detail, "Pilot").id, false)
            .await
            .unwrap();
        let updated = rig
            .store
            .refresh_series(
                1399,
                vec![NewSeason {
                    number: 1,
                    monitored: false,
                    episodes: vec![
                        episode(1, "Pilot renamed", Some(NOW + 5), true),
                        episode(5, "Added", Some(NOW), true),
                    ],
                }],
            )
            .await
            .unwrap();
        assert_eq!(updated.series.id, detail.series.id);
        let pilot = named(&updated, "Pilot renamed");
        assert!(!pilot.monitored);
        assert_eq!(pilot.air_date_secs, Some(NOW + 5));
        assert_eq!(pilot.season_number, 1);
        let added = named(&updated, "Added");
        assert!(added.monitored);
        assert_eq!(added.episode_number, 5);
        assert!(
            updated
                .episodes
                .iter()
                .any(|episode| episode.title == "Filed")
        );
        assert_eq!(updated.episodes.len(), 7);
        let season = updated
            .seasons
            .iter()
            .find(|season| season.number == 1)
            .unwrap();
        assert!(season.monitored, "an existing season keeps its flag");

        let again = rig
            .store
            .refresh_series(
                1399,
                vec![NewSeason {
                    number: 1,
                    monitored: false,
                    episodes: vec![episode(5, "Added", Some(NOW), false)],
                }],
            )
            .await
            .unwrap();
        assert_eq!(again.episodes.len(), 7);
        assert!(
            named(&again, "Added").monitored,
            "the new row keeps its flag"
        );

        let missing = rig.store.refresh_series(404, Vec::new()).await.unwrap_err();
        assert!(matches!(missing, StoreError::NoSuchSeries(404)));
        assert_eq!(count(&rig.store, "series").await, 1);
    }

    #[tokio::test]
    #[ignore = "perf: cargo test -p fusenet-server --lib store::media::tests::perf_list_wanted -- --ignored --nocapture"]
    async fn perf_list_wanted_over_ten_thousand_aired_episodes() {
        let rig = Rig::open("media-perf").await;
        let root = rig
            .store
            .add_root_folder(Path::new("/media/tv"))
            .await
            .unwrap();
        let profile = rig.store.add_default_quality_profile().await.unwrap();
        let episodes = (1u32..=10_000)
            .map(|number| NewEpisode {
                episode_number: number,
                title: format!("E{number}"),
                air_date_secs: Some(1),
                monitored: true,
            })
            .collect();
        rig.store
            .add_series(NewSeries {
                tmdb_id: 1,
                title: "Bulk".to_owned(),
                sort_title: "bulk".to_owned(),
                root_folder_id: root.id,
                path_relative: "Bulk".to_owned(),
                profile_id: profile.id,
                monitor: MonitorKind::All,
                added_secs: 1,
                seasons: vec![NewSeason {
                    number: 1,
                    monitored: true,
                    episodes,
                }],
            })
            .await
            .unwrap();
        let started = std::time::Instant::now();
        let wanted = rig.store.list_wanted(NOW).await.unwrap();
        // The plan's budget is 50 ms. This probe counts the rows and prints the time.
        // It does not fail on the clock.
        eprintln!(
            "list_wanted {} rows in {:?}",
            wanted.len(),
            started.elapsed()
        );
        assert_eq!(wanted.len(), 10_000);
    }
}
