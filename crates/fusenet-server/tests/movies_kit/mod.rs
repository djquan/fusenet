//! The movies' watcher on real parts, as `series_watch_kit` is the shows': the movies service and a
//! stepped watcher on `AppState`, on a clock the test moves. Behind them are a fake TMDB, a fake
//! Newznab indexer and a real NNTP server, each on a socket of its own.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use fusenet_config::{ConfigFile, Env};
use fusenet_server::app::AppState;
use fusenet_server::collect::INCOMING;
use fusenet_server::dispatch::Dispatcher;
use fusenet_server::domain::{JobRow, MovieId, MovieState, NzoId, Outcome, Phase};
use fusenet_server::indexers::Clock;
use fusenet_server::movies::{AddMovie, MovieView, Stepped, Watch};
use fusenet_server::settings::Live;
use fusenet_server::store::{LibraryPick, Store};
use fusenet_testserver::{
    ArticleSource, FakeMovie, Faults, IndexerConfig, IndexerServer, Release, ReleaseKind, SeenKind,
    SeenRequest, ServerConfig as NewsConfig, TestServer, TmdbConfig, TmdbServer,
};
use fusenet_tv::choose::ResolutionFilter;
use fusenet_tv::upgrade::Wish;
use fusenet_tv::{AirDate, Resolution};

use crate::common::TempDir;
use crate::dispatch_kit::{PASSWORD, PATIENCE, Places, USER, nzb_of, source};
use crate::series_watch_kit::{Running, files_below, found_on_search, press_grab};

pub const DAY: i64 = 86_400;

/// The key the fake indexer asks for.
const INDEXER_KEY: &str = "idxkey-0123456789abcdef0123456789abcdef";

/// The key the fake TMDB takes.
pub const TMDB_KEY: &str = "0123456789abcdef0123456789abcdef";

/// What a world is made of.
pub struct Spec {
    /// The files the news server has. A release's NZB is one of them (`World::nzb`), or all
    /// (`World::nzb_all`).
    pub files: Vec<(&'static str, usize)>,
    /// Whether the settings name the indexer.
    pub indexer: bool,
    /// The line of the key in `[movies]`.
    pub key: String,
    /// More lines of `[downloads]`.
    pub downloads: &'static str,
    /// More lines of `[movies]`.
    pub movies: &'static str,
}

impl Spec {
    pub fn new(files: &[(&'static str, usize)]) -> Self {
        Self {
            files: files.to_vec(),
            indexer: true,
            key: format!("api_key = \"{TMDB_KEY}\""),
            downloads: "",
            movies: "",
        }
    }
}

pub struct World {
    pub dir: TempDir,
    pub places: Places,
    /// The folder the movies are imported into.
    pub library: PathBuf,
    _library: TempDir,
    pub tmdb: TmdbServer,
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

/// What is left of a world whose server part stopped: the fake servers go on.
pub struct Stopped {
    /// When it stopped, by its clock.
    pub now: i64,
    pub dir: TempDir,
    pub library: PathBuf,
    _library: TempDir,
    _places: Places,
    _tmdb: TmdbServer,
    _indexer: IndexerServer,
    _news: TestServer,
}

impl World {
    pub async fn start(spec: Spec) -> World {
        let dir = TempDir::new("movies-watch");
        let places = Places::new();
        let library_dir = TempDir::new("movies-library");
        let library = library_dir.path().to_owned();
        let source = source(&spec.files, 50_000);
        let news = TestServer::start(NewsConfig {
            credentials: Some((USER.into(), PASSWORD.into())),
            ..NewsConfig::new(source.clone())
        })
        .await
        .unwrap();
        let tmdb = TmdbServer::start(TmdbConfig::new(TMDB_KEY, Vec::new()))
            .await
            .unwrap();
        let indexer = IndexerServer::start(IndexerConfig::new(INDEXER_KEY, Vec::new()))
            .await
            .unwrap();
        let mut text = format!(
            "work_dir = \"{work}\"\n\n[web]\nlisten = \"127.0.0.1:7272\"\n\n\
             [downloads]\ncomplete_dir = \"{complete}\"\n{downloads}\n\n\
             [movies]\nmetadata_url = \"{tmdb}\"\n{key}\n{extra}\n\n\
             [[category]]\nname = \"films\"\ndir = \"{library}\"\n\n\
             [[server]]\nname = \"news\"\nhost = \"127.0.0.1\"\nport = {port}\ntls = false\n\
             username = \"{USER}\"\npassword = \"{PASSWORD}\"\nconnections = 4\n",
            work = places.path().join("work").display(),
            complete = places.path().join("complete").display(),
            tmdb = tmdb.url(),
            key = spec.key,
            extra = spec.movies,
            downloads = spec.downloads,
            library = library.display(),
            port = news.addr().port(),
        );
        if spec.indexer {
            text.push_str(&format!(
                "\n[[indexer]]\nid = 3\nname = \"Fake\"\nurl = \"{}\"\napi_key = \"{INDEXER_KEY}\"\n\
                 allow_private = true\n",
                indexer.url()
            ));
        }
        let env = Env::fixed(Some(dir.path().to_owned()), None, None);
        let mut file = ConfigFile::create(dir.path().join("config.toml"), env, &text).unwrap();
        file.ensure_keys().unwrap();
        let Running {
            store,
            live,
            dispatcher,
            app,
            clock,
            ..
        } = Running::open(dir.path()).await;
        let watch = Watch::new(app.clone()).stepped();
        World {
            dir,
            places,
            library,
            _library: library_dir,
            tmdb,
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

    /// Stops the server part of the world, as `series_watch_kit::World::stop` does.
    pub async fn stop(self) -> Stopped {
        let now = self.now();
        self.dispatcher.stop().await;
        if let Some(engine) = self.live.engine().get() {
            engine.shutdown().await;
        }
        self.dispatcher.stopped().await;
        self.store.shutdown().await.unwrap();
        Stopped {
            now,
            dir: self.dir,
            library: self.library,
            _library: self._library,
            _places: self.places,
            _tmdb: self.tmdb,
            _indexer: self.indexer,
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

    /// Moves the clock, which the watcher, the movies service and the indexer client all read.
    pub fn advance(&self, secs: i64) {
        self.clock.advance(secs);
    }

    /// The day `days` from now, as TMDB writes it.
    pub fn day(&self, days: i64) -> String {
        AirDate::of_unix(self.now() + days * DAY)
            .unwrap()
            .to_string()
    }

    /// A movie that came to cinemas and to homes on these days from now.
    pub fn film(&self, id: u32, title: &str, cinemas: i64, home: Option<i64>) -> FakeMovie {
        let day = self.day(cinemas);
        let film =
            FakeMovie::new(id, title, Some(&day)).release("US", ReleaseKind::Theatrical, day);
        match home {
            Some(home) => film.release("US", ReleaseKind::Digital, self.day(home)),
            None => film,
        }
    }

    /// The year of a movie that came to cinemas `days` from now.
    pub fn year(&self, days: i64) -> String {
        self.day(days)[..4].to_owned()
    }

    /// Adds the movie, monitored, in any resolution.
    pub async fn add(&self, tmdb: u32) -> MovieId {
        self.app.movies().add(tmdb, any()).await.unwrap()
    }

    pub async fn view(&self, id: MovieId) -> MovieView {
        self.app.movies().detail(id).await.unwrap().unwrap()
    }

    pub async fn state(&self, id: MovieId) -> MovieState {
        self.view(id).await.state
    }

    /// The job that fetches the movie.
    pub async fn job_of(&self, id: MovieId) -> NzoId {
        match self.state(id).await {
            MovieState::Grabbed(job) => job,
            other => panic!("{other:?}"),
        }
    }

    /// Grabs the listed release `title` for the movie as a person does on the Search page.
    pub async fn grab_on_search(&self, id: MovieId, title: &str) -> NzoId {
        let release = found_on_search(&self.app, title).await;
        let pick = self.app.movies().pick(id, title).await.unwrap();
        let pick = LibraryPick::Movie(pick.expect("it may be the movie's file"));
        press_grab(&self.app, &release, pick).await
    }

    /// The searches the indexer received, in order.
    pub fn searches(&self) -> Vec<SeenRequest> {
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

    /// Every file of the movies' folders in the library, as paths below it, in order: what is in
    /// the incoming folder is left out.
    pub fn library_files(&self) -> Vec<String> {
        let incoming = format!("{INCOMING}/");
        files_below(&self.library)
            .into_iter()
            .filter(|path| !path.starts_with(&incoming))
            .collect()
    }

    /// Every file below the library's incoming folder, where the movies' jobs are
    /// published, as paths below it, in order.
    pub fn incoming_files(&self) -> Vec<String> {
        files_below(&self.library.join(INCOMING))
    }

    /// A read of the database file, as another process would make it.
    pub fn sql<T>(&self, read: impl FnOnce(&rusqlite::Connection) -> T) -> T {
        read(&rusqlite::Connection::open(self.dir.path().join("fusenet.db")).unwrap())
    }

    /// Writes on the grab of `job` that its video was being put at `path`, as the import does first.
    pub fn claimed(&self, job: &NzoId, path: &Path, size: i64) {
        self.sql(|conn| {
            conn.execute(
                "UPDATE movie_grab SET placing = ?2, placing_size = ?3 WHERE nzo_id = ?1",
                rusqlite::params![job.as_str(), path.to_str().unwrap(), size],
            )
            .unwrap()
        });
    }

    /// The blocks of a movie: release title and reason.
    pub fn blocks(&self, movie: MovieId) -> Vec<(String, String)> {
        self.sql(|conn| {
            conn.prepare("SELECT title, reason FROM movie_block WHERE movie = ?1 ORDER BY title")
                .unwrap()
                .query_map([movie.get()], |row| Ok((row.get(0)?, row.get(1)?)))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap()
        })
    }

    /// The warnings of the movies, in the order they were written.
    pub fn warnings(&self) -> Vec<String> {
        self.sql(|conn| {
            conn.prepare("SELECT text FROM warning ORDER BY id")
                .unwrap()
                .query_map([], |row| row.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap()
        })
    }

    /// The topics of the notifications that were written.
    pub fn notices(&self) -> Vec<String> {
        self.sql(|conn| {
            conn.prepare("SELECT topic FROM notice_event ORDER BY id")
                .unwrap()
                .query_map([], |row| row.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap()
        })
    }
}

/// Monitored, in `resolution`, and in a lower one until that is found.
pub fn up_to(resolution: Resolution) -> AddMovie {
    AddMovie {
        availability: Default::default(),
        wish: Wish {
            resolution: ResolutionFilter::Only(resolution),
            upgrade: true,
        },
        monitored: true,
    }
}

/// Monitored, in any resolution.
pub fn any() -> AddMovie {
    AddMovie {
        availability: Default::default(),
        wish: Wish {
            resolution: ResolutionFilter::Any,
            upgrade: false,
        },
        monitored: true,
    }
}

/// A release named `title`, which is also its guid. `nzb` is what a download of it gives.
pub fn release(title: &str, tmdb: Option<u32>, nzb: Vec<u8>) -> Release {
    let mut release = Release::new(title, title, 1_700_000_000, 8_000_000_000, nzb);
    release.item.categories = vec![2000];
    release.item.ids.tmdb = tmdb;
    release
}
