//! The whole watcher on real parts: the series service and a stepped watcher on `AppState`, which
//! holds a real store, the live settings, a real dispatcher and engine, and the indexer client on
//! a clock the test moves. Behind them are a real fake TVmaze, a real fake Newznab indexer and a
//! real NNTP server, each on a socket of its own. What the tests of the watcher share.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use fusenet_config::{ConfigFile, Env};
use fusenet_newznab::{Function, Request};
use fusenet_server::add::choice::output_dir;
use fusenet_server::app::{AppState, Startup};
use fusenet_server::apps::AppSync;
use fusenet_server::collect::INCOMING;
use fusenet_server::config_writer::ConfigWriter;
use fusenet_server::dispatch::{
    Dispatcher, DownloadRules, Inputs, Rules, ScriptRules, Timing, begin_run,
};
use fusenet_server::domain::{
    AddHow, EpisodeState, GrabOrigin, JobRow, Monitor, NzoId, Outcome, Phase, SeriesId, Timestamp,
};
use fusenet_server::indexers::aggregate::{Scope, Search};
use fusenet_server::indexers::{Clock, Indexers, Who};
use fusenet_server::logging::Logs;
use fusenet_server::redact::Redactor;
use fusenet_server::release;
use fusenet_server::series::{Stepped, Watch};
use fusenet_server::settings::Live;
use fusenet_server::stop::StopRequest;
use fusenet_server::store::{
    EpisodeFile, LibraryPick, NewSeriesGrab, Placing, ReleaseRow, SeriesGrab, SeriesPick,
    Settlement, Store,
};
use fusenet_testserver::{
    ArticleSource, Faults, IndexerConfig, IndexerServer, Release, SeenKind, SeenRequest,
    ServerConfig as NewsConfig, TestServer, TvmazeConfig, TvmazeServer,
};
use fusenet_tv::choose::ResolutionFilter;
use fusenet_tv::upgrade::Wish;
use fusenet_tv::{Quality, Resolution, Source};

use crate::common::{self, TempDir};
use crate::dispatch_kit::{PASSWORD, PATIENCE, Places, USER, nzb_of, nzb_of_files, source};

pub const DAY: i64 = 86_400;

/// The key the fake indexer asks for.
const INDEXER_KEY: &str = "idxkey-0123456789abcdef0123456789abcdef";

/// What a world is made of.
pub struct Spec {
    /// The files the news server has. A release's NZB is one of them (`World::nzb`), or all (`World::nzb_all`).
    pub files: Vec<(&'static str, usize)>,
    /// The files a real post holds, in place of `files`, whose bytes are made up.
    pub posted: Vec<(String, Vec<u8>)>,
    /// What is wrong with the news server.
    pub faults: Faults,
    /// Whether the settings name the indexer.
    pub indexer: bool,
    /// Whether the series category's folder is `series` below `complete_dir`, which nothing makes
    /// before the first job. Otherwise it is a full path to a folder of its own, there before the
    /// world starts, which for a machine that has `/dev/shm` is on another filesystem than the
    /// work folder.
    pub library_in_complete: bool,
    /// More lines of `[series]`.
    pub series: &'static str,
    /// More lines of `[downloads]`.
    pub downloads: &'static str,
    /// The body of a script that the `series` category runs on each finished job, from a
    /// `scripts_dir` of its own.
    pub script: Option<&'static str>,
}

impl Spec {
    pub fn new(files: &[(&'static str, usize)]) -> Self {
        Self {
            files: files.to_vec(),
            posted: Vec::new(),
            faults: Faults::default(),
            indexer: true,
            library_in_complete: false,
            series: "",
            downloads: "",
            script: None,
        }
    }
}

/// A search as the store keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchRow {
    /// `show`, `season 1`, or `episode <row of the episode>`.
    pub scope: String,
    /// When it finished; `None` while it waits.
    pub finished: Option<i64>,
    /// The episodes that the releases it grabbed hold.
    pub grabbed: Option<i64>,
    /// Why it grabbed nothing.
    pub note: Option<String>,
}

impl SearchRow {
    /// A search that finished at `at`, with what it grabbed and its note.
    pub fn done(scope: &str, at: i64, grabbed: i64, note: Option<&str>) -> Self {
        Self {
            scope: scope.to_owned(),
            finished: Some(at),
            grabbed: Some(grabbed),
            note: note.map(str::to_owned),
        }
    }
}

pub struct World {
    pub dir: TempDir,
    pub places: Places,
    /// The folder the episodes are imported into.
    pub library: PathBuf,
    _library: Option<TempDir>,
    pub tvmaze: TvmazeServer,
    pub indexer: IndexerServer,
    pub news: TestServer,
    pub source: ArticleSource,
    pub store: Store,
    pub live: Arc<Live>,
    pub dispatcher: Dispatcher,
    pub app: AppState,
    pub clock: Clock,
    pub watch: Stepped,
}

/// What is left of a world whose server part stopped.
pub struct Stopped {
    /// When it stopped, by its clock.
    pub now: i64,
    pub dir: TempDir,
    pub library: PathBuf,
    _library: Option<TempDir>,
    _places: Places,
    _tvmaze: TvmazeServer,
    pub indexer: IndexerServer,
    _news: TestServer,
}

fn env_of(dir: &Path) -> Env {
    Env::fixed(Some(dir.to_owned()), None, None)
}

/// The server part of a world: what one process of `fusenet serve` holds.
pub struct Running {
    pub store: Store,
    pub live: Arc<Live>,
    pub dispatcher: Dispatcher,
    pub app: AppState,
    pub clock: Clock,
    pub watch: Stepped,
}

impl Running {
    /// Starts on the data directory `dir`, by the settings in its `config.toml`.
    pub async fn open(dir: &Path) -> Self {
        let file = ConfigFile::open(dir.join("config.toml"), env_of(dir)).unwrap();
        let store = Store::open(common::lock(dir)).unwrap();
        begin_run(&store, Some("boot-1")).await.unwrap();
        let redactor = Redactor::new();
        let live = Arc::new(Live::start(&file, redactor.clone()).unwrap());
        let writer = ConfigWriter::spawn(file, Arc::clone(&live), store.clone()).unwrap();
        let clock = Clock::manual();
        let dispatcher = Dispatcher::start(Inputs {
            store: store.clone(),
            engine: live.engine().clone(),
            rules: rules_of(&live),
            timing: Timing::quick(),
            status: live.server_status().clone(),
        })
        .await
        .unwrap();
        let indexers = Indexers::open(store.clone(), Arc::clone(&live), clock.clone())
            .await
            .unwrap();
        let apps = AppSync::new(
            Arc::clone(&live),
            store.clone(),
            indexers.clone(),
            writer.clone(),
        )
        .unwrap();
        let startup = Startup {
            config_path: dir.join("config.toml"),
            listen: "127.0.0.1:7272".parse().unwrap(),
            url_base: live.snapshot().settings.web.url_base.clone(),
            tls: false,
            data_dir: dir.to_owned(),
            started: Instant::now(),
            started_at: Timestamp::now(),
            logs: Logs::new(redactor),
            stop: StopRequest::new(),
        };
        let app = AppState::new(
            Arc::clone(&live),
            store.clone(),
            writer,
            dispatcher.clone(),
            indexers,
            apps,
            startup,
        )
        .unwrap();
        let watch = Watch::new(app.clone()).stepped();
        Self {
            store,
            live,
            dispatcher,
            app,
            clock,
            watch,
        }
    }

    /// Stops, and lets the data directory go.
    pub async fn stop(self) {
        self.dispatcher.stop().await;
        if let Some(engine) = self.live.engine().get() {
            engine.shutdown().await;
        }
        self.dispatcher.stopped().await;
        self.store.shutdown().await.unwrap();
    }
}

impl World {
    pub async fn start(spec: Spec) -> World {
        let dir = TempDir::new("series-watch");
        let places = Places::new();
        let library_dir = (!spec.library_in_complete).then(|| TempDir::new("series-library"));
        let library = library_dir.as_ref().map_or_else(
            || places.path().join("complete/series"),
            |dir| dir.path().to_owned(),
        );
        let library_line = if spec.library_in_complete {
            "series".to_owned()
        } else {
            library.display().to_string()
        };
        let source = if spec.posted.is_empty() {
            source(&spec.files, 50_000)
        } else {
            ArticleSource::Files {
                files: spec.posted.clone(),
                part_size: 50_000,
            }
        };
        let news = TestServer::start(NewsConfig {
            credentials: Some((USER.into(), PASSWORD.into())),
            faults: spec.faults.clone(),
            ..NewsConfig::new(source.clone())
        })
        .await
        .unwrap();
        let tvmaze = TvmazeServer::start(TvmazeConfig::new(Vec::new()))
            .await
            .unwrap();
        let indexer = IndexerServer::start(IndexerConfig::new(INDEXER_KEY, Vec::new()))
            .await
            .unwrap();
        let scripts = dir.path().join("scripts");
        let scripts_dir = match spec.script {
            Some(body) => {
                std::fs::create_dir_all(&scripts).unwrap();
                common::write_executable(&scripts.join("post.sh"), body, 0o755);
                format!("scripts_dir = \"{}\"\n", scripts.display())
            }
            None => String::new(),
        };
        let mut text = format!(
            "work_dir = \"{work}\"\n\n[web]\nlisten = \"127.0.0.1:7272\"\n\n\
             [downloads]\ncomplete_dir = \"{complete}\"\n{scripts_dir}{downloads}\n\
             [series]\nmetadata_url = \"{tvmaze}\"\n{extra}\n\
             [[category]]\nname = \"series\"\ndir = \"{library_line}\"\n{script}\n\
             [[server]]\nname = \"news\"\nhost = \"127.0.0.1\"\nport = {port}\ntls = false\n\
             username = \"{USER}\"\npassword = \"{PASSWORD}\"\nconnections = 4\n",
            work = places.path().join("work").display(),
            complete = places.path().join("complete").display(),
            tvmaze = tvmaze.url(),
            extra = spec.series,
            script = if spec.script.is_some() {
                "script = \"post.sh\"\n"
            } else {
                ""
            },
            downloads = spec.downloads,
            port = news.addr().port(),
        );
        if spec.indexer {
            text.push_str(&format!(
                "\n[[indexer]]\nid = 3\nname = \"Fake\"\nurl = \"{}\"\napi_key = \"{INDEXER_KEY}\"\n\
                 allow_private = true\n",
                indexer.url()
            ));
        }
        let mut file =
            ConfigFile::create(dir.path().join("config.toml"), env_of(dir.path()), &text).unwrap();
        file.ensure_keys().unwrap();
        let Running {
            store,
            live,
            dispatcher,
            app,
            clock,
            watch,
        } = Running::open(dir.path()).await;
        World {
            dir,
            places,
            library,
            _library: library_dir,
            tvmaze,
            indexer,
            news,
            source,
            store,
            live,
            dispatcher,
            app,
            clock,
            watch,
        }
    }

    /// Stops the server part of the world, as `fusenet serve` stops: the data directory is free for
    /// another process, and the fake servers go on.
    pub async fn stop(self) -> Stopped {
        let now = self.now();
        let running = Running {
            store: self.store,
            live: self.live,
            dispatcher: self.dispatcher,
            app: self.app,
            clock: self.clock,
            watch: self.watch,
        };
        running.stop().await;
        Stopped {
            now,
            dir: self.dir,
            library: self.library,
            _library: self._library,
            _places: self.places,
            _tvmaze: self.tvmaze,
            indexer: self.indexer,
            _news: self.news,
        }
    }

    /// The time now, in seconds.
    pub fn now(&self) -> i64 {
        self.clock.now().secs()
    }

    /// The NZB of file `file` of the news server alone.
    pub fn nzb(&self, file: usize) -> Vec<u8> {
        nzb_of(&self.source, file)
    }

    /// The NZB of every file of the news server.
    pub fn nzb_all(&self) -> Vec<u8> {
        self.source.nzb("news.test").into_bytes()
    }

    /// The NZB of the files `files` of the news server.
    pub fn nzb_files(&self, files: &[usize]) -> Vec<u8> {
        nzb_of_files(&self.source, files)
    }

    /// The bytes of file `file` of the news server, as a finished job holds them.
    pub fn video(&self, file: usize) -> Vec<u8> {
        let size = self.source.file_size(file).unwrap();
        self.source.read(file, 0..size).unwrap()
    }

    /// Makes every article of file `file` missing from the news server, so that a job of it fails.
    pub fn lose(&self, file: usize) {
        let ids = (1..=self.source.part_count(file).unwrap())
            .map(|part| self.source.message_id(file, part))
            .collect();
        self.news.set_faults(Faults {
            missing: ids,
            ..Faults::default()
        });
    }

    /// Holds the first article of file `file` at the news server, so that a job of it goes on
    /// downloading until `set_faults`.
    pub fn hold(&self, file: usize) {
        self.news.set_faults(Faults {
            hold: [self.source.message_id(file, 1)].into(),
            ..Faults::default()
        });
    }

    /// One step of the watcher.
    pub async fn step(&mut self) {
        assert!(self.watch.step().await, "the store is closed");
    }

    /// Moves the clock, which the watcher, the series service and the indexer client all read.
    pub fn advance(&self, secs: i64) {
        self.clock.advance(secs);
    }

    /// Adds the show with every episode monitored, wanted in `resolution` with lower ones accepted
    /// until it is found.
    pub async fn add_up_to(&self, tvmaze: u32, resolution: Resolution) -> SeriesId {
        let resolution = ResolutionFilter::Only(resolution);
        let id = self.add(tvmaze, resolution.clone(), Monitor::All).await;
        let wish = Wish {
            resolution,
            upgrade: true,
        };
        self.app.series().set_wish(id, wish).await.unwrap();
        id
    }

    /// Adds the show with every episode monitored.
    pub async fn add_all(&self, tvmaze: u32) -> SeriesId {
        self.add(tvmaze, ResolutionFilter::Any, Monitor::All).await
    }

    pub async fn add(
        &self,
        tvmaze: u32,
        resolution: ResolutionFilter,
        monitor: Monitor,
    ) -> SeriesId {
        self.app
            .series()
            .add(
                tvmaze,
                AddHow {
                    wish: Wish {
                        resolution,
                        upgrade: false,
                    },
                    monitor,
                },
            )
            .await
            .unwrap()
    }

    /// What the episode is now.
    pub async fn state(&self, series: SeriesId, season: u16, number: u16) -> EpisodeState {
        self.episode(series, season, number).await.state
    }

    pub async fn episode(
        &self,
        series: SeriesId,
        season: u16,
        number: u16,
    ) -> fusenet_server::series::EpisodeView {
        let detail = self.app.series().detail(series).await.unwrap().unwrap();
        detail
            .episodes
            .into_iter()
            .find(|episode| (episode.season, episode.number) == (season, number))
            .unwrap_or_else(|| panic!("no episode {season}x{number}"))
    }

    /// Gives the episode a file as an import that is long done would have: it is `Have`, with no
    /// job to speak of.
    pub async fn have(&self, series: SeriesId, season: u16, number: u16) {
        let episode = self.episode(series, season, number).await;
        let quality = Quality {
            resolution: Resolution::R720,
            source: Source::Tv,
        };
        let job = NzoId::generate().unwrap();
        let now = self.clock.now();
        self.store
            .record_series_grab(
                &job,
                NewSeriesGrab {
                    indexer: 3,
                    guid: format!("had-{season}-{number}"),
                    title: format!("Had.S{season:02}E{number:02}.720p.HDTV-OLD"),
                    pick: SeriesPick {
                        scene: Default::default(),
                        series,
                        quality,
                        revision: 1,
                        episodes: vec![episode.id],
                        grabbed: now,
                    },
                },
            )
            .await
            .unwrap();
        let file = EpisodeFile {
            path: PathBuf::from(format!("had-{season}-{number}.mkv")),
            size: 1,
            quality,
        };
        std::fs::create_dir_all(&self.library).unwrap();
        std::fs::write(self.library.join(&file.path), b"x").unwrap();
        let settled = self
            .store
            .settle_series_grab(
                &job,
                now,
                Settlement {
                    files: vec![(episode.id, file)],
                    block: None,
                    ..Settlement::default()
                },
            )
            .await
            .unwrap();
        assert!(settled);
    }

    /// The grabs that are not settled.
    pub async fn live_grabs(&self) -> Vec<SeriesGrab> {
        self.store.live_series_grabs().await.unwrap()
    }

    /// The grab of the job.
    pub async fn grab(&self, job: &NzoId) -> SeriesGrab {
        self.store.series_grab(job).await.unwrap().unwrap()
    }

    /// The titles of the grabs that are not settled, in the order they were made.
    pub async fn live_titles(&self) -> Vec<String> {
        self.live_grabs()
            .await
            .into_iter()
            .map(|grab| grab.title)
            .collect()
    }

    /// Grabs the listed release `title` for the show as a person does on the Search page.
    pub async fn grab_on_search(&self, id: SeriesId, title: &str) -> NzoId {
        let release = found_on_search(&self.app, title).await;
        let pick = self.app.series().pick(id, title, release.posted).await;
        let pick = LibraryPick::Series(pick.unwrap().expect("it holds episodes of the show"));
        press_grab(&self.app, &release, pick).await
    }

    /// The searches the indexer received, tvsearch only, as `season=1&ep=2` style pairs of the
    /// parameters that say what was asked.
    pub fn tv_searches(&self) -> Vec<SeenRequest> {
        self.indexer
            .requests()
            .into_iter()
            .filter(|seen| matches!(seen.kind, SeenKind::Search(_)))
            .collect()
    }

    /// The guids of the releases the indexer served the NZB of, in order.
    pub fn downloaded(&self) -> Vec<String> {
        self.indexer
            .requests()
            .into_iter()
            .filter_map(|seen| match seen.kind {
                SeenKind::Download { guid } => Some(guid),
                _ => None,
            })
            .collect()
    }

    pub async fn job(&self, id: &NzoId) -> Option<JobRow> {
        self.store.job(id).await.unwrap()
    }

    /// Writes on the grab of the job that an import of it is about to put `size` bytes at `path`,
    /// below the library, as an import does before it moves anything.
    pub async fn claim(&self, id: &NzoId, path: &str, size: usize) {
        let placing = Placing {
            path: PathBuf::from(path),
            size: size as u64,
            subtitles: None,
        };
        assert!(
            self.store
                .note_series_placing(id, &[placing])
                .await
                .unwrap()
        );
    }

    /// Waits until the job is in history, and gives its row. Only a hang trips [`PATIENCE`].
    pub async fn finished(&self, id: &NzoId) -> JobRow {
        let started = Instant::now();
        loop {
            let row = self.job(id).await;
            if let Some(row) = row.filter(|row| matches!(row.phase, Phase::Finished(_))) {
                return row;
            }
            assert!(
                started.elapsed() < PATIENCE,
                "{id} never finished: {:?}",
                self.job(id).await
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    pub async fn completed(&self, id: &NzoId) -> JobRow {
        let row = self.finished(id).await;
        assert!(
            matches!(row.phase, Phase::Finished(Outcome::Completed { .. })),
            "{row:?}"
        );
        row
    }

    pub async fn failed(&self, id: &NzoId) -> JobRow {
        let row = self.finished(id).await;
        assert!(
            matches!(row.phase, Phase::Finished(Outcome::Failed { .. })),
            "{row:?}"
        );
        row
    }

    /// The job folder a completed job is in.
    pub fn folder_of(&self, row: &JobRow) -> PathBuf {
        let Phase::Finished(Outcome::Completed { storage, .. }) = &row.phase else {
            panic!("{row:?}");
        };
        storage.clone()
    }

    /// Every file of the shows' folders in the library, as paths below it, in order: what is in
    /// the incoming folder is left out.
    pub fn library_files(&self) -> Vec<String> {
        let incoming = format!("{INCOMING}/");
        files_below(&self.library)
            .into_iter()
            .filter(|path| !path.starts_with(&incoming))
            .collect()
    }

    /// Every file below the library's incoming folder, where the series grabs' jobs are
    /// published, as paths below it, in order.
    pub fn incoming_files(&self) -> Vec<String> {
        files_below(&self.library.join(INCOMING))
    }

    /// A read of the database file, as another process would make it.
    pub fn sql<T>(&self, read: impl FnOnce(&rusqlite::Connection) -> T) -> T {
        read(&rusqlite::Connection::open(self.dir.path().join("fusenet.db")).unwrap())
    }

    /// The blocks of a show: release title and reason.
    pub fn blocks(&self, series: SeriesId) -> Vec<(String, String)> {
        self.sql(|conn| {
            conn.prepare("SELECT title, reason FROM series_block WHERE series = ?1 ORDER BY title")
                .unwrap()
                .query_map([series.get()], |row| Ok((row.get(0)?, row.get(1)?)))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap()
        })
    }

    /// Every search of a show the store keeps, waiting or finished, in the order they were asked.
    pub fn searches(&self, series: SeriesId) -> Vec<SearchRow> {
        self.sql(|conn| {
            conn.prepare(
                "SELECT season, episode, finished, grabbed, note FROM series_search \
                 WHERE series = ?1 ORDER BY id",
            )
            .unwrap()
            .query_map([series.get()], |row| {
                let season: Option<u16> = row.get(0)?;
                let episode: Option<i64> = row.get(1)?;
                Ok(SearchRow {
                    scope: match (season, episode) {
                        (_, Some(episode)) => format!("episode {episode}"),
                        (Some(season), None) => format!("season {season}"),
                        (None, None) => "show".to_owned(),
                    },
                    finished: row.get(2)?,
                    grabbed: row.get(3)?,
                    note: row.get(4)?,
                })
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
        })
    }

    /// How the grab of the job ended, as the store keeps it: its outcome, the imports that
    /// failed, and the time before which no import is made again.
    pub fn grab_end(&self, job: &NzoId) -> (Option<String>, i64, Option<i64>) {
        self.sql(|conn| {
            conn.query_row(
                "SELECT outcome, tries, next_try FROM series_grab WHERE nzo_id = ?1",
                [job.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap()
        })
    }

    /// When a search last asked for the episode.
    pub async fn searched(&self, series: SeriesId, season: u16, number: u16) -> Option<i64> {
        let id = self.episode(series, season, number).await.id;
        self.sql(|conn| {
            conn.query_row(
                "SELECT searched FROM episode WHERE id = ?1",
                [id.get()],
                |row| row.get(0),
            )
            .unwrap()
        })
    }

    /// How many searches wait in the queue.
    pub async fn queued(&self) -> usize {
        self.store
            .queued_series_searches(1_000)
            .await
            .unwrap()
            .len()
    }
}

/// The release `title` as a search of it lists it, which is what a person who searches is shown.
pub async fn found_on_search(app: &AppState, title: &str) -> ReleaseRow {
    let snap = app.snapshot();
    let mut request = Request::new(Function::Search);
    request.query = Some(title.to_owned());
    let search = Search {
        snap: &snap,
        request: &request,
        scope: Scope::All,
        who: &Who::default(),
    };
    app.indexers().search(search).await.found.unwrap();
    let row = app.store().release_by_guid(3, title).await.unwrap();
    row.unwrap_or_else(|| panic!("no search lists {title}"))
}

/// Grabs `release` for `pick` as Grab on the Search page does, and says the job.
pub async fn press_grab(app: &AppState, release: &ReleaseRow, pick: LibraryPick) -> NzoId {
    let snap = app.snapshot();
    let category = match pick {
        LibraryPick::Series(_) => &snap.settings.series.category,
        LibraryPick::Movie(_) => &snap.settings.movies.category,
    };
    let (copies, who) = (std::slice::from_ref(release), Who::default());
    let from = GrabOrigin::Ui;
    let grabbed =
        release::grab_first(app, &snap, copies, Some(category), from, &who, Some(pick)).await;
    grabbed.unwrap().job
}

/// Every regular file below `root` as a path below it, in order.
pub fn files_below(root: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut stack = vec![root.to_owned()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries {
            let entry = entry.unwrap();
            let path = entry.path();
            if entry.file_type().unwrap().is_dir() {
                stack.push(path);
            } else {
                found.push(path.strip_prefix(root).unwrap().display().to_string());
            }
        }
    }
    found.sort();
    found
}

/// What `fusenet serve` hands the dispatcher: the folders of the settings as they are when it
/// asks.
fn rules_of(live: &Arc<Live>) -> Rules {
    let live = Arc::clone(live);
    Arc::new(move || {
        let snapshot = live.snapshot();
        DownloadRules {
            complete_dir: snapshot.dirs.complete.clone(),
            category_dirs: snapshot
                .settings
                .categories
                .iter()
                .map(|category| output_dir(&snapshot.dirs.complete, Some(category)))
                .collect(),
            permissions: snapshot.settings.downloads.permissions,
            download_free: None,
            history_retention: snapshot.settings.downloads.history_retention,
            output_policy: fusenet::OutputPolicy::default(),
            scripts: ScriptRules {
                dir: snapshot.dirs.scripts.clone(),
                timeout: snapshot.settings.downloads.script_timeout,
            },
        }
    })
}

/// A release of the episode `season` x `number` of the show with the TheTVDB id `tvdb`, named
/// `title`, which is also its guid. `nzb` is what a download of it gives.
pub fn release(title: &str, tvdb: Option<u32>, season: u32, number: u32, nzb: Vec<u8>) -> Release {
    let mut release = Release::new(title, title, 1_700_000_000, 1_500_000_000, nzb);
    release.item.ids.tvdb = tvdb;
    release.item.attrs = vec![
        ("season".to_owned(), format!("S{season:02}")),
        ("episode".to_owned(), format!("E{number:02}")),
    ];
    release
}

/// A release of a whole season: it has a season attribute and no episode.
pub fn pack(title: &str, tvdb: Option<u32>, season: u32, nzb: Vec<u8>) -> Release {
    let mut release = Release::new(title, title, 1_700_000_000, 6_000_000_000, nzb);
    release.item.ids.tvdb = tvdb;
    release.item.attrs = vec![("season".to_owned(), format!("S{season:02}"))];
    release
}
