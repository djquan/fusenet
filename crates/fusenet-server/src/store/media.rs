//! The TV library tables.

use std::path::Path;

use super::{Store, StoreError};
use crate::domain::media::{
    Episode, EpisodeFile, MonitorKind, NewEpisodeFile, NewSeries, QualityProfile, RootFolder,
    Series, SeriesDetail,
};

impl Store {
    /// Stores `path` as a root folder.
    pub async fn add_root_folder(&self, path: &Path) -> Result<RootFolder, StoreError> {
        let _ = (self, path);
        Err(StoreError::Closed)
    }

    /// Stores the profile named "Any".
    pub async fn add_default_quality_profile(&self) -> Result<QualityProfile, StoreError> {
        let _ = self;
        Err(StoreError::Closed)
    }

    /// Stores a series and its seasons and episodes.
    pub async fn add_series(&self, series: NewSeries) -> Result<SeriesDetail, StoreError> {
        let _ = (self, series);
        Err(StoreError::Closed)
    }

    /// Sets how a series monitors its episodes.
    pub async fn set_series_monitor(
        &self,
        id: i64,
        monitor: MonitorKind,
        now_secs: i64,
    ) -> Result<(), StoreError> {
        let _ = (self, id, monitor, now_secs);
        Err(StoreError::Closed)
    }

    /// Sets whether one episode is monitored.
    pub async fn set_episode_monitor(&self, id: i64, monitored: bool) -> Result<(), StoreError> {
        let _ = (self, id, monitored);
        Err(StoreError::Closed)
    }

    /// Stores a file for an episode.
    pub async fn add_episode_file(&self, file: NewEpisodeFile) -> Result<EpisodeFile, StoreError> {
        let _ = (self, file);
        Err(StoreError::Closed)
    }

    /// Every root folder.
    pub async fn root_folders(&self) -> Result<Vec<RootFolder>, StoreError> {
        let _ = self;
        Ok(Vec::new())
    }

    /// Every quality profile.
    pub async fn quality_profiles(&self) -> Result<Vec<QualityProfile>, StoreError> {
        let _ = self;
        Ok(Vec::new())
    }

    /// Every series.
    pub async fn list_series(&self) -> Result<Vec<Series>, StoreError> {
        let _ = self;
        Ok(Vec::new())
    }

    /// One series with its seasons and episodes.
    pub async fn series_detail(&self, id: i64) -> Result<Option<SeriesDetail>, StoreError> {
        let _ = (self, id);
        Ok(None)
    }

    /// Monitored episodes that have no file and have already aired, or have no air date.
    pub async fn list_wanted(&self, now_secs: i64) -> Result<Vec<Episode>, StoreError> {
        let _ = (self, now_secs);
        Ok(Vec::new())
    }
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
        assert_eq!(user_version(&store).await, 11);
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
        assert_eq!(user_version(&rig.store).await, 11);
        rig.store.shutdown().await.unwrap();

        let store = Store::open(DataDirLock::acquire(rig.dir.path()).unwrap()).unwrap();
        assert_eq!(user_version(&store).await, 11);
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
