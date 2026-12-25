//! A release that a person grabs on the Search page and that is of a watched show, through the real
//! binary: its episodes are filed as the show's. A movie's is in `serve_ui_movies`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use fusenet_testserver::{
    FakeShow, IndexerConfig, IndexerServer, Release, TvmazeConfig, TvmazeServer,
};
use support::Scratch;
use support::serve::Resp;
use support::stack::{Make, Stack};
use support::ui::{Visit, set_password};

const INDEXER_KEY: &str = "idxkey-0123456789abcdef0123456789abcdef";
const DAY: i64 = 86_400;
/// Only a hang trips it.
const PATIENCE: Duration = Duration::from_secs(120);

fn now() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    i64::try_from(since.as_secs()).unwrap()
}

/// `fusenet serve` with a show of two episodes that are out and one to come, in a library of its own,
/// a news server with a video of each and one more, and an indexer.
struct World {
    stack: Stack,
    library: Scratch,
    indexer: IndexerServer,
    _tvmaze: TvmazeServer,
    visit: Visit,
}

/// A row of the results: the name, where it goes, and where its Grab posts.
type Row = (String, String, String);

impl World {
    async fn start(name: &str) -> Self {
        let show = FakeShow::new(700, "Quiet Office", Some("2021-03-24"))
            .tvdb(73_244)
            .episode(1, 1, "Pilot", Some(now() - 40 * DAY))
            .episode(1, 2, "Second", Some(now() - 33 * DAY))
            .episode(1, 3, "Third", Some(now() + 20 * DAY));
        let tvmaze = TvmazeServer::start(TvmazeConfig::new(vec![show]))
            .await
            .unwrap();
        let indexer = IndexerServer::start(IndexerConfig::new(INDEXER_KEY, Vec::new()))
            .await
            .unwrap();
        let library = Scratch::new(&format!("{name}-library"));
        let stack = Stack::start(
            name,
            Make {
                files: vec![
                    ("Quiet.Office.S01E01.mkv", 300_000),
                    ("Quiet.Office.S01E02.mkv", 310_000),
                    ("better.mkv", 400_000),
                ],
                part_size: 100_000,
                downloads: format!(
                    "\n[series]\nmetadata_url = \"{}\"\n\n[[category]]\nname = \"series\"\n\
                     dir = \"{}\"\n\n[[indexer]]\nid = 3\nname = \"Fake\"\nurl = \"{}\"\n\
                     api_key = \"{INDEXER_KEY}\"\nallow_private = true\n",
                    tvmaze.url(),
                    library.root.display(),
                    indexer.url(),
                ),
                ..Make::default()
            },
        )
        .await;
        set_password(&stack);
        let visit = Visit::of(&stack).await;
        let world = Self {
            stack,
            library,
            indexer,
            _tvmaze: tvmaze,
            visit,
        };
        let nzb = |file| world.stack.nzb_of(file);
        world.indexer.set_releases(
            [
                ("S01E01.720p.WEB-DL.H264-LOW", nzb(0)),
                ("S01E01.2160p.WEB-DL.H265-BIG", nzb(2)),
                ("S01.1080p.WEB-DL.H264-ALL", world.stack.nzb.clone().into()),
                ("S01E09.1080p.WEB-DL.H264-NONE", nzb(0)),
            ]
            .map(|(rest, nzb)| {
                let title = format!("Quiet.Office.{rest}");
                let mut release = Release::new(&title, &title, now() - DAY, 300_000, nzb);
                release.item.categories = vec![5000];
                release
            })
            .to_vec(),
        );
        world
    }

    async fn page(&self, path: &str) -> String {
        let answer = self.stack.serve.send(&self.visit.htmx_get(path)).await;
        assert_eq!(answer.status, 200, "{path}: {}", answer.text());
        answer.text()
    }

    async fn post(&self, path: &str, fields: &[(&str, &str)]) -> Resp {
        let request = self.visit.htmx(&self.stack, path).form(fields);
        let answer = self.stack.serve.send(&request).await;
        assert_eq!(answer.status, 200, "{path}: {}", answer.text());
        answer
    }

    async fn found(&self) -> Vec<Row> {
        let page = self.page("/search?q=quiet").await;
        let rows = page.split("<tr class=\"release\"").skip(1);
        rows.map(|row| {
            let cell = |of: &str, end: &str| {
                let cell = row.split(of).nth(1).unwrap_or_default();
                cell.split(end).next().unwrap().to_owned()
            };
            let name = cell("data-f=\"title\">", "</span>").replace("<wbr>", "");
            let grab = cell("data-grab ", " hx-target").replace("&#38;", "&");
            let grab = grab.split("hx-post=\"").nth(1).unwrap_or_default();
            let grab = grab.trim_end_matches('"').to_owned();
            (name, cell("data-f=\"lands\">", "</b>"), grab)
        })
        .collect()
    }

    /// The files of the season in the library, by name.
    fn season(&self) -> Vec<String> {
        let folder: PathBuf = [
            self.library.root.to_str().unwrap(),
            "Quiet Office (2021)",
            "Season 01",
        ]
        .iter()
        .collect();
        let Ok(files) = std::fs::read_dir(folder) else {
            return Vec::new();
        };
        let mut files: Vec<_> = files
            .map(|file| file.unwrap().file_name().into_string().unwrap())
            .collect();
        files.sort();
        files
    }

    /// Filing records a replacement before the watcher moves the old file out of the season.
    /// Wait for both steps before listing the files.
    async fn settled(&self, grabs: i64) {
        let file = self.stack.serve.config.with_file_name("fusenet.db");
        let looks = async {
            let ready = "SELECT (SELECT count(*) FROM series_grab WHERE settled IS NOT NULL) >= ?1 \
                         AND NOT EXISTS (SELECT 1 FROM replaced_file WHERE moved IS NULL)";
            let db = rusqlite::Connection::open(file).unwrap();
            while !db
                .query_row(ready, [grabs], |row| row.get::<_, bool>(0))
                .unwrap()
            {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        };
        let looks = tokio::time::timeout(PATIENCE, looks).await;
        assert!(looks.is_ok(), "not {grabs} settled: {:?}", self.season());
    }
}

/// Nothing is monitored and 1080p is wanted: what a person picks is had all the same. A pack brings
/// what is missing and leaves the files that are there, and an episode picked again gives way.
#[tokio::test]
async fn a_release_of_a_watched_show_that_a_person_grabs_on_search_is_filed_as_its_episodes() {
    let world = World::start("picked-show").await;
    let before = world.found().await;
    assert_eq!(before.len(), 4);
    assert!(before.iter().all(|(_, goes, _)| goes == "tv"), "{before:?}");
    let added = [("resolution", "1080p"), ("monitor", "none")];
    world.post("/series/add/700", &added).await;

    let rows = world.found().await;
    let goes = "<a href=\"/series/1\">series</a>";
    let row = |of: &str| rows.iter().find(|(name, ..)| name.contains(of)).unwrap();
    for of in ["LOW", "BIG", "ALL"] {
        assert_eq!(row(of).1, goes, "{of}");
    }
    assert_eq!(row("NONE").1, "tv", "the show has no such episode");

    let (low, high) = (
        "Quiet Office (2021) - S01E01 - Pilot [720p WEB-DL].mkv",
        "Quiet Office (2021) - S01E01 - Pilot [2160p WEB-DL].mkv",
    );
    let second = "Quiet Office (2021) - S01E02 - Second [1080p WEB-DL].mkv";
    let answer = world.post(&row("LOW").2, &[]).await.text();
    assert!(answer.contains(goes), "{answer}");
    world.settled(1).await;
    assert_eq!(world.season(), [low]);
    let history = world.page("/history").await;
    assert!(
        history.contains("title=\"Quiet Office\">series"),
        "{history}"
    );
    world.post(&row("ALL").2, &[]).await;
    world.settled(2).await;
    assert_eq!(world.season(), [low, second]);
    world.post(&row("BIG").2, &[]).await;
    world.settled(3).await;
    assert_eq!(world.season(), [high, second]);
}

/// The page of a show and of its episode names the file the episode has, and links to a job only when
/// that job brought it: not to one that failed and left a person's own file.
#[tokio::test]
async fn the_page_of_a_show_names_the_file_it_has_and_links_only_to_the_job_that_brought_it() {
    let world = World::start("picked-beside").await;
    let mine = "Quiet Office (2021) - S01E01 - Pilot [720p WEB-DL].mkv";
    let beside = "Quiet Office (2021) - S01E01 - Pilot (2) [720p WEB-DL].mkv";
    let season = world.library.root.join("Quiet Office (2021)/Season 01");
    std::fs::create_dir_all(&season).unwrap();
    std::fs::write(season.join(mine), b"a person's own copy").unwrap();
    let release = |rest: &str, nzb: Vec<u8>| {
        let title = format!("Quiet.Office.S01E01.720p.WEB-DL.H264-{rest}");
        Release::new(&title, &title, now() - DAY, 300_000, nzb)
    };
    let gone = String::from_utf8(world.stack.nzb_of(2)).unwrap();
    let gone = gone.replace("@fusenet.test", "@gone.test").into_bytes();
    world.indexer.set_releases(vec![
        release("GONE", gone),
        release("GOOD", world.stack.nzb_of(0)),
    ]);
    world.post("/series/add/700", &[("monitor", "none")]).await;
    let rows = world.found().await;
    let grab = |of: &str| &rows.iter().find(|(name, ..)| name.contains(of)).unwrap().2;
    let row = || async {
        let page = world.page("/series/1").await;
        let row = page
            .split("<tr class=\"episode\"")
            .find(|row| row.contains("Pilot"));
        row.unwrap().replace("<wbr>", "")
    };

    world.post(grab("GONE"), &[]).await;
    world.settled(1).await;
    let has = row().await;
    assert!(has.contains(mine) && has.contains(">Have<"), "{has}");
    assert!(!has.contains("/history#job-"), "no job brought it: {has}");

    world.post(grab("GOOD"), &[]).await;
    world.settled(2).await;
    let has = row().await;
    assert!(has.contains(beside) && !has.contains(mine), "{has}");
    assert_eq!(has.matches("/history#job-").count(), 1, "{has}");
    assert_eq!(world.season(), [beside, mine]);
    let left = std::fs::read(season.join(mine)).unwrap();
    assert_eq!(left, b"a person's own copy");
}
