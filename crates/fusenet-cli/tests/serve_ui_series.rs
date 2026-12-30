//! The Series pages through the real binary, with a real fake TVmaze behind it: the category tab,
//! the search that adds a show, a show with its seasons and the state of each episode, each
//! button (monitor, search, remove) and what it answers, and the gate every button passes. The
//! pages say nothing a table or a label does not: the tests hold the markup to that too.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use fusenet_testserver::{
    FakeShow, HttpFaults, IndexerConfig, IndexerFaults, IndexerServer, Release, TvmazeConfig,
    TvmazeServer,
};
use rusqlite::{Connection, params};
use support::Scratch;
use support::sab::nzb;
use support::serve::{Opts, Req, Resp, Serve, config_text};
use support::sse::Sse;
use support::stack::{Make, Stack};
use support::ui::{HOSTILE, HOSTILE_ESCAPED, PASSWORD, Visit, set_password};

pub(crate) const DAY: i64 = 86_400;

/// The key the fake indexer asks for.
const INDEXER_KEY: &str = "idxkey-0123456789abcdef0123456789abcdef";

pub(crate) fn now() -> i64 {
    i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs(),
    )
    .unwrap()
}

/// What TVmaze knows: a show with two seasons, one episode of which has not aired, a show of the
/// same name and a country, a show whose every word is hostile, a show with a special TVmaze
/// gives no number, and a show airing now.
fn shows() -> Vec<FakeShow> {
    let now = now();
    vec![
        FakeShow::new(526, "The Office", Some("2005-03-24"))
            .tvdb(73_244)
            .network("NBC")
            .status("Ended")
            .episode(1, 1, "Pilot", Some(now - 40 * DAY))
            .episode(1, 2, "Diversity Day", Some(now - 33 * DAY))
            .episode(2, 1, "The Dundies", Some(now - 10 * DAY))
            .episode(2, 2, "Sexual Harassment", Some(now + 20 * DAY)),
        FakeShow::new(527, "The Office (UK)", Some("2001-07-09"))
            .network("BBC Two")
            .country(Some("GB"))
            .status("Ended")
            .episode(1, 1, "Downsize", Some(now - 400 * DAY)),
        FakeShow::new(900, HOSTILE, Some("2020-01-01"))
            .web_channel("<b>Net</b>")
            .episode(1, 1, HOSTILE, Some(now - DAY)),
        FakeShow::new(335, "Sherlock", Some("2010-07-25"))
            .network("BBC One")
            .status("Ended")
            .special(4, "The Abominable Bride", Some(now - 60 * DAY))
            .episode(4, 1, "The Six Thatchers", Some(now - 30 * DAY)),
        FakeShow::new(4000, "Severance", Some("2022-02-18"))
            .tvdb(371_980)
            .web_channel("Apple TV")
            .country(None)
            .episode(2, 1, "Hello, Ms. Cobel", Some(now - 7 * DAY))
            .episode(2, 2, "Goodbye, Mrs. Selvig", Some(now + 3 * DAY))
            .episode(2, 3, "Who Is Alive?", Some(now + 10 * DAY))
            .episode(2, 4, "Woe's Hollow", Some(now + 17 * DAY))
            .episode(2, 5, "Trojan's Horse", None),
        (1..=12).fold(
            FakeShow::new(4100, "Harbor Days", Some("2010-01-04")),
            |show, season| {
                (1..=25).fold(show, |show, number| {
                    let aired =
                        now - (12 - i64::from(season)) * 200 * DAY - i64::from(26 - number) * DAY;
                    show.episode(
                        season,
                        number,
                        format!("Day {season}-{number}"),
                        Some(aired),
                    )
                })
            },
        ),
    ]
}

/// A running `fusenet serve` with a fake TVmaze, a series category whose folder, the library, is
/// outside its own, and a signed-in visitor.
pub(crate) struct World {
    pub(crate) stack: Stack,
    pub(crate) tvmaze: TvmazeServer,
    pub(crate) library: Scratch,
    indexer: Option<IndexerServer>,
    pub(crate) visit: Visit,
}

impl World {
    pub(crate) async fn start(name: &str) -> Self {
        Self::build(name, true, true).await
    }

    /// The same with no series category in the file: the first add makes it.
    pub(crate) async fn fresh(name: &str) -> Self {
        Self::build(name, false, true).await
    }

    /// The same with an indexer that holds every search of the watcher, so that a Search can be
    /// asked for and waits for the test to finish it (`finish_search`).
    pub(crate) async fn with_indexer(name: &str) -> Self {
        Self::build_with(name, true, true, Some(Self::held_indexer().await)).await
    }

    /// The same with no series category in the file.
    pub(crate) async fn fresh_with_indexer(name: &str) -> Self {
        Self::build_with(name, false, true, Some(Self::held_indexer().await)).await
    }

    async fn held_indexer() -> IndexerServer {
        let indexer = IndexerServer::start(IndexerConfig::new(INDEXER_KEY, Vec::new()))
            .await
            .unwrap();
        indexer.set_faults(IndexerFaults {
            hold_api: true,
            ..IndexerFaults::default()
        });
        indexer
    }

    /// The same with a news server and an indexer that has a release of the first episode of The
    /// Office and of Severance, which the watcher grabs once the show is added.
    async fn with_releases(name: &str) -> Self {
        let indexer = IndexerServer::start(IndexerConfig::new(INDEXER_KEY, Vec::new()))
            .await
            .unwrap();
        let world = Self::build_with(name, true, false, Some(indexer)).await;
        let posted = now() - DAY;
        let release =
            |show, tvdb, season, nzb: Vec<u8>| Release::episode(show, tvdb, season, 1, posted, nzb);
        world.indexer.as_ref().unwrap().set_releases(vec![
            release(
                "The.Office",
                73_244,
                1,
                world.stack.nzb.clone().into_bytes(),
            ),
            release("Severance", 371_980, 2, nzb("severance", None)),
        ]);
        world
    }

    /// The same with a news server, so that a job can finish.
    pub(crate) async fn with_news(name: &str) -> Self {
        Self::build(name, true, false).await
    }

    async fn build(name: &str, library: bool, no_server: bool) -> Self {
        Self::build_with(name, library, no_server, None).await
    }

    async fn build_with(
        name: &str,
        library: bool,
        no_server: bool,
        indexer: Option<IndexerServer>,
    ) -> Self {
        Self::build_with_file(name, library, no_server, indexer, "a.bin").await
    }

    async fn build_with_file(
        name: &str,
        library: bool,
        no_server: bool,
        indexer: Option<IndexerServer>,
        video: &'static str,
    ) -> Self {
        Self::build_with_files(name, library, no_server, indexer, vec![(video, 300_000)]).await
    }

    async fn build_with_files(
        name: &str,
        library: bool,
        no_server: bool,
        indexer: Option<IndexerServer>,
        files: Vec<(&'static str, usize)>,
    ) -> Self {
        let indexer_lines = indexer.as_ref().map_or_else(String::new, |indexer| {
            format!(
                "\n[[indexer]]\nid = 3\nname = \"Fake\"\nurl = \"{}\"\napi_key = \"{INDEXER_KEY}\"\n\
                 allow_private = true\ntimeout = \"10m\"\n",
                indexer.url()
            )
        });
        let tvmaze = TvmazeServer::start(TvmazeConfig::new(shows()))
            .await
            .unwrap();
        let outside = Scratch::new(&format!("{name}-library"));
        std::fs::create_dir_all(outside.root.join("tv")).unwrap();
        let library_line = if library {
            format!(
                "\n[[category]]\nname = \"series\"\ndir = \"{}\"\n",
                outside.root.join("tv").display()
            )
        } else {
            String::new()
        };
        let stack = Stack::start(
            name,
            Make {
                files,
                part_size: 100_000,
                no_server,
                downloads: format!(
                    "\n[series]\nmetadata_url = \"{}\"\n{library_line}{indexer_lines}",
                    tvmaze.url()
                ),
                ..Make::default()
            },
        )
        .await;
        set_password(&stack);
        let visit = Visit::of(&stack).await;
        Self {
            stack,
            tvmaze,
            library: outside,
            indexer,
            visit,
        }
    }

    pub(crate) fn library(&self) -> PathBuf {
        self.library.root.join("tv")
    }

    fn origin(&self) -> String {
        format!("http://{}", self.stack.serve.addr)
    }

    pub(crate) async fn get(&self, path: &str) -> Resp {
        self.stack.serve.send(&self.visit.get(path)).await
    }

    pub(crate) async fn htmx_get(&self, path: &str) -> Resp {
        self.stack.serve.send(&self.visit.htmx_get(path)).await
    }

    /// A button as htmx posts it: the token in its header and a form with `fields`.
    pub(crate) async fn htmx(&self, path: &str, fields: &[(&str, &str)]) -> Resp {
        let request = self.visit.htmx(&self.stack, path).form(fields);
        self.stack.serve.send(&request).await
    }

    /// A form as a browser with no script posts it: the token in its `csrf` field.
    pub(crate) async fn form(&self, path: &str, fields: &[(&str, &str)]) -> Resp {
        let mut all = vec![("csrf", self.visit.token.as_str())];
        all.extend_from_slice(fields);
        let request = Req::post(path)
            .cookie(&self.visit.session)
            .header("Origin", &self.origin())
            .form(&all);
        self.stack.serve.send(&request).await
    }

    /// Adds the show TVmaze knows as `tvmaze`, and says the number the page gives it.
    pub(crate) async fn add(&self, tvmaze: u32, resolution: &str, monitor: &str) -> i64 {
        let answer = self
            .htmx(
                &format!("/series/add/{tvmaze}"),
                &[("resolution", resolution), ("monitor", monitor)],
            )
            .await;
        assert_eq!(answer.status, 200, "{}", answer.text());
        answer
            .header("hx-redirect")
            .unwrap()
            .strip_prefix("/series/")
            .unwrap()
            .parse()
            .unwrap()
    }

    pub(crate) fn db(&self) -> Connection {
        Connection::open(self.stack.serve.data_dir().join("fusenet.db")).unwrap()
    }

    /// The queue of searches: the show, the season and the episode each asks for.
    pub(crate) fn searches(&self) -> Vec<(i64, Option<i64>, Option<i64>)> {
        let db = self.db();
        let mut statement = db
            .prepare("SELECT series, season, episode FROM series_search ORDER BY id")
            .unwrap();
        statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    /// The row of the queue of searches that asks for the target.
    pub(crate) fn search_id(&self, series: i64, season: Option<i64>, episode: Option<i64>) -> i64 {
        self.db()
            .query_row(
                "SELECT id FROM series_search WHERE series = ?1 AND season IS ?2 AND episode IS ?3 \
                 ORDER BY id DESC LIMIT 1",
                params![series, season, episode],
                |row| row.get(0),
            )
            .unwrap()
    }

    /// Finishes the search, as the watcher does once it ran it: what it grabbed, and why nothing.
    pub(crate) fn finish_search(&self, id: i64, grabbed: i64, note: Option<&str>) {
        self.db()
            .execute(
                "UPDATE series_search SET finished = ?4, grabbed = ?2, note = ?3 WHERE id = ?1",
                params![id, grabbed, note, now()],
            )
            .unwrap();
    }

    /// The indexers were asked for the episode now, as every search of it writes.
    pub(crate) fn searched(&self, episode: i64) {
        self.db()
            .execute(
                "UPDATE episode SET searched = ?2 WHERE id = ?1",
                params![episode, now()],
            )
            .unwrap();
    }

    pub(crate) fn count(&self, table: &str) -> i64 {
        self.db()
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap()
    }

    /// The row of the episode at `season` and `number` of the show, as the page names it.
    pub(crate) fn episode(&self, series: i64, season: u16, number: u16) -> i64 {
        self.db()
            .query_row(
                "SELECT id FROM episode WHERE series = ?1 AND season = ?2 AND number = ?3",
                params![series, season, number],
                |row| row.get(0),
            )
            .unwrap()
    }

    /// Gives the episode a file, as an import would.
    pub(crate) fn give_file(&self, episode: i64, quality: &str) {
        self.db()
            .execute(
                "UPDATE episode SET file = 'Season 01/a.mkv', file_size = 1000, file_quality = ?2, \
                   file_release = 'Release' WHERE id = ?1",
                params![episode, quality],
            )
            .unwrap();
    }

    /// A job in the queue that stays there: paused, so that nothing finishes it, and in the
    /// queue, so that the watcher has nothing to settle.
    pub(crate) async fn paused_job(&self, name: &str) -> String {
        self.stack
            .add_nzb(name, self.stack.nzb.as_bytes(), "&priority=-2")
            .await
    }

    /// A job that finished, and that the watcher cannot import: its finished folder is a file,
    /// which it cannot read. The grab of it stays live, and the page links it to the history.
    pub(crate) async fn unimportable_job(&self, name: &str) -> String {
        let job = self.stack.add(name).await;
        let slot = self.stack.completed(&job).await;
        let storage = PathBuf::from(slot.get("storage").str());
        std::fs::remove_dir_all(&storage).unwrap();
        std::fs::write(&storage, b"not a folder").unwrap();
        job
    }

    /// A live grab of the episode by the job of the queue or the history, as the watcher records
    /// one. A job that is not there is a job the user took away, which the watcher settles.
    pub(crate) fn grab(&self, series: i64, episode: i64, job: &str) {
        self.insert_grab(series, episode, job, "Release", 1);
        assert_eq!(
            self.count_where("job", "nzo_id", job),
            1,
            "a grab of a job that is not there is settled by the watcher"
        );
    }

    /// A live grab of a job that is not there, made after every other grab: a step of the watcher
    /// settles the grabs in the order they were made, so this one is settled when the step has
    /// dealt with the others.
    fn grab_of_a_job_that_is_gone(&self, series: i64, episode: i64, job: &str, title: &str) {
        self.insert_grab(series, episode, job, title, 2);
    }

    fn insert_grab(&self, series: i64, episode: i64, job: &str, title: &str, grabbed: i64) {
        let db = self.db();
        db.execute(
            "INSERT INTO series_grab (nzo_id, series, indexer, guid, title, quality, grabbed) \
             VALUES (?1, ?2, 1, 'guid', ?3, '1080p', ?4)",
            params![job, series, title, grabbed],
        )
        .unwrap();
        db.execute(
            "INSERT INTO series_grab_episode (nzo_id, episode) VALUES (?1, ?2)",
            params![job, episode],
        )
        .unwrap();
    }

    fn count_where(&self, table: &str, column: &str, value: &str) -> i64 {
        self.db()
            .query_row(
                &format!("SELECT count(*) FROM {table} WHERE {column} = ?1"),
                params![value],
                |row| row.get(0),
            )
            .unwrap()
    }

    fn is_settled(&self, job: &str) -> bool {
        self.db()
            .query_row(
                "SELECT settled IS NOT NULL FROM series_grab WHERE nzo_id = ?1",
                params![job],
                |row| row.get(0),
            )
            .unwrap()
    }

    /// Why the release `title` of the show is blocked, if it is.
    pub(crate) fn block_reason(&self, series: i64, title: &str) -> Option<String> {
        self.db()
            .query_row(
                "SELECT reason FROM series_block WHERE series = ?1 AND title = ?2",
                params![series, title],
                |row| row.get(0),
            )
            .ok()
    }

    /// A grab of the episode by `job` that the watcher settled with `outcome`: `imported`, or why
    /// its release was blocked. The job need not be there.
    pub(crate) fn settled_grab(&self, series: i64, episode: i64, job: &str, outcome: &str) {
        let release = format!("Release.{job}");
        self.insert_grab(series, episode, job, &release, 1);
        if outcome == "imported" {
            self.db()
                .execute(
                    "UPDATE episode SET file_release = ?2 WHERE id = ?1",
                    params![episode, release],
                )
                .unwrap();
        }
        self.db()
            .execute(
                "UPDATE series_grab SET settled = 2, outcome = ?2 WHERE nzo_id = ?1",
                params![job, outcome],
            )
            .unwrap();
    }

    /// A job that finished and is in history.
    pub(crate) async fn finished_job(&self, name: &str) -> String {
        let job = self.stack.add(name).await;
        self.stack.completed(&job).await;
        job
    }

    /// The grab is over, as the watcher leaves it once the episode has its file (`give_file`).
    pub(crate) fn settle(&self, job: &str) {
        self.db()
            .execute(
                "UPDATE series_grab SET settled = ?2, outcome = 'imported' WHERE nzo_id = ?1",
                params![job, now()],
            )
            .unwrap();
    }
}

/// The text between the first `from` and the next `to` after it.
pub(crate) fn between<'a>(text: &'a str, from: &str, to: &str) -> Option<&'a str> {
    let rest = text.split_once(from)?.1;
    Some(rest.split_once(to)?.0)
}

/// What the page has between `<main` and `</main>`.
fn main(page: &str) -> &str {
    let start = page.find("<main").unwrap();
    let end = page.find("</main>").unwrap();
    &page[start..end]
}

/// The pages say what a label, a heading or a datum says and nothing more: no paragraph (a count
/// is the one a list may have), hint, placeholder, tooltip or empty-state line.
pub(crate) fn assert_no_prose(page: &str, what: &str) {
    let main = main(page);
    let paragraphs: Vec<&str> = main
        .match_indices("<p ")
        .map(|(at, _)| &main[at..at + main[at..].find('>').unwrap()])
        .collect();
    for tag in &paragraphs {
        assert!(
            tag.contains("class=\"count\""),
            "{what}: a paragraph that is no count: {tag}"
        );
    }
    assert!(paragraphs.len() <= 1, "{what}: {paragraphs:?}");
    for marker in [
        " title=\"",
        " placeholder=\"",
        "class=\"hint\"",
        "class=\"muted\"",
        "class=\"empty\"",
        "class=\"lede\"",
        "<small",
    ] {
        assert!(!main.contains(marker), "{what}: {marker}");
    }
}

/// One row of a season's table, as the page wrote it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Row {
    id: i64,
    number: String,
    title: String,
    state: String,
    quality: String,
    link: String,
    monitored: bool,
    polls: bool,
    aired: String,
}

fn rows(html: &str) -> Vec<Row> {
    html.split("<tr class=\"episode\" id=\"episode-")
        .skip(1)
        .map(|chunk| {
            let html = chunk.split("</tr>").next().unwrap();
            let state = between(html, "class=\"state state--", "</")
                .map(|rest| rest.split_once('>').unwrap().1.to_owned());
            Row {
                id: html.split('"').next().unwrap().parse().unwrap(),
                number: between(html, "<td class=\"col-number\">", "</td>")
                    .unwrap()
                    .to_owned(),
                title: between(html, "<td class=\"col-title\">", "</td>")
                    .unwrap()
                    .to_owned(),
                state: state.unwrap_or_default(),
                quality: between(html, "class=\"state-quality\">", "</td>")
                    .unwrap_or_default()
                    .replace("<span class=\"state-source\">", "")
                    .replace("</span>", ""),
                link: between(html, "class=\"state state--coming", ">")
                    .and_then(|tag| between(tag, "href=\"", "\""))
                    .unwrap_or_default()
                    .to_owned(),
                monitored: html.contains("class=\"toggle\" type=\"button\" aria-pressed=\"true\""),
                polls: html.contains("hx-trigger=\"every 2s\""),
                aired: between(html, "class=\"col-aired\"", "</td>")
                    .and_then(|cell| between(cell, "datetime=\"", "\""))
                    .unwrap_or_default()
                    .to_owned(),
            }
        })
        .collect()
}

/// The rows of the markup in the order TVmaze lists the episodes (the order of their ids), which
/// is not the order of the page: the newest season is first.
fn by_episode(html: &str) -> Vec<Row> {
    let mut all = rows(html);
    all.sort_by_key(|row| row.id);
    all
}

/// What the states of the episodes are, in the order TVmaze lists them: the word each cell says.
fn states(html: &str) -> Vec<String> {
    by_episode(html).into_iter().map(|row| row.state).collect()
}

fn titles(html: &str) -> Vec<String> {
    by_episode(html).into_iter().map(|row| row.title).collect()
}

/// The count of the season, as its heading says it.
fn season_count(html: &str, season: u16) -> String {
    let head = html
        .split_once(&format!("id=\"season-{season}-head\""))
        .unwrap()
        .1;
    number(between(head, "-count\">", "</span>").unwrap())
}

/// The seasons of the page in its order: each one's heading, and whether it is open.
fn seasons(html: &str) -> Vec<(String, bool)> {
    html.split("<details class=\"season\"")
        .skip(1)
        .map(|chunk| {
            let tag = chunk.split('>').next().unwrap();
            let name = between(chunk, "<h2>", "</h2>").unwrap().to_owned();
            (name, tag.contains(" open"))
        })
        .collect()
}

/// Whether a toggle of the markup is on: `id` is the toggle's id.
fn pressed(html: &str, id: &str) -> bool {
    let tag = between(html, &format!("<button id=\"{id}\""), ">").unwrap();
    assert!(tag.contains("aria-pressed=\""), "{tag}");
    tag.contains("aria-pressed=\"true\"")
}

pub(crate) fn notice(response: &Resp) -> serde_json::Value {
    serde_json::from_str(response.header("hx-trigger").unwrap()).unwrap()
}

/// The titles of a table of shows, in the page's order.
fn show_titles(html: &str) -> Vec<String> {
    html.split("<tr class=\"show-row\"")
        .skip(1)
        .map(|row| {
            let cell = between(row, "<td class=\"col-title\">", "</td>").unwrap();
            between(cell, "\">", "</a>").unwrap().to_owned()
        })
        .collect()
}

/// The links of the Series pages' tabs: each one's label, address and whether it is the page's.
fn tabs(html: &str) -> Vec<(String, String, bool)> {
    let nav = between(
        html,
        "<nav class=\"tabs\" aria-label=\"Series pages\">",
        "</nav>",
    )
    .unwrap_or_else(|| panic!("no tabs: {html}"));
    nav.split("<a href=\"")
        .skip(1)
        .map(|link| {
            let (href, rest) = link.split_once('"').unwrap();
            let label = between(rest, ">", "</a>").unwrap();
            (
                label.to_owned(),
                href.to_owned(),
                rest.starts_with(" aria-current=\"page\""),
            )
        })
        .collect()
}

#[tokio::test]
async fn the_series_pages_are_the_shows_the_wanted_episodes_and_the_upcoming_ones() {
    let world = World::start("series-tabs").await;
    for (path, current) in [
        ("/series", "Shows"),
        ("/series/wanted", "Wanted"),
        ("/series/upcoming", "Upcoming"),
    ] {
        let page = world.get(path).await;
        assert_eq!(page.status, 200, "{path}");
        let html = page.text();
        assert_eq!(
            tabs(&html),
            [
                ("Shows".to_owned(), "/series".to_owned(), current == "Shows"),
                (
                    "Wanted".to_owned(),
                    "/series/wanted".to_owned(),
                    current == "Wanted"
                ),
                (
                    "Upcoming".to_owned(),
                    "/series/upcoming".to_owned(),
                    current == "Upcoming"
                ),
            ],
            "{path}"
        );
        assert_no_prose(&html, path);
    }
}

/// The reviewer's list was by title with The counted, so The Office sat among the Ts.
#[tokio::test]
async fn the_shows_are_by_title_without_its_article_and_each_header_sorts_them() {
    let world = World::start("series-sort").await;
    let sherlock = world.add(335, "any", "future").await;
    world.give_file(world.episode(sherlock, 4, 1), "1080p WEB-DL");
    world.add(526, "any", "all").await;
    world.add(527, "any", "all").await;
    let html = world.get("/series").await.text();
    assert_eq!(
        show_titles(&html),
        [
            "The Office (2005)",
            "The Office (UK) (2001)",
            "Sherlock (2010)"
        ]
    );
    let head = between(&html, "<thead>", "</thead>").unwrap();
    assert!(
        head.contains(
            "<th scope=\"col\" class=\"col-title\" aria-sort=\"ascending\"><a href=\"/series?sort=-title\">Title</a></th>"
        ),
        "{head}"
    );
    for (column, href) in [
        ("col-status", "/series?sort=status"),
        ("col-count", "/series?sort=-missing"),
        ("col-aired", "/series?sort=next"),
    ] {
        let th = between(head, &format!("class=\"{column}\""), "</th>").unwrap();
        assert!(
            th.contains(&format!("<a href=\"{href}\">")),
            "{column}: {th}"
        );
        assert!(!th.contains("aria-sort"), "{column}");
    }
    let sorted = |query: &str| {
        let world = &world;
        let query = query.to_owned();
        async move { show_titles(&world.get(&format!("/series?sort={query}")).await.text()) }
    };
    assert_eq!(
        sorted("-title").await,
        [
            "Sherlock (2010)",
            "The Office (UK) (2001)",
            "The Office (2005)"
        ]
    );
    assert_eq!(
        sorted("next").await,
        [
            "The Office (2005)",
            "The Office (UK) (2001)",
            "Sherlock (2010)"
        ],
        "the one that airs next first, those with nothing to come by title"
    );
    assert_eq!(
        sorted("-missing").await,
        [
            "The Office (2005)",
            "The Office (UK) (2001)",
            "Sherlock (2010)"
        ],
        "three episodes missing, one, none"
    );
    assert_eq!(
        sorted("missing").await,
        [
            "Sherlock (2010)",
            "The Office (UK) (2001)",
            "The Office (2005)"
        ]
    );
    assert_eq!(
        sorted("nonsense").await,
        sorted("title").await,
        "a sort it does not know is by title"
    );
    let by_next = world.get("/series?sort=next").await.text();
    assert!(by_next.contains(
        "<th scope=\"col\" class=\"col-aired\" aria-sort=\"ascending\"><a href=\"/series?sort=-next\">Next air</a></th>"
    ));
}

/// A show of Wanted: its heading, its count, whether it is open, and the code and title of each row.
#[derive(Debug, PartialEq, Eq)]
struct Wants {
    show: String,
    count: String,
    open: bool,
    rows: Vec<String>,
    more: Option<String>,
}

fn wanted(html: &str) -> Vec<Wants> {
    html.split("<details class=\"season\" id=\"wanted-")
        .skip(1)
        .map(|group| {
            let group = group.split("</details>").next().unwrap();
            Wants {
                show: between(group, "<h2>", "</h2>").unwrap().to_owned(),
                count: between(group, "class=\"season-count\"", "</span>")
                    .and_then(|span| span.split_once('>'))
                    .unwrap()
                    .1
                    .to_owned(),
                open: group.split('>').next().unwrap().ends_with(" open"),
                rows: group
                    .split("<tr class=\"episode\"")
                    .skip(1)
                    .map(|row| {
                        let code = between(row, "class=\"col-number\"", "</a>").unwrap();
                        let title = between(row, "<td class=\"col-title\">", "</td>").unwrap();
                        let title = between(title, "<button ", "</button>")
                            .unwrap()
                            .split_once('>')
                            .unwrap()
                            .1;
                        format!("{} {title}", code.rsplit_once('>').unwrap().1)
                    })
                    .collect(),
                more: between(group, "class=\"more-rows\"", "</a>")
                    .map(|link| link.split_once('>').unwrap().1.to_owned()),
            }
        })
        .collect()
}

/// The line that counts what is wanted.
fn wanted_total(html: &str) -> Option<&str> {
    between(
        html,
        "<p class=\"count\" id=\"wanted-total\" data-f=\"total\">",
        "</p>",
    )
}

/// The auditor added one long show, and Wanted was 98 rows and 19.9 screens of it: the shows after it
/// were out of sight, and five of the nine that were "wanted" before were coming already.
#[tokio::test]
async fn wanted_is_the_shows_that_want_episodes_each_with_its_own_search_and_a_long_one_folded() {
    let world = World::start("series-wanted").await;
    let now = now();
    let mut every = shows();
    every.push((1..=30).fold(
        FakeShow::new(3104, "Lanternfield", Some("2016-01-01")),
        |show, number| {
            show.episode(
                1,
                number,
                format!("Part {number}"),
                Some(now - 100 * DAY + i64::from(number)),
            )
        },
    ));
    world.tvmaze.set_shows(every);
    let office = world.add(526, "any", "all").await;
    let uk = world.add(527, "any", "all").await;
    let long = world.add(3104, "any", "all").await;
    world.add(335, "any", "future").await;
    let html = world.get("/series/wanted").await.text();
    assert_no_prose(&html, "wanted");
    assert_eq!(wanted_total(&html), Some("34 wanted"));
    let shown = wanted(&html);
    assert_eq!(shown.len(), 3, "{shown:?}");
    assert_eq!(
        shown[0],
        Wants {
            show: "The Office (2005)".to_owned(),
            count: "3".to_owned(),
            open: true,
            rows: vec![
                "S02E01 The Dundies".to_owned(),
                "S01E02 Diversity Day".to_owned(),
                "S01E01 Pilot".to_owned(),
            ],
            more: None,
        },
        "the show whose newest wanted episode aired last is first"
    );
    assert_eq!(
        (
            shown[1].show.as_str(),
            shown[1].count.as_str(),
            shown[1].open
        ),
        ("Lanternfield (2016)", "30", false),
        "a long one is folded under its heading"
    );
    assert_eq!(shown[1].rows.len(), 20);
    assert_eq!(shown[1].rows[0], "S01E30 Part 30");
    assert_eq!(shown[1].more.as_deref(), Some("10 more"));
    assert!(html.contains(&format!(
        "<a class=\"more-rows\" href=\"/series/{long}\">10 more</a>"
    )));
    assert_eq!(shown[2].show, "The Office (UK) (2001)");
    let pilot = world.episode(office, 1, 1);
    assert_eq!(
        busy(&html),
        ["The Office", "Lanternfield", "The Office (UK)"],
        "each show has a Search of its own, and the one its add queued waits"
    );
    assert!(
        html.contains(&format!(
            "hx-post=\"/series/{office}/episode/{pilot}/search\""
        )),
        "and so has each episode"
    );
    assert!(
        html.contains(&format!(
            "<a href=\"/series/{office}#episode-{pilot}\">S01E01</a>"
        )),
        "an episode leads to its own row: {html}"
    );

    let waiting = world.paused_job("Waiting.Job").await;
    world.grab(office, world.episode(office, 1, 2), &waiting);
    world.settled_grab(office, pilot, "SABnzbd_nzo_deadbeef", "removed");
    world.htmx(&format!("/series/{uk}/unmonitor"), &[]).await;
    let html = world.get("/series/wanted").await.text();
    assert_eq!(
        wanted_total(&html),
        Some("32 wanted"),
        "a show that is not watched wants nothing, and an episode that is coming is not missing"
    );
    let shown = wanted(&html);
    assert_eq!(shown[0].count, "2");
    assert_eq!(shown[0].rows, ["S02E01 The Dundies", "S01E01 Pilot"]);
    assert_eq!(state_cell(&html, pilot), "Wanted | removed");

    for show in [office, long] {
        world.htmx(&format!("/series/{show}/unmonitor"), &[]).await;
    }
    let html = world.get("/series/wanted").await.text();
    assert_eq!(wanted_total(&html), Some("0 wanted"));
    assert!(!html.contains("<table"), "an empty list is its count");
}

/// Wanted follows what it shows with no reload, and no row leaves from under a finger.
#[tokio::test]
async fn the_poller_of_wanted_says_what_became_of_a_row_and_leaves_it_where_it_is() {
    let world = World::fresh_with_indexer("series-wanted-live").await;
    let office = world.add(526, "any", "none").await;
    let uk = world.add(527, "any", "none").await;
    // The watcher has no search of its own that is due.
    world
        .db()
        .execute("UPDATE episode SET searched = ?1", params![now()])
        .unwrap();
    for season in [1, 2] {
        world
            .htmx(&format!("/series/{office}/season/{season}/monitor"), &[])
            .await;
    }
    world
        .htmx(&format!("/series/{uk}/season/1/monitor"), &[])
        .await;
    let (pilot, diversity) = (world.episode(office, 1, 1), world.episode(office, 1, 2));
    let html = world.get("/series/wanted").await.text();
    let (idle, trigger) = poller(&html).unwrap();
    assert_eq!(
        trigger, IDLE,
        "nothing can change by itself, so it waits for a Search"
    );
    assert_eq!(world.htmx_get(&idle).await.status, 204);

    let asked = world
        .htmx(&format!("/series/{office}/episode/{pilot}/search"), &[])
        .await;
    assert_eq!(asked.status, 200);
    let begun = world.htmx_get(&idle).await.text();
    let (url, trigger) = poller(&begun).unwrap();
    assert_eq!(trigger, MOVING);
    assert_eq!(world.htmx_get(&url).await.status, 204, "it waits still");

    let release = world.paused_job("Release").await;
    world.grab(office, pilot, &release);
    world.finish_search(world.search_id(office, None, Some(pilot)), 1, None);
    let over = world.htmx_get(&url).await;
    assert_eq!(
        notice(&over),
        serde_json::json!({"notice": {"kind": "ok", "text": "S01E01 Pilot: grabbed"}})
    );
    let html = over.text();
    assert_eq!(
        state_cell(&html, pilot),
        format!("Paused -> /queue#job-{release}")
    );
    assert!(
        !html.contains(&format!("id=\"episode-{diversity}\"")),
        "only the row that changed: {html}"
    );
    assert!(
        html.contains("id=\"wanted-total\" data-f=\"total\" hx-swap-oob=\"true\">3 wanted</p>")
    );
    assert!(html.contains(&format!(
        "id=\"wanted-{office}-count\" hx-swap-oob=\"true\">2</span>"
    )));

    let (url, _) = poller(&html).unwrap();
    assert_eq!(world.htmx_get(&url).await.status, 204);
    world.give_file(pilot, "720p");
    world.settle(&release);
    let html = world.htmx_get(&url).await.text();
    assert!(state_cell(&html, pilot).starts_with("Have"), "{html}");
    let (last, trigger) = poller(&html).unwrap();
    assert_eq!(trigger, IDLE, "nothing moves any more");
    assert_eq!(world.htmx_get(&last).await.status, 204);

    // The show of a row is removed on another page while one of its searches waits.
    world.htmx(&format!("/series/{uk}/search"), &[]).await;
    let html = world.htmx_get(&last).await.text();
    let (url, _) = poller(&html).unwrap();
    world.htmx(&format!("/series/{uk}/remove"), &[]).await;
    let gone = world.htmx_get(&url).await;
    assert!(
        gone.text().contains(&format!(
            "<div id=\"wanted-{uk}\" hx-swap-oob=\"delete\"></div>"
        )),
        "{}",
        gone.text()
    );
    assert_eq!(
        gone.header("hx-trigger"),
        None,
        "a search that is gone says nothing"
    );
}

#[tokio::test]
async fn upcoming_lists_the_monitored_episodes_that_air_in_the_next_fourteen_days_soonest_first() {
    let world = World::start("series-upcoming").await;
    let severance = world.add(4000, "any", "all").await;
    world.add(526, "any", "all").await;
    let html = world.get("/series/upcoming").await.text();
    assert_no_prose(&html, "upcoming");
    assert_eq!(
        between(&html, "<p class=\"count\" data-f=\"total\">", "</p>"),
        Some("2 in 14 days"),
        "the third airs in 17 days, and The Office's next in 20, which the count says"
    );
    let rows: Vec<(String, String)> = html
        .split("<tr class=\"episode-across\"")
        .skip(1)
        .map(|row| {
            (
                between(row, "<td class=\"col-number\">", "</td>")
                    .unwrap()
                    .to_owned(),
                between(row, "<td class=\"col-title\">", "</td>")
                    .unwrap()
                    .to_owned(),
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            ("S02E02".to_owned(), "Goodbye, Mrs. Selvig".to_owned()),
            ("S02E03".to_owned(), "Who Is Alive?".to_owned()),
        ]
    );
    assert!(html.contains("<time datetime=\""), "each has its air time");
    let who = world.episode(severance, 2, 3);
    assert!(
        html.contains(&format!("<a href=\"/series/{severance}#episode-{who}\">")),
        "an episode leads to its own row"
    );
    world
        .htmx(&format!("/series/{severance}/episode/{who}/unmonitor"), &[])
        .await;
    let html = world.get("/series/upcoming").await.text();
    assert_eq!(
        between(&html, "<p class=\"count\" data-f=\"total\">", "</p>"),
        Some("1 in 14 days"),
        "an unmonitored episode is not fetched when it airs"
    );
}

#[tokio::test]
async fn a_show_is_added_with_nothing_set_first_and_its_category_is_made_for_it() {
    let world = World::fresh("series-fresh").await;
    let page = world.get("/series").await;
    assert_eq!(page.status, 200);
    let html = page.text();
    assert!(html.contains("<h1>Series</h1>"));
    assert!(
        html.contains("<a class=\"btn btn--primary\" href=\"/series/add\">Add</a>"),
        "{html}"
    );
    assert!(html.contains("<p class=\"count\" data-f=\"total\">0 series</p>"));
    for absent in ["<table", "<form", "<details"] {
        assert!(!main(&html).contains(absent), "{absent}: {html}");
    }
    assert_no_prose(&html, "the shows of a fresh server");

    assert_eq!(
        world.get("/series/add").await.status,
        200,
        "no setting first"
    );
    let posted = world.form("/series/add/526", &[]).await;
    assert_eq!(posted.status, 303, "{}", posted.text());
    assert_eq!(world.count("series"), 1);
    let config = std::fs::read_to_string(&world.stack.serve.config).unwrap();
    assert!(
        config.contains("[[category]]\nname = \"series\"\ndir = \"series\"\nnewznab = []\n"),
        "made with no Newznab category, so no other grab lands in the library: {config}"
    );
}

/// The options of the category select of Settings, Series: value, and whether it is chosen.
fn category_options(html: &str) -> Vec<(String, bool)> {
    let select = between(html, "<select id=\"series-category\"", "</select>").unwrap();
    select
        .split("<option value=\"")
        .skip(1)
        .map(|option| {
            let value = option.split('"').next().unwrap().to_owned();
            (value, option.contains(" selected>"))
        })
        .collect()
}

#[tokio::test]
async fn the_series_tab_of_settings_is_a_select_of_the_categories_and_the_folder_of_the_chosen_one()
{
    let world = World::fresh("series-category-tab").await;
    let page = world.get("/settings/series").await;
    assert_eq!(page.status, 200);
    let html = page.text();
    assert!(html.contains("<h1>Settings</h1>"));
    assert!(
        html.contains("<a href=\"/settings/series\" aria-current=\"page\">Series</a>"),
        "{html}"
    );
    assert!(html.contains("<label for=\"series-category\">Category</label>"));
    assert_eq!(
        category_options(&html),
        [
            ("series".to_owned(), true),
            ("tv".to_owned(), false),
            ("movies".to_owned(), false),
            ("music".to_owned(), false),
        ],
        "the category the first add makes, then the file's"
    );
    assert!(
        html.contains("<form id=\"series-form\" method=\"post\" action=\"/settings/series/save\">"),
        "{html}"
    );
    assert!(
        html.contains(&format!(
            "<input type=\"hidden\" name=\"csrf\" value=\"{}\">",
            world.visit.token
        )),
        "the form that posts without a script carries the token"
    );
    assert!(html.contains(">Save</button>"));
    assert_eq!(
        world.get("/settings/series?then=add").await.text(),
        world.get("/settings/series").await.text()
    );
    assert_eq!(
        world.form("/series", &[("category", "tv")]).await.status,
        404
    );
}

#[tokio::test]
async fn saving_a_category_writes_the_file_and_it_is_chosen_after() {
    let world = World::fresh("series-set-category").await;
    let saved = world
        .form("/settings/series/save", &[("category", "tv")])
        .await;
    assert_eq!(saved.status, 303, "{}", saved.text());
    assert_eq!(saved.header("location"), Some("/settings/series?saved=1"));
    let config = std::fs::read_to_string(&world.stack.serve.config).unwrap();
    assert!(config.contains("category = \"tv\""), "{config}");
    let done = world.get("/settings/series?saved=1").await.text();
    assert!(done.contains("data-done>Saved.</p>"), "{done}");
    assert_eq!(
        category_options(&done),
        [
            ("tv".to_owned(), true),
            ("movies".to_owned(), false),
            ("music".to_owned(), false),
        ],
        "a category of the file is chosen, and no other is offered"
    );

    let unchanged = world
        .form("/settings/series/save", &[("category", "TV")])
        .await;
    assert_eq!(unchanged.status, 303);
    assert_eq!(
        std::fs::read_to_string(&world.stack.serve.config).unwrap(),
        config
    );
}

/// Without its category the library would have no folder, and the next episode nowhere to go.
#[tokio::test]
async fn the_category_of_the_library_cannot_be_deleted_while_a_show_is_watched() {
    let world = World::start("series-category-kept").await;
    let delete = "action=\"/settings/categories/0/delete\"";
    let page = world.get("/settings/categories").await.text();
    assert!(
        page.contains(delete),
        "nothing is in the library yet: {page}"
    );
    let id = world.add(526, "any", "none").await;
    let page = world.get("/settings/categories").await.text();
    assert!(!page.contains(delete), "{page}");
    let press = || world.form("/settings/categories/0/delete", &[("was", "series")]);
    let refused = press().await;
    assert_eq!(refused.status, 409, "a page from before the show was added");
    let config = || std::fs::read_to_string(&world.stack.serve.config).unwrap();
    assert!(config().contains("name = \"series\""));
    let removed = world.form(&format!("/series/{id}/remove"), &[]).await;
    assert_eq!(removed.status, 303);
    assert_eq!(press().await.status, 303);
    assert!(!config().contains("name = \"series\""));
}

#[tokio::test]
async fn a_name_that_is_no_category_is_refused_and_nothing_is_written() {
    let world = World::fresh("series-category-refused").await;
    let before = std::fs::read_to_string(&world.stack.serve.config).unwrap();
    for typed in ["", "nope", "*", HOSTILE] {
        let refused = world
            .form("/settings/series/save", &[("category", typed)])
            .await;
        assert_eq!(refused.status, 422, "{typed:?}");
        assert!(!refused.text().contains("<img src=x"), "{typed:?}");
    }
    assert_eq!(
        std::fs::read_to_string(&world.stack.serve.config).unwrap(),
        before,
        "nothing was written"
    );
}

/// What the box of the folder holds, and the path under it.
fn folder(html: &str) -> (String, Option<String>) {
    let part = between(html, "<div id=\"series-folder\"", "</form>").unwrap();
    let tag = between(part, "<input id=\"series-dir\"", ">").unwrap();
    let path = between(part, "<code>", "</code>").map(|path| path.replace("<wbr>", ""));
    (between(tag, "value=\"", "\"").unwrap().to_owned(), path)
}

/// The auditor asked where episodes are saved, and the page with that name on it did not say
/// (series-15). It is the folder of the category, checked and written as Settings, Categories does.
#[tokio::test]
async fn settings_series_says_where_episodes_are_saved_and_changes_it() {
    let world = World::fresh("series-folder").await;
    let save = |fields: Vec<(&'static str, String)>| {
        let world = &world;
        async move {
            let fields: Vec<(&str, &str)> = fields.iter().map(|(k, v)| (*k, v.as_str())).collect();
            world.form("/settings/series/save", &fields).await
        }
    };
    let config = || std::fs::read_to_string(&world.stack.serve.config).unwrap();
    let html = world.get("/settings/series").await.text();
    assert!(html.contains("<label for=\"series-dir\">Folder</label>"));
    let (own, path) = folder(&html);
    assert_eq!(own, "series", "the folder the first add makes");
    assert!(path.unwrap().ends_with("/series"), "and where that is");

    // Another category: its own folder, which no script needs to send again.
    let tv = world.get("/settings/series?category=tv").await.text();
    assert_eq!(folder(&tv).0, "tv");
    let saved = save(vec![
        ("category", "tv".into()),
        ("dir", "series".into()),
        ("was_dir", "series".into()),
    ])
    .await;
    assert_eq!(saved.status, 303, "{}", saved.text());
    assert_eq!(folder(&world.get("/settings/series").await.text()).0, "tv");

    // A folder that cannot be one is refused on its field, and neither value is written.
    let kept = config();
    for wrong in ["../out", "/no/such/disk/tv"] {
        let refused = save(vec![
            ("category", "movies".into()),
            ("dir", wrong.into()),
            ("was_dir", "movies".into()),
        ])
        .await;
        assert_eq!(refused.status, 422, "{wrong}");
        let html = refused.text();
        assert!(
            html.contains("class=\"field-error\" id=\"series-dir-note\""),
            "{html}"
        );
        assert_eq!(folder(&html).0, wrong, "what was typed stays");
        assert_eq!(config(), kept, "{wrong}");
    }

    let library = world.library().display().to_string();
    let saved = save(vec![
        ("category", "tv".into()),
        ("dir", library.clone()),
        ("was_dir", "tv".into()),
    ])
    .await;
    assert_eq!(saved.status, 303, "{}", saved.text());
    assert_eq!(
        folder(&world.get("/settings/series").await.text()),
        (library.clone(), None),
        "a full path says itself"
    );
    assert!(config().contains(&format!("dir = \"{library}\"")));
    let categories = world.get("/settings/categories").await.text();
    assert!(
        categories.contains(&format!("value=\"{library}\"")),
        "it is the category's own folder"
    );

    // The category no add has made yet gets its folder here too.
    let fresh = World::fresh("series-folder-fresh").await;
    let answer = fresh
        .form(
            "/settings/series/save",
            &[
                ("category", "series"),
                ("dir", "shows"),
                ("was_dir", "series"),
            ],
        )
        .await;
    assert_eq!(answer.status, 303, "{}", answer.text());
    let html = fresh.get("/settings/series").await.text();
    assert_eq!(folder(&html).0, "shows");
    fresh.add(526, "any", "none").await;
    assert_eq!(
        folder(&fresh.get("/settings/series").await.text()).0,
        "shows",
        "and the first add leaves it"
    );
}

#[tokio::test]
async fn the_search_finds_shows_and_each_row_is_a_form_that_adds_one() {
    let world = World::start("series-search").await;
    let blank = world.get("/series/add").await;
    assert_eq!(blank.status, 200);
    let html = blank.text();
    assert!(html.contains("<h1>Add series</h1>"));
    assert!(html.contains("<label for=\"series-q\">Show</label>"));
    let input = between(&html, "<input id=\"series-q\"", ">").unwrap();
    assert!(input.contains("type=\"search\"") && input.contains("name=\"q\""));
    assert!(input.contains("autofocus"), "the cursor is where to type");
    assert!(!html.contains("<table"), "nothing was asked");
    assert!(html.contains("<div id=\"add-results\">"));
    assert!(html.contains("Add - Series - fusenet</title>"));
    assert_no_prose(&html, "the search");
    assert!(
        world.tvmaze.requests().is_empty(),
        "a blank search asks nothing"
    );

    let found = world.get("/series/add?q=office").await.text();
    assert_no_prose(&found, "the results");
    let header = between(&found, "<thead>", "</thead>").unwrap();
    let columns: Vec<&str> = header
        .split("<th ")
        .skip(1)
        .map(|th| {
            let text = th.split_once('>').unwrap().1.split("</th>").next().unwrap();
            text.rsplit_once('>')
                .map_or(text, |(_, after)| after)
                .trim()
        })
        .collect();
    assert_eq!(
        columns,
        [
            "Title",
            "Year",
            "Network",
            "Status",
            "",
            "Resolution",
            "Monitor",
            ""
        ],
        "the TVmaze and Add columns say it with a link and a button, not a word"
    );
    assert!(
        header.contains(
            "<a href=\"https://www.tvmaze.com/\" rel=\"noreferrer noopener\" target=\"_blank\">TVmaze</a></th>"
        ),
        "the credit TVmaze's data asks for is the link in the header: {header}"
    );
    let hits: Vec<&str> = found.split("<tr class=\"hit\"").skip(1).collect();
    assert_eq!(hits.len(), 2, "{found}");
    assert!(hits[0].contains("id=\"hit-526\""));
    assert!(hits[0].contains("<td class=\"col-title\">The Office</td>"));
    assert!(hits[0].contains("<td class=\"col-year\">2005</td>"));
    assert!(hits[0].contains("<td class=\"col-network\">NBC</td>"));
    assert!(hits[0].contains("<td class=\"col-status\">Ended</td>"));
    assert!(hits[0].contains(
        "<a href=\"https://www.tvmaze.com/shows/526\" rel=\"noreferrer noopener\" target=\"_blank\">526</a>"
    ));
    assert!(hits[1].contains("The Office (UK)"));
    assert!(hits[1].contains("<td class=\"col-year\">2001</td>"));
    let choices = |hit: &str, name: &str| -> Vec<String> {
        let select = between(hit, &format!("<select name=\"{name}\""), "</select>").unwrap();
        select
            .split("<option value=\"")
            .skip(1)
            .map(|option| {
                let (value, rest) = option.split_once("\">").unwrap();
                format!("{value}={}", rest.split("</option>").next().unwrap())
            })
            .collect()
    };
    assert_eq!(
        choices(hits[0], "resolution"),
        [
            "any=Any",
            "efficient=Efficient",
            "balanced=Balanced",
            "high-quality=High quality",
            "uhd=4K",
            "maximum=Maximum",
            "2160p=2160p",
            "1080p=1080p",
            "720p=720p",
            "576p=576p",
            "480p=480p"
        ]
    );
    assert_eq!(
        choices(hits[0], "monitor"),
        ["all=All", "future=Future", "none=None"]
    );
    let form = between(hits[0], "<form id=\"add-526\"", "</form>").unwrap();
    assert!(form.contains("method=\"post\" action=\"/series/add/526\""));
    assert!(form.contains("hx-post=\"/series/add/526\""));
    assert!(form.contains(&format!("name=\"csrf\" value=\"{}\"", world.visit.token)));
    assert!(form.contains(">Add</button>"));
    assert!(
        hits[0].contains("form=\"add-526\""),
        "the selects belong to the row's form"
    );

    assert!(found.contains("<p class=\"count\" data-f=\"total\">2 shows</p>"));
    let none = world.get("/series/add?q=zzzzzz").await.text();
    assert!(
        none.contains("<p class=\"count\" data-f=\"total\">0 shows</p>"),
        "the reviewer found a bare table header: an empty result is its count: {none}"
    );
    assert!(!none.contains("<table"), "and nothing else");
    assert_no_prose(&none, "no results");
}

/// The reviewer searched for a show that was watched already and was offered its Add again.
#[tokio::test]
async fn a_hit_that_is_watched_already_links_to_its_show() {
    let world = World::start("series-search-added").await;
    let id = world.add(526, "any", "all").await;
    let found = world.get("/series/add?q=office").await.text();
    let watched = between(&found, "<tr class=\"hit\" id=\"hit-526\">", "</tr>").unwrap();
    assert!(
        watched.contains(&format!(
            "<td class=\"col-add\"><a class=\"btn\" href=\"/series/{id}\">Added</a></td>"
        )),
        "{watched}"
    );
    assert!(!watched.contains("<form"), "nothing to add");
    assert!(!watched.contains("<select"), "nor to choose");
    let other = between(&found, "<tr class=\"hit\" id=\"hit-527\">", "</tr>").unwrap();
    assert!(other.contains("<form id=\"add-527\""));
    assert_no_prose(&found, "a watched hit");
}

#[tokio::test]
async fn a_search_that_tvmaze_cannot_answer_says_so_in_the_pages_words_for_a_failed_call() {
    let world = World::start("series-search-down").await;
    world.tvmaze.set_faults(HttpFaults {
        error: true,
        ..HttpFaults::default()
    });
    let page = world.get("/series/add?q=office").await;
    assert_eq!(page.status, 200);
    let html = page.text();
    let alert = between(
        &html,
        "<div class=\"alert\" role=\"alert\" data-f=\"problem\">",
        "</div>",
    )
    .unwrap();
    assert!(
        alert.contains("TVmaze") && alert.contains("500"),
        "the words an indexer's failure has: {alert}"
    );
    assert!(!html.contains("<table"));

    world.tvmaze.set_faults(HttpFaults::default());
    let hostile = world
        .get(&format!(
            "/series/add?q={}",
            HOSTILE
                .replace('<', "%3C")
                .replace('>', "%3E")
                .replace(' ', "+")
        ))
        .await
        .text();
    assert!(!hostile.contains("<img src=x"), "a search is text");
    assert!(
        hostile.contains(&format!("value=\"{HOSTILE_ESCAPED}\"")),
        "what was typed comes back as it was"
    );
    assert!(
        hostile.contains(&format!("<td class=\"col-title\">{HOSTILE_ESCAPED}</td>")),
        "a show's name is text: {hostile}"
    );
    assert!(
        hostile.contains("&#60;b&#62;Net&#60;/b&#62;"),
        "and so is its network"
    );
}

#[tokio::test]
async fn adding_from_a_row_goes_to_the_show_whichever_way_the_form_is_sent() {
    let world = World::start("series-add").await;
    let answer = world
        .htmx(
            "/series/add/526",
            &[("resolution", "1080p"), ("monitor", "future")],
        )
        .await;
    assert_eq!(answer.status, 200, "{}", answer.text());
    assert_eq!(answer.header("hx-redirect"), Some("/series/1"));
    assert_eq!(answer.text(), "");
    assert!(
        world
            .tvmaze
            .requests()
            .iter()
            .any(|request| request.starts_with("/shows/526")),
        "{:?}",
        world.tvmaze.requests()
    );

    let list = world.get("/series").await.text();
    assert!(list.contains("<p class=\"count\" data-f=\"total\">1 series</p>"));
    assert!(list.contains("<a href=\"/series/1\">The Office (2005)</a>"));
    let show = world.get("/series/1").await.text();
    assert_eq!(resolution(&show), "1080p");

    let plain = world
        .form(
            "/series/add/527",
            &[("resolution", "any"), ("monitor", "none")],
        )
        .await;
    assert_eq!(plain.status, 303);
    assert_eq!(plain.header("location"), Some("/series/2"));
    let defaults = world.get("/series/2").await.text();
    assert_eq!(resolution(&defaults), "any");

    let again = world.htmx("/series/add/526", &[]).await;
    assert_eq!(again.status, 200);
    assert_eq!(
        again.header("hx-redirect"),
        Some("/series/1"),
        "a watched show is the show"
    );
    let again = world.form("/series/add/527", &[]).await;
    assert_eq!(again.status, 303);
    assert_eq!(again.header("location"), Some("/series/2"));
    assert_eq!(world.count("series"), 2);
}

#[tokio::test]
async fn an_add_that_is_wrong_or_that_tvmaze_cannot_answer_adds_nothing_and_says_so() {
    let world = World::start("series-add-refused").await;
    for fields in [
        [("resolution", "4k"), ("monitor", "all")],
        [("resolution", "unknown"), ("monitor", "all")],
        [("resolution", "any"), ("monitor", "everything")],
    ] {
        let answer = world.htmx("/series/add/526", &fields).await;
        assert_eq!(answer.status, 400, "{fields:?}");
        assert_eq!(answer.text(), "the form is not valid");
    }
    let unknown = world.htmx("/series/add/4242", &[]).await;
    assert_eq!(unknown.status, 404, "{}", unknown.text());
    assert!(unknown.text().contains("TVmaze"), "{}", unknown.text());
    world.tvmaze.set_faults(HttpFaults {
        too_many: 1,
        ..HttpFaults::default()
    });
    let busy = world.htmx("/series/add/526", &[]).await;
    assert_eq!(busy.status, 502);
    assert!(
        busy.text().contains("TVmaze") && busy.text().contains("429"),
        "{}",
        busy.text()
    );
    world.tvmaze.set_faults(HttpFaults {
        error: true,
        ..HttpFaults::default()
    });
    let down = world.htmx("/series/add/526", &[]).await;
    assert_eq!(down.status, 502);
    assert!(down.text().contains("500"), "{}", down.text());
    assert_eq!(world.count("series"), 0);
    for path in ["/series/add/0", "/series/add/x", "/series/add"] {
        assert_eq!(world.htmx(path, &[]).await.status, 404, "{path}");
    }
}

#[tokio::test]
async fn a_show_page_has_a_table_for_each_season_and_the_state_of_each_episode() {
    let world = World::start("series-detail").await;
    let id = world.add(526, "any", "all").await;
    let page = world.get(&format!("/series/{id}")).await;
    assert_eq!(page.status, 200);
    let html = page.text();
    assert_no_prose(&html, "a show");
    assert!(html.contains("<h1>The Office (2005)</h1>"));
    assert!(html.contains("The Office (2005) - Series - fusenet</title>"));
    for fact in [
        "<dt>Network</dt><dd>NBC</dd>",
        "<dt>Status</dt><dd>Ended</dd>",
        "<dt>TVmaze</dt><dd><a href=\"https://www.tvmaze.com/shows/526\" rel=\"noreferrer noopener\" target=\"_blank\">526</a></dd>",
    ] {
        assert!(html.contains(fact), "{fact}: {html}");
    }
    assert_eq!(resolution(&html), "any");
    assert_eq!(show_count(&html), "0/3");
    assert!(html.contains("<details class=\"season\" id=\"season-1\" open>"));
    assert!(html.contains("<details class=\"season\" id=\"season-2\" open>"));
    assert!(html.contains("<h2>Season 1</h2>"));
    assert!(!html.contains("Season 0") && !html.contains("Specials"));
    assert_eq!(season_count(&html, 1), "0/2");
    assert_eq!(season_count(&html, 2), "0/1");
    assert_eq!(
        titles(&html),
        ["Pilot", "Diversity Day", "The Dundies", "Sexual Harassment"]
    );
    assert_eq!(states(&html), ["Wanted", "Wanted", "Wanted", "Unaired"]);
    let all = by_episode(&html);
    assert_eq!(
        all.iter()
            .map(|row| row.number.as_str())
            .collect::<Vec<_>>(),
        ["1", "2", "1", "2"]
    );
    assert!(all.iter().all(|row| row.monitored), "{all:?}");
    assert!(all.iter().all(|row| !row.polls), "nothing is grabbed");
    assert!(
        all.iter().all(|row| row.aired.ends_with('Z')),
        "each air date is a <time> the script writes in the visitor's own time: {all:?}"
    );
    assert!(html.contains("data-ts=\""));
    let headers = between(&html, "<thead>", "</thead>").unwrap();
    for word in ["#", "Title", "Air date", "State"] {
        assert!(headers.contains(&format!(">{word}</th>")), "{word}");
    }
    assert!(headers.contains("<span class=\"sr-only\">Monitored</span></th>"));

    assert!(pressed(&html, "monitor-show"));
    assert!(pressed(&html, "monitor-season-1"));
    for button in [
        "aria-disabled=\"true\" aria-busy=\"true\" aria-label=\"Search The Office\">Searching…</button>".to_owned(),
        format!(
            "hx-post=\"/series/{id}/unmonitor\" hx-target=\"#seasons\" hx-swap=\"outerHTML\"><span class=\"toggle-word\">Monitored</span></button>"
        ),
        format!(
            "hx-post=\"/series/{id}/remove\" hx-swap=\"none\" hx-confirm=\"Remove The Office? Its files stay.\">Remove</button>"
        ),
        format!(
            "hx-post=\"/series/{id}/season/1/search\" hx-target=\"this\" hx-swap=\"outerHTML\" aria-label=\"Search Season 1\">Search</button>"
        ),
        format!(
            "hx-post=\"/series/{id}/season/1/unmonitor\" hx-target=\"#season-1-rows\" hx-swap=\"outerHTML\"><span class=\"toggle-word\">Monitored"
        ),
    ] {
        assert!(html.contains(&button), "{button}\n{html}");
    }
    let first = all[0].id;
    for button in [
        format!(
            "hx-post=\"/series/{id}/episode/{first}/search\" hx-target=\"this\" hx-swap=\"outerHTML\" aria-label=\"Search S01E01 Pilot\">Search</button>"
        ),
        format!(
            "hx-post=\"/series/{id}/episode/{first}/unmonitor\"><span class=\"sr-only\">Monitored S01E01 Pilot</span></button>"
        ),
    ] {
        assert!(html.contains(&button), "{button}\n{html}");
    }
    let unaired = all[3].id;
    let row = between(&html, &format!("id=\"episode-{unaired}\""), "</tr>").unwrap();
    assert!(
        !row.contains("/search\""),
        "an episode that has not aired cannot be searched for: {row}"
    );
    assert!(
        html.contains(
            "<tbody id=\"season-1-rows\" hx-target=\"closest tr\" hx-swap=\"outerHTML\">"
        ),
        "a row's buttons swap the row"
    );

    let unmonitored = world.add(527, "any", "none").await;
    let page = world.get(&format!("/series/{unmonitored}")).await.text();
    assert_eq!(states(&page), ["Unmonitored"]);
    assert!(
        pressed(&page, "monitor-show"),
        "a show added to monitor no episode is watched"
    );
    assert!(!pressed(&page, "monitor-season-1"));
}

/// While a show is not watched, a tick of a season or an episode says what is wanted once it is.
#[tokio::test]
async fn the_ticks_of_a_show_that_is_not_watched_are_marked_and_come_back_with_it() {
    let world = World::start("series-off").await;
    let id = world.add(526, "any", "all").await;
    let seasons =
        |html: &str| between(html, "<div id=\"seasons\" class=\"", "\"").map(str::to_owned);
    let off = world.htmx(&format!("/series/{id}/unmonitor"), &[]).await;
    assert_eq!(
        seasons(&off.text()).as_deref(),
        Some("seasons seasons--off")
    );
    let on = world.htmx(&format!("/series/{id}/monitor"), &[]).await;
    assert_eq!(seasons(&on.text()).as_deref(), Some("seasons"));
}

/// The section of the season `name` (`Season 4`, `Specials`): its heading to its table's end.
fn section<'a>(html: &'a str, name: &str) -> &'a str {
    let heading = format!("<h2>{name}</h2>");
    let at = html
        .find(&heading)
        .unwrap_or_else(|| panic!("no {name}: {html}"));
    let end = html[at..].find("</table>").unwrap();
    &html[at..at + end]
}

#[tokio::test]
async fn a_special_with_no_number_is_listed_under_the_specials_and_has_no_button() {
    let world = World::start("series-special").await;
    let id = world.add(335, "any", "all").await;
    let html = world.get(&format!("/series/{id}")).await.text();
    assert_no_prose(&html, "a show with a special");
    let specials = rows(section(&html, "Specials"));
    assert_eq!(specials.len(), 1, "{html}");
    let special = &specials[0];
    assert_eq!(
        (special.title.as_str(), special.number.as_str()),
        ("The Abominable Bride", ""),
        "it has no number to show"
    );
    assert_eq!(
        special.state, "",
        "nobody can monitor it, so it does not say that nobody does"
    );
    let markup = between(&html, &format!("id=\"episode-{}\"", special.id), "</tr>").unwrap();
    assert!(
        !markup.contains("<button"),
        "it cannot be monitored, nor the watcher asked for it: {markup}"
    );
    assert!(
        markup.contains("href=\"/search?q=Sherlock+The+Abominable+Bride\">Search<"),
        "it is searched for by its name: {markup}"
    );
    assert!(
        !section(&html, "Specials").contains(">0/0<"),
        "a count of nothing says nothing"
    );
    assert_eq!(titles(section(&html, "Season 4")), ["The Six Thatchers"]);
    assert_eq!(
        world.count_where("episode", "title", "The Abominable Bride"),
        1,
        "it is stored"
    );
    assert_eq!(show_count(&html), "0/1");
}

/// The reviewer's long show listed its specials and Season 1 first, and the season airing now 32
/// screens down.
#[tokio::test]
async fn the_newest_season_is_first_the_specials_last_and_a_season_with_nothing_to_do_is_folded() {
    let world = World::start("series-season-order").await;
    let id = world.add(526, "any", "all").await;
    let html = world.get(&format!("/series/{id}")).await.text();
    assert_eq!(
        seasons(&html),
        [("Season 2".to_owned(), true), ("Season 1".to_owned(), true)]
    );
    assert_eq!(
        rows(&html)
            .iter()
            .map(|row| row.title.as_str())
            .collect::<Vec<_>>(),
        ["The Dundies", "Sexual Harassment", "Pilot", "Diversity Day"],
        "a season's episodes are in their order"
    );
    for (season, number) in [(1, 1), (1, 2)] {
        world.give_file(world.episode(id, season, number), "1080p WEB-DL");
    }
    let html = world.get(&format!("/series/{id}")).await.text();
    assert_eq!(
        seasons(&html),
        [
            ("Season 2".to_owned(), true),
            ("Season 1".to_owned(), false)
        ],
        "every episode of season 1 is had"
    );
    assert!(
        html.contains("<summary class=\"season-head\" id=\"season-1-head\">"),
        "a season's heading is what folds and unfolds it: {html}"
    );

    let sherlock = world.add(335, "any", "future").await;
    let html = world.get(&format!("/series/{sherlock}")).await.text();
    assert_eq!(
        seasons(&html),
        [
            ("Season 4".to_owned(), false),
            ("Specials".to_owned(), false)
        ],
        "added for its future: nothing aired is wanted, and nothing is to come"
    );
    world
        .htmx(
            &format!(
                "/series/{sherlock}/episode/{}/monitor",
                world.episode(sherlock, 4, 1)
            ),
            &[],
        )
        .await;
    let html = world.get(&format!("/series/{sherlock}")).await.text();
    assert_eq!(
        seasons(&html),
        [
            ("Season 4".to_owned(), true),
            ("Specials".to_owned(), false)
        ],
        "an episode wanted opens its season"
    );
}

/// A show of decades has thousands of rows, and a phone takes seconds to draw them all.
#[tokio::test]
async fn a_long_show_sends_the_rows_of_its_newest_seasons_and_each_other_ones_once_it_is_opened() {
    let world = World::start("series-long").await;
    let id = world.add(4100, "any", "all").await;
    let page = world.get(&format!("/series/{id}")).await.text();
    let sent: Vec<bool> = (1..=12).rev().map(|season| season > 4).collect();
    assert_eq!(
        seasons(&page)
            .into_iter()
            .map(|(_, open)| open)
            .collect::<Vec<_>>(),
        sent,
        "every season wants something, and 200 rows are sent"
    );
    let listed: Vec<String> = rows(&page).into_iter().map(|row| row.title).collect();
    assert_eq!(listed.len(), 200);
    assert!(
        listed.iter().all(|title| !title.starts_with("Day 4-")),
        "{listed:?}"
    );
    assert_eq!(season_count(&page, 4), "0/25");

    let (first, second) = (world.episode(id, 4, 1), world.episode(id, 4, 2));
    let later = between(&page, "<tbody id=\"season-4-rows\"", ">").unwrap();
    let ids = between(later, "data-episodes=\"", "\"").unwrap();
    assert!(
        ids.starts_with(&format!("{first} {second} ")),
        "a link finds its season: {ids}"
    );
    let (poll, _) = poller(&page).unwrap();
    let opened = world
        .get(&format!("{poll}&asked=&open=4&later=3"))
        .await
        .text();
    assert_eq!(rows(&opened).len(), 25, "the page's poller asks for them");
    assert!(
        opened.contains("<tbody id=\"season-4-rows\" hx-swap-oob=\"true\""),
        "{opened}"
    );
    assert!(poller(&opened).is_some(), "and is told what it has now");

    // What became of the season in another tab comes with its rows, and nothing twice.
    let landed = world.episode(id, 4, 9);
    world.give_file(landed, "1080p WEB-DL");
    world
        .htmx(&format!("/series/{id}/season/4/unmonitor"), &[])
        .await;
    let opened = world
        .get(&format!("{poll}&asked=&open=4&later=3"))
        .await
        .text();
    assert_eq!(sent_season_count(&opened, 4).as_deref(), Some("1/25"));
    assert!(!pressed(&opened, "monitor-season-4"));
    let mut ids: Vec<&str> = (opened.split(" id=\"").skip(1))
        .map(|rest| rest.split('"').next().unwrap())
        .collect();
    let sent = ids.len();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), sent, "{opened}");
    world
        .db()
        .execute("UPDATE episode SET file = NULL, monitored = 1", [])
        .unwrap();

    // With no script the season is a link, which opens it.
    let link = format!("/series/{id}?season=4#season-4");
    let without_script = between(&page, "id=\"season-4-head\"", "<table").unwrap();
    assert!(
        without_script.contains(&format!(
            "<noscript><a href=\"{link}\">Season 4</a></noscript>"
        )),
        "{without_script}"
    );
    let page_of_it = world.get(&format!("/series/{id}?season=4")).await.text();
    assert!(seasons(&page_of_it).contains(&("Season 4".to_owned(), true)));
    assert_eq!(rows(&page_of_it).len(), 225);

    // The poller says what became of an episode whose row the page does not have by the counts alone.
    let release = world.paused_job("Release").await;
    world.grab(id, first, &release);
    world.give_file(first, "1080p WEB-DL");
    world.settle(&release);
    let without = world
        .get(&format!("{poll}&asked=&later=4&later=3"))
        .await
        .text();
    assert_eq!(sent_season_count(&without, 4).as_deref(), Some("1/25"));
    assert!(rows(&without).is_empty(), "{without}");
    let with = world.get(&format!("{poll}&asked=&later=3")).await.text();
    assert_eq!(rows(&with).len(), 1);

    let office = world.add(526, "any", "all").await;
    let page = world.get(&format!("/series/{office}")).await.text();
    assert!(
        !page.contains("data-episodes=\""),
        "a show of a few seasons is sent whole"
    );
}

/// The page's one poller: where it asks, and when. `None` when the page asks for nothing.
pub(crate) fn poller(html: &str) -> Option<(String, String)> {
    let tag = between(html, "<div id=\"series-poll\"", ">")?;
    let url = between(tag, "hx-get=\"", "\"")?.replace("&#38;", "&");
    let tick = between(html, "<div id=\"series-tick\"", ">")?;
    let when = between(tick, "hx-trigger=\"", "\"")
        .unwrap_or(IDLE)
        .to_owned();
    assert_eq!(between(tag, "hx-trigger=\"", "\""), Some(IDLE));
    if when == MOVING {
        assert!(tick.contains(&format!("hx-get=\"{}\"", between(tag, "hx-get=\"", "\"")?)));
    }
    Some((url, when))
}

/// How a poller asks while something of the page can change by itself, and while nothing can.
const MOVING: &str = "every 2s";
const IDLE: &str = "series-asked from:body";

/// The auditor added a show, and its page said "Wanted" while six episodes were downloaded and
/// filed. The page has one poller, which names what it shows that can change, and its answer is
/// nothing until something did.
#[tokio::test]
async fn an_episode_says_the_word_of_its_job_and_one_poller_follows_it_until_it_is_here() {
    let world = World::with_news("series-states").await;
    let id = world.add(526, "any", "none").await;
    for season in [1, 2] {
        world
            .htmx(&format!("/series/{id}/season/{season}/monitor"), &[])
            .await;
    }
    let done = world.unimportable_job("Finished.Job").await;
    let running = world.paused_job("Waiting.Job").await;
    let (pilot, diversity, dundies) = (
        world.episode(id, 1, 1),
        world.episode(id, 1, 2),
        world.episode(id, 2, 1),
    );
    world.give_file(pilot, "1080p WEB-DL");
    world.grab(id, diversity, &running);
    world.grab(id, dundies, &done);

    let html = world.get(&format!("/series/{id}")).await.text();
    assert_eq!(
        states(&html),
        ["Have", "Paused", "Completed", "Unaired"],
        "the Queue's word for a job, and History's for one that is over and not filed yet"
    );
    let all = by_episode(&html);
    assert_eq!(all[0].quality, "1080p WEB-DL");
    assert!(all.iter().all(|row| !row.polls), "no row asks for itself");
    assert_eq!(all[1].link, format!("/queue#job-{running}"));
    assert_eq!(
        all[2].link,
        format!("/history?job={done}#job-{done}"),
        "a job that finished is in history"
    );
    let row = between(&html, &format!("id=\"episode-{diversity}\""), "</tr>").unwrap();
    assert!(
        !row.contains("/search\""),
        "what is coming is not searched for"
    );
    let (url, when) = poller(&html).expect("the page asks while a job fetches an episode");
    assert_eq!(when, MOVING);
    assert!(
        url.starts_with(&format!("/series/{id}/live?since=")),
        "{url}"
    );
    assert_eq!(season_count(&html, 1), "1/2");
    assert_eq!(show_count(&html), "1/3");

    let quiet = world.htmx_get(&url).await;
    assert_eq!(
        (quiet.status, quiet.text().as_str()),
        (204, ""),
        "nothing changed, so nothing is sent"
    );

    // The job goes on: the row says so, and nothing else is drawn.
    world.stack.call("mode=pause").await;
    world
        .stack
        .call(&format!("mode=queue&name=resume&value={running}"))
        .await;
    let answer = world.htmx_get(&url).await.text();
    assert_eq!(
        rows(&answer).iter().map(|row| row.id).collect::<Vec<_>>(),
        [diversity]
    );
    assert_eq!(
        state_cell(&answer, diversity),
        format!("Queued -> /queue#job-{running} | queue paused"),
        "why it stands still"
    );
    let (url, _) = poller(&answer).unwrap();

    world.give_file(diversity, "720p");
    world.settle(&running);
    let poll = world.htmx_get(&url).await;
    assert_eq!(poll.status, 200);
    let changed = poll.text();
    let rows_sent = rows(&changed);
    assert_eq!(
        rows_sent
            .iter()
            .map(|row| (row.id, row.state.as_str(), row.quality.as_str()))
            .collect::<Vec<_>>(),
        [(diversity, "Have", "720p")],
        "only the row that changed: {changed}"
    );
    assert!(changed.contains(&format!(
        "<tr class=\"episode\" id=\"episode-{diversity}\" hx-swap-oob=\"true\">"
    )));
    assert_eq!(
        sent_season_count(&changed, 1).as_deref(),
        Some("2/2"),
        "the season's count follows its rows: {changed}"
    );
    assert_eq!(sent_season_count(&changed, 2), None);
    assert_eq!(sent_count(&changed).as_deref(), Some("2/3"));
    assert!(
        !changed.contains("id=\"season-1-head\"") && !changed.contains("id=\"show-facts\""),
        "no button of a heading is drawn again for it: {changed}"
    );
    let (url, _) = poller(&changed).expect("a job is not filed yet");

    world.give_file(dundies, "720p");
    world.settle(&done);
    let last = world.htmx_get(&url).await.text();
    assert_eq!(
        rows(&last)
            .iter()
            .find(|row| row.id == dundies)
            .unwrap()
            .state,
        "Have"
    );
    assert_eq!(
        poller(&last).unwrap().1,
        IDLE,
        "nothing is fetched, so the page stops asking"
    );
    let html = world.get(&format!("/series/{id}")).await.text();
    assert_eq!(poller(&html).unwrap().1, IDLE);
}

/// The count of the season as the poller sends it out of band.
fn sent_season_count(answer: &str, season: u16) -> Option<String> {
    between(
        answer,
        &format!("id=\"season-{season}-count\" hx-swap-oob=\"true\">"),
        "</span>",
    )
    .map(number)
}

#[tokio::test]
async fn the_poller_answers_a_row_that_is_gone_and_a_show_that_is_gone() {
    let world = World::start("series-poll-gone").await;
    let id = world.add(526, "any", "all").await;
    let pilot = world.episode(id, 1, 1);
    let other = world.add(527, "any", "none").await;
    let theirs = world.episode(other, 1, 1);
    let answer = world
        .htmx_get(&format!(
            "/series/{id}/live?rows={pilot}.00000000,{theirs}.00000000,999.00000000"
        ))
        .await
        .text();
    assert_eq!(
        rows(&answer).iter().map(|row| row.id).collect::<Vec<_>>(),
        [pilot],
        "the row the page has as fetched is wanted, which it says now"
    );
    for gone in [theirs, 999] {
        assert!(
            answer.contains(&format!(
                "<tr id=\"episode-{gone}\" hx-swap-oob=\"delete\"></tr>"
            )),
            "a row that is not this show's is taken away: {answer}"
        );
    }
    world.htmx(&format!("/series/{id}/remove"), &[]).await;
    let gone = world.htmx_get(&format!("/series/{id}/live?since=1")).await;
    assert_eq!(gone.status, 200);
    assert_eq!(
        gone.text(),
        "<div id=\"series-poll\" hx-swap-oob=\"true\" hidden>\
         <input type=\"hidden\" id=\"series-asked\" name=\"asked\" value=\"\"></div>\
         <div id=\"series-tick\" hx-swap-oob=\"true\" hidden></div>",
        "the page stops asking"
    );
    for path in [
        format!("/series/{other}/live?rows=x&searches=x&since=x"),
        format!("/series/{other}/live"),
        "/series/wanted/live".to_owned(),
        "/series/wanted/live?showx=1&show9=x&coming=y".to_owned(),
    ] {
        let answer = world.htmx_get(&path).await;
        assert_eq!(answer.status, 204, "{path}: nothing to answer");
    }
}

/// The state cell of the row `episode`: its words, each link as `text -> href`.
pub(crate) fn state_cell(html: &str, episode: i64) -> String {
    let row = between(html, &format!("id=\"episode-{episode}\""), "</tr>").unwrap();
    let cell = between(row, "<td class=\"col-state\">", "</td>").unwrap();
    let mut said = Vec::new();
    for part in cell.split('<').filter(|part| !part.starts_with('/')) {
        let (tag, text) = part.split_once('>').unwrap_or((part, ""));
        if text.is_empty() {
            continue;
        }
        match between(tag, "href=\"", "\"") {
            Some(href) => said.push(format!("{text} -> {href}")),
            None => said.push(text.to_owned()),
        }
    }
    said.join(" | ")
}

/// The reviewer's grab failed (a pack with no video for one episode) and the episode went back to
/// Wanted saying nothing of it. A Have row said nothing of where its file came from either.
#[tokio::test]
async fn a_row_says_how_its_last_grab_ended_and_where_its_file_is() {
    let world = World::with_news("series-outcomes").await;
    let id = world.add(526, "any", "all").await;
    let (pilot, diversity, dundies) = (
        world.episode(id, 1, 1),
        world.episode(id, 1, 2),
        world.episode(id, 2, 1),
    );
    let imported = world.finished_job("Imported.Job").await;
    let failed = world.finished_job("Failed.Job").await;
    world.give_file(pilot, "1080p WEB-DL");
    world.settled_grab(id, pilot, &imported, "imported");
    world.settled_grab(id, diversity, &failed, "no video for S01E02");
    world.settled_grab(id, dundies, "SABnzbd_nzo_deadbeef", "failed: incomplete");

    let html = world.get(&format!("/series/{id}")).await.text();
    assert_no_prose(&html, "a show with outcomes");
    assert_eq!(
        state_cell(&html, pilot),
        format!("Have -> /history?job={imported}#job-{imported} | 1080p |  WEB-DL")
    );
    let row = between(&html, &format!("id=\"episode-{pilot}\""), "</tr>").unwrap();
    assert!(
        row.contains("<dt>File</dt><dd>Season 01/<wbr>a.mkv</dd>") && row.contains("<details"),
        "the file's path below the library is in the row's Details: {row}"
    );
    assert!(
        !row.contains(">Search</button>"),
        "an episode that is here is not searched for: {row}"
    );
    assert_eq!(
        state_cell(&html, diversity),
        format!("Wanted | no video for S01E02 -> /history?job={failed}#job-{failed}")
    );
    assert_eq!(
        state_cell(&html, dundies),
        "Wanted | Missing articles",
        "History's words for the failure, and a job that is gone has no row to link to"
    );
}

#[tokio::test]
async fn a_grab_of_a_job_in_the_queue_is_grabbed_after_a_step_of_the_watcher() {
    let world = World::start("series-watcher-step").await;
    let id = world.add(526, "any", "all").await;
    let (diversity, dundies) = (world.episode(id, 1, 2), world.episode(id, 2, 1));
    let waiting = world.paused_job("Waiting.Job").await;
    world.grab(id, diversity, &waiting);
    world.grab_of_a_job_that_is_gone(id, dundies, "SABnzbd_nzo_deadbeef", "Gone");

    world.add(527, "any", "all").await;
    support::eventually("the watcher settles the grab of a job that is gone", || {
        world.is_settled("SABnzbd_nzo_deadbeef")
    })
    .await;

    assert_eq!(
        world.block_reason(id, "Gone").as_deref(),
        Some("removed"),
        "the step ran: the release of a job that is gone is blocked"
    );
    assert!(!world.is_settled(&waiting), "the job is in the queue");
    assert_eq!(world.block_reason(id, "Release"), None);
    let html = world.get(&format!("/series/{id}")).await.text();
    assert_eq!(states(&html), ["Wanted", "Paused", "Wanted", "Unaired"]);
    assert_eq!(by_episode(&html)[1].link, format!("/queue#job-{waiting}"));
}

/// The category cells of the row of `job`: the row's own, and in History the one in its Details.
fn categories_of(html: &str, job: &str) -> Vec<String> {
    let row = html.split(&format!("id=\"job-{job}\"")).nth(1).unwrap();
    let row = row.split("</li>").next().unwrap();
    row.split("data-f=\"category\"")
        .skip(1)
        .map(|cell| cell.split_once("</").unwrap().0.to_owned())
        .collect()
}

/// series-15: the job of a show led nowhere, and the show had to be found by hand.
#[tokio::test(flavor = "multi_thread")]
async fn the_category_of_a_shows_job_links_to_its_episode_in_the_queue_its_stream_and_history() {
    let world = World::with_releases("series-job-to-show").await;
    let _ = world.stack.call("mode=pause").await;
    let other = world
        .stack
        .add_nzb("By.Hand", &nzb("by-hand", None), "")
        .await;
    let _ = world
        .stack
        .call(&format!("mode=change_cat&value={other}&value2=series"))
        .await;
    let mut stream = Sse::open(&world.stack.serve, &world.visit.get("/native/v1/events")).await;
    assert_eq!(stream.status, 200);

    let office = world.add(526, "any", "all").await;
    let pilot = world.episode(office, 1, 1);
    let link = |id: i64, episode: i64, title: &str| {
        format!(" href=\"/series/{id}#episode-{episode}\" title=\"{title}\">series")
    };
    let to_pilot = link(office, pilot, "The Office");
    let job = loop {
        let event = stream
            .event_named("queue", Duration::from_secs(60))
            .await
            .expect("the row of the grab");
        if let Some(row) = event
            .data
            .split("<li ")
            .find(|row| row.contains("The.Office"))
        {
            let id = between(row, "id=\"job-", "\"").unwrap();
            assert_eq!(categories_of(&event.data, id), [to_pilot.as_str()]);
            break id.to_owned();
        }
    };
    drop(stream);
    let queue = world.get("/queue").await.text();
    assert_eq!(categories_of(&queue, &job), [to_pilot.as_str()]);
    assert_eq!(
        categories_of(&queue, &other),
        [">series"],
        "a job of the category that no show grabbed is not a show's"
    );

    // A show that is not watched any more has no page to go to.
    let severance = world.add(4000, "any", "all").await;
    let hello = world.episode(severance, 2, 1);
    let to_hello = link(severance, hello, "Severance");
    support::eventually("the watcher grabs an episode of Severance", || {
        world.count_where("series_grab", "series", &severance.to_string()) == 1
    })
    .await;
    assert!(world.get("/queue").await.text().contains(&to_hello));
    let removed = world
        .htmx(&format!("/series/{severance}/remove"), &[])
        .await;
    assert_eq!(removed.status, 200, "{}", removed.text());
    let queue = world.get("/queue").await.text();
    assert!(queue.contains("Severance.S02E01") && !queue.contains(&to_hello));
    assert_eq!(categories_of(&queue, &job), [to_pilot.as_str()]);

    let _ = world.stack.call("mode=resume").await;
    world.stack.completed(&job).await;
    let history = world.get("/history").await.text();
    assert_eq!(
        categories_of(&history, &job),
        [to_pilot.as_str(), to_pilot.as_str()]
    );
}

#[tokio::test]
async fn a_show_that_is_not_watched_is_not_found_and_a_row_is_no_page() {
    let world = World::start("series-missing").await;
    let id = world.add(526, "any", "all").await;
    for path in ["/series/999", "/series/0", "/series/x", "/series/1/nothing"] {
        let page = world.get(path).await;
        assert_eq!(page.status, 404, "{path}");
        assert!(
            page.text().contains("<nav"),
            "{path}: the frame of the site"
        );
    }
    let row = world.episode(id, 1, 1);
    let other = world.add(527, "any", "all").await;
    for path in [
        format!("/series/{id}/episode/{row}"),
        format!("/series/999/episode/{row}"),
        format!("/series/{other}/episode/{row}"),
    ] {
        assert_eq!(world.htmx_get(&path).await.status, 404, "{path}");
        assert_eq!(world.get(&path).await.status, 404, "{path}");
    }
}

#[tokio::test]
async fn monitoring_an_episode_a_season_or_the_show_answers_with_what_changed() {
    let world = World::start("series-monitor").await;
    let id = world.add(526, "any", "all").await;
    let other = world.add(527, "any", "all").await;
    let pilot = world.episode(id, 1, 1);

    let off = world
        .htmx(&format!("/series/{id}/episode/{pilot}/unmonitor"), &[])
        .await;
    assert_eq!(off.status, 200);
    let html = off.text();
    let row = &rows(&html)[0];
    assert_eq!(
        (row.id, row.state.as_str(), row.monitored),
        (pilot, "Unmonitored", false)
    );
    assert!(
        html.contains(&format!("hx-post=\"/series/{id}/episode/{pilot}/monitor\"")),
        "the toggle posts the opposite now: {html}"
    );
    assert!(html.contains("id=\"season-1-head\" hx-swap-oob=\"true\""));
    assert!(
        !pressed(&html, "monitor-season-1"),
        "not every episode is monitored"
    );
    assert_eq!(season_count(&html, 1), "0/2");
    let page = world.get(&format!("/series/{id}")).await.text();
    assert_eq!(
        states(&page),
        ["Unmonitored", "Wanted", "Wanted", "Unaired"]
    );
    assert_eq!(
        season_count(&page, 1),
        "0/2",
        "an episode that is not monitored aired all the same"
    );
    assert!(
        pressed(&page, "monitor-show"),
        "the show still takes new episodes"
    );

    let on = world
        .htmx(&format!("/series/{id}/episode/{pilot}/monitor"), &[])
        .await;
    assert_eq!(states(&on.text()), ["Wanted"]);

    let season = world
        .htmx(&format!("/series/{id}/season/1/unmonitor"), &[])
        .await;
    assert_eq!(season.status, 200);
    let html = season.text();
    assert!(
        html.starts_with("<tbody id=\"season-1-rows\""),
        "the rows, and not the season, whose fold stays as the visitor left it: {html}"
    );
    assert!(html.contains("id=\"season-1-head\" hx-swap-oob=\"true\""));
    assert_eq!(states(&html), ["Unmonitored", "Unmonitored"]);
    assert!(!pressed(&html, "monitor-season-1"));
    let page = world.get(&format!("/series/{id}")).await.text();
    assert_eq!(
        states(&page),
        ["Unmonitored", "Unmonitored", "Wanted", "Unaired"],
        "season 2 was left alone"
    );
    let back = world
        .htmx(&format!("/series/{id}/season/1/monitor"), &[])
        .await;
    assert_eq!(states(&back.text()), ["Wanted", "Wanted"]);
    assert!(pressed(&back.text(), "monitor-season-1"));

    let show = world.htmx(&format!("/series/{id}/unmonitor"), &[]).await;
    assert_eq!(show.status, 200);
    let html = show.text();
    assert!(
        html.starts_with("<div id=\"seasons\""),
        "the seasons, and not the resolution, which may be open: {html}"
    );
    assert_eq!(
        states(&html),
        ["Unmonitored", "Unmonitored", "Unmonitored", "Unaired"]
    );
    assert!(!pressed(&html, "monitor-show"));
    assert_eq!(sent_count(&html).as_deref(), Some("0/3"));
    let theirs = world.get(&format!("/series/{other}")).await.text();
    assert_eq!(states(&theirs), ["Wanted"], "another show was left alone");
    let all = world.htmx(&format!("/series/{id}/monitor"), &[]).await;
    assert_eq!(
        states(&all.text()),
        ["Wanted", "Wanted", "Wanted", "Unaired"]
    );
    assert!(pressed(
        &world.get(&format!("/series/{id}")).await.text(),
        "monitor-show"
    ));

    let plain = world
        .form(&format!("/series/{id}/episode/{pilot}/unmonitor"), &[])
        .await;
    assert_eq!(plain.status, 303);
    assert_eq!(
        plain.header("location"),
        Some(format!("/series/{id}").as_str())
    );
    assert_eq!(
        states(&world.get(&format!("/series/{id}")).await.text())[0],
        "Unmonitored"
    );
}

/// The reviewer added a show for its future episodes, turned the show off and on again, and found
/// every episode it had aired wanted: the show's toggle had written every episode's flag.
#[tokio::test]
async fn the_shows_toggle_watches_the_show_and_leaves_each_episodes_own_choice() {
    let world = World::start("series-show-toggle").await;
    let id = world.add(526, "any", "future").await;
    let page = || async { world.get(&format!("/series/{id}")).await.text() };
    let toggles =
        |html: &str| -> Vec<bool> { by_episode(html).iter().map(|row| row.monitored).collect() };
    let html = page().await;
    assert_eq!(
        states(&html),
        ["Unmonitored", "Unmonitored", "Unmonitored", "Unaired"]
    );
    assert_eq!(toggles(&html), [false, false, false, true]);

    let off = world.htmx(&format!("/series/{id}/unmonitor"), &[]).await;
    assert_eq!(off.status, 200);
    assert!(!pressed(&off.text(), "monitor-show"));
    assert_eq!(
        toggles(&off.text()),
        [false, false, false, true],
        "each episode keeps its own toggle while the show is not watched"
    );

    let on = world.htmx(&format!("/series/{id}/monitor"), &[]).await;
    assert!(pressed(&on.text(), "monitor-show"));
    let html = page().await;
    assert_eq!(
        states(&html),
        ["Unmonitored", "Unmonitored", "Unmonitored", "Unaired"],
        "nothing that aired before the show was added is wanted"
    );
    assert_eq!(toggles(&html), [false, false, false, true]);

    // An episode monitored while its show is not watched is not wanted until the show is.
    let dundies = world.episode(id, 2, 1);
    world
        .htmx(&format!("/series/{id}/episode/{dundies}/monitor"), &[])
        .await;
    world.htmx(&format!("/series/{id}/unmonitor"), &[]).await;
    let html = page().await;
    assert_eq!(
        states(&html),
        ["Unmonitored", "Unmonitored", "Unmonitored", "Unaired"]
    );
    assert_eq!(toggles(&html), [false, false, true, true]);
    assert_eq!(show_count(&html), "0/3");
    world.htmx(&format!("/series/{id}/monitor"), &[]).await;
    let html = page().await;
    assert_eq!(
        states(&html),
        ["Unmonitored", "Unmonitored", "Wanted", "Unaired"]
    );
    assert_eq!(show_count(&html), "0/3");
}

/// The number of a count, which comes after its fuse.
fn number(span: &str) -> String {
    span.rsplit('>').next().unwrap().to_owned()
}

/// The count of the show's episodes, as its page says it.
fn show_count(page: &str) -> String {
    number(between(page, "id=\"show-count\">", "</span>").unwrap())
}

/// The same as an answer sends it out of band.
fn sent_count(answer: &str) -> Option<String> {
    between(answer, "id=\"show-count\" hx-swap-oob=\"true\">", "</span>").map(number)
}

/// The resolution the select of a show's page has chosen.
pub(crate) fn resolution(page: &str) -> String {
    let select = between(page, "<select id=\"show-resolution\"", "</select>").unwrap();
    let chosen: Vec<&str> = select
        .split("<option value=\"")
        .filter(|option| option.contains(" selected>"))
        .map(|option| option.split('"').next().unwrap())
        .collect();
    assert_eq!(chosen.len(), 1, "{select}");
    chosen[0].to_owned()
}

/// The auditor could change the resolution of a show only by removing it and adding it again.
#[tokio::test]
async fn the_resolution_of_a_show_is_a_choice_on_its_page_whichever_way_it_is_sent() {
    let world = World::start("series-resolution").await;
    let id = world.add(526, "any", "none").await;
    let path = format!("/series/{id}/resolution");
    let page = world.get(&format!("/series/{id}")).await.text();
    let form = between(&page, "<form id=\"resolution-form\"", "</form>").unwrap();
    for part in [
        format!("method=\"post\" action=\"{path}\" hx-post=\"{path}\" hx-trigger=\"change\""),
        format!("name=\"csrf\" value=\"{}\"", world.visit.token),
        "<noscript><button".to_owned(),
    ] {
        assert!(form.contains(&part), "{part}: {form}");
    }
    assert!(page.contains("<label for=\"show-resolution\">Resolution</label><select"));

    let chosen = world.htmx(&path, &[("resolution", "720p")]).await;
    assert_eq!(
        (chosen.status, chosen.text().as_str()),
        (204, ""),
        "the select shows the choice already"
    );
    assert_eq!(
        notice(&chosen),
        serde_json::json!({"notice": {"kind": "ok", "text": "Resolution: 720p"}})
    );
    let show = || async { world.get(&format!("/series/{id}")).await.text() };
    assert_eq!(resolution(&show().await), "720p");
    assert_eq!(
        world.searches(),
        [],
        "nothing is searched for because of it"
    );

    let plain = world.form(&path, &[("resolution", "1080p")]).await;
    assert_eq!(plain.status, 303);
    assert_eq!(
        plain.header("location"),
        Some(format!("/series/{id}").as_str())
    );
    assert_eq!(resolution(&show().await), "1080p");

    let chosen = world.htmx(&path, &[("resolution", "balanced")]).await;
    assert_eq!(chosen.status, 204);
    assert_eq!(resolution(&show().await), "balanced");

    for wrong in ["", "4k", "unknown"] {
        let refused = world.htmx(&path, &[("resolution", wrong)]).await;
        assert_eq!(refused.status, 400, "{wrong:?}");
    }
    assert_eq!(resolution(&show().await), "balanced");
    let nobody = world
        .htmx("/series/999/resolution", &[("resolution", "any")])
        .await;
    assert_eq!(nobody.status, 404);
}

/// The facts beside the rows an answer changed are read with them.
#[tokio::test]
async fn a_toggle_sends_the_shows_count_of_episodes_which_monitoring_does_not_change() {
    let world = World::start("series-facts").await;
    let id = world.add(526, "any", "all").await;
    let pilot = world.episode(id, 1, 1);
    let off = world
        .htmx(&format!("/series/{id}/episode/{pilot}/unmonitor"), &[])
        .await
        .text();
    assert_eq!(sent_count(&off).as_deref(), Some("0/3"), "{off}");
    world.give_file(pilot, "1080p WEB-DL");
    let season = world
        .htmx(&format!("/series/{id}/season/1/unmonitor"), &[])
        .await
        .text();
    assert_eq!(sent_count(&season).as_deref(), Some("1/3"), "{season}");
    let page = world.get(&format!("/series/{id}")).await.text();
    assert_eq!(show_count(&page), "1/3");
}

#[tokio::test]
async fn a_button_for_a_part_the_show_does_not_have_changes_nothing() {
    let world = World::start("series-wrong-part").await;
    let id = world.add(526, "any", "all").await;
    let other = world.add(527, "any", "all").await;
    let theirs = world.episode(other, 1, 1);
    let asked = world.searches();
    for path in [
        format!("/series/{id}/season/9/monitor"),
        format!("/series/{id}/season/9/search"),
        format!("/series/{id}/episode/{theirs}/unmonitor"),
        format!("/series/{id}/episode/{theirs}/search"),
        "/series/999/monitor".to_owned(),
        "/series/999/search".to_owned(),
    ] {
        let answer = world.htmx(&path, &[]).await;
        assert_eq!(answer.status, 404, "{path}");
        assert!(
            answer.text().contains("no such show"),
            "{path}: {}",
            answer.text()
        );
    }
    assert_eq!(
        states(&world.get(&format!("/series/{other}")).await.text()),
        ["Wanted"],
        "an episode of another show is not touched by this show's path"
    );
    assert_eq!(world.searches(), asked, "and nothing was asked for");
}

/// What each busy Search of the markup is of: `Season 1`, `S01E01 Pilot`, `The Office`.
fn busy(html: &str) -> Vec<String> {
    html.match_indices(">Searching…</button>")
        .map(|(end, _)| {
            let tag = &html[html[..end].rfind("<button").unwrap()..end];
            assert!(
                tag.contains("aria-busy=\"true\"") && !tag.contains("hx-get"),
                "the page's poller asks, and no button: {tag}"
            );
            let label = between(tag, "aria-label=\"Search ", "\"").unwrap();
            label.to_owned()
        })
        .collect()
}

/// The auditor's search of a season of ten answered "Season 10: 1 grabbed", and the rows under it said
/// "Wanted" until a reload. A search's button is busy until the watcher has run it. Then the page's
/// poller draws it again with every row the search touched, and says how many episodes it grabbed.
#[tokio::test]
async fn a_search_makes_its_button_busy_and_its_end_draws_all_it_touched_and_says_what_it_found() {
    let world = World::with_indexer("series-search-button").await;
    let id = world.add(526, "any", "none").await;
    assert_eq!(
        world.searches(),
        [],
        "a show added to watch nothing is not searched for"
    );
    let (pilot, diversity, dundies) = (
        world.episode(id, 1, 1),
        world.episode(id, 1, 2),
        world.episode(id, 2, 1),
    );
    let page = world.get(&format!("/series/{id}")).await.text();
    let (idle, when) = poller(&page).unwrap();
    assert_eq!(when, IDLE);

    let season = world
        .htmx(&format!("/series/{id}/season/1/search"), &[])
        .await;
    assert_eq!(season.status, 200, "{}", season.text());
    assert_eq!(
        season.header("hx-trigger-after-swap"),
        Some("{\"series-asked\":true}"),
        "the poller is told"
    );
    assert_eq!(busy(&season.text()), ["Season 1"]);
    let begun = world.htmx_get(&idle).await.text();
    assert_eq!(busy(&begun), ["Season 1"]);
    let (url, when) = poller(&begun).unwrap();
    assert_eq!(when, MOVING);
    assert_eq!(world.htmx_get(&url).await.status, 204);
    let page = world.get(&format!("/series/{id}")).await.text();
    assert_eq!(
        busy(&page),
        ["Season 1"],
        "a page opened while it waits shows it waiting"
    );

    let release = world.paused_job("Release").await;
    world.grab(id, pilot, &release);
    world.searched(pilot);
    world.searched(diversity);
    world.finish_search(world.search_id(id, Some(1), None), 1, None);
    let over = world.htmx_get(&url).await;
    assert_eq!(over.status, 200);
    assert_eq!(
        notice(&over),
        serde_json::json!({"notice": {"kind": "ok", "text": "Season 1: 1 episode grabbed"}})
    );
    let html = over.text();
    assert_eq!(busy(&html), [""; 0]);
    assert!(
        html.contains(&format!(
            "hx-post=\"/series/{id}/season/1/search\" hx-target=\"this\" hx-swap=\"outerHTML\" hx-swap-oob=\"true\" aria-label=\"Search Season 1\">Search</button>"
        )),
        "the button is the button again: {html}"
    );
    assert_eq!(
        state_cell(&html, pilot),
        format!("Paused -> /queue#job-{release}")
    );
    let said = state_cell(&html, diversity);
    assert!(
        said.starts_with("Unmonitored | Not found  | 20"),
        "a row says what its last search came to, and when: {said}"
    );
    assert!(!html.contains(&format!("id=\"episode-{dundies}\"")));

    // Several that end at once are one notice, and one that could not be made is an error.
    let (url, _) = poller(&html).unwrap();
    // A whole-show search only asks the held indexer for monitored episodes.
    // Without one it can finish before we even ask for The Dundies.
    world
        .db()
        .execute(
            "UPDATE episode SET monitored = 1 WHERE id = ?1",
            [diversity],
        )
        .unwrap();
    world.htmx(&format!("/series/{id}/search"), &[]).await;
    world
        .htmx(&format!("/series/{id}/episode/{dundies}/search"), &[])
        .await;
    let html = world.htmx_get(&url).await.text();
    assert_eq!(busy(&html), ["S02E01 The Dundies", "The Office"]);
    let (url, _) = poller(&html).unwrap();
    world.finish_search(world.search_id(id, None, None), 12, None);
    world.finish_search(
        world.search_id(id, None, Some(dundies)),
        0,
        Some("no indexer answered"),
    );
    let over = world.htmx_get(&url).await;
    assert_eq!(
        notice(&over),
        serde_json::json!({"notice": {
            "kind": "error",
            "text": "The Office: 12 episodes grabbed. S02E01 The Dundies: no indexer answered"
        }})
    );
    assert!(state_cell(&over.text(), dundies).starts_with("Unmonitored | No indexer answered"));

    // A row that is gone (pruned) ends the wait and says nothing.
    let (url, _) = poller(&over.text()).unwrap();
    world
        .htmx(&format!("/series/{id}/season/2/search"), &[])
        .await;
    let (url, _) = poller(&world.htmx_get(&url).await.text()).unwrap();
    let pruned = world.search_id(id, Some(2), None);
    world
        .db()
        .execute("DELETE FROM series_search WHERE id = ?1", params![pruned])
        .unwrap();
    let gone = world.htmx_get(&url).await;
    assert_eq!(gone.status, 200);
    assert_eq!(gone.header("hx-trigger"), None);
    assert!(
        gone.text()
            .contains("aria-label=\"Search Season 2\">Search</button>")
    );

    let plain = world
        .form(&format!("/series/{id}/season/1/search"), &[])
        .await;
    assert_eq!(plain.status, 303);
    assert_eq!(
        plain.header("location"),
        Some(format!("/series/{id}").as_str())
    );
}

/// A search can be over before the page's poller first hears of it: the button names it, and those
/// asked for before it that no look has named yet.
#[tokio::test]
async fn a_search_that_is_over_before_the_page_looked_is_told_and_its_button_comes_back() {
    let world = World::with_indexer("series-search-quick").await;
    let id = world.add(526, "any", "none").await;
    let page = world.get(&format!("/series/{id}")).await.text();
    let (idle, _) = poller(&page).unwrap();
    let asked = |html: &str| {
        let input = between(html, "<input type=\"hidden\" id=\"series-asked\"", ">").unwrap();
        between(input, "value=\"", "\"").unwrap().to_owned()
    };
    assert_eq!(asked(&page), "");
    let first = world
        .htmx(&format!("/series/{id}/season/1/search"), &[])
        .await;
    let first = asked(&first.text());
    let season = world.search_id(id, Some(1), None);
    assert_eq!(first, format!("{season}.{id}s1"));
    let second = world
        .htmx(&format!("/series/{id}/search"), &[("asked", &first)])
        .await;
    let both = asked(&second.text());
    let show = world.search_id(id, None, None);
    assert_eq!(both, format!("{first},{show}.{id}"));
    for search in [season, show] {
        world.finish_search(search, 0, None);
    }
    let over = world.htmx_get(&format!("{idle}&asked={both}")).await;
    let html = over.text();
    for label in ["Season 1", "The Office"] {
        assert!(
            html.contains(&format!("aria-label=\"Search {label}\">Search</button>")),
            "{html}"
        );
    }
    assert_eq!(asked(&html), "", "and they are asked about no more");
    let said = notice(&over).to_string();
    assert!(
        said.contains("Season 1") && said.contains("The Office"),
        "{said}"
    );
    // What is not a search of the page's is passed over.
    let odd = [("asked", "x,1,<b>,7.0")];
    let answer = world
        .htmx(&format!("/series/{id}/season/2/search"), &odd)
        .await;
    let season = world.search_id(id, Some(2), None);
    assert_eq!(asked(&answer.text()), format!("{season}.{id}s2"));
}

/// An episode can be fetched and filed between two looks of a page, as one is whose phone was
/// locked: the page never saw it fetched, and says it is here all the same.
#[tokio::test]
async fn an_episode_that_landed_between_two_looks_is_drawn_too() {
    let world = World::with_indexer("series-landed").await;
    let id = world.add(526, "any", "none").await;
    let pilot = world.episode(id, 1, 1);
    world.htmx(&format!("/series/{id}/search"), &[]).await;
    let page = world.get(&format!("/series/{id}")).await.text();
    let (url, _) = poller(&page).unwrap();
    let release = world.paused_job("Release").await;
    world.grab(id, pilot, &release);
    world.give_file(pilot, "1080p WEB-DL");
    world.settle(&release);
    let answer = world.htmx_get(&url).await.text();
    assert_eq!(states(&answer), ["Have"], "{answer}");
    assert_eq!(sent_season_count(&answer, 1).as_deref(), Some("1/2"));
}

/// The reviewer turned the only indexer off, and Search said "Searching…" for ever.
#[tokio::test]
async fn a_search_with_no_indexer_on_is_refused_at_once_and_queues_nothing() {
    let world = World::start("series-search-no-indexer").await;
    let id = world.add(526, "any", "none").await;
    let pilot = world.episode(id, 1, 1);
    for path in [
        format!("/series/{id}/search"),
        format!("/series/{id}/season/1/search"),
        format!("/series/{id}/episode/{pilot}/search"),
    ] {
        let refused = world.htmx(&path, &[]).await;
        assert_eq!(refused.status, 409, "{path}");
        assert_eq!(refused.text(), "No indexer is on.");
    }
    assert_eq!(world.searches(), []);
    let page = world.get(&format!("/series/{id}")).await.text();
    assert!(busy(&page).is_empty());
}

#[tokio::test]
async fn a_search_that_waits_is_asked_once() {
    let world = World::with_indexer("series-search-once").await;
    let id = world.add(526, "any", "all").await;
    for _ in 0..2 {
        let again = world
            .htmx(&format!("/series/{id}/season/1/search"), &[])
            .await;
        assert_eq!(busy(&again.text()), ["Season 1"]);
    }
    let season = (id, Some(1), None);
    let asked = world.searches();
    assert_eq!(
        asked.iter().filter(|search| **search == season).count(),
        1,
        "{asked:?}"
    );
}

#[tokio::test]
async fn removing_a_show_takes_its_rows_and_leaves_its_files() {
    let world = World::start("series-remove").await;
    let id = world.add(526, "any", "all").await;
    let other = world.add(527, "any", "all").await;
    let folder = world.library().join("The Office (2005)/Season 01");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("a.mkv"), b"video").unwrap();
    assert!(world.count("episode") > 0);

    let removed = world.htmx(&format!("/series/{id}/remove"), &[]).await;
    assert_eq!(removed.status, 200);
    assert_eq!(removed.header("hx-redirect"), Some("/series"));
    assert_eq!(world.get(&format!("/series/{id}")).await.status, 404);
    let list = world.get("/series").await.text();
    assert!(list.contains("1 series") && !list.contains("The Office (2005)"));
    assert!(
        list.contains("The Office (UK) (2001)"),
        "another show stays"
    );
    assert_eq!(world.count("series"), 1);
    assert_eq!(world.count("episode"), 1, "only the other show's episode");
    assert_eq!(
        std::fs::read(folder.join("a.mkv")).unwrap(),
        b"video",
        "the files stay"
    );
    assert!(world.get(&format!("/series/{other}")).await.status == 200);

    let again = world.htmx(&format!("/series/{id}/remove"), &[]).await;
    assert_eq!(
        (again.status, again.header("hx-redirect")),
        (200, Some("/series")),
        "a show that is gone is gone"
    );
    let plain = world.form(&format!("/series/{other}/remove"), &[]).await;
    assert_eq!(plain.status, 303);
    assert_eq!(plain.header("location"), Some("/series"));
    assert_eq!(world.count("series"), 0);
}

#[tokio::test]
async fn a_show_with_a_hostile_name_is_text_on_every_page_and_in_every_answer() {
    let world = World::with_indexer("series-hostile").await;
    let id = world.add(900, "any", "all").await;
    // The search that comes with the show, whose end would be told in the same notice.
    world.finish_search(world.search_id(id, None, None), 0, None);
    let list = world.get("/series").await.text();
    assert!(!list.contains("<img src=x"), "{list}");
    assert!(list.contains(HOSTILE_ESCAPED), "{list}");
    let show = world.get(&format!("/series/{id}")).await.text();
    assert!(!show.contains("<img src=x"), "{show}");
    assert!(!show.contains("<b>Net</b>"));
    assert!(
        show.contains(&format!("<h1>{HOSTILE_ESCAPED} (2020)</h1>")),
        "{show}"
    );
    assert!(show.contains(&format!(
        "hx-confirm=\"Remove {HOSTILE_ESCAPED}? Its files stay.\""
    )));
    assert!(show.contains(&format!("aria-label=\"Search S01E01 {HOSTILE_ESCAPED}\"")));
    assert!(show.contains("&#60;b&#62;Net&#60;/b&#62;"));
    let episode = world.episode(id, 1, 1);
    let row = world
        .htmx(&format!("/series/{id}/episode/{episode}/unmonitor"), &[])
        .await
        .text();
    assert!(!row.contains("<img src=x"), "{row}");
    world
        .htmx(&format!("/series/{id}/episode/{episode}/search"), &[])
        .await;
    let page = world.get(&format!("/series/{id}")).await.text();
    world.finish_search(world.search_id(id, None, Some(episode)), 1, None);
    let search = world.htmx_get(&poller(&page).unwrap().0).await;
    assert_eq!(
        notice(&search)["notice"]["text"],
        format!("S01E01 {HOSTILE}: grabbed"),
        "a notice is text, which the page writes as text"
    );
    assert!(!search.text().contains("<img src=x"));
}

#[tokio::test]
async fn every_button_is_refused_without_the_token_from_another_site_and_without_a_session() {
    let world = World::start("series-gate").await;
    let id = world.add(526, "any", "all").await;
    let pilot = world.episode(id, 1, 1);
    let paths = [
        "/settings/series/save".to_owned(),
        "/system/recover".to_owned(),
        "/system/recover/dismiss".to_owned(),
        "/series/add/527".to_owned(),
        format!("/series/{id}/search"),
        format!("/series/{id}/unmonitor"),
        format!("/series/{id}/remove"),
        format!("/series/{id}/season/1/unmonitor"),
        format!("/series/{id}/episode/{pilot}/unmonitor"),
        format!("/series/{id}/episode/{pilot}/replace"),
        format!("/series/{id}/episode/{pilot}/keep"),
        format!("/series/{id}/resolution"),
    ];
    let before = states(&world.get(&format!("/series/{id}")).await.text());
    let asked = world.searches();
    for path in &paths {
        let session = Req::post(path)
            .cookie(&world.visit.session)
            .header("Origin", &world.origin())
            .form(&[("category", "tv")]);
        let no_token = world.stack.serve.send(&session).await;
        assert_eq!(no_token.status, 403, "{path} without the token");
        let wrong = world
            .stack
            .serve
            .send(
                &Req::post(path)
                    .cookie(&world.visit.session)
                    .header("Origin", &world.origin())
                    .header("X-CSRF-Token", &"0".repeat(64))
                    .form(&[]),
            )
            .await;
        assert_eq!(wrong.status, 403, "{path} with another token");
        let elsewhere = world
            .stack
            .serve
            .send(
                &Req::post(path)
                    .cookie(&world.visit.session)
                    .header("Origin", "http://evil.example")
                    .header("X-CSRF-Token", &world.visit.token)
                    .form(&[]),
            )
            .await;
        assert_eq!(elsewhere.status, 403, "{path} from another site");
        let signed_out = world
            .stack
            .serve
            .send(
                &Req::post(path)
                    .header("Origin", &world.origin())
                    .header("HX-Request", "true")
                    .form(&[]),
            )
            .await;
        assert_eq!(signed_out.status, 401, "{path} with no session");
        assert!(
            signed_out
                .header("hx-redirect")
                .unwrap()
                .starts_with("/login")
        );
        let by_key = world
            .stack
            .serve
            .send(&Req::post(&format!("{path}?apikey={}", world.stack.key())).form(&[]))
            .await;
        assert_ne!(by_key.status, 200, "{path}: the API key opens no button");
    }
    assert_eq!(
        states(&world.get(&format!("/series/{id}")).await.text()),
        before
    );
    assert_eq!(world.searches(), asked);
    assert_eq!(world.count("series"), 1);

    for path in ["/series", "/series/add", "/series/1"] {
        let page = world.stack.serve.send(&Req::get(path)).await;
        assert_eq!(page.status, 303, "{path}");
        assert!(
            page.header("location").unwrap().starts_with("/login"),
            "{path}"
        );
    }
}

#[tokio::test]
async fn the_pages_have_the_headers_of_every_page_and_load_nothing_inline() {
    let world = World::start("series-headers").await;
    let id = world.add(526, "any", "all").await;
    for path in [
        "/series".to_owned(),
        "/series/add".to_owned(),
        "/series/add?q=office".to_owned(),
        format!("/series/{id}"),
        "/series/999".to_owned(),
    ] {
        let page = world.get(&path).await;
        assert!(
            page.header("content-security-policy")
                .unwrap()
                .contains("script-src 'self'"),
            "{path}"
        );
        assert_eq!(page.header("cache-control"), Some("no-store"), "{path}");
        crate::serve_ui::assert_nothing_inline(&page.text(), &path);
    }
    let page = world.get("/series").await.text();
    let nav = between(&page, "<nav class=\"nav\"", "</nav>").unwrap();
    let labels: Vec<&str> = nav
        .split("<a ")
        .skip(1)
        .map(|link| link.split_once('>').unwrap().1.split('<').next().unwrap())
        .collect();
    assert_eq!(
        labels,
        [
            "Home", "Queue", "Search", "Series", "Movies", "History", "Settings", "System", "More"
        ]
    );
    assert!(
        nav.contains("href=\"/series\" aria-current=\"page\">Series"),
        "{nav}"
    );
}

#[tokio::test]
async fn the_pages_keep_every_address_they_write_under_the_url_base() {
    let tvmaze = TvmazeServer::start(TvmazeConfig::new(shows()))
        .await
        .unwrap();
    let config = format!(
        "{}\n[series]\nmetadata_url = \"{}\"\n",
        config_text("url_base = \"/fusenet\"\n"),
        tvmaze.url(),
    );
    let serve = Serve::start(
        "series-base",
        Opts {
            config: Some(config),
            password: Some(PASSWORD),
            ..Opts::default()
        },
    )
    .await;
    let origin = format!("http://{}", serve.addr);
    let login = Req::post("/fusenet/login")
        .header("Origin", &origin)
        .form(&[("password", PASSWORD)]);
    let session = serve.send(&login).await.session_cookie().unwrap();
    let page = serve
        .send(&Req::get("/fusenet/queue").cookie(&session))
        .await
        .text();
    let token = between(&page, "X-CSRF-Token&#34;:&#34;", "&#34;")
        .unwrap()
        .to_owned();

    let add = serve
        .send(
            &Req::post("/fusenet/series/add/526")
                .cookie(&session)
                .header("Origin", &origin)
                .header("X-CSRF-Token", &token)
                .header("HX-Request", "true")
                .form(&[]),
        )
        .await;
    assert_eq!(add.header("hx-redirect"), Some("/fusenet/series/1"));
    let list = serve
        .send(&Req::get("/fusenet/series").cookie(&session))
        .await
        .text();
    assert!(list.contains("<a href=\"/fusenet/series/1\">"));
    assert!(list.contains("href=\"/fusenet/series/add\""));
    let tab = serve
        .send(&Req::get("/fusenet/settings/series").cookie(&session))
        .await
        .text();
    assert!(
        tab.contains("action=\"/fusenet/settings/series/save\""),
        "{tab}"
    );
    let found = serve
        .send(&Req::get("/fusenet/series/add?q=office").cookie(&session))
        .await
        .text();
    assert!(found.contains("<a class=\"btn\" href=\"/fusenet/series/1\">Added</a>"));
    assert!(found.contains("action=\"/fusenet/series/add/527\""));
    assert!(found.contains("hx-post=\"/fusenet/series/add/527\""));
    assert!(found.contains("hx-get=\"/fusenet/series/add\""));
    let show = serve
        .send(&Req::get("/fusenet/series/1").cookie(&session))
        .await
        .text();
    let posts: Vec<&str> = show
        .split("hx-post=\"")
        .skip(1)
        .map(|rest| rest.split('"').next().unwrap())
        .collect();
    assert!(posts.len() >= 5, "{posts:?}");
    assert!(
        posts
            .iter()
            .all(|post| post.starts_with("/fusenet/series/1/")),
        "{posts:?}"
    );
    let remove = serve
        .send(
            &Req::post("/fusenet/series/1/remove")
                .cookie(&session)
                .header("Origin", &origin)
                .header("X-CSRF-Token", &token)
                .header("HX-Request", "true")
                .form(&[]),
        )
        .await;
    assert_eq!(remove.header("hx-redirect"), Some("/fusenet/series"));
}

#[tokio::test]
async fn library_preview_adopts_selected_files_in_place_and_rejects_a_stale_scan() {
    let world = World::start("library-preview-series").await;
    let root = world.library.root.join("tv");
    let season = root.join("The Office (2005)/Season 1");
    std::fs::create_dir_all(&season).unwrap();
    let video = season.join("Office.S01E01.720p.WEB-DL.mkv");
    std::fs::write(&video, b"pilot").unwrap();
    std::os::unix::fs::symlink(&season, root.join("Private link")).unwrap();
    std::fs::create_dir_all(root.join(".fusenet")).unwrap();
    let from = ("source", "series");
    let scan = || world.form("/settings/library/preview", std::slice::from_ref(&from));
    let count = || {
        world
            .db()
            .query_row("SELECT count(*) FROM series", [], |r| r.get::<_, i64>(0))
            .unwrap()
    };
    let page = world.get("/settings/import").await.text();
    assert!(page.contains("/settings/library/preview"));
    let preview = scan().await;
    assert_eq!(preview.status, 200);
    let html = preview.text();
    assert!(
        html.contains("The Office (2005)") && html.contains("value=\"526\""),
        "{html}"
    );
    assert!(!html.contains("Private link") && !html.contains(">.fusenet<"));
    assert_eq!(count(), 0);
    let stamp = |html: &str| {
        html.split_once("name=\"stamp\" value=\"")
            .unwrap()
            .1
            .split('"')
            .next()
            .unwrap()
            .to_owned()
    };
    let apply = "/settings/library/apply";
    std::fs::write(&video, b"new pilot").unwrap();
    let stale = world
        .form(
            apply,
            &[
                from,
                ("stamp", &stamp(&html)),
                ("pick", "0"),
                ("match-0", "526"),
            ],
        )
        .await;
    assert_eq!(stale.status, 409);
    assert_eq!(count(), 0);
    let current = stamp(&scan().await.text());
    for _ in 0..2 {
        let response = world
            .form(
                apply,
                &[from, ("stamp", &current), ("pick", "0"), ("match-0", "526")],
            )
            .await;
        assert!(matches!(response.status, 200 | 409), "{}", response.text());
    }
    assert_eq!(count(), 1);
    let path: String = world
        .db()
        .query_row(
            "SELECT file FROM episode WHERE season=1 AND number=1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(root.join(path), video);
    assert_eq!(world.count_where("series", "monitored", "1"), 0);
    assert_eq!(std::fs::read(video).unwrap(), b"new pilot");
    assert!(world.searches().is_empty());
}

#[tokio::test]
async fn a_rescan_preserves_manual_matches_and_can_correct_a_present_video() {
    let w = World::start("rescan-corrected").await;
    let folder = w.library.root.join("tv/The Office (2005)");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("Office.S01E01.mkv"), b"two").unwrap();
    let from = ("source", "series");
    for (assignment, expected) in [
        ("S01E02", vec![2]),
        ("", vec![2]),
        ("S01E01", vec![1]),
        ("S01E01-E02", vec![1, 2]),
        ("", vec![1, 2]),
    ] {
        let preview = w.form("/settings/library/preview", &[from]).await.text();
        let stamp = preview
            .split_once("name=\"stamp\" value=\"")
            .unwrap()
            .1
            .split('"')
            .next()
            .unwrap();
        let response = w
            .form(
                "/settings/library/apply",
                &[
                    from,
                    ("pick", "0"),
                    ("match-0", "526"),
                    ("stamp", stamp),
                    ("episode-0-0", assignment),
                ],
            )
            .await;
        assert_eq!(response.status, 200, "{}", response.text());
        let have = w
            .db()
            .prepare(
                "SELECT number FROM episode WHERE season=1 AND file IS NOT NULL ORDER BY number",
            )
            .unwrap()
            .query_map([], |row| row.get::<_, i64>(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(
            have,
            expected,
            "assignment {assignment:?}: {}",
            response.text()
        );
    }
}

#[tokio::test]
async fn library_rescan_matches_an_unknown_file_and_only_forgets_a_missing_file_on_request() {
    let w = World::start("library-rematch").await;
    w.add(526, "any", "none").await;
    let folder = w.library.root.join("tv/The Office (2005)");
    std::fs::create_dir_all(&folder).unwrap();
    let video = folder.join("wrong.name.mkv");
    std::fs::write(&video, b"mine").unwrap();
    let file = || {
        w.db()
            .query_row(
                "SELECT file FROM episode WHERE season=1 AND number=2",
                [],
                |r| r.get::<_, Option<String>>(0),
            )
            .unwrap()
    };
    let from = ("source", "series");
    let scan = || w.form("/settings/library/preview", std::slice::from_ref(&from));
    let stamp = |html: &str| {
        html.split_once("name=\"stamp\" value=\"")
            .unwrap()
            .1
            .split('"')
            .next()
            .unwrap()
            .to_owned()
    };
    let html = scan().await.text();
    assert!(html.contains("Rescan") && html.contains("wrong.name.mkv"));
    assert_eq!(file(), None);
    let apply = "/settings/library/apply";
    let done = w
        .form(
            apply,
            &[
                from,
                ("stamp", &stamp(&html)),
                ("pick", "0"),
                ("episode-0-0", "S01E02"),
            ],
        )
        .await;
    assert_eq!(done.status, 200, "{}", done.text());
    assert_eq!(file().as_deref(), Some("The Office (2005)/wrong.name.mkv"));
    let renamed = folder.join("The.Office.S01E02.1080p.mkv");
    std::fs::rename(&video, &renamed).unwrap();
    let html = scan().await.text();
    let done = w
        .form(apply, &[from, ("stamp", &stamp(&html)), ("pick", "0")])
        .await;
    assert_eq!(done.status, 200, "{}", done.text());
    assert_eq!(
        file().as_deref(),
        Some("The Office (2005)/The.Office.S01E02.1080p.mkv")
    );
    std::fs::remove_file(renamed).unwrap();
    let html = scan().await.text();
    assert!(html.contains("Missing") && html.contains("The.Office.S01E02.1080p.mkv"));
    let snap = stamp(&html);
    w.form(apply, &[from, ("stamp", &snap), ("pick", "0")])
        .await;
    assert!(file().is_some());
    let response = w
        .form(
            apply,
            &[from, ("stamp", &snap), ("pick", "0"), ("forget-0", "yes")],
        )
        .await;
    assert_eq!(response.status, 200, "{}", response.text());
    assert_eq!(file(), None);
}

#[tokio::test]
async fn library_migration_reads_an_app_again_and_keeps_its_seasons_and_resolution() {
    migrate_from_sonarr(false).await;
}

#[tokio::test]
async fn library_migration_keeps_the_root_selected_at_preview() {
    migrate_from_sonarr(true).await;
}

async fn migrate_from_sonarr(extra: bool) {
    let other = World::start("migration-origin").await;
    other.add(526, "1080p", "all").await;
    let w = World::start("migration-local").await;
    let root = if extra {
        let root = w.library.root.join("archive");
        std::fs::create_dir_all(&root).unwrap();
        let response = w
            .form(
                "/settings/library/roots",
                &[("source", "series"), ("path", root.to_str().unwrap())],
            )
            .await;
        assert_eq!(response.status, 303);
        root
    } else {
        w.library()
    };
    let file = root.join("The Office (2005)/The.Office.S01E01.mkv");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, b"video").unwrap();
    let path = &w.stack.serve.config;
    let original = std::fs::read_to_string(path).unwrap();
    let key = other.stack.key();
    std::fs::write(path,format!("{original}\n[[app]]\nname=\"My shows\"\nkind=\"sonarr\"\nurl=\"{}/sonarr\"\napi_key=\"{key}\"\nfusenet_url=\"http://fusenet:7272\"\ncategory=\"tv\"\nsync=\"off\"\n",other.origin())).unwrap();
    let reload = w.form("/settings/reload/import", &[]).await;
    assert_eq!(reload.status, 303, "{}", reload.text());
    let app = ("app", "My shows");
    let import = w.get("/settings/import").await.text();
    assert!(import.contains("My shows"), "missing configured source");
    let selection = ("root", if extra { "1" } else { "" });
    let preview = w
        .form("/settings/library/catalogue", &[app, selection])
        .await;
    assert_eq!(preview.status, 200, "{}", preview.text());
    let html = preview.text();
    assert!(
        html.contains("The Office") && html.contains("1080p") && !html.contains(&key),
        "{html}"
    );
    let stamp = html
        .split_once("name=\"stamp\" value=\"")
        .unwrap()
        .1
        .split('"')
        .next()
        .unwrap();
    assert_eq!(
        w.db()
            .query_row("SELECT count(*) FROM series", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
    if extra {
        assert!(
            html.contains("name=\"root\" value=\"1\"") && html.contains("1 video"),
            "{html}"
        );
        let stale = w
            .form(
                "/settings/library/migrate",
                &[app, ("stamp", stamp), ("pick", "0")],
            )
            .await;
        assert_eq!(stale.status, 409);
        assert_eq!(w.count("series"), 0);
    }
    let answer = w
        .form(
            "/settings/library/migrate",
            &[
                app,
                selection,
                ("stamp", stamp),
                ("pick", "0"),
                ("monitor", "yes"),
            ],
        )
        .await;
    assert_eq!(answer.status, 200, "{}", answer.text());
    let db = w.db();
    let result:(String,i64,i64)=db.query_row("SELECT resolution,sum(e.monitored),count(e.file) FROM series s JOIN episode e ON s.id=e.series GROUP BY s.id",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).unwrap();
    assert_eq!(result, ("1080p".into(), 4, 1));
    assert_eq!(
        w.tvmaze
            .requests()
            .iter()
            .filter(|path| path.contains("/episodes?"))
            .count(),
        1,
        "adopt the very episodes checked against Sonarr"
    );
    assert_eq!(
        db.query_row("SELECT root_id FROM series", [], |row| row
            .get::<_, Option<i64>>(0))
            .unwrap(),
        extra.then_some(1)
    );
    assert_eq!(std::fs::read(file).unwrap(), b"video");
    assert!(w.searches().is_empty());
}

#[tokio::test]
async fn bulk_edit_applies_tags_profiles_and_latest_season_to_only_the_selection() {
    let w = World::start("bulk-edit").await;
    let a = w.add(526, "any", "none").await.to_string();
    let b = w.add(4000, "any", "none").await.to_string();
    let c = w.add(335, "any", "none").await.to_string();
    let from = ("source", "series");
    let address = "/settings/library/edit";
    let response = w
        .form(
            address,
            &[
                from,
                ("pick", &a),
                ("pick", &b),
                ("resolution", "balanced"),
                ("monitor", "latest"),
                ("add_tag", "Family"),
            ],
        )
        .await;
    assert_eq!(response.status, 200, "{}", response.text());
    let query = |id: &str| {
        w.db().query_row("SELECT resolution, tags, (SELECT group_concat(DISTINCT season) FROM episode WHERE series=s.id AND monitored=1) FROM series s WHERE id=?1",[id],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,Option<String>>(2)?))).unwrap()
    };
    for id in [&a, &b] {
        assert_eq!(
            query(id),
            (
                "balanced".to_owned(),
                "Family".to_owned(),
                Some("2".to_owned())
            )
        );
    }
    assert_eq!(query(&c), ("any".to_owned(), String::new(), None));
    let filter = w
        .form("/settings/library/manage", &[from, ("tag", "Family")])
        .await
        .text();
    assert!(
        filter.contains("The Office")
            && filter.contains("Severance")
            && !filter.contains("Sherlock")
    );
    let bad = w
        .form(
            address,
            &[
                from,
                ("pick", &a),
                ("pick", "9999999"),
                ("remove_tag", "Family"),
            ],
        )
        .await;
    assert_eq!(bad.status, 409);
    assert_eq!(query(&a).1, "Family");
}

#[tokio::test]
async fn library_edits_page_through_filtered_titles_and_clamp_after_the_last_match_changes() {
    let w = World::start("bulk-pages").await;
    w.db()
        .execute_batch(
            "WITH RECURSIVE numbers(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM numbers WHERE n<105)
         INSERT INTO series(tvmaze,title,status,folder,resolution,monitored,added,tags,upgrade)
         SELECT n,printf('Éclair %03d',n),'Ended',printf('Show %03d',n),'any',1,1,
             CASE WHEN n=105 THEN 'Other' ELSE 'Family' END, n<104 FROM numbers",
        )
        .unwrap();
    let page = [
        ("source", "series"),
        ("tag", "Family"),
        ("title", "éCLAir"),
        ("scope", "upgrades"),
        ("page", "2"),
    ];
    let second = w.form("/settings/library/manage", &page).await;
    assert_eq!(second.status, 200, "{}", second.text());
    let html = second.text();
    assert_eq!(html.matches("name=\"pick\"").count(), 3);
    assert!(html.contains("Éclair 101") && html.contains("Éclair 103"));
    assert!(!html.contains("Éclair 100") && !html.contains("Éclair 104"));
    assert!(html.contains("Page 2 of 2"));
    let mut edit = page.to_vec();
    edit.extend([
        ("pick", "101"),
        ("pick", "102"),
        ("pick", "103"),
        ("upgrade", "no"),
    ]);
    let changed = w.form("/settings/library/edit", &edit).await;
    assert_eq!(changed.status, 200, "{}", changed.text());
    let html = changed.text();
    assert_eq!(html.matches("name=\"pick\"").count(), 100);
    assert!(html.contains("Éclair 100") && !html.contains("Éclair 101"));
    assert!(html.contains("Updated · 3"));
    let bad = w
        .form(
            "/settings/library/edit",
            &[
                ("source", "series"),
                ("pick", "1"),
                ("monitor", "off"),
                ("scope", "bogus"),
            ],
        )
        .await;
    assert_eq!(bad.status, 400);
    assert!(
        w.db()
            .query_row("SELECT monitored FROM series WHERE id=1", [], |r| r
                .get::<_, bool>(0))
            .unwrap()
    );
}

#[tokio::test]
async fn bulk_selection_survives_folding_and_applies_only_visible_titles() {
    use crate::support::browser::{Browser, FACES};
    let Some(browser) = Browser::start(344, 830, "light").await else {
        return;
    };
    let w = World::start("bulk-fold").await;
    let a = w.add(526, "any", "none").await;
    let b = w.add(4000, "any", "none").await;
    let url = format!("http://{}", w.stack.serve.addr);
    browser.sign_in(&url, &w.visit.session).await;
    browser.goto(&format!("{url}/series")).await;
    browser
        .click("form[action$='/library/manage'] button")
        .await;
    browser
        .wait_for("document.getElementById('library-filter')", 10)
        .await;
    browser
        .eval("document.querySelector('#library-filter [name=title]').value='office'; true")
        .await;
    browser.click("#library-filter button").await;
    browser
        .wait_for("document.querySelectorAll('.bulk-pick').length===1", 10)
        .await;
    browser.click("#pick-page").await;
    browser.click("#library-changes summary").await;
    browser.eval("document.querySelector('#monitor').value='off'; document.querySelector('#monitor').dispatchEvent(new Event('change', {bubbles:true})); true").await;
    for face in FACES {
        browser.face(face).await;
        for (width, height) in [(344, 830), (854, 740), (740, 854), (344, 830)] {
            browser.call(serde_json::json!({"cmd":"viewport","width":width,"height":height,"mobile":true})).await;
            browser
                .assert_on_screen(&format!("edit library at {width}, {face}"))
                .await;
            assert_eq!(
                browser
                    .eval("document.querySelectorAll('.bulk-pick :checked').length")
                    .await,
                1
            );
            assert_eq!(
                browser
                    .eval("document.querySelector('#monitor').value")
                    .await,
                "off"
            );
            assert_eq!(
                browser
                    .eval("document.getElementById('library-selection').textContent.trim()")
                    .await,
                "1 selected"
            );
        }
    }
    browser.click("#library-changes button[type=submit]").await;
    browser
        .wait_for("document.body.innerText.includes('Updated · 1')", 10)
        .await;
    let monitored = |id| {
        w.db()
            .query_row("SELECT monitored FROM series WHERE id=?1", [id], |row| {
                row.get::<_, bool>(0)
            })
            .unwrap()
    };
    assert!(!monitored(a) && monitored(b));
    browser.assert_clean("bulk library edit").await;
}

#[tokio::test]
async fn editing_the_last_title_is_in_reach_after_scrolling_and_unfolding() {
    use crate::support::browser::{Browser, FACES};
    let Some(browser) = Browser::start(344, 830, "dark").await else {
        return;
    };
    let w = World::start("bulk-scroll").await;
    w.db().execute_batch(
        "WITH RECURSIVE numbers(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM numbers WHERE n<100)
         INSERT INTO series(tvmaze,title,status,folder,resolution,monitored,added)
         SELECT n,printf('Evening show %03d',n),'Ended',printf('Show %03d',n),'any',1,1 FROM numbers",
    ).unwrap();
    let url = format!("http://{}", w.stack.serve.addr);
    browser.sign_in(&url, &w.visit.session).await;
    browser.goto(&format!("{url}/series")).await;
    browser
        .click("form[action$='/library/manage'] button")
        .await;
    browser
        .wait_for("document.querySelectorAll('.bulk-pick').length === 100", 10)
        .await;
    browser.click(".bulk-pick:last-child input").await;
    for face in FACES {
        browser.face(face).await;
        for (width, height) in [(344, 830), (854, 740), (740, 344), (320, 704)] {
            browser.call(serde_json::json!({"cmd":"viewport","width":width,"height":height,"mobile":true})).await;
            browser
                .eval("window.scrollTo(0, document.body.scrollHeight); true")
                .await;
            let control = browser.eval(r#"(() => {
                const summary = document.querySelector('#library-changes summary');
                const box = summary.getBoundingClientRect();
                const rem = parseFloat(getComputedStyle(document.documentElement).fontSize);
                const last = document.querySelector('.bulk-pick:last-child input');
                const reachable = last.checked && box.top >= 0 && box.height <= 4 * rem
                    && box.bottom <= last.getBoundingClientRect().top
                    && summary.contains(document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2));
                return {reachable, height:box.height/rem, label:summary.innerText.trim()};
            })()"#).await;
            assert_eq!(control["reachable"], true, "{width} {face}: {control}");
            assert_eq!(control["label"], "Edit 1 selected");
            browser.click("#library-changes summary").await;
            browser.wait_for("document.querySelector('#monitor').getBoundingClientRect().top >= 0 && document.querySelector('#monitor').getBoundingClientRect().bottom <= innerHeight",10).await;
            browser.assert_on_screen("open editor").await;
            browser.click("#library-changes summary").await;
        }
    }
    browser
        .assert_clean("select the last of a hundred titles")
        .await;
}

#[tokio::test]
async fn cutoff_unmet_lists_only_monitored_files_below_the_target() {
    let world = World::start("series-cutoff").await;
    let id = world.add(526, "any", "all").await;
    let missing = world.get("/series/wanted").await.text();
    assert!(missing.contains("name=\"scope\" value=\"missing\""));
    let first = world.episode(id, 1, 1);
    world.give_file(first, "720p WEB-DL");
    world.give_file(world.episode(id, 1, 2), "1080p WEB-DL");
    let path = format!("/series/{id}/resolution");
    let rules = [
        ("resolution", "balanced"),
        ("upgrade", "1"),
        ("window", "30"),
    ];
    assert_eq!(world.htmx(&path, &rules).await.status, 204);
    let page = world.get("/series/wanted?cutoff=1").await.text();
    assert!(page.contains("1 below cutoff"), "{page}");
    assert!(page.contains("name=\"scope\" value=\"cutoff\""));
    let filtered = world
        .form(
            "/settings/library/manage",
            &[("source", "series"), ("scope", "cutoff")],
        )
        .await
        .text();
    assert!(filtered.contains("The Office"));
    assert!(filtered.contains("Upgrades on"));
    assert!(page.contains(&format!("/series/{id}#episode-{first}")));
    assert!(page.contains("720p WEB-DL") && page.contains("1080p"));
    world
        .htmx(&format!("/series/{id}/episode/{first}/unmonitor"), &[])
        .await;
    let filtered = world
        .form(
            "/settings/library/manage",
            &[("source", "series"), ("scope", "cutoff")],
        )
        .await
        .text();
    assert!(!filtered.contains("The Office"));
    assert!(
        world
            .get("/series/wanted?cutoff=1")
            .await
            .text()
            .contains("0 below cutoff")
    );
}

#[tokio::test]
async fn a_season_can_compare_releases_without_grabbing_one() {
    let world = World::with_releases("compare-season").await;
    let id = world.add(526, "2160p", "all").await;
    let page = world.get(&format!("/series/{id}")).await.text();
    assert!(
        support::markup::unescape(&page).contains("q=The+Office&cat=5000&season=1"),
        "{page}"
    );
    let req = world
        .visit
        .get("/search?q=The+Office&cat=5000&season=1&compare=show-1")
        .header("HX-Request", "true");
    let page = world.stack.serve.send(&req).await.text();
    assert!(page.contains("Outside profile"), "{page}");
    assert!(page.contains("2160p"));
    assert_eq!(
        world
            .db()
            .query_row("SELECT COUNT(*) FROM series_grab", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[tokio::test]
async fn the_series_gallery_shows_the_cast_and_exports_a_tvshow_nfo() {
    let world = World::start("series-gallery").await;
    world.tvmaze.set_shows(vec![
        FakeShow::new(8, "Abroad", Some("2021-01-01"))
            .actor("Miriam")
            .tvdb(901)
            .episode(1, 1, "Pilot", Some(now() - DAY)),
    ]);
    let id = world.add(8, "any", "none").await;
    let before = world.tvmaze.requests();
    let list = support::markup::unescape(&world.get("/series?sort=-missing").await.text());
    assert!(list.contains("/series?view=posters&sort=-missing"));
    let sorted =
        support::markup::unescape(&world.get("/series?view=posters&sort=-missing").await.text());
    assert!(sorted.contains("/series?sort=-missing"));
    assert!(sorted.contains(&format!("?view=posters&sort=-missing&preview={id}")));
    let grid = world.get("/series?view=posters").await.text();
    assert!(grid.contains("id=\"media-preview\"") && grid.contains("Miriam"));
    assert!(grid.contains(&format!("/series/{id}/poster")));
    let detail = world.get(&format!("/series/{id}")).await.text();
    assert!(detail.contains("Miriam") && detail.contains("/tvshow.nfo"));
    let nfo = world.get(&format!("/series/{id}/tvshow.nfo")).await;
    assert_eq!(nfo.status, 200);
    assert!(nfo.text().contains("<tvshow>") && nfo.text().contains("<name>Miriam</name>"));
    assert!(nfo.text().contains("901"));
    assert_eq!(world.tvmaze.requests(), before);
}

#[tokio::test]
async fn scene_rules_survive_reload_and_the_watcher_searches_the_mapped_episode() {
    let world = World::with_releases("scene-numbers").await;
    let id = world.add(526, "any", "none").await;
    let path = format!("/series/{id}/scene");
    let save = [("scene", "S01E01 = S01E02")];
    assert_eq!(world.form(&path, &save).await.status, 303);
    for invalid in ["S01E01 = S03E01", "S01E01 = XX"] {
        assert_eq!(world.form(&path, &[("scene", invalid)]).await.status, 400);
    }
    let page = world.get(&format!("/series/{id}")).await.text();
    assert!(page.contains(&format!("action=\"{path}\"")));
    assert!(page.contains("S01E01 = S01E02</textarea>"));
    let destination = world.episode(id, 1, 2);
    let episode = format!("/series/{id}/episode/{destination}");
    assert_eq!(
        world.htmx(&format!("{episode}/monitor"), &[]).await.status,
        200
    );
    world.htmx(&format!("{episode}/search"), &[]).await;
    const PATIENCE: Duration = Duration::from_secs(60);
    tokio::time::timeout(PATIENCE, async {
        while world.count("series_grab_episode") == 0 {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    let held: i64 = world
        .db()
        .query_row("SELECT episode FROM series_grab_episode", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(held, destination);
}

#[tokio::test]
async fn a_scene_exception_cannot_reassign_a_download_in_progress() {
    let world = World::with_news("scene-grab").await;
    let id = world.add(526, "any", "none").await;
    let path = format!("/series/{id}/scene");
    let job = world.paused_job("Release").await;
    world.grab(id, world.episode(id, 1, 1), &job);
    assert_eq!(
        world
            .form(&path, &[("scene", "S01E01 = S01E02")])
            .await
            .status,
        409
    );
}

#[tokio::test]
async fn a_partial_sonarr_copy_cannot_enable_monitoring_of_lost_files() {
    use support::origin::{Origin, Page};
    let source = Origin::start().await;
    source.set("/api/v3/qualityprofile", Page::ok(b"[]".to_vec()));
    let w = World::start("sonarr-partial").await;
    let dir = w.library.root.join("tv/The Office (2005)");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("Office.S01E01.mkv"), b"one").unwrap();
    let config = &w.stack.serve.config;
    let original = std::fs::read_to_string(config).unwrap();
    let new = format!(
        r#"{original}
[[app]]
name="Old shows"
kind="sonarr"
url="{}"
api_key="00112233445566778899aabbccddeeff"
fusenet_url="http://fusenet:7272"
category="tv"
sync="off"
"#,
        source.url("")
    );
    std::fs::write(config, new).unwrap();
    assert_eq!(w.form("/settings/reload/import", &[]).await.status, 303);
    let app = ("app", "Old shows");
    let catalog = serde_json::json!([{"tvdbId":73244,"path":"/remote/The Office (2005)","title":"The Office","monitored":true,"statistics":{"episodeFileCount":3},"seasons":[{"seasonNumber":1,"monitored":true}]}]);
    source.set(
        "/api/v3/series",
        Page::ok(serde_json::to_vec(&catalog).unwrap()),
    );
    let preview = w.form("/settings/library/catalogue", &[app]).await;
    assert_eq!(preview.status, 200, "{}", preview.text());
    let html = preview.text();
    let stamp = html
        .split_once("name=\"stamp\" value=\"")
        .unwrap()
        .1
        .split('"')
        .next()
        .unwrap();
    let answer = w
        .form(
            "/settings/library/migrate",
            &[app, ("pick", "0"), ("stamp", stamp), ("monitor", "yes")],
        )
        .await;
    assert!(answer.text().contains("Files missing"), "{}", answer.text());
    assert_eq!(
        w.db()
            .query_row("SELECT count(*) FROM series", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[tokio::test]
async fn episode_details_load_subtitles_in_place_on_first_open() {
    let Some(browser) = crate::support::browser::Browser::start(390, 844, "light").await else {
        return;
    };
    let world = World::with_news("series-media-panel").await;
    let id = world.add(526, "any", "all").await;
    let pilot = world.episode(id, 1, 1);
    world.give_file(pilot, "1080p WEB-DL");
    let dir = world.library().join("Season 01");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.mkv"), b"video").unwrap();
    std::fs::write(dir.join("a.es.srt"), b"one").unwrap();
    let url = format!("http://{}", world.stack.serve.addr);
    browser.sign_in(&url, &world.visit.session).await;
    browser.goto(&format!("{url}/series/{id}")).await;
    browser
        .eval("document.getElementById('season-1').open = true; true")
        .await;
    browser.click(".episode-panel > summary").await;
    browser
        .wait_for(
            "document.querySelector('.episode-panel .media-info')?.innerText.includes('a.es.srt')",
            5,
        )
        .await;
    assert_eq!(
        browser
            .eval("document.querySelector('.episode-panel .episode-detail dd').innerText")
            .await,
        "Season 01/a.mkv"
    );
    browser.assert_clean("episode media").await;
}

#[tokio::test]
async fn undo_upgrade_returns_an_adopted_episode_to_its_original_name_and_ownership() {
    let Some(browser) = crate::support::browser::Browser::start(360, 800, "dark").await else {
        return;
    };
    let indexer = IndexerServer::start(IndexerConfig::new(INDEXER_KEY, Vec::new()))
        .await
        .unwrap();
    let world = World::build_with_file(
        "series-undo",
        true,
        false,
        Some(indexer),
        "The.Office.S01E01.mkv",
    )
    .await;
    let episode =
        "The Office (2005)/Season 01/The Office (2005) - S01E01 - Pilot [720p WEB-DL].mkv";
    let old = world.library().join(episode);
    std::fs::create_dir_all(old.parent().unwrap()).unwrap();
    std::fs::write(&old, b"my original").unwrap();
    world
        .indexer
        .as_ref()
        .unwrap()
        .set_releases(vec![Release::episode(
            "The.Office",
            73_244,
            1,
            1,
            now() - DAY,
            world.stack.nzb.clone().into_bytes(),
        )]);
    let id = world.add(526, "1080p", "none").await;
    let pilot = world.episode(id, 1, 1);
    let base = format!("/series/{id}/episode/{pilot}");
    let answer = world.htmx(&format!("{base}/replace"), &[]).await;
    assert_eq!(answer.status, 200, "{}", answer.text());
    const PATIENCE: Duration = Duration::from_secs(90);
    tokio::time::timeout(PATIENCE, async {
        while !world
            .db()
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM replaced_file WHERE moved IS NOT NULL)",
                [],
                |r| r.get::<_, bool>(0),
            )
            .unwrap()
        {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("the imported episode displaced the old file");

    let page = world.get(&format!("/series/{id}")).await.text();
    assert!(
        page.contains(&format!("{base}/undo/1")),
        "missing episode undo"
    );
    let url = format!("http://{}", world.stack.serve.addr);
    browser.sign_in(&url, &world.visit.session).await;
    browser.goto(&format!("{url}/series/{id}")).await;
    browser
        .eval("document.getElementById('season-1').open = true")
        .await;
    let details = format!("#details-{pilot}");
    browser.click(&format!("{details} > summary")).await;
    for face in support::browser::FACES {
        browser.face(face).await;
        browser.assert_on_screen("episode with Undo upgrade").await;
    }
    browser
        .eval(&format!(
            "document.querySelector('{details} .undo-upgrade button').focus()"
        ))
        .await;
    browser.press("Enter").await;
    assert!(browser.question().await.contains(episode));
    browser.confirm().await;
    browser
        .wait_for(
            &format!("!document.querySelector('{details} .undo-upgrade')"),
            15,
        )
        .await;
    let activity = world.get(&format!("/series/{id}/activity")).await.text();
    assert_eq!(activity.matches("Upgrade undone").count(), 1);
    assert!(activity.contains("S01E01"));
    assert_eq!(
        browser
            .eval(&format!("document.querySelector('{details}').open"))
            .await,
        true
    );
    assert_eq!(
        browser
            .eval(&format!(
                "document.querySelector('{details} .episode-detail dd').textContent"
            ))
            .await,
        episode
    );
    assert_eq!(std::fs::read(old).unwrap(), b"my original");
    let restored: (String, bool, Option<String>) = world
        .db()
        .query_row(
            "SELECT file, file_placed, file_release FROM episode WHERE id = ?1",
            [pilot],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(restored, (episode.to_owned(), false, None));
    browser.assert_clean("restored episode").await;
}

#[tokio::test]
async fn episode_media_reads_the_recorded_file_and_refuses_a_linked_season() {
    let world = World::with_news("series-media").await;
    let id = world.add(526, "any", "all").await;
    let pilot = world.episode(id, 1, 1);
    world.give_file(pilot, "1080p WEB-DL");
    let path = format!("/series/{id}/episode/{pilot}/media");
    let page = world.get(&format!("/series/{id}")).await.text();
    assert!(page.contains(&format!("hx-post=\"{path}\"")));
    let dir = world.library().join("Season 01");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.mkv"), b"not a movie").unwrap();
    std::fs::write(dir.join("a.de.srt"), b"one").unwrap();
    std::fs::write(dir.join("another.srt"), b"two").unwrap();
    std::fs::write(dir.join("a.<b>.vtt"), b"three").unwrap();
    let info = world.htmx(&path, &[]).await.text();
    assert!(info.contains("a.de.srt") && info.contains("vtt"), "{info}");
    assert!(!info.contains("another.srt") && !info.contains("<b>"));
    let moved = world.library().join("moved");
    std::fs::rename(&dir, &moved).unwrap();
    std::os::unix::fs::symlink(moved, &dir).unwrap();
    assert!(!world.htmx(&path, &[]).await.text().contains("a.de.srt"));
}

#[tokio::test]
async fn an_additional_series_root_is_the_only_destination_of_the_watched_episode() {
    let indexer = IndexerServer::start(IndexerConfig::new(INDEXER_KEY, Vec::new()))
        .await
        .unwrap();
    let world = World::build_with_file(
        "extra-root-series",
        true,
        false,
        Some(indexer),
        "The.Office.S01E01.mkv",
    )
    .await;
    world
        .indexer
        .as_ref()
        .unwrap()
        .set_releases(vec![Release::episode(
            "The.Office",
            73_244,
            1,
            1,
            now() - DAY,
            world.stack.nzb.clone().into_bytes(),
        )]);
    let extra = Scratch::new("extra-root-tv");
    let path = extra.root.to_str().unwrap();
    let add = world
        .form(
            "/settings/library/roots",
            &[("source", "series"), ("path", path)],
        )
        .await;
    assert_eq!(add.status, 303, "{}", add.text());
    assert!(
        world
            .get("/series/add?q=Office")
            .await
            .text()
            .contains(path)
    );
    let answer = world
        .form("/series/add/526", &[("root", "1"), ("monitor", "all")])
        .await;
    assert_eq!(answer.status, 303, "{}", answer.text());
    const PATIENCE: Duration = Duration::from_secs(90);
    let file = tokio::time::timeout(PATIENCE, async {
        loop {
            let file: Option<String> = world
                .db()
                .query_row(
                    "SELECT file FROM episode WHERE season=1 AND number=1",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            if let Some(file) = file {
                break file;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    assert!(world.get("/series/1").await.text().contains(path));
    assert!(extra.root.join(&file).is_file());
    std::fs::write(extra.root.join(&file).with_extension("fr.srt"), b"Subtitle").unwrap();
    let episode = world.episode(1, 1, 1);
    let tracks = world
        .htmx(&format!("/series/1/episode/{episode}/media"), &[])
        .await;
    assert!(tracks.text().contains(".fr.srt"), "{}", tracks.text());
    assert!(!world.library.root.join("tv").join(&file).exists());
}

#[tokio::test]
async fn an_additional_root_scan_cannot_update_the_default_folder_with_the_same_name() {
    let world = World::start("extra-root-adopt").await;
    let extra = Scratch::new("extra-root-archive");
    let path = extra.root.to_str().unwrap();
    let roots = "/settings/library/roots";
    assert_eq!(
        world
            .form(roots, &[("source", "series"), ("path", path)])
            .await
            .status,
        303
    );
    let name = "The Office (2005)";
    for root in [world.library.root.join("tv"), extra.root.clone()] {
        std::fs::create_dir_all(root.join(name)).unwrap();
        std::fs::write(root.join(name).join("The.Office.S01E01.mkv"), b"episode").unwrap();
    }
    let fields = [("source", "series"), ("root", "1")];
    let preview = "/settings/library/preview";
    let html = world.form(preview, &fields).await.text();
    assert!(
        html.contains(path) && html.contains("value=\"526\""),
        "{html}"
    );
    let stamp = html
        .split_once("name=\"stamp\" value=\"")
        .unwrap()
        .1
        .split('"')
        .next()
        .unwrap();
    let apply = "/settings/library/apply";
    let mut picks = vec![
        ("source", "series"),
        ("stamp", stamp),
        ("pick", "0"),
        ("match-0", "526"),
    ];
    assert_eq!(world.form(apply, &picks).await.status, 409);
    picks.push(("root", "1"));
    let imported = world.form(apply, &picks).await;
    assert_eq!(imported.status, 200, "{}", imported.text());
    let known = world.form(preview, &fields).await.text();
    assert!(known.contains("Rescan · The Office"), "{known}");
    assert!(
        !world
            .form(preview, &fields[..1])
            .await
            .text()
            .contains("Rescan · The Office")
    );
    assert_eq!(
        world
            .db()
            .query_row("SELECT root_id FROM series", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert!(world.searches().is_empty());
}

#[tokio::test]
async fn library_adoption_checks_episode_numbers_and_rechecks_the_file_after_tvmaze_answers() {
    let w = World::start("library-stale-assignment").await;
    let folder = w.library.root.join("tv/The Office (2005)");
    std::fs::create_dir_all(&folder).unwrap();
    let video = folder.join("pilot.mkv");
    std::fs::write(&video, b"old").unwrap();
    let from = ("source", "series");
    let preview = w.form("/settings/library/preview", &[from]).await.text();
    let stamp = preview
        .split_once("name=\"stamp\" value=\"")
        .unwrap()
        .1
        .split('"')
        .next()
        .unwrap();
    let apply = "/settings/library/apply";
    let mut fields = [
        from,
        ("pick", "0"),
        ("match-0", "526"),
        ("stamp", stamp),
        ("episode-0-0", "S99E02"),
    ];
    let invalid = w.form(apply, &fields).await;
    assert!(!invalid.text().contains(">Imported<"), "{}", invalid.text());
    assert_eq!(w.count("series"), 0, "TVmaze has no season 99");

    fields[4].1 = "S01E01";
    w.tvmaze.set_faults(HttpFaults {
        hold: true,
        only: "/shows/526",
        ..HttpFaults::default()
    });
    let before = w.tvmaze.requests().len();
    let replace = async {
        const PATIENCE: Duration = Duration::from_secs(60);
        tokio::time::timeout(PATIENCE, async {
            while !w.tvmaze.requests()[before..]
                .iter()
                .any(|path| path.starts_with("/shows/526?"))
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        let replacement = folder.join("new.mkv");
        std::fs::write(&replacement, b"new").unwrap();
        std::fs::rename(replacement, &video).unwrap();
        w.tvmaze.set_faults(HttpFaults::default());
    };
    let (stale, ()) = tokio::join!(w.form(apply, &fields), replace);
    assert!(!stale.text().contains(">Imported<"), "{}", stale.text());
    assert_eq!(
        w.count("series"),
        0,
        "the replacement has the same name and byte count"
    );
    assert_eq!(std::fs::read(&video).unwrap(), b"new");
}

#[tokio::test]
async fn saved_release_profiles_copy_the_current_rules_between_shows_and_movies() {
    let world = World::start("named-release-profiles").await;
    let id = world.add(526, "any", "all").await;
    let show = format!("/series/{id}/resolution");
    let movie = "/movies/1/wish";
    world.db().execute_batch("INSERT INTO movie (tmdb,title,year,status,folder,resolution,monitored,added,refreshed) VALUES (603,'Quiet Harbor',2019,'Released','Quiet Harbor','any',0,unixepoch(),unixepoch())").unwrap();
    let rules = [
        ("resolution", "balanced"),
        ("upgrade", "1"),
        ("window", "30"),
        ("delay", "70"),
        ("formats", "+10 HEVC|x265\nreject group:BAD"),
        ("minimum", "5"),
    ];
    assert_eq!(world.htmx(&show, &rules).await.status, 204);
    let save = [("profile_action", "save"), ("profile_name", "Home <4K>")];
    let saved = world.form(&show, &save).await;
    assert_eq!(saved.status, 303, "{}", saved.text());
    assert_eq!(world.form(&show, &save).await.status, 409);
    assert_eq!(
        world
            .form(&show, &[("profile_action", "save"), ("profile_name", "  ")])
            .await
            .status,
        400
    );
    assert_eq!(
        world
            .form(
                movie,
                &[("profile_action", "save"), ("profile_name", "Default")]
            )
            .await
            .status,
        303
    );
    assert_eq!(
        world.htmx(&show, &[("resolution", "480p")]).await.status,
        204
    );
    let page = world.get("/movies/1").await.text();
    assert!(
        page.contains("Home &#60;4K&#62;") && page.contains("Apply profile"),
        "{page}"
    );
    let apply = [("profile_action", "apply"), ("profile_id", "1")];
    assert_eq!(world.form(movie, &apply).await.status, 303);
    let page = world.get("/movies/1").await.text();
    for expected in [
        "<option value=\"balanced\" selected>",
        "+10 HEVC|x265\nreject group:BAD",
        "name=\"delay\" value=\"70\"",
        "name=\"minimum\" value=\"5\"",
    ] {
        assert!(page.contains(expected), "{expected}");
    }
    let values = |table: &str| {
        world
            .db()
            .query_row(
                &format!("SELECT resolution,upgrade FROM {table}"),
                [],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?)),
            )
            .unwrap()
    };
    assert_eq!(
        values("movie"),
        (
            "balanced|30|70|0|0|5|+10 HEVC|x265\nreject group:BAD".to_owned(),
            true
        )
    );
    let default = world
        .db()
        .query_row(
            "SELECT id FROM release_profile WHERE name = 'Default'",
            [],
            |row| row.get::<_, i64>(0),
        )
        .unwrap()
        .to_string();
    assert_eq!(
        world
            .form(
                &show,
                &[("profile_action", "apply"), ("profile_id", &default)]
            )
            .await
            .status,
        303
    );
    assert_eq!(values("series"), ("any".to_owned(), false));
    assert_eq!(
        world
            .form(movie, &[("profile_action", "delete"), ("profile_id", "1")])
            .await
            .status,
        303
    );
    assert_eq!(world.form(&show, &apply).await.status, 404);
    assert_eq!(values("series"), ("any".to_owned(), false));
    assert!(values("movie").1);
    assert!(
        !world
            .get(&format!("/series/{id}"))
            .await
            .text()
            .contains("Home &#60;4K&#62;")
    );
}

#[tokio::test]
async fn below_cutoff_includes_only_known_files_scored_below_the_target() {
    let world = World::start("series-score-cutoff").await;
    let id = world.add(526, "any", "all").await;
    let first = world.episode(id, 1, 1);
    let second = world.episode(id, 1, 2);
    for episode in [first, second] {
        world.give_file(episode, "1080p WEB-DL");
    }
    let url = format!("/series/{id}/resolution");
    let rules = [
        ("resolution", "balanced"),
        ("upgrade", "1"),
        ("score_cutoff", "10"),
        ("formats", "+10 HEVC"),
    ];
    assert_eq!(world.htmx(&url, &rules).await.status, 204);
    let page = world.get(&format!("/series/{id}")).await.text();
    assert!(page.contains("name=\"score_cutoff\" value=\"10\""));
    let below = "/series/wanted?cutoff=1";
    world
        .db()
        .execute(
            "UPDATE episode SET file_release = NULL WHERE id IN (?1, ?2)",
            [first, second],
        )
        .unwrap();
    assert!(
        world.get(below).await.text().contains("0 below cutoff"),
        "unknown release"
    );
    world
        .db()
        .execute(
            "UPDATE episode SET file_release = 'The.Office.S01E01.1080p.WEB.x264-A' WHERE id = ?1",
            [first],
        )
        .unwrap();
    world
        .db()
        .execute(
            "UPDATE episode SET file_release = 'The.Office.S01E02.1080p.WEB.HEVC-B' WHERE id = ?1",
            [second],
        )
        .unwrap();
    let page = world.get(below).await.text();
    assert!(
        page.contains("1 below cutoff")
            && page.contains(&format!("#episode-{first}"))
            && page.contains("Score 0")
            && page.contains("Score 10"),
        "{page}"
    );
    assert_eq!(
        world
            .htmx(
                &url,
                &[
                    ("resolution", "balanced"),
                    ("upgrade", "1"),
                    ("formats", "+10 HEVC")
                ]
            )
            .await
            .status,
        204
    );
    assert!(world.get(below).await.text().contains("0 below cutoff"));
}

#[tokio::test]
async fn series_activity_shows_only_its_own_queued_download_and_episode() {
    let world = World::with_releases("series-activity").await;
    let _ = world.stack.call("mode=pause").await;
    let office = world.add(526, "any", "all").await;
    let other = world.add(4000, "any", "all").await;
    support::eventually("both shows have grabbed a release", || {
        world.count_where("series_grab", "series", &office.to_string()) > 0
            && world.count_where("series_grab", "series", &other.to_string()) > 0
    })
    .await;
    let show = world.get(&format!("/series/{office}")).await.text();
    assert!(show.contains(&format!("href=\"/series/{office}/activity\"")));
    let page = world.get(&format!("/series/{office}/activity")).await;
    assert_eq!(page.status, 200);
    let html = page.text();
    assert!(html.contains("The.Office") && html.contains("S01E01"));
    assert!(html.contains("/queue#job-SABnzbd_nzo_"));
    assert!(!html.contains("Severance"));
    assert_eq!(world.get("/series/999/activity").await.status, 404);
}

#[tokio::test]
async fn series_activity_names_a_rejected_release_of_this_show() {
    let world = World::with_releases("series-rejections").await;
    let office = world.add(526, "720p", "all").await;
    support::eventually("the series search finished", || {
        world.db().query_row("SELECT EXISTS(SELECT 1 FROM series_search WHERE series=?1 AND finished IS NOT NULL)",[office],|r|r.get(0)).unwrap()
    }).await;
    let page = world
        .get(&format!("/series/{office}/activity"))
        .await
        .text();
    assert!(
        page.contains("The.Office.S01E01.1080p") && page.contains("Outside profile"),
        "{page}"
    );
    assert!(!page.contains("Severance"));
    assert_eq!(
        world.count_where("series_grab", "series", &office.to_string()),
        0
    );
}

#[tokio::test]
async fn a_failed_episode_links_directly_to_its_shows_activity() {
    let world = World::with_releases("series-failed-activity").await;
    world.stack.news.set_faults(fusenet_testserver::Faults {
        missing: [world.stack.source.message_id(0, 1)].into(),
        ..Default::default()
    });
    let id = world.add(526, "any", "all").await;
    support::eventually("a failed episode", || {
        world
            .db()
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM job WHERE phase='finished' AND outcome='failed')",
                [],
                |row| row.get(0),
            )
            .unwrap()
    })
    .await;
    for path in ["/", "/system/status", "/history"] {
        let html = world.get(path).await.text();
        assert!(
            html.contains(&format!("href=\"/series/{id}/activity\"")),
            "{path} must link to show activity"
        );
    }
}

#[tokio::test]
async fn preview_scores_real_files_without_saving_or_reopening_old_and_unmonitored_episodes() {
    let world = World::start("series-profile-impact").await;
    let id = world.add(526, "1080p", "all").await;
    let path = format!("/series/{id}/resolution");
    let db = world.db();
    for (season, episode, age, monitored) in [
        (1, 1, DAY, true),
        (1, 2, 60 * DAY, true),
        (2, 1, DAY, false),
    ] {
        let number = world.episode(id, season, episode);
        world.give_file(number, "1080p WEB-DL");
        db.execute(
            "UPDATE episode SET file_first=?1, monitored=?2, file_release=?3 WHERE id=?4",
            params![
                now() - age,
                monitored,
                format!("The.Office.S{season:02}E{episode:02}.1080p.WEB-DL.H264-ABC"),
                number
            ],
        )
        .unwrap();
    }
    let draft = [
        ("resolution", "balanced"),
        ("upgrade", "1"),
        ("codec", "hevc"),
        ("range", "hdr10"),
        ("audio", "atmos"),
        ("language", "en"),
        ("smaller", "1"),
        ("score_cutoff", "5"),
        ("formats", "+3 group:ABC"),
    ];
    let preview = [
        ("profile_action", "preview"),
        (
            "sample",
            "The.Office.S01E01.1080p.ENG.HDR10.Atmos.HEVC-ABC{{private-password}}",
        ),
    ];
    let example = world
        .htmx(&path, &[draft.as_slice(), &preview].concat())
        .await;
    assert_eq!(example.status, 200, "{}", example.text());
    let impact = example.text();
    for phrase in [
        "3 files",
        "Upgrade searches",
        "0 → 1",
        "S01E01",
        "0 → 23",
        "S01E02",
        "Unmonitored",
    ] {
        assert!(impact.contains(phrase), "{phrase}: {impact}");
    }
    assert!(!impact.contains("private-password"));
    let saved = || {
        db.query_row("SELECT resolution FROM series WHERE id=?1", [id], |row| {
            row.get::<_, String>(0)
        })
        .unwrap()
    };
    assert_eq!(saved(), "1080p");
    assert_eq!(
        world
            .htmx(&path, &[("resolution", "any"), ("codec", "bogus")])
            .await
            .status,
        400
    );
    assert_eq!(saved(), "1080p");
    assert_eq!(world.form(&path, &draft).await.status, 303);
    assert!(saved().contains("@5:0~hevc,hdr10,atmos,en,small|+3 group:ABC"));
    let cutoff = world.get("/series/wanted?cutoff=1").await.text();
    assert!(cutoff.contains("2 below cutoff"), "{cutoff}");
    let save = [("profile_action", "save"), ("profile_name", "Home theater")];
    assert_eq!(world.form(&path, &save).await.status, 303);
    assert_eq!(
        world.form(&path, &[("resolution", "any")]).await.status,
        303
    );
    let check = [("profile_action", "preview_saved"), ("profile_id", "1")];
    let what = world.htmx(&path, &check).await;
    assert_eq!(what.status, 200, "{}", what.text());
    assert!(what.text().contains("0 → 1"));
    assert_eq!(saved(), "any");
    db.execute("DELETE FROM release_profile", []).unwrap();
    assert_eq!(world.htmx(&path, &check).await.status, 404);
    assert_eq!(saved(), "any");
}

fn import_check(html: &str) -> &str {
    html.split_once("name=\"check\" value=\"")
        .unwrap()
        .1
        .split('"')
        .next()
        .unwrap()
}

async fn import_screens(browser: &crate::support::browser::Browser) {
    for (width, height) in [(768, 876), (344, 780)] {
        browser
            .call(serde_json::json!({"cmd":"viewport","width":width,"height":height,"mobile":true}))
            .await;
        for face in crate::support::browser::FACES {
            browser.face(face).await;
            browser.assert_on_screen("manual import").await;
        }
    }
}

async fn unmatched_download(name: &str) -> (World, String, PathBuf, i64) {
    unmatched_release(name, false).await
}

async fn unmatched_release(name: &str, pack: bool) -> (World, String, PathBuf, i64) {
    unmatched_files(
        name,
        pack,
        vec![
            ("Disc.A.S01E07.mkv", 300_000),
            ("Disc.A.S01E07.en.forced.srt", 2000),
            ("Disc.B.S01E08.mp4", 250_000),
            ("sample.mkv", 2_000),
        ],
    )
    .await
}

async fn unmatched_files(
    name: &str,
    pack: bool,
    files: Vec<(&'static str, usize)>,
) -> (World, String, PathBuf, i64) {
    let indexer = IndexerServer::start(IndexerConfig::new(INDEXER_KEY, vec![]))
        .await
        .unwrap();
    let world = World::build_with_files(name, true, false, Some(indexer), files).await;
    let nzb = world.stack.nzb.clone().into_bytes();
    let release = if pack {
        let title = "The.Office.S01.1080p.WEB.h264-FUSE";
        let mut release = Release::new(title, title, now() - DAY, 3_000_000_000, nzb);
        release.item.ids.tvdb = Some(73_244);
        release.item.attrs = vec![("season".to_owned(), "S01".to_owned())];
        release
    } else {
        Release::episode("The.Office", 73_244, 1, 1, now() - DAY, nzb)
    };
    world.indexer.as_ref().unwrap().set_releases(vec![release]);
    let series = world.add(526, "1080p", "all").await;
    let episode = world.episode(series, 1, 1);
    let (job, folder): (String, String) = tokio::time::timeout(Duration::from_secs(90), async {
        let mut poll = tokio::time::interval(Duration::from_millis(25));
        loop {
            poll.tick().await;
            let found = world.db().query_row(
                "SELECT j.nzo_id,j.storage FROM job j JOIN series_grab g USING(nzo_id)
                 WHERE j.outcome='completed' AND g.outcome LIKE 'no video for %'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            );
            if let Ok(found) = found {
                break found;
            }
        }
    })
    .await
    .unwrap();
    (world, job, PathBuf::from(folder), episode)
}

#[tokio::test]
async fn manual_import_chooses_a_video_from_attention_after_restart() {
    use crate::support::browser::Browser;
    let Some(browser) = Browser::start(344, 780, "dark").await else {
        return;
    };
    let (mut world, job, folder, episode) = unmatched_download("recover-series").await;
    assert!(world.stack.serve.stop().await.success());
    world.stack.serve.restart().await;
    let open = format!("/system/recover?job={job}");
    for path in ["/", "/system/status"] {
        assert!(world.get(path).await.text().contains(&open), "{path}");
    }
    let html = world.get(&open).await.text();
    assert!(html.contains("Disc.A.S01E07.mkv") && html.contains("Disc.B.S01E08.mp4"));
    assert!(!html.contains("sample.mkv"));
    assert!(html.contains("S01E01") && html.contains("Pilot"));
    let first = folder.join("Disc.A.S01E07.mkv");
    let second = folder.join("Disc.B.S01E08.mp4");
    let bytes = std::fs::read(&second).unwrap();
    let url = world.origin();
    browser.sign_in(&url, &world.visit.session).await;
    browser.goto(&format!("{url}/system/status")).await;
    browser.click(&format!("a[href='{open}']")).await;
    browser
        .wait_for("!!document.querySelector('#recover-video')", 20)
        .await;
    browser.click("details.schedule-more > summary").await;
    import_screens(&browser).await;
    browser
        .eval("document.getElementById('recover-video').selectedIndex = 1")
        .await;
    browser.click("#preview-import").await;
    browser
        .wait_for("!!document.querySelector('#confirm-import')", 20)
        .await;
    assert!(
        browser
            .eval("document.querySelector('main').innerText.includes('Pilot')")
            .await
            .as_bool()
            .unwrap()
    );
    import_screens(&browser).await;
    assert!(second.is_file(), "preview does not move the video");
    browser.click("#confirm-import").await;
    browser
        .wait_for("location.pathname.startsWith('/series/')", 20)
        .await;
    let file: String = world
        .db()
        .query_row("SELECT file FROM episode WHERE id=?1", [episode], |r| {
            r.get(0)
        })
        .unwrap();
    assert!(file.contains("S01E01") && file.ends_with(".mp4"), "{file}");
    assert_eq!(std::fs::read(world.library().join(file)).unwrap(), bytes);
    assert!(first.is_file() && !second.exists());
    assert!(!world.get("/system/status").await.text().contains(&open));
    browser.assert_clean("manual import").await;
}

#[tokio::test]
async fn manual_import_rechecks_the_video_target_and_owner_on_confirmation() {
    use std::fs;
    use std::os::unix::fs::symlink;
    let (world, job, folder, episode) = unmatched_download("recover-checks").await;
    let target = format!("episode-{episode}");
    let preview = format!("/system/recover?job={job}&video=0&target={target}");
    let page = world.get(&preview).await;
    assert_eq!(page.status, 200, "{}", page.text());
    let html = page.text();
    let check = import_check(&html);
    let apply = "/system/recover";
    let fields = [
        ("job", job.as_str()),
        ("video", "0"),
        ("target", &target),
        ("check", check),
    ];
    let unsafe_file = [
        ("job", job.as_str()),
        ("video", "../a.mkv"),
        ("target", &target),
        ("check", check),
    ];
    assert_eq!(world.form(apply, &unsafe_file).await.status, 409);
    let wrong = [
        ("job", job.as_str()),
        ("video", "1"),
        ("target", &target),
        ("check", check),
    ];
    assert_eq!(world.form(apply, &wrong).await.status, 409);
    let source = folder.join("Disc.A.S01E07.mkv");
    let original = fs::read(&source).unwrap();
    let show = world.library().join("The Office (2005)");
    let outside = Scratch::new("recover-elsewhere");
    symlink(&outside.root, &show).unwrap();
    assert_eq!(world.form(apply, &fields).await.status, 409);
    assert_eq!(fs::read_dir(&outside.root).unwrap().count(), 0);
    fs::remove_file(&show).unwrap();
    let season = show.join("Season 01");
    fs::create_dir_all(&season).unwrap();
    let name = html
        .split_once("id=\"recover-path\"")
        .unwrap()
        .1
        .split_once('>')
        .unwrap()
        .1
        .split('<')
        .next()
        .unwrap();
    let destination = world.library().join(name);
    fs::write(&destination, b"other").unwrap();
    assert_eq!(world.form(apply, &fields).await.status, 409);
    assert_eq!(fs::read(&destination).unwrap(), b"other");
    fs::remove_file(&destination).unwrap();
    assert_eq!(fs::read(&source).unwrap(), original);
    fs::remove_file(&source).unwrap();
    symlink(folder.join("Disc.B.S01E08.mp4"), &source).unwrap();
    assert_eq!(world.form(apply, &fields).await.status, 409);
    fs::remove_file(&source).unwrap();
    fs::write(&source, vec![42; original.len()]).unwrap();
    assert_eq!(world.form(apply, &fields).await.status, 409);
    assert!(!destination.exists());
    assert_eq!(fs::read(&source).unwrap(), vec![42; original.len()]);
    assert_eq!(
        world
            .form("/system/recover/dismiss", &[("job", &job)])
            .await
            .status,
        303
    );
    assert!(
        !world
            .get("/system/status")
            .await
            .text()
            .contains(&format!("/system/recover?job={job}"))
    );
    assert!(source.is_file());
}

#[cfg(feature = "crash-points")]
async fn crash_import(world: &mut World, job: &str, episode: i64, point: &str) {
    use std::os::unix::process::ExitStatusExt;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    assert!(world.stack.serve.stop().await.success());
    world.stack.serve.set_env("FUSENET_CRASH_AT", point);
    world.stack.serve.restart().await;
    let target = format!("episode-{episode}");
    let preview = format!("/system/recover?job={job}&video=0&target={target}");
    let html = world.get(&preview).await.text();
    let check = import_check(&html);
    let body = format!("job={job}&video=0&target={target}&check={check}");
    let request = world
        .visit
        .htmx(&world.stack, "/system/recover")
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(body.as_bytes().to_vec());
    let addr = world.stack.serve.addr;
    let mut wire = tokio::net::TcpStream::connect(addr).await.unwrap();
    wire.write_all(&request.head(&addr.to_string()))
        .await
        .unwrap();
    wire.write_all(body.as_bytes()).await.unwrap();
    let mut reply = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(45), wire.read_to_end(&mut reply))
        .await
        .unwrap();
    assert!(
        reply.is_empty(),
        "{point}: {}",
        String::from_utf8_lossy(&reply)
    );
    assert_eq!(world.stack.serve.exit_status().await.signal(), Some(6));
    let reserved: String = world
        .db()
        .query_row(
            "SELECT target FROM manual_import WHERE nzo_id=?1",
            [job],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(reserved, target);
    world.stack.serve.set_env("FUSENET_CRASH_AT", "");
}

#[cfg(feature = "crash-points")]
#[tokio::test]
async fn a_crash_during_manual_import_keeps_a_conflict_until_the_operator_stops_recovery() {
    let (mut world, job, folder, episode) = unmatched_download("recover-stop").await;
    let source = folder.join("Disc.A.S01E07.mkv");
    let original = std::fs::read(&source).unwrap();
    crash_import(&mut world, &job, episode, "after_manual_claim").await;
    // Another catalogue operation takes the episode before restart.
    world.give_file(episode, "720p WEB-DL");
    world.stack.serve.restart().await;
    let open = format!("/system/recover?job={job}");
    let pending = world.get(&open).await.text();
    assert!(pending.contains("Stop recovery") && pending.contains("Pilot"));
    let check = import_check(&pending);
    let series: i64 = world
        .db()
        .query_row("SELECT series FROM episode WHERE id=?1", [episode], |r| {
            r.get(0)
        })
        .unwrap();
    let show = format!("/series/{series}/remove");
    let history = format!("/history/{job}/delete/files");
    assert_eq!(world.form(&show, &[]).await.status, 409);
    assert_eq!(world.form(&history, &[]).await.status, 409);
    for selection in [&job[..], "all"] {
        world
            .stack
            .call(&format!(
                "mode=history&name=delete&value={selection}&archive=0&del_files=1"
            ))
            .await;
        assert_eq!(world.count_where("job", "nzo_id", &job), 1);
        assert_eq!(std::fs::read(&source).unwrap(), original);
    }
    let dismiss = "/system/recover/dismiss";
    assert_eq!(world.form(dismiss, &[("job", &job)]).await.status, 409);
    assert_eq!(
        world
            .form(dismiss, &[("job", &job), ("check", "outdated")])
            .await
            .status,
        409
    );
    assert_eq!(
        world
            .form(dismiss, &[("job", &job), ("check", check)])
            .await
            .status,
        303
    );
    assert_eq!(world.get(&open).await.status, 409);
    assert_eq!(std::fs::read(source).unwrap(), original);
    let target: Option<String> = world
        .db()
        .query_row(
            "SELECT target FROM manual_import WHERE nzo_id=?1",
            [&job],
            |r| r.get(0),
        )
        .unwrap();
    assert!(target.is_none());
    assert_eq!(world.form(&show, &[]).await.status, 303);
    world
        .stack
        .call(&format!("mode=history&name=delete&value={job}&archive=0"))
        .await;
    assert_eq!(world.count_where("job", "nzo_id", &job), 0);
}

#[cfg(feature = "crash-points")]
#[tokio::test]
async fn a_crash_during_manual_import_resumes_only_the_confirmed_video() {
    use std::fs;
    for (point, cross) in [
        ("after_manual_claim", false),
        ("after_manual_move", false),
        #[cfg(target_os = "linux")]
        ("after_manual_copy", true),
        #[cfg(target_os = "linux")]
        ("after_manual_move", true),
    ] {
        let (mut world, job, folder, original_episode) = unmatched_download("recover-crash").await;
        let (extra, episode): (Option<Scratch>, i64) = match cross {
            #[cfg(target_os = "linux")]
            true => {
                let Some((root, id)) = another_disk(&world).await else {
                    continue;
                };
                (Some(root), id)
            }
            _ => (None, original_episode),
        };
        let library = extra
            .as_ref()
            .map_or_else(|| world.library(), |root| root.root.clone());
        let first = folder.join("Disc.A.S01E07.mkv");
        let original = fs::read(&first).unwrap();
        let subtitle = first.with_extension("en.forced.srt");
        let captions = fs::read(&subtitle).unwrap();
        let second = folder.join("Disc.B.S01E08.mp4");
        let other = fs::read(&second).unwrap();
        crash_import(&mut world, &job, episode, point).await;
        assert_eq!(first.is_file(), cross || point == "after_manual_claim");
        let pending = |world: &World| {
            world
                .db()
                .query_row(
                    "SELECT count(*) FROM manual_import WHERE pending IS NOT NULL",
                    [],
                    |r| r.get::<_, i64>(0),
                )
                .unwrap()
        };
        assert_eq!(pending(&world), 1);
        let published = point == "after_manual_move";
        if published {
            world
                .db()
                .execute(
                    "UPDATE episode SET title='Revised title' WHERE id=?1",
                    [episode],
                )
                .unwrap();
        }
        if cross && published {
            // The destination can be offline for a restart. A different grab
            // proves that the watcher ran and was free to settle other jobs.
            let missing = "SABnzbd_nzo_deadbeef";
            let owner: i64 = world
                .db()
                .query_row(
                    "SELECT series FROM episode WHERE id=?1",
                    [original_episode],
                    |r| r.get(0),
                )
                .unwrap();
            world.grab_of_a_job_that_is_gone(owner, world.episode(owner, 2, 1), missing, "Gone");
            let offline = library.with_extension("away");
            fs::rename(&library, &offline).unwrap();
            world.stack.serve.restart().await;
            support::eventually("other grabs still settle with a library offline", || {
                world.is_settled(missing)
            })
            .await;
            let waiting = pending(&world);
            let html = world
                .get(&format!("/system/recover?job={job}"))
                .await
                .text();
            assert!(world.stack.serve.stop().await.success());
            // The empty directory under an unmounted disk can be present too.
            fs::create_dir(&library).unwrap();
            let another = "SABnzbd_nzo_deadbee2";
            world.grab_of_a_job_that_is_gone(
                owner,
                world.episode(owner, 1, 2),
                another,
                "Gone too",
            );
            world.stack.serve.restart().await;
            support::eventually("the watcher checked an empty mount point", || {
                world.is_settled(another)
            })
            .await;
            let again = pending(&world);
            let wrong_disk = world
                .get(&format!("/system/recover?job={job}"))
                .await
                .text();
            assert!(world.stack.serve.stop().await.success());
            assert!(!library.join("Sherlock (2010)").exists());
            fs::remove_dir(&library).unwrap();
            fs::rename(&offline, &library).unwrap();
            assert_eq!(waiting, 1, "a missing mount cannot cancel the claim");
            assert_eq!(again, 1, "an empty mount point cannot cancel the claim");
            for page in [html, wrong_disk] {
                assert!(page.contains("Import pending") && !page.contains("id=\"preview-import\""));
                assert!(page.contains("The Six Thatchers") && page.contains("S04E01"));
            }
        }
        if published {
            // Someone has republished a different video under the old name.
            // Only the verified library file goes in the catalogue.
            fs::write(&first, b"another download").unwrap();
        }
        world.stack.serve.restart().await;
        tokio::time::timeout(Duration::from_secs(90), async {
            let mut poll = tokio::time::interval(Duration::from_millis(25));
            while pending(&world) != 0 || first.exists() && !published {
                poll.tick().await;
            }
        })
        .await
        .unwrap();
        let file: String = world
            .db()
            .query_row("SELECT file FROM episode WHERE id=?1", [episode], |r| {
                r.get(0)
            })
            .unwrap();
        if published {
            assert!(
                file.contains(if cross { "The Six Thatchers" } else { "Pilot" }),
                "{file}"
            );
            assert!(!file.contains("Revised title"));
        }
        assert_eq!(fs::read(library.join(&file)).unwrap(), original);
        assert_eq!(
            fs::read(library.join(file).with_extension("en.forced.srt")).unwrap(),
            captions
        );
        assert!(!subtitle.exists());
        assert_eq!(fs::read(second).unwrap(), other);
        if published {
            assert_eq!(fs::read(first).unwrap(), b"another download");
        } else {
            assert!(!first.exists());
        }
        assert_eq!(
            world
                .get("/system/status")
                .await
                .text()
                .contains(&format!("/system/recover?job={job}")),
            cross
        );
    }
}

#[tokio::test]
async fn manual_import_can_pick_another_show_and_rejects_a_target_taken_since_preview() {
    let (w, job, folder, original) = unmatched_download("recover-alt").await;
    let other = w.add(527, "any", "none").await;
    let downsize = w.episode(other, 1, 1);
    let target = format!("episode-{downsize}");
    let open = format!("/system/recover?job={job}");
    let matches = w.get(&format!("{open}&find=1&q=Downsize")).await;
    assert_eq!(matches.status, 200, "{}", matches.text());
    assert!(matches.text().contains(&target));
    assert!(
        !matches
            .text()
            .contains(&format!("value=\"episode-{original}\""))
    );
    let preview = w
        .get(&format!("{open}&video=1&target={target}"))
        .await
        .text();
    let check = import_check(&preview);
    let fields = [
        ("job", job.as_str()),
        ("target", &target),
        ("video", "1"),
        ("check", check),
    ];
    let taken = w.library().join("Season 01");
    std::fs::create_dir_all(&taken).unwrap();
    std::fs::write(taken.join("a.mkv"), [0; 1000]).unwrap();
    w.give_file(downsize, "720p WEB-DL");
    assert_eq!(w.form("/system/recover", &fields).await.status, 409);
    let source = folder.join("Disc.B.S01E08.mp4");
    let bytes = std::fs::read(&source).unwrap();
    let id = w.add(335, "any", "none").await;
    let ep = w.episode(id, 4, 1);
    let other = format!("episode-{ep}");
    let preview = w
        .get(&format!("{open}&video=1&target={other}"))
        .await
        .text();
    let check = import_check(&preview);
    let saved = w
        .form(
            "/system/recover",
            &[
                ("job", &job),
                ("target", &other),
                ("video", "1"),
                ("check", check),
            ],
        )
        .await;
    assert_eq!(saved.status, 303, "{}", saved.text());
    let file = |row: i64| {
        w.db()
            .query_row("SELECT file FROM episode WHERE id=?1", [row], |r| {
                r.get::<_, Option<String>>(0)
            })
            .unwrap()
    };
    let path = file(ep).unwrap();
    assert!(path.contains("Sherlock") && path.contains("S04E01"));
    assert_eq!(std::fs::read(w.library().join(path)).unwrap(), bytes);
    assert_eq!(file(downsize).as_deref(), Some("Season 01/a.mkv"));
    assert!(file(original).is_none());
    assert!(!source.exists());
    assert!(w.get(&open).await.text().contains("Disc.A.S01E07.mkv"));
    assert!(!w.get(&open).await.text().contains("Disc.B.S01E08.mp4"));
}

#[cfg(target_os = "linux")]
async fn another_disk(w: &World) -> Option<(Scratch, i64)> {
    use std::os::unix::fs::MetadataExt;
    let device = w.library().metadata().unwrap().dev();
    let Some(disk) = ["/dev/shm", "/tmp"]
        .iter()
        .map(std::path::Path::new)
        .find(|path| path.metadata().is_ok_and(|info| info.dev() != device))
    else {
        eprintln!("no second filesystem for a manual import");
        return None;
    };
    let root = disk.join(w.library.root.file_name().unwrap());
    std::fs::create_dir(&root).unwrap();
    let extra = Scratch { root };
    let episode = show_in_extra_root(w, &extra).await;
    Some((extra, episode))
}

async fn show_in_extra_root(w: &World, extra: &Scratch) -> i64 {
    let path = extra.root.to_str().unwrap();
    let add = w
        .form(
            "/settings/library/roots",
            &[("source", "series"), ("path", path)],
        )
        .await;
    assert_eq!(add.status, 303, "{}", add.text());
    let show = w
        .form("/series/add/335", &[("root", "1"), ("monitor", "none")])
        .await;
    assert_eq!(show.status, 303, "{}", show.text());
    let id = show
        .header("location")
        .unwrap()
        .trim_start_matches("/series/")
        .parse()
        .unwrap();
    w.episode(id, 4, 1)
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn manual_import_hands_the_chosen_video_to_a_title_on_another_disk() {
    let (w, job, folder, _) = unmatched_download("recover-other-disk").await;
    let Some((extra, episode)) = another_disk(&w).await else {
        return;
    };
    let source = folder.join("Disc.A.S01E07.mkv");
    let original = std::fs::read(&source).unwrap();
    let subtitle = source.with_extension("en.forced.srt");
    let captions = std::fs::read(&subtitle).unwrap();
    let target = format!("episode-{episode}");
    let html = w
        .get(&format!(
            "/system/recover?job={job}&video=0&target={target}"
        ))
        .await
        .text();
    let check = import_check(&html);
    let answer = w
        .form(
            "/system/recover",
            &[
                ("job", &job),
                ("video", "0"),
                ("target", &target),
                ("check", check),
            ],
        )
        .await;
    assert_eq!(answer.status, 303, "{}", answer.text());
    assert!(!source.exists());
    let path: String = w
        .db()
        .query_row("SELECT file FROM episode WHERE id=?1", [episode], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(std::fs::read(extra.root.join(&path)).unwrap(), original);
    assert_eq!(
        std::fs::read(extra.root.join(&path).with_extension("en.forced.srt")).unwrap(),
        captions
    );
    assert!(!subtitle.exists());
    assert!(!w.library().join(path).exists());
}

#[tokio::test]
async fn manual_import_refuses_a_different_disk_under_the_previewed_root() {
    let (w, job, folder, _) = unmatched_download("recover-replaced-root").await;
    let extra = Scratch::new("recover-root");
    let episode = show_in_extra_root(&w, &extra).await;
    let source = folder.join("Disc.A.S01E07.mkv");
    let original = std::fs::read(&source).unwrap();
    let target = format!("episode-{episode}");
    let html = w
        .get(&format!(
            "/system/recover?job={job}&video=0&target={target}"
        ))
        .await
        .text();
    let check = import_check(&html);
    let held = extra.root.with_extension("away");
    std::fs::rename(&extra.root, &held).unwrap();
    std::fs::create_dir(&extra.root).unwrap();
    let old = Scratch { root: held };
    let answer = w
        .form(
            "/system/recover",
            &[
                ("job", &job),
                ("video", "0"),
                ("target", &target),
                ("check", check),
            ],
        )
        .await;
    assert_eq!(answer.status, 409);
    assert_eq!(std::fs::read(source).unwrap(), original);
    for root in [extra, old] {
        assert!(!root.root.join("Sherlock (2010)").exists());
    }
}

#[tokio::test]
async fn manual_import_forgets_a_removed_owner_and_leaves_its_files() {
    let (world, job, folder, episode) = unmatched_download("recover-unwatch").await;
    let id: i64 = world
        .db()
        .query_row("SELECT series FROM episode WHERE id=?1", [episode], |r| {
            r.get(0)
        })
        .unwrap();
    let source = folder.join("Disc.A.S01E07.mkv");
    let original = std::fs::read(&source).unwrap();
    assert_eq!(world.count("manual_import"), 1);
    assert_eq!(
        world
            .form(&format!("/series/{id}/remove"), &[])
            .await
            .status,
        303
    );
    assert_eq!(world.count("manual_import"), 0);
    assert_eq!(
        world
            .get(&format!("/system/recover?job={job}"))
            .await
            .status,
        409
    );
    assert_eq!(std::fs::read(source).unwrap(), original);
}

#[tokio::test]
async fn manual_import_keeps_a_pack_available_until_all_its_episodes_are_filed() {
    let (w, job, folder, first) = unmatched_release("recover-pack", true).await;
    let second = w
        .db()
        .query_row(
            "SELECT id FROM episode WHERE season=1 AND number=2",
            [],
            |r| r.get::<_, i64>(0),
        )
        .unwrap();
    let open = format!("/system/recover?job={job}");
    let a = "Disc.A.S01E07.mkv";
    let b = "Disc.B.S01E08.mp4";
    let first_page = w.get(&open).await.text();
    assert!(first_page.contains("Pilot") && first_page.contains("Diversity Day"));
    for (id, name) in [(first, a), (second, b)] {
        let target = format!("episode-{id}");
        let preview = w
            .get(&format!("{open}&video=0&target={target}"))
            .await
            .text();
        assert!(preview.contains(name));
        let check = import_check(&preview);
        let bytes = std::fs::read(folder.join(name)).unwrap();
        let saved = w
            .form(
                "/system/recover",
                &[
                    ("job", &job),
                    ("target", &target),
                    ("video", "0"),
                    ("check", check),
                ],
            )
            .await;
        assert_eq!(saved.status, 303, "{}", saved.text());
        let file: String = w
            .db()
            .query_row("SELECT file FROM episode WHERE id=?1", [id], |r| r.get(0))
            .unwrap();
        assert_eq!(std::fs::read(w.library().join(file)).unwrap(), bytes);
        let next = w.get(&open).await;
        if id == first {
            assert_eq!(next.status, 200);
            assert!(!next.text().contains(a) && next.text().contains(b));
            assert!(!next.text().contains("Pilot") && next.text().contains("Diversity Day"));
            assert_eq!(w.count("series_block"), 1);
        } else {
            assert_eq!(next.status, 409);
            assert_eq!(w.count("series_block"), 0);
            let outcome: String = w
                .db()
                .query_row(
                    "SELECT outcome FROM series_grab WHERE nzo_id=?1",
                    [&job],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(outcome, "imported");
        }
    }
}

#[tokio::test]
async fn pack_review_matches_short_names_and_moves_only_confirmed_episodes() {
    let (w, job, folder, first) = unmatched_files(
        "pack-short",
        true,
        vec![
            ("01.mkv", 300_000),
            ("01.en.forced.srt", 1_024),
            ("Episode 02 - Diversity Day.mp4", 250_000),
            ("sample.mkv", 2_000),
            ("Extras.mkv", 20_000),
            ("Episode 02 - Outtakes.mkv", 20_000),
        ],
    )
    .await;
    let second: i64 = w
        .db()
        .query_row(
            "SELECT id FROM episode WHERE season=1 AND number=2",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let a = format!("episode-{first}");
    let b = format!("episode-{second}");
    let open = format!("/system/recover?job={job}");
    let html = w.get(&open).await.text();
    assert!(html.contains("Review season pack"), "{html}");
    for (n, key) in [(0, &a), (1, &b)] {
        let row = html
            .split_once(&format!("name=\"assign-{n}\""))
            .unwrap()
            .1
            .split_once("</select>")
            .unwrap()
            .0;
        assert!(row.contains(&format!("value=\"{key}\" selected")), "{row}");
    }
    assert!(!html.contains("sample.mkv"));
    let single = w.get(&format!("{open}&video=0&target={a}")).await.text();
    assert!(
        single.contains("Subtitles · 1"),
        "missing subtitle count on the single preview"
    );
    let review = "/system/recover/preview-pack";
    let apply = "/system/recover/import-pack";
    let repeated = w
        .form(review, &[("job", &job), ("assign-0", &a), ("assign-1", &a)])
        .await;
    assert_eq!(repeated.status, 409);
    let preview = w
        .form(review, &[("job", &job), ("assign-0", &a), ("assign-1", &b)])
        .await;
    assert_eq!(preview.status, 200, "{}", preview.text());
    let html = preview.text();
    assert!(html.contains("Pilot") && html.contains("Diversity Day"));
    assert!(!html.contains("Extras.mkv"));
    assert_eq!(html.matches("Subtitles · 1").count(), 1);
    let subtitle = std::fs::read(folder.join("01.en.forced.srt")).unwrap();
    let choices: Vec<_> = html
        .split("name=\"pick\" value=\"")
        .skip(1)
        .map(|s| s.split('"').next().unwrap())
        .collect();
    assert_eq!(choices.len(), 2);
    let bytes = [
        std::fs::read(folder.join("01.mkv")).unwrap(),
        std::fs::read(folder.join("Episode 02 - Diversity Day.mp4")).unwrap(),
    ];
    let invalid = w
        .form(
            apply,
            &[("job", &job), ("pick", choices[0]), ("pick", choices[0])],
        )
        .await;
    assert_eq!(invalid.status, 409);
    assert!(folder.join("01.mkv").exists());
    let fields = [
        ("job", job.as_str()),
        ("pick", choices[0]),
        ("pick", choices[1]),
    ];
    let done = w.form(apply, &fields).await;
    assert_eq!(done.status, 200, "{}", done.text());
    assert!(done.text().contains("Imported · 2"));
    for (n, id) in [first, second].iter().enumerate() {
        let file: String = w
            .db()
            .query_row("SELECT file FROM episode WHERE id=?1", [id], |r| r.get(0))
            .unwrap();
        let path = w.library().join(file);
        assert_eq!(std::fs::read(&path).unwrap(), bytes[n]);
        let sub = path.with_extension("en.forced.srt");
        if n == 0 {
            assert_eq!(std::fs::read(sub).unwrap(), subtitle);
        } else {
            assert!(!sub.exists());
        }
    }
    assert!(folder.join("Extras.mkv").exists());
    assert_eq!(w.count("series_block"), 0);
    assert_eq!(w.form(apply, &fields).await.status, 409);
}

#[tokio::test]
async fn pack_review_leaves_duplicates_unselected_and_skips_a_changed_source() {
    let (w, job, folder, first) = unmatched_files(
        "pack-conflict",
        true,
        vec![
            ("01.mkv", 300_000),
            ("02.mp4", 250_000),
            ("E01.mkv", 20_000),
        ],
    )
    .await;
    let second: i64 = w
        .db()
        .query_row(
            "SELECT id FROM episode WHERE season=1 AND number=2",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let a = format!("episode-{first}");
    let b = format!("episode-{second}");
    let open = format!("/system/recover?job={job}");
    let html = w.get(&open).await.text();
    assert!(!html.contains(&format!("value=\"{a}\" selected")));
    assert!(html.contains(&format!("value=\"{b}\" selected")));
    let preview = w
        .form(
            "/system/recover/preview-pack",
            &[("job", &job), ("assign-0", &a), ("assign-1", &b)],
        )
        .await
        .text();
    let mut fields = vec![("job", job.as_str())];
    fields.extend(
        preview
            .split("name=\"pick\" value=\"")
            .skip(1)
            .map(|s| ("pick", s.split('"').next().unwrap())),
    );
    assert_eq!(fields.len(), 3);
    std::fs::write(folder.join("02.mp4"), b"changed").unwrap();
    let done = w.form("/system/recover/import-pack", &fields).await;
    assert_eq!(done.status, 200);
    assert!(done.text().contains("Imported · 1") && done.text().contains("Skipped · 1"));
    assert_eq!(std::fs::read(folder.join("02.mp4")).unwrap(), b"changed");
    assert!(folder.join("E01.mkv").exists());
    assert!(!folder.join("01.mkv").exists());
    assert_eq!(w.count("series_block"), 1);
    assert!(w.get(&open).await.text().contains("Diversity Day"));
}

#[tokio::test]
async fn pack_review_keeps_the_selection_across_both_fold_layouts() {
    use crate::support::browser::Browser;
    let Some(browser) = Browser::start(344, 780, "dark").await else {
        return;
    };
    let (w, job, folder, _) = unmatched_files(
        "pack-fold",
        true,
        vec![("01.mkv", 300_000), ("Episode 02.mp4", 250_000)],
    )
    .await;
    let url = w.origin();
    browser.sign_in(&url, &w.visit.session).await;
    browser
        .goto(&format!("{url}/system/recover?job={job}"))
        .await;
    import_screens(&browser).await;
    assert_eq!(browser.eval(r"(() => {
        const [a,b] = document.querySelectorAll('#season-pack select');
        const old = b.value;
        const choose = value => { b.value = value; b.dispatchEvent(new Event('change', {bubbles:true})); };
        choose(a.value);
        const blocked = b.getAttribute('aria-invalid') === 'true' && document.querySelector('#season-pack button').disabled;
        choose('');
        const count = document.querySelector('#season-pack .count').textContent;
        choose(old);
        return blocked && count.includes('1 of 2') && !document.querySelector('#season-pack button').disabled;
    })()").await, true, "duplicate assignments stay on the review page");
    browser.click("#season-pack button").await;
    browser
        .wait_for(
            "document.querySelectorAll('#confirm-pack input[name=pick]').length === 2",
            20,
        )
        .await;
    browser.click("#confirm-pack input[name=pick]").await;
    import_screens(&browser).await;
    browser.click("#confirm-pack button").await;
    browser
        .wait_for("document.body.innerText.includes('Imported · 1')", 20)
        .await;
    assert!(folder.join("01.mkv").exists());
    assert!(!folder.join("Episode 02.mp4").exists());
    browser.assert_clean("pack review").await;
}

#[tokio::test]
async fn manual_import_leaves_new_and_changed_subtitles_after_preview() {
    use std::fs;
    let (w, job, folder, episode) = unmatched_download("recover-caption-change").await;
    let target = format!("episode-{episode}");
    let html = w
        .get(&format!(
            "/system/recover?job={job}&video=0&target={target}"
        ))
        .await
        .text();
    let check = import_check(&html);
    let source = folder.join("Disc.A.S01E07.mkv");
    let changed = source.with_extension("en.forced.srt");
    let new = source.with_extension("fr.srt");
    let edit = vec![42; fs::read(&changed).unwrap().len()];
    fs::write(&changed, &edit).unwrap();
    fs::write(&new, b"new").unwrap();
    let saved = w
        .form(
            "/system/recover",
            &[
                ("job", &job),
                ("target", &target),
                ("video", "0"),
                ("check", check),
            ],
        )
        .await;
    assert_eq!(saved.status, 303, "{}", saved.text());
    let path: String = w
        .db()
        .query_row(
            "SELECT file FROM episode WHERE id=?1 AND subtitles IS NULL",
            [episode],
            |r| r.get(0),
        )
        .unwrap();
    let filed = w.library().join(path);
    assert!(filed.is_file());
    assert!(!filed.with_extension("fr.srt").exists());
    assert!(!filed.with_extension("en.forced.srt").exists());
    assert_eq!(fs::read(changed).unwrap(), edit);
    assert_eq!(fs::read(new).unwrap(), b"new");
}
