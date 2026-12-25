//! A real store, config writer and live settings, a real fake TVmaze on a socket, and the
//! series service on them, with a clock that moves only when a test moves it: what the tests of
//! watched series share.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::sync::Arc;

use fusenet_config::{ConfigFile, Env, Settings};
use fusenet_server::config_writer::ConfigWriter;
use fusenet_server::domain::{AddHow, EpisodeId, Monitor, NzoId, SeriesId, Timestamp};
use fusenet_server::indexers::Clock;
use fusenet_server::redact::Redactor;
use fusenet_server::series::{EpisodeView, Series};
use fusenet_server::settings::Live;
use fusenet_server::store::{EpisodeFile, NewSeriesGrab, SeriesPick, Settlement, Store};
use fusenet_testserver::{FakeShow, TvmazeConfig, TvmazeServer};
use fusenet_tv::choose::ResolutionFilter;
use fusenet_tv::tvmaze::{Episode, Show};
use fusenet_tv::upgrade::Wish;
use fusenet_tv::{AirDate, Quality, Resolution, Scheme, Source};
use rusqlite::Connection;

use crate::common::TempDir;

pub const DAY: i64 = 86_400;

/// TVmaze's id of [`office`].
pub const OFFICE: u32 = 526;

/// The service and everything it stands on.
pub struct Rig {
    /// The data directory, with `config.toml`.
    pub dir: TempDir,
    /// A folder outside the server's own, for a test's files of a show.
    pub library: TempDir,
    pub tvmaze: TvmazeServer,
    pub store: Store,
    pub live: Arc<Live>,
    pub writer: ConfigWriter,
    pub series: Series,
    pub clock: Clock,
}

impl Rig {
    /// A TVmaze that knows `shows`.
    pub async fn start(shows: Vec<FakeShow>) -> Rig {
        Self::with(shows, "", false).await
    }

    /// The same with `extra`, more of the settings file, after `[series]`.
    pub async fn with_settings(shows: Vec<FakeShow>, extra: &str) -> Rig {
        Self::with(shows, extra, false).await
    }

    /// Settings whose `metadata_url` is where nothing listens.
    pub async fn with_tvmaze_down() -> Rig {
        Self::with(Vec::new(), "", true).await
    }

    async fn with(shows: Vec<FakeShow>, extra: &str, down: bool) -> Rig {
        let dir = TempDir::new("series");
        let library_dir = TempDir::new("series-library");
        let tvmaze = TvmazeServer::start(TvmazeConfig::new(shows)).await.unwrap();
        let metadata_url = if down {
            let gone = TvmazeServer::start(TvmazeConfig::new(Vec::new()))
                .await
                .unwrap();
            let url = gone.url();
            gone.shutdown().await;
            url
        } else {
            tvmaze.url()
        };
        let mut text = format!(
            "[web]\nlisten = \"127.0.0.1:7272\"\n\n[series]\nmetadata_url = \"{metadata_url}\"\n"
        );
        text.push_str(extra);
        let env = Env::fixed(Some(dir.path().to_owned()), None, None);
        let mut file = ConfigFile::create(dir.path().join("config.toml"), env, &text).unwrap();
        file.ensure_keys().unwrap();
        let store = Store::open(crate::common::lock(dir.path())).unwrap();
        let live = Arc::new(Live::start(&file, Redactor::new()).unwrap());
        let writer = ConfigWriter::spawn(file, Arc::clone(&live), store.clone()).unwrap();
        let clock = Clock::manual();
        let series = Series::new(
            store.clone(),
            Arc::clone(&live),
            writer.clone(),
            clock.clone(),
        )
        .unwrap();
        Rig {
            dir,
            library: library_dir,
            tvmaze,
            store,
            live,
            writer,
            series,
            clock,
        }
    }

    /// The time now, in seconds.
    pub fn now(&self) -> i64 {
        self.clock.now().secs()
    }

    /// The settings as `config.toml` holds them now.
    pub fn on_disk(&self) -> Settings {
        Settings::parse(&std::fs::read_to_string(self.dir.path().join("config.toml")).unwrap())
            .unwrap()
    }

    /// Runs `read` on the database, which the store has open: a connection of its own.
    pub fn sql<T>(&self, read: impl FnOnce(&Connection) -> T) -> T {
        read(&Connection::open(self.dir.path().join("fusenet.db")).unwrap())
    }

    /// How many rows `table` has.
    pub fn rows(&self, table: &str) -> i64 {
        self.sql(|conn| {
            conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap()
        })
    }

    /// Adds the show with every episode monitored, and says which row it is.
    pub async fn add_all(&self, tvmaze: u32) -> SeriesId {
        self.series.add(tvmaze, how(Monitor::All)).await.unwrap()
    }
}

/// Any resolution.
pub fn any() -> Wish {
    Wish {
        resolution: ResolutionFilter::Any,
        upgrade: false,
    }
}

/// Any resolution, and `monitor`.
pub fn how(monitor: Monitor) -> AddHow {
    AddHow {
        wish: any(),
        monitor,
    }
}

/// A show with a season of three episodes that aired 30, 20 and 10 days before `now`, one that
/// airs 10 days after it, one with no date yet, and a special.
pub fn office(now: i64) -> FakeShow {
    FakeShow::new(OFFICE, "The Office", Some("2005-03-24"))
        .network("NBC")
        .tvdb(73244)
        .status("Ended")
        .episode(1, 1, "Pilot", Some(now - 30 * DAY))
        .episode(1, 2, "Diversity Day", Some(now - 20 * DAY))
        .episode(1, 3, "Health Care", Some(now - 10 * DAY))
        .special(1, "Behind the Scenes", Some(now - 5 * DAY))
        .episode(2, 1, "The Dundies", Some(now + 10 * DAY))
        .episode(2, 2, "Sexual Harassment", None)
}

pub fn nzo() -> NzoId {
    NzoId::generate().unwrap()
}

pub fn library(rig: &Rig) -> PathBuf {
    rig.library.path().to_owned()
}

/// The episode `season` x `number` of the show, as the pages see it.
pub async fn episode(rig: &Rig, series: SeriesId, season: u16, number: u16) -> EpisodeView {
    let detail = rig.series.detail(series).await.unwrap().unwrap();
    detail
        .episodes
        .into_iter()
        .find(|episode| (episode.season, episode.number) == (season, number))
        .unwrap_or_else(|| panic!("no episode {season}x{number}"))
}

/// Records a download of `episodes`, which a watcher would, and says its job.
pub async fn grab(rig: &Rig, series: SeriesId, episodes: &[EpisodeId], title: &str) -> NzoId {
    let nzo_id = nzo();
    rig.store
        .record_series_grab(
            &nzo_id,
            NewSeriesGrab {
                indexer: 3,
                guid: format!("guid-{title}"),
                title: title.to_owned(),
                pick: SeriesPick {
                    scene: Default::default(),
                    series,
                    quality: quality(),
                    revision: 1,
                    episodes: episodes.to_vec(),
                    grabbed: rig.clock.now(),
                },
            },
        )
        .await
        .unwrap();
    nzo_id
}

/// Settles the grab of `nzo_id` with `files` placed, and without a block.
pub async fn import(rig: &Rig, nzo_id: &NzoId, files: &[EpisodeId]) -> bool {
    rig.store
        .settle_series_grab(
            nzo_id,
            rig.clock.now(),
            Settlement {
                files: files
                    .iter()
                    .map(|&episode| (episode, file(episode)))
                    .collect(),
                block: None,
                ..Settlement::default()
            },
        )
        .await
        .unwrap()
}

pub fn quality() -> Quality {
    Quality {
        resolution: Resolution::R1080,
        source: Source::WebDl,
    }
}

pub fn file(episode: EpisodeId) -> EpisodeFile {
    EpisodeFile {
        path: PathBuf::from(format!("Show/Season 01/episode-{episode}.mkv")),
        size: 1_234_567,
        quality: quality(),
    }
}

/// A show as TVmaze's reader gives it, without going through JSON: `episodes` are TVmaze's id,
/// season, number, title and air time.
pub fn show(
    id: u32,
    name: &str,
    premiered: Option<(u16, u8, u8)>,
    episodes: &[(u32, u16, u16, &str, Option<i64>)],
) -> Show {
    Show {
        details: Default::default(),
        id,
        name: name.to_owned(),
        url: None,
        premiered: premiered.and_then(|(y, m, d)| AirDate::new(y, m, d)),
        status: Some("Running".to_owned()),
        network: None,
        country: None,
        tvdb: None,
        imdb: None,
        numbering: Scheme::Seasons,
        episodes: episodes
            .iter()
            .map(|&(id, season, number, name, aired)| Episode {
                id,
                season,
                number: Some(number),
                name: name.to_owned(),
                aired,
                airdate: aired.and_then(AirDate::of_unix),
                timed: aired.is_some(),
            })
            .collect(),
        titles: Some(Vec::new()),
    }
}

pub fn at(secs: i64) -> Timestamp {
    Timestamp::from_secs(secs)
}
