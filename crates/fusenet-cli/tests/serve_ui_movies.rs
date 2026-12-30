//! The Movies pages and Settings, Movies through the real binary, with a fake TMDB, a fake indexer and
//! a news server behind it, and in a browser at a desktop's and a phone's size.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::serve_ui_browser::guessed_wrong;
use crate::support;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use fusenet_testserver::{
    FakeMovie, HttpFaults, IndexerConfig, IndexerServer, Release, ReleaseKind, TmdbConfig,
    TmdbServer,
};
use serde_json::json;
use support::Scratch;
use support::browser::Browser;
use support::serve::{Req, Resp};
use support::sse::Sse;
use support::stack::{Make, Stack};
use support::ui::{HOSTILE, HOSTILE_ESCAPED, Visit, set_password};

const INDEXER_KEY: &str = "idxkey-0123456789abcdef0123456789abcdef";
/// Only a hang trips it.
const PATIENCE: Duration = Duration::from_secs(120);
const TMDB_KEY: &str = "00112233445566778899aabbccddeeff";
const WRONG_KEY: &str = "ffeeddccbbaa99887766554433221100";
const NOTICE: &str = "This product uses TMDB and the TMDB APIs but is not endorsed, certified, or \
                      otherwise approved by TMDB.";

/// The day `days` from now, as TMDB writes it.
fn day(days: i64) -> String {
    rusqlite::Connection::open_in_memory()
        .unwrap()
        .query_row("SELECT date('now', ?1 || ' days')", [days], |row| {
            row.get(0)
        })
        .unwrap()
}

fn film(id: u32, title: &str, cinemas: i64, home: Option<i64>) -> FakeMovie {
    let film = FakeMovie::new(id, title, Some(&day(cinemas))).release(
        "US",
        ReleaseKind::Theatrical,
        day(cinemas),
    );
    match home {
        Some(home) => film.release("US", ReleaseKind::Digital, day(home)),
        None => film,
    }
}

struct World {
    stack: Stack,
    tmdb: TmdbServer,
    indexer: IndexerServer,
    library: Scratch,
    visit: Visit,
}

impl World {
    async fn start(name: &str, key: Option<&str>) -> Self {
        let tmdb = TmdbServer::start(TmdbConfig::new(
            TMDB_KEY,
            vec![
                film(603, "Quiet Harbor", -200, Some(-100))
                    .imdb("tt9000001")
                    .original_title("Stiller Hafen")
                    .popularity(9.0),
                film(604, "Quiet Harbor: Low Tide", -3, Some(30)),
                film(605, "Night Train", 40, None),
                film(900, HOSTILE, -300, Some(-250)),
            ],
        ))
        .await
        .unwrap();
        let indexer = IndexerServer::start(IndexerConfig::new(INDEXER_KEY, Vec::new()))
            .await
            .unwrap();
        let library = Scratch::new(&format!("{name}-library"));
        let key = key.map_or(String::new(), |key| format!("api_key = \"{key}\"\n"));
        let stack = Stack::start(
            name,
            Make {
                files: vec![("film.mkv", 300_000), ("better.mkv", 400_000)],
                part_size: 100_000,
                downloads: format!(
                    "\n[movies]\nmetadata_url = \"{}\"\n{key}\n[[category]]\nname = \"films\"\n\
                     dir = \"{}\"\n\n[[indexer]]\nid = 3\nname = \"Fake\"\nurl = \"{}\"\n\
                     api_key = \"{INDEXER_KEY}\"\nallow_private = true\n",
                    tmdb.url(),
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
            tmdb,
            indexer,
            library,
            visit,
        };
        world.list(&[("1080p.WEB-DL.H264-FUSE", 0)]);
        world
    }

    /// The indexer lists releases of Quiet Harbor: what follows the year in the name of each, and its
    /// file of the news server.
    fn list(&self, releases: &[(&str, usize)]) {
        let listed = releases.iter().map(|(rest, file)| {
            let title = format!("Quiet.Harbor.{}.{rest}", &day(-200)[..4]);
            let nzb = self.stack.nzb_of(*file);
            let mut release = Release::new(&title, &title, 1_700_000_000, 300_000, nzb);
            release.item.categories = vec![2000];
            release.item.ids.tmdb = Some(603);
            release
        });
        self.indexer.set_releases(listed.collect());
    }

    fn db(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(self.stack.serve.config.with_file_name("fusenet.db")).unwrap()
    }

    /// One text of the first movie, of the SQL `column`.
    fn stored(&self, column: &str) -> String {
        self.db()
            .query_row(
                &format!("SELECT CAST({column} AS TEXT) FROM movie"),
                [],
                |row| Ok(row.get::<_, Option<String>>(0)?.unwrap_or_default()),
            )
            .unwrap()
    }

    /// Waits until `file` is all that the folder of a movie holds. The file it takes the place of leaves
    /// once the new one is the movie's, so for a moment both are there.
    async fn holds_only(&self, folder: &str, file: &str) {
        let folder = self.library.root.join(folder);
        let started = Instant::now();
        loop {
            let files: Vec<_> = std::fs::read_dir(&folder)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect();
            if files == [file] {
                return;
            }
            assert!(started.elapsed() < PATIENCE, "{files:?}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Waits until the page at `path` says of its movie what `is` takes.
    async fn until(&self, path: &str, is: impl Fn(&str) -> bool) -> String {
        let looks = async {
            loop {
                let page = self.page(path).await;
                if is(&page) {
                    return page;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        };
        match tokio::time::timeout(PATIENCE, looks).await {
            Ok(page) => page,
            Err(_) => panic!("never: {}", self.page(path).await),
        }
    }

    async fn get(&self, path: &str) -> Resp {
        self.stack.serve.send(&self.visit.get(path)).await
    }

    async fn page(&self, path: &str) -> String {
        let answer = self.get(path).await;
        assert_eq!(answer.status, 200, "{path}: {}", answer.text());
        answer.text()
    }

    async fn htmx(&self, path: &str, fields: &[(&str, &str)]) -> Resp {
        let request = self.visit.htmx(&self.stack, path).form(fields);
        self.stack.serve.send(&request).await
    }

    /// A form as a browser with no script posts it.
    async fn form(&self, path: &str, fields: &[(&str, &str)]) -> Resp {
        let mut all = vec![("csrf", self.visit.token.as_str())];
        all.extend_from_slice(fields);
        let request = Req::post(path)
            .cookie(&self.visit.session)
            .header("Origin", &format!("http://{}", self.stack.serve.addr))
            .form(&all);
        self.stack.serve.send(&request).await
    }

    async fn add(&self, tmdb: u32) -> String {
        let answer = self.htmx(&format!("/movies/add/{tmdb}"), &[]).await;
        assert_eq!(answer.status, 200, "{}", answer.text());
        answer.header("hx-redirect").unwrap().to_owned()
    }

    /// The form of Settings, Movies, with `change` in place of what it holds.
    async fn save(&self, change: &[(&str, &str)]) -> Resp {
        self.form("/settings/movies/save", &self.settings(change))
            .await
    }

    fn settings<'a>(&'a self, change: &[(&'a str, &'a str)]) -> Vec<(&'a str, &'a str)> {
        let dir = self.library.root.to_str().unwrap();
        let mut fields = vec![
            ("api_key", ""),
            ("was_api_key", ""),
            ("region", "US"),
            ("category", "films"),
            ("dir", dir),
            ("was_dir", dir),
            ("then", ""),
        ];
        for (name, value) in change {
            fields
                .iter_mut()
                .find(|(known, _)| known == name)
                .unwrap()
                .1 = value;
        }
        fields
    }

    fn config(&self) -> String {
        std::fs::read_to_string(&self.stack.serve.config).unwrap()
    }
}

fn state_of(html: &str) -> Vec<String> {
    html.split("class=\"state state--")
        .skip(1)
        .map(|rest| {
            let rest = &rest[rest.find('>').unwrap() + 1..];
            rest[..rest.find('<').unwrap()].to_owned()
        })
        .collect()
}

#[tokio::test]
async fn with_no_key_add_goes_to_settings_and_a_save_from_there_goes_on_to_the_search() {
    let world = World::start("movies-key", None).await;
    let list = world.page("/movies").await;
    assert!(list.contains("data-f=\"total\">0 movies<") && list.contains("href=\"/movies/add\""));
    let add = world.get("/movies/add").await;
    assert_eq!(
        (add.status, add.header("location")),
        (303, Some("/settings/movies?then=add"))
    );
    let page = world.page("/settings/movies?then=add").await;
    assert!(page.contains("name=\"then\" value=\"add\"") && page.contains("type=\"password\""));

    let wrong = world.save(&[("api_key", WRONG_KEY), ("then", "add")]).await;
    assert_eq!(wrong.status, 422);
    assert!(wrong.text().contains("The API key was refused."));
    assert!(
        !world.config().contains(WRONG_KEY),
        "a refused key is not saved"
    );

    let none = world.save(&[("then", "add")]).await;
    assert_eq!(none.header("location"), Some("/settings/movies?then=add"));
    let saved = world.save(&[("api_key", TMDB_KEY), ("then", "add")]).await;
    assert_eq!(
        (saved.status, saved.header("location")),
        (303, Some("/movies/add"))
    );
    assert!(world.config().contains(TMDB_KEY));
    world.page("/movies/add").await;

    let elsewhere = world.save(&[("then", "https://example.com/")]).await;
    assert!(
        elsewhere
            .header("location")
            .unwrap()
            .starts_with("/settings/movies?")
    );
    for path in [
        "/movies",
        "/movies/add",
        "/movies/wanted",
        "/movies/upcoming",
    ] {
        let page = world.page(path).await;
        assert!(
            !page.contains("api_key") && !page.contains(TMDB_KEY),
            "{path}"
        );
    }
}

#[tokio::test]
async fn settings_masks_the_key_tests_it_and_takes_it_out() {
    let world = World::start("movies-settings", Some(TMDB_KEY)).await;
    let mask = fusenet_config::MASK;
    let page = world.page("/settings/movies").await;
    assert!(page.contains(mask) && !page.contains(TMDB_KEY));
    let test = async |key: &str| {
        let fields = world.settings(&[("api_key", key), ("was_api_key", mask)]);
        world.htmx("/settings/movies/test", &fields).await.text()
    };
    assert!(test(mask).await.contains("Connected ("), "the set key");
    assert!(test(WRONG_KEY).await.contains("The API key was refused."));
    world.tmdb.set_faults(HttpFaults {
        error: true,
        ..HttpFaults::default()
    });
    assert!(test(mask).await.contains("role=\"alert\""));
    world.tmdb.set_faults(HttpFaults::default());
    let full = world
        .form(
            "/settings/movies/test",
            &world.settings(&[("api_key", mask)]),
        )
        .await;
    assert!(full.text().contains("Connected (") && full.text().contains("<h1>Settings</h1>"));

    let bad = world
        .save(&[("api_key", mask), ("was_api_key", mask), ("region", "U.S")])
        .await;
    assert_eq!(bad.status, 422);
    assert!(bad.text().contains("Two letters, like US.") && !bad.text().contains(TMDB_KEY));
    let region = world
        .save(&[("api_key", mask), ("was_api_key", mask), ("region", "gb")])
        .await;
    assert_eq!(region.status, 303);
    assert!(world.config().contains("region = \"GB\"") && world.config().contains(TMDB_KEY));
    let removed = [("api_key", ""), ("was_api_key", mask), ("region", "GB")];
    assert_eq!(world.save(&removed).await.status, 303);
    assert!(!world.config().contains(TMDB_KEY));
    let unknown = world.save(&[("category", "no-such")]).await;
    assert_eq!(unknown.status, 422);
}

#[tokio::test]
async fn a_search_lists_what_tmdb_finds_and_adds_one() {
    let world = World::start("movies-add", Some(TMDB_KEY)).await;
    let found = world.page("/movies/add?q=quiet+harbor").await;
    assert!(found.contains("data-f=\"total\">2 movies<"));
    assert!(found.contains("href=\"https://www.themoviedb.org/movie/603\""));
    assert!(
        world
            .page("/movies/add?q=zzz")
            .await
            .contains("data-f=\"total\">0 movies<")
    );

    let fields = [("resolution", "1080p")];
    let added = world.form("/movies/add/605", &fields).await;
    assert_eq!(
        (added.status, added.header("location")),
        (303, Some("/movies/1"))
    );
    let page = world.page("/movies/1").await;
    assert!(page.contains("<option value=\"1080p\" selected>"));
    assert_eq!(state_of(&page), ["Not out"]);
    assert_eq!(world.add(605).await, "/movies/1", "it is watched already");
    let again = world.page("/movies/add?q=night").await;
    assert!(again.contains("<a class=\"btn\" href=\"/movies/1\">Added</a>"));

    let bad = world.htmx("/movies/add/604", &[("resolution", "8k")]).await;
    assert_eq!(bad.status, 400);
    let missing = world.htmx("/movies/add/1", &[]).await;
    assert_eq!(missing.status, 404, "{}", missing.text());
    world.tmdb.set_faults(HttpFaults {
        too_many: 1,
        ..HttpFaults::default()
    });
    let busy = world.page("/movies/add?q=night").await;
    assert!(busy.contains("role=\"alert\"") && busy.contains("429"));
}

#[tokio::test]
async fn a_movie_out_at_home_is_filed_and_one_in_cinemas_waits() {
    let world = World::start("movies-loop", Some(TMDB_KEY)).await;
    let had = world.add(603).await;
    let waits = world.add(604).await;
    let id = had.strip_prefix("/movies/").unwrap();
    // The poller of the page, as the page asks it: what it answers last says that the movie is had.
    world.until(&had, |page| state_of(page) == ["Have"]).await;
    let year = &day(-200)[..4];
    let name = format!("Quiet Harbor ({year})");
    let file: PathBuf = [&name, &format!("{name} [1080p WEB-DL].mkv")]
        .iter()
        .collect();
    assert!(world.library.root.join(&file).is_file());
    assert_eq!(state_of(&world.page(&waits).await), ["In cinemas"]);
    assert_eq!(
        state_of(&world.page("/movies").await),
        ["Have", "In cinemas"]
    );

    let live = world.get(&format!("{had}/live?rows={id}.00000000")).await;
    assert_eq!(live.status, 200);
    let live = live.text();
    assert!(live.contains("id=\"movie-state\"") && live.contains("id=\"movie-file\""));
    assert!(
        live.contains("id=\"movies-shown\""),
        "and the poller, which is over"
    );
    assert!(!live.contains("every 2s"));
    let gone = world.get("/movies/live?rows=99.00000000").await.text();
    assert!(gone.contains("id=\"movie-99\" hx-swap-oob=\"delete\""));

    let removed = world.htmx(&format!("{had}/remove"), &[]).await;
    assert_eq!(removed.header("hx-redirect"), Some("/movies"));
    assert!(world.library.root.join(&file).is_file(), "its file stays");
    assert_eq!(world.get(&had).await.status, 404);
}

#[tokio::test]
async fn a_hostile_title_is_text_and_each_button_passes_the_gate() {
    let world = World::start("movies-hostile", Some(TMDB_KEY)).await;
    let at = world.add(900).await;
    for path in [&at, "/movies", "/movies/wanted", "/movies/add?q=img"] {
        let page = world.page(path).await;
        assert!(
            page.contains(HOSTILE_ESCAPED) && !page.contains(HOSTILE),
            "{path}"
        );
    }
    for verb in [
        "monitor",
        "unmonitor",
        "search",
        "wish",
        "replace",
        "keep",
        "remove",
    ] {
        let bare = Req::post(&format!("{at}/{verb}")).cookie(&world.visit.session);
        let answer = world.stack.serve.send(&bare.form(&[])).await;
        assert_eq!(answer.status, 403, "{verb} with no token");
    }
    let off = world.form(&format!("{at}/unmonitor"), &[]).await;
    assert_eq!(off.status, 303);
    assert!(
        world.page(&at).await.contains(
            "id=\"monitor-movie\" class=\"toggle\" type=\"button\" aria-pressed=\"false\""
        )
    );
    assert_eq!(world.htmx("/movies/77/monitor", &[]).await.status, 404);
    assert_eq!(world.htmx("/movies/77/search", &[]).await.status, 404);
    assert_eq!(
        world
            .htmx(&format!("{at}/wish"), &[("resolution", "x")])
            .await
            .status,
        400
    );
}

/// TMDB's terms ask for its logo and its notice once, in a section of credits, and the operator wants
/// no sentence on any other page.
#[tokio::test]
async fn tmdb_is_credited_on_settings_movies_and_nowhere_else() {
    let world = World::start("movies-credit", Some(TMDB_KEY)).await;
    world.add(603).await;
    let settings = world.page("/settings/movies").await;
    assert_eq!(settings.matches(NOTICE).count(), 1);
    assert!(settings.contains("aria-label=\"TMDB\"") && settings.contains(">Credits</h2>"));
    for path in [
        "/",
        "/movies",
        "/movies/1",
        "/movies/add",
        "/movies/add?q=quiet",
        "/movies/wanted",
        "/movies/upcoming",
        "/settings/series",
    ] {
        let page = world.page(path).await;
        assert!(
            !page.contains(NOTICE) && !page.contains("tmdb-credit"),
            "{path}"
        );
    }
}

#[tokio::test]
async fn upcoming_has_the_link_of_the_calendar() {
    let world = World::start("movies-calendar", Some(TMDB_KEY)).await;
    world.add(605).await;
    let page = world.page("/movies/upcoming").await;
    let link = page
        .split("<code class=\"sr-only\" aria-hidden=\"true\">")
        .nth(1)
        .unwrap();
    let link = link.split('<').next().unwrap();
    assert!(page.contains(">Copy link</button>"));
    let path = link
        .strip_prefix(&format!("http://{}", world.stack.serve.addr))
        .unwrap();
    let feed = world.stack.serve.get(path).await;
    assert_eq!(feed.status, 200);
    assert!(feed.text().contains("UID:tmdb-605-cinemas@fusenet"));
}

/// Whether `html` has the tick of the form or the row, and whether it is on.
fn tick(html: &str) -> Option<bool> {
    let tick = html
        .split("<input type=\"checkbox\" name=\"upgrade\"")
        .nth(1)?;
    let (attributes, label) = tick.split_once('>').unwrap();
    assert!(label.starts_with(" Accept lower until it is found</label>"));
    Some(attributes.contains(" checked"))
}

#[tokio::test]
async fn a_lower_resolution_is_accepted_by_a_tick_where_a_movie_is_added_and_on_its_page() {
    let world = World::start("movies-lower", Some(TMDB_KEY)).await;
    let hits = world.page("/movies/add?q=night").await;
    assert_eq!(tick(&hits), Some(false), "off until it is ticked");
    assert!(hits.contains("name=\"upgrade\" value=\"1\" form=\"add-605\""));
    let lower = [("resolution", "1080p"), ("upgrade", "1")];
    let added = world.htmx("/movies/add/605", &lower).await;
    assert_eq!(added.header("hx-redirect"), Some("/movies/1"));
    let has = |world: &World| (world.stored("resolution"), world.stored("upgrade"));
    let is = |resolution: &str, upgrade: &str| (resolution.to_owned(), upgrade.to_owned());
    assert_eq!(has(&world), is("1080p", "1"));
    assert_eq!(tick(&world.page("/movies/1").await), Some(true));

    let any = [("resolution", "any"), ("upgrade", "1")];
    world.htmx("/movies/1/wish", &any).await;
    assert_eq!(has(&world), is("any", "0"), "nothing is lower than any");
    let plain = world.form("/movies/1/wish", &lower).await;
    assert_eq!(plain.status, 303);
    assert_eq!(has(&world), is("1080p", "1"), "with no script too");
    let off = world
        .htmx("/movies/1/wish", &[("resolution", "720p")])
        .await;
    assert_eq!(off.status, 204);
    assert!(
        off.header("hx-trigger")
            .unwrap()
            .contains("Resolution: 720p")
    );
    assert_eq!(has(&world), is("720p", "0"));

    world.htmx("/movies/1/remove", &[]).await;
    world.htmx("/movies/add/605", &any).await;
    assert_eq!(has(&world), is("any", "0"));
}

/// Where the button of the movie's Details posts, and its word.
fn replace_button(html: &str) -> Option<(String, String)> {
    let button = html.split("<button id=\"replace-movie\"").nth(1)?;
    let (button, _) = button.split_once("</button>").unwrap();
    let path = button.split("hx-post=\"").nth(1).unwrap();
    let path = path.split('"').next().unwrap().to_owned();
    Some((path, button.rsplit_once('>').unwrap().1.to_owned()))
}

/// The word of what brings another file, on a page or in an answer.
fn next_of(html: &str) -> Option<String> {
    let next = html.split("class=\"state-next ").nth(1)?;
    let (_, word) = next.split_once('>').unwrap();
    Some(word.split('<').next().unwrap().to_owned())
}

#[tokio::test]
async fn a_better_copy_replaces_a_movie_and_replace_and_keep_are_in_its_details() {
    let mut world = World::start("movies-replace", Some(TMDB_KEY)).await;
    world.list(&[("720p.WEB-DL.H264-ONE", 0)]);
    let lower = [("resolution", "1080p"), ("upgrade", "1")];
    world.htmx("/movies/add/603", &lower).await;
    let has = |page: &str, resolution: &str| {
        let quality = format!("<span class=\"state-quality\">{resolution}<");
        page.contains(&quality) && next_of(page).is_none()
    };
    let page = world.until("/movies/1", |page| has(page, "720p")).await;
    assert!(
        page.contains("/movies/1/search"),
        "a better one can be searched for"
    );
    let replace = ("/movies/1/replace".to_owned(), "Replace".to_owned());
    let keep = ("/movies/1/keep".to_owned(), "Keep".to_owned());
    assert_eq!(replace_button(&page), Some(replace.clone()));

    // Replace, with nothing else listed: it stays asked, and its search says so once it is over.
    let asked = world.htmx("/movies/1/replace", &[]).await;
    assert_eq!(asked.status, 200, "{}", asked.text());
    assert_eq!(asked.header("hx-trigger-after-swap"), Some("movies-asked"));
    let answer = asked.text();
    assert_eq!(replace_button(&answer), Some(keep));
    assert_eq!(next_of(&answer).as_deref(), Some("Replacing"));
    assert!(answer.contains("id=\"movies-shown\" hidden hx-swap-oob=\"true\""));
    let search = answer.split("name=\"asked\" value=\"").nth(1).unwrap();
    let search = search.split('"').next().unwrap();
    world
        .until("/movies/1", |page| page.contains("Not found"))
        .await;
    let live = world
        .get(&format!("/movies/1/live?rows=1.00000000&asked={search}"))
        .await;
    assert!(
        live.header("hx-trigger")
            .unwrap()
            .contains("Quiet Harbor: nothing found")
    );
    let blocked: String = world
        .db()
        .query_row(
            "SELECT title || '|' || reason FROM movie_block",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(blocked.ends_with("720p.WEB-DL.H264-ONE|replaced"));
    let kept = world.htmx("/movies/1/keep", &[]).await.text();
    assert_eq!(replace_button(&kept), Some(replace));
    assert_eq!(next_of(&kept), None);

    // A better one is listed, and the movie has it. A restart forgets what the indexer answered.
    world.list(&[("720p.WEB-DL.H264-ONE", 0), ("1080p.WEB-DL.H264-TWO", 1)]);
    assert!(world.stack.serve.stop().await.success());
    world.stack.serve.restart().await;
    let better = world.until("/movies/1", |page| has(page, "1080p")).await;
    assert!(
        !better.contains("/movies/1/search"),
        "there is nothing better"
    );
    let year = &day(-200)[..4];
    let name = format!("Quiet Harbor ({year})");
    world
        .holds_only(&name, &format!("{name} [1080p WEB-DL].mkv"))
        .await;

    let timeline = world.page("/movies/1/activity").await;
    assert!(timeline.contains("Upgraded"));
    assert!(
        timeline.find("1080p.WEB-DL.H264-TWO").unwrap()
            < timeline.find("720p.WEB-DL.H264-ONE").unwrap()
    );
    let plain = world.form("/movies/1/replace", &[]).await;
    assert_eq!(
        (plain.status, plain.header("location")),
        (303, Some("/movies/1"))
    );
    for path in [
        "/movies/9/replace",
        "/movies/9/keep",
        "/movies/1/replace/now",
    ] {
        assert_eq!(world.htmx(path, &[]).await.status, 404, "{path}");
    }
}

#[tokio::test]
async fn undo_upgrade_restores_the_movie_after_a_restart_and_rejects_a_second_click() {
    let Some(browser) = Browser::start(360, 800, "dark").await else {
        return;
    };
    let mut world = World::start("movies-undo", Some(TMDB_KEY)).await;
    world.list(&[("720p.WEB-DL.H264-ONE", 0)]);
    let lower = [("resolution", "1080p"), ("upgrade", "1")];
    world.htmx("/movies/add/603", &lower).await;
    world
        .until("/movies/1", |p| p.contains("[720p WEB-DL].mkv"))
        .await;
    let original = world.stored("file");
    let old = world.library.root.join(&original);
    let bytes = std::fs::read(&old).unwrap();
    let release = world.stored("file_release");
    let arrived = world.stored("file_at");

    world.list(&[("1080p.WEB-DL.H264-TWO", 1)]);
    assert!(world.stack.serve.stop().await.success());
    world.stack.serve.restart().await;
    world
        .until("/movies/1", |p| p.contains("[1080p WEB-DL].mkv"))
        .await;
    let folder = world.stored("folder");
    world
        .holds_only(&folder, &format!("{folder} [1080p WEB-DL].mkv"))
        .await;
    let current = world.library.root.join(world.stored("file"));
    let upgrade = std::fs::read(&current).unwrap();
    assert!(world.stack.serve.stop().await.success());
    // The release is also the key used when blocking another grab. Keep it
    // intact in the database but hide any password in the page and dialogue.
    let stored = format!("{release}{{{{retained-secret}}}}");
    world
        .db()
        .execute("UPDATE upgrade SET release=?1 WHERE movie=1", [&stored])
        .unwrap();
    world.stack.serve.restart().await;

    let html = world
        .until("/movies/1", |p| p.contains("Undo upgrade"))
        .await;
    let path = "/movies/1/undo/1";
    assert!(html.contains(path) && html.contains(&release));
    assert!(!html.contains("retained-secret"));
    assert_eq!(world.htmx("/movies/2/undo/1", &[]).await.status, 409);
    let url = format!("http://{}", world.stack.serve.addr);
    browser.sign_in(&url, &world.visit.session).await;
    browser.goto(&format!("{url}/movies/1")).await;
    for face in support::browser::FACES {
        browser.face(face).await;
        browser.assert_on_screen("movie with Undo upgrade").await;
    }
    let button = "button[hx-post='/movies/1/undo/1']";
    browser.click(button).await;
    assert!(browser.question().await.contains(&release));
    assert_eq!(
        browser
            .eval("document.getElementById('confirm-yes').textContent")
            .await,
        "Restore"
    );
    browser.decline().await;
    assert!(!old.exists() && current.is_file());
    browser.click(button).await;
    browser.confirm().await;
    browser
        .wait_for("document.querySelector('#movie-file').textContent.includes('[720p WEB-DL].mkv') && !document.querySelector('#movie-file [hx-post*=\"/undo/\"]')", 15)
        .await;
    browser.assert_clean("movie restored").await;
    let activity = world.page("/movies/1/activity").await;
    assert_eq!(activity.matches("Upgrade undone").count(), 1);
    assert!(activity.contains(&release));
    assert!(!activity.contains("retained-secret"));
    assert!(activity.contains("None scheduled"));
    assert_eq!(world.stored("file"), original);
    assert_eq!(world.stored("file_at"), arrived);
    assert_eq!(world.stored("file_release"), stored);
    assert_eq!(world.stored("file_first"), "");
    assert_eq!(world.stored("file_placed"), "1");
    assert_eq!(world.stored("file_quality"), "720p WEB-DL");
    assert_eq!(world.htmx(path, &[]).await.status, 409);
    assert_eq!(std::fs::read(old).unwrap(), bytes);
    assert!(!current.exists());
    let kept = world.library.root.join(".fusenet/replaced/2");
    assert_eq!(
        std::fs::read(kept.join(current.file_name().unwrap())).unwrap(),
        upgrade
    );
}

/// The category cells of the row of `job` in a page or a frame.
fn categories_of(html: &str, job: &str) -> Vec<String> {
    let row = html.split(&format!("id=\"job-{job}\"")).nth(1).unwrap();
    let row = row.split("</li>").next().unwrap();
    row.split("data-f=\"category\"")
        .skip(1)
        .map(|cell| cell.split_once("</").unwrap().0.to_owned())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_movie_links_to_alternatives_compared_with_its_profile() {
    let world = World::start("movies-failed-similar", Some(TMDB_KEY)).await;
    world.stack.news.set_faults(fusenet_testserver::Faults {
        missing: [world.stack.source.message_id(0, 2)].into(),
        ..Default::default()
    });
    world.add(603).await;
    world
        .until("/history", |page| {
            page.contains("data-f=\"headline\">Missing articles<")
        })
        .await;
    for path in ["/", "/system/status", "/history"] {
        let html = world.page(path).await;
        assert!(
            html.contains("href=\"/movies/1/activity\""),
            "{path} must link to the watcher decisions"
        );
        let link = html
            .split(">Search similar</a>")
            .next()
            .unwrap()
            .rsplit("href=\"")
            .next()
            .unwrap();
        assert!(
            link.contains("/search?q=Quiet+Harbor") && link.contains("compare=movie-1"),
            "{path}: {link}"
        );
    }
    world.htmx("/movies/1/remove", &[]).await;
    let history = world.page("/history").await;
    assert!(history.contains("Search similar") && !history.contains("compare=movie-1"));
    assert!(!history.contains("/movies/1/activity"));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_category_of_a_movies_job_links_to_the_movie_in_the_queue_its_stream_and_history() {
    let world = World::start("movies-job", Some(TMDB_KEY)).await;
    let _ = world.stack.call("mode=pause").await;
    let request = world.visit.get("/native/v1/events");
    let mut stream = Sse::open(&world.stack.serve, &request).await;
    assert_eq!(stream.status, 200);
    world.add(603).await;
    let link = " href=\"/movies/1\" title=\"Quiet Harbor\">films";
    let job = loop {
        let event = stream
            .event_named("queue", Duration::from_secs(60))
            .await
            .expect("the row of the grab");
        let row = event.data.split("<li ").find(|row| row.contains("H264"));
        if let Some(row) = row {
            let id = row.split("id=\"job-").nth(1).unwrap();
            let id = id.split('"').next().unwrap().to_owned();
            assert_eq!(categories_of(&event.data, &id), [link]);
            break id;
        }
    };
    drop(stream);
    let queue = world.page("/queue").await;
    assert_eq!(categories_of(&queue, &job), [link]);

    let _ = world.stack.call("mode=resume").await;
    world.stack.completed(&job).await;
    let history = world.page("/history").await;
    assert_eq!(categories_of(&history, &job), [link, link]);
    world.htmx("/movies/1/remove", &[]).await;
    let history = world.page("/history").await;
    assert_eq!(categories_of(&history, &job), [">films", ">films"]);
}

/// The rows of a search as the page loads them: the name, where it goes and the path of its Grab.
async fn found(world: &World, q: &str) -> Vec<(String, String, String)> {
    let page = world.visit.get(&format!("/search?q={q}"));
    let page = page.header("HX-Request", "true");
    let page = world.stack.serve.send(&page).await.text();
    let rows = page.split("<tr class=\"release\"").skip(1);
    rows.map(|row| {
        let cell = |of: &str, end: &str| {
            let cell = row.split(of).nth(1).unwrap_or_default();
            cell.split(end).next().unwrap().to_owned()
        };
        let name = cell("data-f=\"title\">", "</span>").replace("<wbr>", "");
        let goes = cell("data-f=\"lands\">", "</b>");
        let grab = cell("data-grab ", "hx-target").replace("&#38;", "&");
        let grab = grab.split("hx-post=\"").nth(1).unwrap_or_default();
        (name, goes, grab.trim_end_matches("\" ").to_owned())
    })
    .collect()
}

/// A person who grabs the release of a watched movie on Search has the movie, whatever it is wanted in
/// and whatever file it has: the file is filed as its own, and the one before it gives way.
#[tokio::test]
async fn a_release_of_a_watched_movie_that_a_person_grabs_on_search_is_filed_as_the_movie() {
    let world = World::start("movies-picked", Some(TMDB_KEY)).await;
    world.list(&[("720p.WEB-DL.H264-LOW", 0), ("2160p.BluRay.x265-BIG", 1)]);
    let unwatched = found(&world, "quiet").await;
    assert_eq!(unwatched.len(), 2);
    assert!(unwatched.iter().all(|(_, goes, _)| goes == "movies"));
    world
        .htmx("/movies/add/603", &[("resolution", "1080p")])
        .await;

    let goes = "<a href=\"/movies/1\">films</a>";
    let rows = found(&world, "quiet").await;
    assert!(rows.iter().all(|(_, films, _)| films == goes), "{rows:?}");
    let grab = |of: &str| {
        let row = rows.iter().find(|(name, ..)| name.contains(of));
        row.unwrap().2.clone()
    };
    let answer = world.htmx(&grab("720p"), &[]).await;
    assert_eq!(answer.status, 200, "{}", answer.text());
    assert!(answer.text().contains(goes), "{}", answer.text());
    let has = |page: &str, resolution: &str| {
        page.contains(&format!("<span class=\"state-quality\">{resolution}<"))
    };
    world.until("/movies/1", |page| has(page, "720p")).await;
    let history = world.page("/history").await;
    assert!(history.contains("href=\"/movies/1\" title=\"Quiet Harbor\">films"));

    world.htmx(&grab("2160p"), &[]).await;
    world.until("/movies/1", |page| has(page, "2160p")).await;
    let name = format!("Quiet Harbor ({})", &day(-200)[..4]);
    world
        .holds_only(&name, &format!("{name} [2160p BluRay].mkv"))
        .await;
}

/// Another category than the movie's own is a plain download, and so is a release that is never taken
/// for a movie.
#[tokio::test]
async fn a_grab_into_another_category_and_a_cam_are_no_file_of_the_movie() {
    let world = World::start("movies-elsewhere", Some(TMDB_KEY)).await;
    world.list(&[("1080p.WEB-DL.H264-FUSE", 0), ("HDCAM.x264-FUSE", 1)]);
    let _ = world.stack.call("mode=pause").await;
    world
        .htmx("/movies/add/603", &[("resolution", "2160p")])
        .await;
    let rows = found(&world, "quiet").await;
    let row = |of: &str| rows.iter().find(|(name, ..)| name.contains(of)).unwrap();
    let (_, goes, grab) = row("HDCAM");
    assert_eq!(goes, "movies");
    let page = world.visit.get("/search?q=quiet");
    let page = page.header("HX-Request", "true");
    let page = world.stack.serve.send(&page).await.text();
    assert_eq!(page.matches("class=\"release-cam ").count(), 1);
    assert_eq!(world.htmx(grab, &[]).await.status, 200);
    let into = format!("{}&category=tv", row("1080p").2);
    assert_eq!(world.htmx(&into, &[]).await.status, 200);
    let grabs: i64 = world
        .db()
        .query_row("SELECT count(*) FROM movie_grab", [], |row| row.get(0))
        .unwrap();
    assert_eq!(grabs, 0);
    let mut categories: Vec<String> = world
        .db()
        .prepare("SELECT category FROM job")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    categories.sort();
    assert_eq!(categories, ["movies", "tv"]);
}

/// The page at a desktop's size and on a phone, where nothing is wider than the screen, with a
/// photograph of each in `target/verify-evidence/movies/`.
async fn photograph(browser: &Browser, name: &str) {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/verify-evidence/movies");
    std::fs::create_dir_all(&dir).unwrap();
    for (width, mobile) in [(360, true), (1280, false)] {
        let size =
            json!({"cmd": "viewport", "width": width, "height": 800, "scale": 1, "mobile": mobile});
        browser.call(size).await;
        let fits = "document.documentElement.scrollWidth <= innerWidth";
        assert_eq!(browser.eval(fits).await, true, "{name} at {width}");
        let path = dir.join(format!("{name}-{width}.png"));
        browser
            .call(json!({"cmd": "screenshot", "path": path}))
            .await;
    }
}

#[tokio::test]
async fn a_person_enters_the_key_adds_a_movie_and_sees_it_arrive() {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let world = World::start("browser-movies", None).await;
    let url = format!("http://{}", world.stack.serve.addr);
    browser.sign_in(&url, &world.visit.session).await;
    browser.goto(&format!("{url}/movies")).await;
    browser.click(".page-head a.btn--primary").await;
    browser
        .wait_for("location.pathname === '/settings/movies'", 15)
        .await;
    let type_key = format!("document.getElementById('movies-api_key').value = '{TMDB_KEY}'");
    browser.eval(&type_key).await;
    browser.click("button[formaction$='/test']").await;
    browser
        .wait_for(
            "document.querySelector('#movies-test .alert--ok') !== null",
            15,
        )
        .await;
    photograph(&browser, "settings").await;
    browser.click("#movies-form button.btn--primary").await;
    browser
        .wait_for("location.pathname === '/movies/add'", 15)
        .await;
    browser
        .eval("document.getElementById('movies-q').value = 'quiet harbor'")
        .await;
    browser.click("#movies-search button[type=submit]").await;
    browser
        .wait_for("document.querySelector('#hit-603') !== null", 15)
        .await;
    photograph(&browser, "add").await;
    // Accept lower is there once a resolution is chosen.
    let shown = "document.querySelector('#hit-603 .show-lower').checkVisibility()";
    assert_eq!(browser.eval(shown).await, false);
    browser
        .eval("{ const pick = document.querySelector('#hit-603 select'); pick.value = '2160p'; pick.dispatchEvent(new Event('change', { bubbles: true })); }")
        .await;
    assert_eq!(browser.eval(shown).await, true);
    photograph(&browser, "add-lower").await;
    browser.click("#hit-603 .show-lower input").await;
    browser.click("#hit-603 button").await;
    browser
        .wait_for("location.pathname === '/movies/1'", 15)
        .await;
    // The poller draws it, with no load of the page.
    browser.eval("window.same = true").await;
    browser
        .wait_for(
            "document.querySelector('#movie-state .state--have') !== null",
            120,
        )
        .await;
    assert_eq!(browser.eval("window.same").await, true);
    assert_eq!(
        browser
            .eval("document.querySelector('#resolution-form [name=upgrade]').checked")
            .await,
        true
    );
    photograph(&browser, "movie").await;

    // Replace: the row says Replacing, and what the search came to, with no load of the page.
    browser.click("#replace-movie").await;
    browser
        .wait_for(
            "document.querySelector('#movie-state .state-next')?.textContent === 'Replacing'",
            15,
        )
        .await;
    browser
        .wait_for(
            "document.getElementById('notice-text').textContent.includes('Quiet Harbor: nothing found')",
            60,
        )
        .await;
    photograph(&browser, "movie-replacing").await;
    assert_eq!(browser.eval("window.same").await, true);
    browser.click("#replace-movie").await;
    browser
        .wait_for(
            "document.querySelector('#movie-state .state-next') === null \
             && document.querySelector('#replace-movie').textContent === 'Replace'",
            15,
        )
        .await;
    browser
        .assert_clean("the page of a movie that arrived")
        .await;

    for id in [604, 605, 900] {
        world.add(id).await;
    }
    browser.goto(&format!("{url}/movies")).await;
    photograph(&browser, "list").await;
    // The hostile movie has no release: a Search of it is busy, then over, and says so.
    browser.click("button[aria-label^='Search <img']").await;
    browser
        .wait_for(
            "document.getElementById('notice-text').textContent.includes('nothing found')",
            60,
        )
        .await;
    browser
        .wait_for(
            "document.querySelector('#movie-4 .col-act button[aria-busy]') === null",
            15,
        )
        .await;
    assert_eq!(
        browser
            .eval("document.querySelectorAll('#movies tbody tr').length")
            .await,
        4
    );
    for page in ["wanted", "upcoming"] {
        browser.goto(&format!("{url}/movies/{page}")).await;
        photograph(&browser, page).await;
    }
    browser.goto(&format!("{url}/movies/2")).await;
    browser.click("#monitor-movie").await;
    browser
        .wait_for(
            "document.querySelector('#monitor-movie[aria-pressed=false]') !== null",
            15,
        )
        .await;
    browser.click("button.btn--danger").await;
    assert!(browser.question().await.contains("Quiet Harbor: Low Tide"));
    browser.confirm().await;
    browser
        .wait_for("location.pathname === '/movies'", 15)
        .await;
    browser.assert_clean("the Movies pages").await;
}

/// A phone lists a movie in lines that are apart from each other: what it is, why it is not here, and
/// the days while it is not. On its page what can be done with it starts where its title does.
#[tokio::test(flavor = "multi_thread")]
async fn on_a_phone_the_words_of_a_movie_stand_apart_and_its_controls_start_at_the_left() {
    let Some(browser) = Browser::start(360, 780, "dark").await else {
        return;
    };
    let world = World::start("movies-phone", Some(TMDB_KEY)).await;
    world.list(&[("HDCAM.x264-FUSE", 0)]);
    let film = world.add(603).await;
    world.add(604).await;
    world
        .until(&film, |page| page.contains(">Only a cam "))
        .await;
    let url = format!("http://{}", world.stack.serve.addr);
    browser.sign_in(&url, &world.visit.session).await;
    browser
        .call(json!({"cmd": "viewport", "width": 360, "height": 780, "mobile": true}))
        .await;
    for face in ["own", "wide", "large"] {
        browser.goto(&format!("{url}/movies")).await;
        browser.face(face).await;
        let gaps = browser
            .eval(
                "[...document.querySelectorAll('tr.movie')].map((row) => { \
                 const [a, b] = ['.col-cinemas time', '.col-home'].map((of) => row.querySelector(of).getBoundingClientRect()); \
                 return b.left - a.right >= 6 && b.right <= innerWidth; })",
            )
            .await;
        assert_eq!(gaps, json!([true, true]), "{face}: the days");
        browser
            .call(json!({"cmd":"viewport","width":320,"height":690,"mobile":true}))
            .await;
        assert_eq!(
            browser.eval("[...document.querySelectorAll('.movie .col-state')].every(e => e.scrollWidth <= e.clientWidth + 1)").await,
            true,
            "{face}: the reason a movie is missing stays clear of Search"
        );
        browser
            .call(json!({"cmd":"viewport","width":360,"height":780,"mobile":true}))
            .await;
        for path in ["/movies", film.as_str()] {
            browser.goto(&format!("{url}{path}")).await;
            browser.face(face).await;
            let dot = browser
                .eval(
                    "(() => { const note = document.querySelector('.state-note'); const style = getComputedStyle(note, '::before'); \
                     return [note.firstChild.data.trim(), style.content, parseFloat(style.marginLeft) >= 3 && parseFloat(style.marginRight) >= 3]; })()",
                )
                .await;
            assert_eq!(dot, json!(["Only a cam", "\"·\"", true]), "{path} {face}");
        }
        let lefts = browser
            .eval(
                "['h1', '#movie-state', '#movie-resolution', '#monitor-movie', '.facts-line'].map((of) => Math.round(document.querySelector(of).getBoundingClientRect().left))",
            )
            .await;
        assert_eq!(
            lefts,
            json!([lefts[0], lefts[0], lefts[0], lefts[0], lefts[0]]),
            "{face}"
        );
    }
    browser.assert_clean("movies on a phone").await;
}

/// A list of hundreds of movies on a phone: only the rows about the screen are laid out, Back
/// returns to the row that was opened, and the two days of a row do not run into each other.
#[tokio::test]
async fn on_a_phone_the_rows_off_the_screen_are_not_laid_out_and_back_returns_to_the_same_one() {
    let Some(browser) = Browser::start(390, 844, "light").await else {
        return;
    };
    let world = World::start("browser-movies-many", Some(TMDB_KEY)).await;
    // Two years back, so that each day is written with its year, the longest it is.
    world
        .db()
        .execute_batch(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 400) \
             INSERT INTO movie (tmdb, title, year, status, folder, resolution, monitored, added, \
               refreshed, cinemas, digital) \
             SELECT 5000 + i, 'Film ' || i, 2020, 'Released', 'Film ' || i, '1080p', 0, \
               unixepoch(), unixepoch(), unixepoch('now', '-800 days'), \
               unixepoch('now', '-700 days') FROM n; \
             UPDATE movie SET file = folder || '/a.mkv', file_size = 1, file_quality = '1080p WEB-DL' \
             WHERE id % 3 = 0",
        )
        .unwrap();
    let url = format!("http://{}", world.stack.serve.addr);
    browser.sign_in(&url, &world.visit.session).await;
    let phone = json!({"cmd": "viewport", "width": 390, "height": 844, "scale": 1, "mobile": true});
    browser.call(phone).await;
    browser.goto(&format!("{url}/movies")).await;
    let laid_out = "[...document.querySelectorAll('#movies > tbody > tr > .col-title')]\
                    .filter((cell) => cell.checkVisibility({ contentVisibilityAuto: true })).length";
    browser.wait_for(&format!("{laid_out} > 0"), 15).await;
    let rows = browser
        .eval("document.querySelectorAll('#movies > tbody > tr').length")
        .await;
    assert_eq!(rows, 400);
    let laid_out = browser.eval(laid_out).await.as_u64().unwrap();
    assert!(laid_out < 100, "{laid_out} rows of 400 are laid out");
    let off = browser.eval(&guessed_wrong("#movies > tbody > tr")).await;
    assert!(off.as_f64().unwrap() < 2.0, "{off} px");
    let apart = "(() => { const row = document.querySelector('#movies > tbody > tr'); \
                 const text = (cell) => { const range = document.createRange(); \
                   range.selectNodeContents(row.querySelector(cell)); return range.getBoundingClientRect(); }; \
                 return text('.col-home').left - text('.col-cinemas').right; })()";
    let apart = browser.eval(apart).await.as_f64().unwrap();
    assert!(apart >= 4.0, "the days of a row are {apart} px apart");

    browser.eval("window.scrollTo(0, 15000)").await;
    let top = "(() => { const rows = [...document.querySelectorAll('#movies > tbody > tr')]; \
               const row = rows.find((row) => row.getBoundingClientRect().top >= 60); \
               return [row.id, row.getBoundingClientRect().top]; })()";
    browser.wait_for("window.scrollY === 15000", 15).await;
    let left = browser.eval(top).await;
    let row = left[0].as_str().unwrap();
    browser.click(&format!("#{row} .col-title a")).await;
    browser
        .wait_for("document.querySelector('#movie-state') !== null", 15)
        .await;
    browser.eval("history.back()").await;
    browser
        .wait_for(
            "document.querySelector('#movies') !== null && window.scrollY > 0",
            15,
        )
        .await;
    let back = browser.eval(top).await;
    assert_eq!(back[0], left[0], "the row that was opened is on top");
    let moved = back[1].as_f64().unwrap() - left[1].as_f64().unwrap();
    assert!(moved.abs() < 4.0, "{left} became {back}");
    browser.assert_clean("a list of hundreds of movies").await;
}

/// A page on which nothing moves asks for nothing. One that is looked at again, as on a phone that
/// slept, asks what came meanwhile.
#[tokio::test(flavor = "multi_thread")]
async fn a_list_that_is_looked_at_again_has_the_movie_that_came_meanwhile() {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let world = World::start("browser-movies-again", Some(TMDB_KEY)).await;
    let film = "INSERT INTO movie (tmdb, title, year, status, folder, resolution, monitored, added, \
                  refreshed, cinemas, digital) \
                VALUES (5000, 'Film', 2020, 'In Production', 'Film', '1080p', 1, unixepoch(), \
                  unixepoch(), unixepoch('now', '+700 days'), unixepoch('now', '+800 days'))";
    world.db().execute_batch(film).unwrap();
    let url = format!("http://{}", world.stack.serve.addr);
    browser.sign_in(&url, &world.visit.session).await;
    browser.goto(&format!("{url}/movies")).await;
    let have = "document.querySelector('#movies .state--have') !== null";
    assert_eq!(browser.eval(have).await, false);
    let came = "UPDATE movie SET file = 'Film/a.mkv', file_size = 1, file_quality = '1080p WEB-DL'";
    world.db().execute_batch(came).unwrap();
    browser
        .eval("document.dispatchEvent(new Event('visibilitychange'))")
        .await;
    browser.wait_for(have, 15).await;
    browser.assert_clean("a list that is looked at again").await;
}

#[tokio::test]
async fn library_preview_a_movie_can_be_matched_without_renaming_its_folder() {
    let w = World::start("library-preview-movie", Some(TMDB_KEY)).await;
    let folder = w.library.root.join("Quiet Harbor");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("unknown.mkv"), b"original").unwrap();
    let from = ("source", "movies");
    let preview = w.form("/settings/library/preview", &[from]).await;
    assert_eq!(preview.status, 200);
    let html = preview.text();
    let stamp = html
        .split_once("name=\"stamp\" value=\"")
        .unwrap()
        .1
        .split('"')
        .next()
        .unwrap();
    let apply = "/settings/library/apply";
    let done = w
        .form(
            apply,
            &[from, ("stamp", stamp), ("pick", "0"), ("match-0", "603")],
        )
        .await;
    assert_eq!(done.status, 200, "{}", done.text());
    assert_eq!(w.stored("file"), "Quiet Harbor/unknown.mkv");
    assert_eq!(
        std::fs::read(folder.join("unknown.mkv")).unwrap(),
        b"original"
    );
    assert_eq!(
        w.db()
            .query_row("SELECT count(*) FROM movie_search", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[tokio::test]
async fn a_movies_rules_round_trip_and_choose_the_preferred_release() {
    let world = World::start("movies-formats", Some(TMDB_KEY)).await;
    world.list(&[
        ("1080p.WEB-DL.x264-PLAIN", 0),
        ("Directors.Cut.1080p.BluRay.x265-GOOD", 1),
    ]);
    let rules = [
        ("resolution", "balanced"),
        ("upgrade", "1"),
        ("window", "30"),
        ("delay", "60"),
        (
            "formats",
            "+10 x265\nrequire edition:Directors Cut\nreject group:BAD",
        ),
        ("minimum", "5"),
    ];
    assert_eq!(world.htmx("/movies/add/603", &rules).await.status, 200);
    let page = world.page("/movies/1").await;
    for expected in [
        "<option value=\"balanced\" selected>",
        "name=\"window\" value=\"30\"",
        "name=\"delay\" value=\"60\"",
        "+10 x265\nrequire edition:Directors Cut\nreject group:BAD",
    ] {
        assert!(page.contains(expected), "{expected}");
    }
    let saved = world.stored("resolution");
    let invalid = [("resolution", "any"), ("formats", "require ...")];
    assert_eq!(world.htmx("/movies/1/wish", &invalid).await.status, 400);
    assert_eq!(world.stored("resolution"), saved);
    world
        .until("/movies/1", |page| {
            page.contains("<span class=\"state-quality\">1080p<")
        })
        .await;
    assert!(
        world
            .stored("(SELECT title FROM movie_grab LIMIT 1)")
            .ends_with("x265-GOOD")
    );
}

/// Distinct NZBs from the two groups. The news server has all of STEADY's
/// articles, while one article of each FAULTY post has never been published.
async fn download_examples(world: &World) {
    let source = &world.stack.source;
    let article = source.message_id(0, 1);
    let mut examples = Vec::new();
    for group in ["STEADY", "FAULTY"] {
        for n in 1..=5 {
            let title = format!("Archive.{n}.2024.1080p.WEB-DL.x264-{group}");
            let mut nzb = String::from_utf8(world.stack.nzb_of(0)).unwrap();
            nzb = nzb.replace("</nzb>", &format!("<!-- {title} --></nzb>"));
            if group == "FAULTY" {
                nzb = nzb.replace(&article, &format!("gone{n}@fusenet.test"));
            }
            let mut release =
                Release::new(&title, &title, 1_700_000_000, 300_000, nzb.into_bytes());
            release.item.categories = vec![2000];
            examples.push(release);
        }
    }
    world.indexer.set_releases(examples);
    let request = world.visit.htmx_get("/search?q=Archive");
    let results = support::markup::results(&world.stack.serve.send(&request).await.text());
    assert_eq!(results.len(), 10);
    for row in results {
        let response = world.htmx(&format!("/search/grab/{}", row.id), &[]).await;
        assert_eq!(response.status, 200, "{}", response.text());
        let job: String = world
            .db()
            .query_row(
                "SELECT nzo_id FROM job WHERE release_id = ?1",
                [row.id],
                |r| r.get(0),
            )
            .unwrap();
        if row.title.ends_with("-FAULTY") {
            world.stack.failed(&job).await;
        } else {
            world.stack.completed(&job).await;
        }
    }
}

#[tokio::test]
async fn local_download_history_only_breaks_ties_when_enabled_and_explains_the_choice() {
    let mut world = World::start("movie-reliability", Some(TMDB_KEY)).await;
    download_examples(&world).await;
    let path = world.add(603).await;
    world.until(&path, |page| page.contains("Not found")).await;
    world.list(&[
        ("1080p.WEB-DL.x264-FAULTY", 0),
        ("1080p.WEB-DL.x264-STEADY", 1),
    ]);
    let compare = async || {
        let req = world.visit.htmx_get("/search?q=quiet&compare=movie-1");
        support::markup::unescape(&world.stack.serve.send(&req).await.text())
    };
    let preferred = |page: &str, group: &str| {
        let row = page
            .split("<tr ")
            .find(|row| row.contains("Best on page"))
            .expect("a winner");
        assert!(row.contains(group), "{row}");
    };
    let before = compare().await;
    assert!(!before.contains("Download history"), "{before}");
    preferred(&before, "FAULTY");

    let endpoint = "/system/release-history";
    let status = world.page("/system/status").await;
    assert!(status.contains(endpoint), "missing preference in System");
    let no_token = Req::post(endpoint)
        .cookie(&world.visit.session)
        .header("Origin", &format!("http://{}", world.stack.serve.addr))
        .form(&[("enabled", "1")]);
    assert_eq!(world.stack.serve.send(&no_token).await.status, 403);
    let foreign = Req::post(endpoint)
        .cookie(&world.visit.session)
        .header("Origin", "http://elsewhere.example")
        .form(&[("enabled", "1"), ("csrf", &world.visit.token)]);
    assert_eq!(world.stack.serve.send(&foreign).await.status, 403);
    let duplicate = world
        .form(endpoint, &[("enabled", "0"), ("enabled", "1")])
        .await;
    assert_eq!(duplicate.status, 400);
    let wrong = world.form(endpoint, &[("enabled", "sometimes")]).await;
    assert_eq!(wrong.status, 400);
    preferred(&compare().await, "FAULTY");
    let response = world.form(endpoint, &[("enabled", "1")]).await;
    assert_eq!(response.status, 303, "{}", response.text());
    let after = compare().await;
    preferred(&after, "STEADY");
    for reason in [
        "Download history",
        "STEADY · 5 of 5 completed",
        "FAULTY · 0 of 5 completed",
    ] {
        assert!(after.contains(reason), "{reason} absent: {after}");
    }
    assert_eq!(world.stored("(SELECT COUNT(*) FROM movie_grab)"), "0");

    assert_eq!(world.form(endpoint, &[("enabled", "0")]).await.status, 303);
    preferred(&compare().await, "FAULTY");
    assert_eq!(world.form(endpoint, &[("enabled", "1")]).await.status, 303);
    assert!(world.stack.serve.stop().await.success());
    world.stack.serve.restart().await;
    world
        .until(&path, |page| {
            page.contains("<span class=\"state-quality\">1080p<")
        })
        .await;
    let winner = world.stored("(SELECT title FROM movie_grab LIMIT 1)");
    assert!(winner.ends_with("-STEADY"), "{winner}");
}

#[tokio::test]
async fn the_day_to_start_looking_changes_wanted_and_the_watchers_own_searches() {
    let world = World::start("movie-availability", Some(TMDB_KEY)).await;
    world.indexer.set_releases(Vec::new());
    let at = world.add(604).await;
    let path = format!("{at}/availability");
    assert!(!world.page("/movies/wanted").await.contains("Low Tide"));
    assert_eq!(
        world.form(&path, &[("availability", "never")]).await.status,
        400
    );
    assert_eq!(
        world
            .form(&path, &[("availability", "inCinemas")])
            .await
            .status,
        303
    );
    assert!(
        world
            .page(&at)
            .await
            .contains(r#"value="inCinemas" selected"#)
    );
    assert!(world.page("/movies/wanted").await.contains("Low Tide"));
    world
        .until(&at, |_| !world.stored("searched").is_empty())
        .await;
    assert_eq!(
        world
            .form(&path, &[("availability", "released")])
            .await
            .status,
        303
    );
    assert!(!world.page("/movies/wanted").await.contains("Low Tide"));

    let answer = world
        .form("/movies/add/605", &[("availability", "announced")])
        .await;
    assert_eq!(answer.status, 303);
    assert!(world.page("/movies/wanted").await.contains("Night Train"));
    assert!(
        world
            .page("/movies/add?q=Quiet")
            .await
            .contains(r#"name="availability""#)
    );
}

#[tokio::test]
async fn discovery_reads_only_the_selected_source_and_counts_the_files_in_a_collection() {
    let world = World::start("movie-discovery", Some(TMDB_KEY)).await;
    world.tmdb.set_movies(vec![
        film(603, "Quiet Harbor", -200, Some(-100))
            .collection(14, "Harbor films")
            .actor(18, "Ada"),
        film(604, "Low Tide", 20, None)
            .collection(14, "Harbor films")
            .list(9, "Friday night"),
        film(605, "Far away", 60, None).actor(18, "Ada"),
    ]);
    let film = world.add(603).await;
    world.until(&film, |page| state_of(page) == ["Have"]).await;
    let asked = world.tmdb.requests();
    let detail = world.page(&film).await;
    let discover = world.page("/movies/discover").await;
    assert!(detail.contains("/movies/discover/collection/14") && detail.contains("Harbor films"));
    assert!(detail.contains("/movies/discover/recommendations/603"));
    assert!(detail.contains("/movies/discover/person/18") && detail.contains("Ada"));
    assert!(discover.contains("/movies/discover/popular"));
    assert_eq!(world.tmdb.requests(), asked);

    let collection = world.page("/movies/discover/collection/14").await;
    assert!(collection.contains("1 of 2 on disk"));
    assert!(collection.contains("Low Tide") && !collection.contains("Far away"));
    assert!(collection.contains("/movies/add/604") && !collection.contains("/movies/add/603"));
    let list = world.page("/movies/discover/list/9").await;
    assert!(
        list.contains("Friday night") && list.contains("Low Tide") && !list.contains("Far away")
    );
    let actor = world.page("/movies/discover/person/18").await;
    assert!(actor.contains("Far away") && !actor.contains("Low Tide"));
    let related = world.page("/movies/discover/recommendations/603").await;
    assert!(related.contains("Far away") && related.contains("Low Tide"));
    assert!(!related.contains(TMDB_KEY));
    assert!(
        world
            .page("/movies/discover/popular")
            .await
            .contains("Far away")
    );
    let added = world.form("/movies/add/604", &[]).await;
    assert_eq!(added.status, 303);
    assert!(
        !world
            .page("/movies/discover/collection/14")
            .await
            .contains("/movies/add/604")
    );
}

#[tokio::test]
async fn following_an_actor_imports_the_cast_and_can_be_stopped_from_discover() {
    let world = World::start("movie-follow", Some(TMDB_KEY)).await;
    world.tmdb.set_movies(vec![
        film(603, "North", 90, None).actor(8, "Ada"),
        film(604, "South", 180, None).actor(8, "Ada"),
        film(605, "East", 60, None),
    ]);
    let path = "/movies/discover/person/8/follow";
    let fields = [("mode", "all"), ("resolution", "1080p")];
    assert!(world.page("/movies/discover/person/8").await.contains(path));
    let answer = world.form(path, &fields).await;
    assert_eq!(answer.status, 303);
    world
        .until("/movies", |page| {
            page.contains("North") && page.contains("South")
        })
        .await;
    assert_eq!(world.stored("resolution"), "1080p");
    assert!(!world.page("/movies").await.contains("East"));
    let stop = "/movies/discover/person/8/unfollow";
    assert!(world.page("/movies/discover").await.contains(stop));
    assert_eq!(world.form(stop, &[]).await.status, 303);
    assert!(!world.page("/movies/discover").await.contains(stop));
    assert!(world.page("/movies").await.contains("South"));
}

#[tokio::test]
async fn a_stale_cutoff_page_shows_the_last_files_and_keeps_the_real_total() {
    let world = World::start("cutoff-pages", Some(TMDB_KEY)).await;
    world.db().execute_batch(
        "WITH RECURSIVE titles(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM titles WHERE n<101)
         INSERT INTO movie(tmdb,title,status,folder,resolution,upgrade,monitored,added,file,file_size,file_quality)
         SELECT n,printf('Evening %03d',n),'Released',printf('Film %03d',n),'balanced',1,1,1,
           'Film.mkv',100,'720p WEB-DL' FROM titles",
    ).unwrap();
    let path = "/movies/wanted?cutoff=1&page=4294967295";
    let html = world.page(path).await;
    assert!(html.contains("101 below cutoff") && html.contains("Page 2 of 2"));
    assert!(html.contains("Evening 101") && !html.contains("Evening 100"));
    world
        .db()
        .execute("UPDATE movie SET monitored=0 WHERE tmdb=101", [])
        .unwrap();
    let html = world.page("/movies/wanted?cutoff=1&page=2").await;
    assert!(html.contains("100 below cutoff") && html.contains("Evening 100"));
    assert!(!html.contains("Evening 101") && !html.contains("Page 2 of"));
}

#[tokio::test]
async fn wanted_opens_the_matching_editor_and_the_cutoff_fits_a_cover_screen() {
    let Some(browser) = Browser::start(344, 800, "dark").await else {
        return;
    };
    let world = World::start("cutoff-phone", Some(TMDB_KEY)).await;
    world.list(&[]);
    world.add(603).await;
    world.add(604).await;
    let url = format!("http://{}", world.stack.serve.addr);
    browser.sign_in(&url, &world.visit.session).await;
    for (query, scope) in [("", "missing"), ("?cutoff=1", "cutoff")] {
        if scope == "cutoff" {
            world.db().execute("UPDATE movie SET file='Film.mkv', file_quality='720p WEB-DL', file_size=100, upgrade=1, resolution='balanced' WHERE tmdb=603", []).unwrap();
        }
        browser.goto(&format!("{url}/movies/wanted{query}")).await;
        assert_eq!(
            browser
                .eval("!!document.querySelector('form[action$=\"/library/manage\"] button')")
                .await,
            true,
            "{scope}"
        );
        for face in support::browser::FACES {
            browser.face(face).await;
            for width in [344, 854, 740, 320] {
                browser
                    .call(json!({"cmd":"viewport","width":width,"height":770,"mobile":true}))
                    .await;
                browser
                    .assert_on_screen(&format!("wanted {scope} {face} {width}"))
                    .await;
                if scope == "cutoff" {
                    let readable = browser.eval(r#"(() => {
                        const row = document.querySelector('.cutoff-table tbody tr');
                        const [name, held, target] = [...row.cells].map(cell => cell.getBoundingClientRect());
                        const rem = parseFloat(getComputedStyle(document.documentElement).fontSize);
                        return held.width > 7 * rem && target.width > 7 * rem &&
                            (innerWidth > 25 * rem || name.bottom <= held.top + 1);
                    })()"#).await;
                    assert_eq!(readable, true, "{face}, width {width}");
                }
            }
        }
        browser
            .click("form[action$='/library/manage'] button")
            .await;
        browser
            .wait_for("document.querySelectorAll('.bulk-pick').length===1", 10)
            .await;
        assert_eq!(
            browser
                .eval("document.querySelector('#library-filter [name=scope]').value")
                .await,
            scope
        );
        assert_eq!(
            browser
                .eval("document.querySelector('.bulk-pick strong').innerText")
                .await,
            "Quiet Harbor"
        );
    }
    browser.assert_clean("edit from Wanted").await;
}

#[tokio::test]
async fn editing_missing_movies_omits_future_releases_and_present_files() {
    let world = World::start("edit-missing", Some(TMDB_KEY)).await;
    world.list(&[]);
    world.add(603).await;
    world.add(604).await;
    let edit = "/settings/library/manage";
    let fields = [("source", "movies"), ("scope", "missing")];
    let html = world.form(edit, &fields).await.text();
    assert!(html.contains("Quiet Harbor") && !html.contains("Low Tide"));
    assert_eq!(html.matches("name=\"pick\"").count(), 1);
    world.db().execute("UPDATE movie SET file='Film.mkv', file_quality='720p WEB-DL', file_size=100, upgrade=1, resolution='balanced' WHERE tmdb=603", []).unwrap();
    let present = world.form(edit, &fields).await.text();
    assert_eq!(present.matches("name=\"pick\"").count(), 0);
    let cutoff = world
        .form(edit, &[("source", "movies"), ("scope", "cutoff")])
        .await
        .text();
    assert!(cutoff.contains("Quiet Harbor") && !cutoff.contains("Low Tide"));
    assert_eq!(cutoff.matches("name=\"pick\"").count(), 1);
}

#[tokio::test]
async fn search_compares_each_release_with_the_movies_rules_without_a_grab() {
    let world = World::start("compare-film", Some(TMDB_KEY)).await;
    world.list(&[
        ("1080p.WEB-DL.x264-PLAIN", 0),
        ("1080p.BluRay.x265-GOOD", 1),
    ]);
    let rules = [
        ("resolution", "balanced"),
        ("minimum", "15"),
        ("formats", "+10 x265\nreject group:PLAIN"),
    ];
    assert_eq!(world.htmx("/movies/add/603", &rules).await.status, 200);
    let req = world
        .visit
        .get("/search?q=quiet&compare=movie-1")
        .header("HX-Request", "true");
    let page = world.stack.serve.send(&req).await.text();
    assert!(page.contains("Rejected by rule 2"), "{page}");
    assert!(page.contains("Score 10 below 15"), "{page}");
    assert!(page.contains("reject group:PLAIN"), "{page}");
    assert!(page.contains("+10 x265"), "{page}");
    assert_eq!(world.stored("(SELECT COUNT(*) FROM movie_grab)"), "0");
    assert!(
        support::markup::unescape(&world.page("/movies/1").await)
            .contains("q=Quiet+Harbor&cat=2000")
    );
    world.db().execute("UPDATE movie SET file='Film.mkv', file_quality='720p WEB-DL', file_size=100, upgrade=1", []).unwrap();
    let page = world.page("/movies/wanted?cutoff=1").await;
    assert!(
        page.contains("1 below cutoff") && page.contains("720p WEB-DL"),
        "{page}"
    );
}

#[tokio::test]
async fn a_comparison_names_the_rule_that_beats_a_preferred_source_without_grabbing() {
    let world = World::start("compare-order", Some(TMDB_KEY)).await;
    world.list(&[]);
    let rules = [
        ("resolution", "balanced"),
        ("formats", "+10 x265\n-3 group:GOOD\n+20 group:ABSENT"),
    ];
    let added = world.htmx("/movies/add/603", &rules).await;
    assert_eq!(added.status, 200, "{}", added.text());
    world
        .until("/movies/1", |page| page.contains("Not found"))
        .await;
    world.list(&[
        ("1080p.WEB-DL.x264-PLAIN", 0),
        ("1080p.BluRay.x265-GOOD", 1),
    ]);
    let req = world
        .visit
        .get("/search?q=quiet&compare=movie-1")
        .header("HX-Request", "true");
    let page = support::markup::unescape(&world.stack.serve.send(&req).await.text());
    assert!(
        page.contains("Best on page") && page.contains("Score 7"),
        "{page}"
    );
    assert!(page.contains("Higher format score · 7 vs 0"), "{page}");
    let winner = page
        .split_once("href=\"#release-")
        .unwrap()
        .1
        .split('"')
        .next()
        .unwrap();
    let row = page
        .split_once(&format!("id=\"release-{winner}\""))
        .unwrap()
        .1
        .split("</tr>")
        .next()
        .unwrap();
    assert!(
        row.contains("Best on page") && row.contains("x265"),
        "{row}"
    );
    assert!(
        page.contains("+10 x265") && page.contains("-3 group:GOOD"),
        "{page}"
    );
    assert!(!page.contains("group:ABSENT"));
    assert_eq!(world.stored("(SELECT COUNT(*) FROM movie_grab)"), "0");
}

#[tokio::test]
async fn a_fold_keeps_the_comparison_open_and_the_winner_in_reach() {
    let Some(browser) = Browser::start(344, 830, "dark").await else {
        return;
    };
    let world = World::start("compare-fold", Some(TMDB_KEY)).await;
    world.list(&[]);
    let rules = [("resolution", "balanced"), ("formats", "+10 x265")];
    assert_eq!(world.htmx("/movies/add/603", &rules).await.status, 200);
    world
        .until("/movies/1", |page| page.contains("Not found"))
        .await;
    world.list(&[
        ("1080p.WEB-DL.x264-PLAIN", 0),
        ("1080p.WEB-DL.x265-BEST", 1),
    ]);
    let base = format!("http://{}", world.stack.serve.addr);
    browser.sign_in(&base, &world.visit.session).await;
    browser.goto(&format!("{base}/movies/1")).await;
    browser.click(".compare-link").await;
    browser
        .wait_for("document.querySelector('details.release-comparison a')", 10)
        .await;
    browser
        .click("details.release-comparison:has(a) summary")
        .await;
    for face in support::browser::FACES {
        browser.face(face).await;
        for width in [344, 854, 740, 320] {
            browser
                .call(json!({"cmd":"viewport","width":width,"height":756,"mobile":true}))
                .await;
            browser.assert_on_screen("release reasons").await;
            let boxes = browser
                .eval(
                    r#"(() => {
                const why = document.querySelector('details.release-comparison[open]');
                const row = why.closest('tr');
                const rem = parseFloat(getComputedStyle(document.documentElement).fontSize);
                const box = el => el.getBoundingClientRect();
                const title = box(row.querySelector('.row-name'));
                const facts = box(row.querySelector('.release-facts'));
                return [box(why).width >= title.width - 1, box(why).bottom <= facts.top + 1,
                    box(why.querySelector('a')).height >= 2 * rem];
            })()"#,
                )
                .await;
            assert_eq!(boxes, json!([true, true, true]), "width {width}, {face}");
        }
    }
    browser.click("details.release-comparison[open] a").await;
    browser
        .wait_for(
            "document.querySelector('tr.release:target')?.innerText.includes('Best on page')",
            10,
        )
        .await;
    assert_eq!(world.stored("(SELECT COUNT(*) FROM movie_grab)"), "0");
    browser.assert_clean("jump to winning release").await;
}

#[tokio::test]
async fn the_comparison_shows_why_an_equal_resolution_file_would_change() {
    let world = World::start("compare-scored-upgrade", Some(TMDB_KEY)).await;
    world.list(&[]);
    let rules = [
        ("resolution", "balanced"),
        ("upgrade", "1"),
        ("formats", "+6 HEVC"),
        ("score_cutoff", "10"),
    ];
    let added = world.htmx("/movies/add/603", &rules).await;
    assert_eq!(added.status, 200, "{}", added.text());
    world
        .until("/movies/1", |page| page.contains("Not found"))
        .await;
    world.db().execute(
        "UPDATE movie SET file='Film.mkv', file_quality='1080p WEB-DL', file_size=100, \
         file_release='Quiet.Harbor.1080p.WEB-DL.x264-OLD', file_first=unixepoch(), file_at=unixepoch() WHERE tmdb=603",
        [],
    ).unwrap();
    world.list(&[
        ("1080p.WEB-DL.HEVC-NEW", 0),
        ("1080p.WEB-DL.x264.PROPER-FIX", 1),
    ]);
    let req = world
        .visit
        .get("/search?q=quiet&compare=movie-1")
        .header("HX-Request", "true");
    let html = support::markup::unescape(&world.stack.serve.send(&req).await.text());
    assert!(html.contains("Upgrade · Score 0 → 6"), "{html}");
    assert!(html.contains("Upgrade · Revision 1 → 2"), "{html}");
    assert!(!html.contains("1080p WEB-DL → 1080p WEB-DL"));
    assert_eq!(world.stored("(SELECT COUNT(*) FROM movie_grab)"), "0");
}

#[tokio::test]
async fn poster_browsing_and_movie_nfo_use_only_the_saved_metadata_and_keyless_artwork() {
    let world = World::start("movie-gallery", Some(TMDB_KEY)).await;
    world.tmdb.set_movies(vec![
        film(7, "Rain & Sun", 30, None)
            .poster("/rain.jpg")
            .actor(11, "Mo <Jo>"),
        film(8, "Late", 60, None).poster("//elsewhere/evil.jpg"),
    ]);
    let at = world.add(7).await;
    let other = world.add(8).await;
    let requests = world.tmdb.requests().len();
    let list = world.page("/movies").await;
    assert!(list.contains("/movies?view=posters"));
    assert!(!list.contains("/poster\""));
    let list = support::markup::unescape(&world.page("/movies?sort=-title").await);
    assert!(list.contains("/movies?view=posters&sort=-title"));
    let sorted = support::markup::unescape(&world.page("/movies?view=posters&sort=-title").await);
    assert!(sorted.contains("/movies?sort=-title"));
    assert!(sorted.contains("?view=posters&sort=-title&preview=2"));
    assert!(sorted.contains(r#"<h2>Rain & Sun"#));
    let grid = world.page("/movies?view=posters&preview=1").await;
    assert!(grid.contains(&format!("{at}/poster\"")) && grid.contains("loading=\"lazy\""));
    assert!(!grid.contains("elsewhere") && !grid.contains(TMDB_KEY));
    assert!(grid.contains("id=\"media-preview\"") && grid.contains("Mo &#60;Jo&#62;"));
    assert!(world.page(&at).await.contains(&format!("{at}/movie.nfo")));
    let nfo = world.get(&format!("{at}/movie.nfo")).await;
    assert_eq!(nfo.status, 200);
    assert_eq!(
        nfo.header("content-disposition"),
        Some("attachment; filename=\"movie.nfo\"")
    );
    let xml = nfo.text();
    assert!(
        xml.contains("<title>Rain &amp; Sun</title>") && xml.contains("<name>Mo &lt;Jo&gt;</name>"),
        "{xml}"
    );
    assert!(!xml.contains(TMDB_KEY));
    assert_eq!(world.get(&format!("{other}/poster")).await.status, 404);
    assert_eq!(world.tmdb.requests().len(), requests);
    let poster = world.get(&format!("{at}/poster")).await;
    assert_eq!(poster.status, 200);
    assert_eq!(poster.header("content-type"), Some("image/jpeg"));
    assert_eq!(world.tmdb.requests()[requests..], ["/t/p/w342/rain.jpg"]);
}

#[tokio::test]
async fn the_poster_preview_shares_a_wide_screen_and_stacks_on_a_phone() {
    let Some(browser) = Browser::start(846, 820, "dark").await else {
        return;
    };
    let world = World::start("poster-fold", Some(TMDB_KEY)).await;
    world.add(604).await;
    world.add(605).await;
    let base = format!("http://{}", world.stack.serve.addr);
    browser.sign_in(&base, &world.visit.session).await;
    browser.goto(&format!("{base}/movies?view=posters")).await;
    browser
        .wait_for("document.querySelector('#media-preview') !== null", 10)
        .await;
    let panes = "(() => {const a = document.querySelector('.poster-grid').getBoundingClientRect(), b = document.querySelector('#media-preview').getBoundingClientRect(); return [a.right <= b.left, document.documentElement.scrollWidth <= innerWidth]})()";
    assert_eq!(browser.eval(panes).await, json!([true, true]));
    browser.click("a[href*='preview=1']").await;
    browser
        .wait_for(
            "document.querySelector('#media-preview h2').textContent.includes('Low Tide')",
            10,
        )
        .await;
    browser
        .call(json!({"cmd":"viewport","width":360,"height":780,"mobile":true}))
        .await;
    for face in support::browser::FACES {
        browser.face(face).await;
        assert_eq!(browser.eval(panes).await, json!([false, true]), "{face}");
    }
    browser.face("own").await;
    photograph(&browser, "posters").await;
    world.tmdb.set_movies(vec![
        film(604, "Quiet Harbor: Low Tide", -3, Some(30)).collection(8, "Harbor"),
        film(607, "Harbor Sunrise", 90, None).collection(8, "Harbor"),
    ]);
    browser
        .goto(&format!("{base}/movies/discover/collection/8"))
        .await;
    photograph(&browser, "discover").await;
    browser.click(".watchlist summary").await;
    photograph(&browser, "watchlist").await;
    browser
        .call(json!({"cmd":"viewport","width":360,"height":780,"mobile":true}))
        .await;
    for face in support::browser::FACES {
        browser.face(face).await;
        assert_eq!(
            browser
                .eval("document.documentElement.scrollWidth <= innerWidth")
                .await,
            true,
            "{face}"
        );
    }
    browser.assert_clean("poster layout").await;
}

#[tokio::test]
async fn a_director_follow_leaves_their_acting_roles_alone() {
    let world = World::start("movie-director", Some(TMDB_KEY)).await;
    world.tmdb.set_movies(vec![
        film(603, "North", 90, None).director(8, "Ada"),
        film(604, "South", 180, None).director(8, "Ada"),
        film(605, "East", 60, None).actor(8, "Ada"),
    ]);
    let film = world.add(603).await;
    let director = "/movies/discover/director/8";
    assert!(world.page(&film).await.contains(director));
    assert!(
        world
            .page(&format!("{film}/movie.nfo"))
            .await
            .contains("<director>Ada</director>")
    );
    let works = world.page(director).await;
    assert!(works.contains("South") && !works.contains("East"));
    let actor = world.page("/movies/discover/person/8").await;
    assert!(actor.contains("East") && !actor.contains("South"));
    let answer = world
        .form(&format!("{director}/follow"), &[("mode", "all")])
        .await;
    assert_eq!(answer.status, 303);
    world.until("/movies", |page| page.contains("South")).await;
    assert!(!world.page("/movies").await.contains("East"));
    assert!(
        world
            .page("/movies/discover")
            .await
            .contains(&format!("{director}/unfollow"))
    );
}

#[tokio::test]
async fn a_watchlist_import_resolves_imdb_and_trakt_movies_without_following_export_urls() {
    let world = World::start("movie-watchlist", Some(TMDB_KEY)).await;
    world.tmdb.set_movies(vec![
        film(603, "Northern", 90, None).imdb("tt0000603"),
        film(604, "Southern", 180, None).imdb("tt0000604"),
        film(605, "Eastern", 60, None).imdb("tt0000605"),
    ]);
    let path = "/movies/discover/import";
    assert!(world.page("/movies/discover").await.contains(path));
    let invalid = "Const,Title\ntt0000603,Valid\nhttps://elsewhere/9,Invalid";
    let asked = world.tmdb.requests();
    assert_eq!(
        world.form(path, &[("watchlist", invalid)]).await.status,
        400
    );
    assert_eq!(world.tmdb.requests(), asked);

    let csv = "\u{feff}Position,Const,Description,Title,Title Type,URL\r\n1,tt0000603,\"One,\nTwo\",Northern,Movie,https://elsewhere/ignored\r\n2,tt0000605,,Eastern,TV Series,\r\n3,tt0000603,,,Movie,";
    let fields = [("watchlist", csv), ("resolution", "1080p")];
    assert_eq!(world.form(path, &fields).await.status, 303);
    world
        .until("/movies", |page| page.contains("Northern"))
        .await;
    let json = r#"[{"type":"show","show":{"ids":{"tmdb":605}}},
                   {"type":"movie","movie":{"ids":{"tmdb":603}}},
                   {"type":"movie","movie":{"ids":{"tmdb":604}}},
                   {"type":"movie","movie":{"ids":{"imdb":"tt0000999"}}}]"#;
    assert_eq!(world.form(path, &[("watchlist", json)]).await.status, 303);
    world
        .until("/movies", |page| page.contains("Southern"))
        .await;
    world
        .until("/movies/discover", |page| page.contains("1 unmatched"))
        .await;
    assert!(!world.page("/movies").await.contains("Eastern"));
    assert_eq!(world.stored("resolution"), "1080p");
    let asked = world.tmdb.requests();
    assert_eq!(
        asked
            .iter()
            .filter(|path| path.starts_with("/3/find/tt0000603?"))
            .count(),
        1
    );
    assert!(
        !asked
            .iter()
            .any(|path| path.contains("elsewhere") || path.contains("tt0000605"))
    );
    assert_eq!(world.form("/movies/discover/clear", &[]).await.status, 303);
    assert!(!world.page("/movies/discover").await.contains("1 unmatched"));
    assert!(world.page("/movies").await.contains("Southern"));
}

#[tokio::test]
async fn clearing_a_watchlist_stops_the_movie_that_tmdb_is_still_reading() {
    let world = World::start("movie-cancel-import", Some(TMDB_KEY)).await;
    world.tmdb.set_faults(HttpFaults {
        hold: true,
        only: "/movie/604",
        ..HttpFaults::default()
    });
    let path = "/movies/discover/import";
    let queue = r#"[{"movie":{"ids":{"tmdb":604}}}]"#;
    assert_eq!(world.form(path, &[("watchlist", queue)]).await.status, 303);
    world
        .until("/movies/discover", |page| {
            page.contains("1 pending")
                && world
                    .tmdb
                    .requests()
                    .iter()
                    .any(|url| url.starts_with("/3/movie/604?"))
        })
        .await;
    assert_eq!(world.form("/movies/discover/clear", &[]).await.status, 303);
    let next = r#"[{"movie":{"ids":{"tmdb":605}}}]"#;
    assert_eq!(world.form(path, &[("watchlist", next)]).await.status, 303);
    world.tmdb.set_faults(HttpFaults::default());
    let list = world
        .until("/movies", |page| page.contains("Night Train"))
        .await;
    assert!(!list.contains("Low Tide"));
}

#[tokio::test]
async fn radarr_migration_keeps_the_local_file_and_the_release_window() {
    use support::origin::{Origin, Page};
    let source = Origin::start().await;
    source.set(
        "/api/v3/qualityprofile",
        Page::ok(
            serde_json::to_vec(&json!([{"id":7,"name":"HD-1080p","upgradeAllowed":true}])).unwrap(),
        ),
    );
    source.set("/api/v3/movie",Page::ok(serde_json::to_vec(&json!([{"tmdbId":603,"path":"/remote/Quiet Harbor","title":"Quiet Harbor","hasFile":true,"minimumAvailability":"inCinemas","qualityProfileId":7,"monitored":true}])).unwrap()));
    let w = World::start("radarr-migration", Some(TMDB_KEY)).await;
    let folder = w.library.root.join("Quiet Harbor");
    std::fs::create_dir_all(&folder).unwrap();
    let movie = folder.join("movie.mkv");
    std::fs::write(&movie, b"local film").unwrap();
    let config = &w.stack.serve.config;
    let original = std::fs::read_to_string(config).unwrap();
    let new = format!(
        r#"{original}
[[app]]
name="Old library"
kind="radarr"
url="{}"
api_key="{INDEXER_KEY}"
fusenet_url="http://fusenet:7272"
category="films"
sync="off"
"#,
        source.url("")
    );
    std::fs::write(config, new).unwrap();
    assert_eq!(w.form("/settings/reload/import", &[]).await.status, 303);
    let app = ("app", "Old library");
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
    let migrated = w
        .form(
            "/settings/library/migrate",
            &[app, ("stamp", stamp), ("pick", "0"), ("monitor", "yes")],
        )
        .await;
    assert_eq!(migrated.status, 200, "{}", migrated.text());
    let result: (i64, String, bool, bool, String, String) = w
        .db()
        .query_row(
            "SELECT tmdb,resolution,upgrade,monitored,availability,file FROM movie",
            [],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            },
        )
        .unwrap();
    assert_eq!(
        result,
        (
            603,
            "1080p".into(),
            true,
            true,
            "inCinemas".into(),
            "Quiet Harbor/movie.mkv".into()
        )
    );
    assert_eq!(std::fs::read(movie).unwrap(), b"local film");
    assert!(
        source
            .requests()
            .iter()
            .all(|line| line.starts_with("GET "))
    );
}

#[tokio::test]
async fn media_information_lists_only_matching_subtitles_on_the_movie_in_the_library() {
    let world = World::start("movies-media", Some(TMDB_KEY)).await;
    let had = world.add(603).await;
    let page = world.until(&had, |page| state_of(page) == ["Have"]).await;
    let path = format!("{had}/media");
    assert!(page.contains(&format!("hx-post=\"{path}\"")));
    let name = format!("Quiet Harbor ({})", &day(-200)[..4]);
    let file = world
        .library
        .root
        .join(&name)
        .join(format!("{name} [1080p WEB-DL].mkv"));
    let fixture = include_bytes!("../../../fixtures/web/media-info/sample.mkv");
    std::fs::write(&file, fixture).unwrap();
    std::fs::write(file.with_extension("ita.forced.srt"), b"subtitle").unwrap();
    // The longer edition shares a prefix, but its subtitle belongs to it.
    std::fs::write(file.with_extension("Extended.mkv"), b"longer").unwrap();
    std::fs::write(file.with_extension("Extended.fr.srt"), b"longer subtitle").unwrap();
    std::fs::write(file.with_extension("txt"), b"notes").unwrap();
    std::os::unix::fs::symlink(&file, file.with_extension("spa.ass")).unwrap();
    let response = world.htmx(&path, &[("path", "/etc/passwd")]).await;
    assert_eq!(response.status, 200);
    let info = response.text();
    assert!(info.contains("ita.forced.srt"), "{info}");
    assert!(!info.contains("Extended.fr.srt"), "{info}");
    assert!(!info.contains("spa.ass") && !info.contains("txt") && !info.contains("passwd"));
    if std::path::Path::new("/usr/bin/ffprobe").is_file()
        && std::path::Path::new("/usr/bin/prlimit").is_file()
    {
        for detail in ["320 × 180", "HDR", "h264", "fra", "aac", "eng", "subrip"] {
            assert!(info.contains(detail), "{info}");
        }
    }
    std::fs::remove_file(&file).unwrap();
    std::os::unix::fs::symlink(file.with_extension("txt"), &file).unwrap();
    let info = world.htmx(&path, &[]).await.text();
    assert!(!info.contains("ita.forced.srt") && !info.contains("h264"));
}

#[tokio::test]
async fn the_movie_rule_editor_fits_a_phone_and_saves_the_edition_and_delay_together() {
    let Some(browser) = Browser::start(320, 740, "dark").await else {
        return;
    };
    let world = World::start("movie-editor", Some(TMDB_KEY)).await;
    let film = world.add(603).await;
    let url = format!("http://{}", world.stack.serve.addr);
    browser.sign_in(&url, &world.visit.session).await;
    browser
        .call(json!({"cmd":"viewport","width":320,"height":740,"mobile":true}))
        .await;
    browser.goto(&format!("{url}{film}")).await;
    browser.click(".release-rules summary").await;
    for face in support::browser::FACES {
        browser.face(face).await;
        assert_eq!(browser.eval("document.querySelector('.release-rules').scrollWidth <= document.querySelector('.release-rules').clientWidth + 1").await, true, "{face}");
    }
    browser.eval("document.querySelector('#formats').value = '+12 edition:Directors Cut'; document.querySelector('.release-rules [name=delay]').value = 73").await;
    browser.click(".release-rules button").await;
    world
        .until(&film, |page| {
            page.contains("+12 edition:Directors Cut")
                && page.contains("name=\"delay\" value=\"73\"")
        })
        .await;
    browser.assert_clean("movie rule editor").await;
}

#[tokio::test]
async fn an_additional_movie_root_survives_restart_and_receives_the_download() {
    let mut world = World::start("extra-root-movie", Some(TMDB_KEY)).await;
    let extra = Scratch::new("extra-root-films");
    let roots = "/settings/library/roots";
    let path = extra.root.to_str().unwrap();
    assert!(world.page("/settings/import").await.contains(roots));
    for bad in ["relative", "/", "/does-not-exist-fusenet"] {
        let answer = world
            .form(roots, &[("source", "movies"), ("path", bad)])
            .await;
        assert_eq!(answer.status, 400, "{bad}");
    }
    let add = world
        .form(roots, &[("source", "movies"), ("path", path)])
        .await;
    assert_eq!(add.status, 303, "{}", add.text());
    assert_eq!(
        world
            .form("/movies/add/603", &[("root", "99")])
            .await
            .status,
        400
    );
    assert_eq!(
        world.form("/series/add/526", &[("root", "1")]).await.status,
        400
    );
    assert!(world.page("/movies/add?q=Quiet").await.contains(path));
    assert!(world.stack.serve.stop().await.success());
    world.stack.serve.restart().await;
    world.visit = Visit::of(&world.stack).await;
    assert!(world.page("/movies/discover/popular").await.contains(path));
    let answer = world.form("/movies/add/603", &[("root", "1")]).await;
    assert_eq!(answer.status, 303, "{}", answer.text());
    let page = world
        .until("/movies/1", |page| state_of(page) == ["Have"])
        .await;
    assert!(page.contains(path));
    let stored = world.stored("file");
    assert_eq!(
        std::fs::metadata(extra.root.join(&stored)).unwrap().len(),
        300_000
    );
    assert!(!world.library.root.join(&stored).exists());
    std::fs::write(
        extra.root.join(&stored).with_extension("es.srt"),
        b"Subtitle",
    )
    .unwrap();
    let tracks = world.htmx("/movies/1/media", &[]).await;
    assert!(tracks.text().contains(".es.srt"), "{}", tracks.text());
    assert_eq!(world.stored("root_id"), "1");
    let incoming: String = world
        .db()
        .query_row("SELECT output_dir FROM job", [], |r| r.get(0))
        .unwrap();
    assert_eq!(std::path::Path::new(&incoming), extra.root.join(".fusenet"));
    let remove = world
        .form("/settings/library/roots/remove", &[("root", "1")])
        .await;
    assert_eq!(remove.status, 409);
    assert!(extra.root.join(stored).is_file());
}

#[tokio::test]
async fn a_long_saved_profile_name_stays_inside_the_phone() {
    let Some(browser) = Browser::start(320, 740, "dark").await else {
        return;
    };
    let world = World::start("saved-profiles", Some(TMDB_KEY)).await;
    let film = world.add(603).await;
    let url = format!("http://{}", world.stack.serve.addr);
    browser.sign_in(&url, &world.visit.session).await;
    browser
        .call(json!({"cmd":"viewport","width":320,"height":740,"mobile":true}))
        .await;
    browser.goto(&format!("{url}{film}")).await;
    browser.eval("document.querySelector('[name=profile_name]').closest('details').open = true; document.querySelector('[name=profile_name]').value = 'W'.repeat(64)").await;
    browser
        .click("button[value=save][name=profile_action]")
        .await;
    browser
        .wait_for("document.querySelector('[name=profile_id]') !== null", 15)
        .await;
    browser.eval("document.querySelector('[name=profile_id]').closest('details').open = true; document.querySelector('[name=profile_id]').selectedIndex = 1").await;
    for face in support::browser::FACES {
        browser.face(face).await;
        assert_eq!(browser.eval("(() => { const d = document.querySelector('[name=profile_id]').closest('details'); return d.scrollWidth <= d.clientWidth + 1; })()").await, true, "{face}");
    }
    browser.assert_clean("saved profiles").await;
}

#[tokio::test]
async fn activity_translates_navigation_without_renaming_a_movie_called_home() {
    let Some(browser) = Browser::start(344, 800, "dark").await else {
        return;
    };
    let world = World::start("activity-language", Some(TMDB_KEY)).await;
    let film = world.add(603).await;
    world
        .db()
        .execute("UPDATE movie SET title='Home' WHERE id=1", [])
        .unwrap();
    let url = format!("http://{}", world.stack.serve.addr);
    browser.sign_in(&url, &world.visit.session).await;
    browser.goto(&format!("{url}{film}")).await;
    browser
        .eval("localStorage.setItem('fusenet.language:', 'es'); true")
        .await;
    browser.goto(&format!("{url}{film}/activity")).await;
    assert_eq!(
        browser
            .eval("document.querySelector('#nav a').textContent.trim()")
            .await,
        "Inicio"
    );
    assert_eq!(
        browser
            .eval("document.querySelector('.page-head a').textContent.trim()")
            .await,
        "Home"
    );
    browser.assert_clean("activity in Spanish").await;
}

#[tokio::test]
async fn movie_activity_links_grabs_to_history_and_explains_the_next_search() {
    let world = World::start("movie-activity", Some(TMDB_KEY)).await;
    world.list(&[("720p.WEB-DL.H264-ONE", 0)]);
    world
        .htmx(
            "/movies/add/603",
            &[("resolution", "1080p"), ("upgrade", "1")],
        )
        .await;
    let page = world
        .until("/movies/1", |html| {
            html.contains("state-quality\">720p") && next_of(html).is_none()
        })
        .await;
    assert!(page.contains("href=\"/movies/1/activity\""));
    let id: String = world
        .db()
        .query_row("SELECT nzo_id FROM movie_grab", [], |row| row.get(0))
        .unwrap();
    let first: i64 = world
        .db()
        .query_row("SELECT file_first FROM movie", [], |row| row.get(0))
        .unwrap();
    let html = world.page("/movies/1/activity").await;
    assert!(html.contains("<h1>Activity</h1>") && html.contains("Quiet Harbor"));
    assert!(html.contains("Search completed") && html.contains("Imported"));
    assert!(html.contains("720p.WEB-DL.H264-ONE"));
    assert!(html.contains(&format!("/history?job={id}#job-{id}")));
    assert!(
        html.contains("Next search") && html.contains(&format!("data-ts=\"{}\"", first + 86_400))
    );
    assert_eq!(world.get("/movies/999/activity").await.status, 404);
    assert_eq!(world.get("/series/1/activity").await.status, 404);
    world.htmx("/movies/1/remove", &[]).await;
    assert_eq!(world.get("/movies/1/activity").await.status, 404);
}

#[tokio::test]
async fn movie_activity_keeps_the_reason_for_a_blocked_release() {
    let world = World::start("movie-block-activity", Some(TMDB_KEY)).await;
    world.stack.news.set_faults(fusenet_testserver::Faults {
        missing: [world.stack.source.message_id(0, 2)].into(),
        ..Default::default()
    });
    let path = world.add(603).await;
    support::eventually("movie is blocked", || {
        world
            .db()
            .query_row("SELECT COUNT(*) FROM movie_block", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap()
            > 0
    })
    .await;
    let html = world.page(&format!("{path}/activity")).await;
    assert!(html.contains("Release blocked") && html.contains("1080p.WEB-DL.H264-FUSE"));
    assert!(html.contains("Missing articles"), "{html}");
}

#[tokio::test]
async fn movie_activity_names_a_bounded_sample_of_rejections_without_release_passwords() {
    let world = World::start("movie-rejections", Some(TMDB_KEY)).await;
    world.list(&[
        ("720p.WEB-DL.H264-ONE{{private-word}}", 0),
        ("720p.WEB-DL.H264-TWO", 0),
        ("720p.WEB-DL.H264-THREE", 0),
        ("720p.WEB-DL.H264-FOUR", 0),
    ]);
    let added = world
        .htmx("/movies/add/603", &[("resolution", "1080p")])
        .await;
    assert_eq!(added.header("hx-redirect"), Some("/movies/1"));
    let page = world
        .until("/movies/1/activity", |html| {
            html.contains("Search completed")
        })
        .await;
    assert!(
        page.contains("Outside profile") && page.contains("720p.WEB-DL.H264-"),
        "{page}"
    );
    assert_eq!(page.matches("720p.WEB-DL.H264-").count(), 3);
    assert!(!page.contains("private-word"));
    assert_eq!(
        world
            .db()
            .query_row("SELECT count(*) FROM movie_grab", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[tokio::test]
async fn movie_profile_preview_is_a_draft_until_save_even_when_resolution_changes() {
    let Some(browser) = Browser::start(344, 740, "dark").await else {
        return;
    };
    let world = World::start("movie-profile-preview", Some(TMDB_KEY)).await;
    let film = world.add(605).await;
    let before = world.stored("resolution");
    let url = format!("http://{}", world.stack.serve.addr);
    browser.sign_in(&url, &world.visit.session).await;
    browser.goto(&format!("{url}{film}")).await;
    browser.click(".release-rules summary").await;
    assert_eq!(
        browser
            .eval("!!document.querySelector('#profile-editor [name=codec]')")
            .await,
        true
    );
    browser.eval(r#"(() => {
        for (const [key,value] of Object.entries({codec:'hevc', language:'fr', audio:'ddp', range:'dv',
          sample:'Night.Train.2028.FRENCH.1080p.WEB-DL.x265.DDP5.1.DoVi-B', resolution:'balanced'})) {
            const field = document.querySelector('[name='+key+']');
            field.value = value;
            field.dispatchEvent(new Event('input', {bubbles:true}));
            field.dispatchEvent(new Event('change', {bubbles:true}));
        }
        return true;
    })()"#).await;
    browser.click("#profile-editor [data-preview]").await;
    browser
        .wait_for(
            "document.querySelector('#profile-preview').innerText.includes('0 → 20')",
            30,
        )
        .await;
    assert_eq!(world.stored("resolution"), before);
    for face in support::browser::FACES {
        browser.face(face).await;
        for width in [320, 854, 392] {
            browser
                .call(json!({"cmd":"viewport","width":width,"height":740,"mobile":true}))
                .await;
            assert_eq!(browser.eval("document.querySelector('#profile-editor').scrollWidth <= document.querySelector('#profile-editor').clientWidth + 1").await,true, "{face} at {width}");
        }
    }
    browser
        .eval("document.querySelector('#profile-editor [name=smaller]').click()")
        .await;
    assert_eq!(
        browser
            .eval("document.querySelector('#profile-preview').innerText.trim()")
            .await,
        ""
    );
    browser.click("#profile-editor button[type=submit]").await;
    world
        .until(&film, |page| page.contains("value=\"hevc\" selected"))
        .await;
    assert!(
        world
            .stored("resolution")
            .contains("~hevc,dv,ddp,fr,small|")
    );
    browser.assert_clean("preview movie profile").await;
}

#[tokio::test]
async fn a_saved_profile_can_be_previewed_and_changed_on_the_cover_before_applying() {
    let Some(browser) = Browser::start(320, 720, "light").await else {
        return;
    };
    let world = World::start("saved-preview", Some(TMDB_KEY)).await;
    let film = world.add(605).await;
    let path = format!("{film}/wish");
    for (name, choice) in [("Quiet", "hevc"), ("Light", "")] {
        assert_eq!(
            world
                .form(&path, &[("resolution", "balanced"), ("codec", choice)])
                .await
                .status,
            303
        );
        assert_eq!(
            world
                .form(&path, &[("profile_action", "save"), ("profile_name", name)])
                .await
                .status,
            303
        );
    }
    let before = world.stored("resolution");
    let url = format!("http://{}", world.stack.serve.addr);
    browser.sign_in(&url, &world.visit.session).await;
    browser.goto(&format!("{url}{film}")).await;
    browser
        .click(".release-rules:has(#saved-preview) > summary")
        .await;
    for (id, expected) in [(1, true), (2, false)] {
        assert_eq!(browser.eval(&format!("(() => {{ const select=document.querySelector('select[name=profile_id]'); select.value='{id}'; select.dispatchEvent(new Event('input', {{ bubbles:true }})); return document.querySelector('#saved-preview').innerText.trim(); }})()")).await,"");
        browser
            .click(".release-rules:has(#saved-preview) [data-preview]")
            .await;
        browser
            .wait_for(
                "!!document.querySelector('#saved-preview .profile-impact')",
                10,
            )
            .await;
        assert_eq!(
            browser
                .eval("document.querySelector('#saved-preview').innerText.includes('HEVC')")
                .await,
            expected
        );
        assert_eq!(world.stored("resolution"), before);
        for face in support::browser::FACES {
            browser.face(face).await;
            browser.assert_on_screen(face).await;
        }
    }
    browser.assert_clean("saved profile preview").await;
}

#[tokio::test]
async fn manual_import_files_a_deferred_movie_once_without_reading_a_user_path() {
    use std::fs;
    let w = World::start("recover-movie", Some(TMDB_KEY)).await;
    let path = w
        .library
        .root
        .join(format!("Quiet Harbor ({})", &day(-200)[..4]));
    fs::write(&path, b"a file in the way").unwrap();
    assert_eq!(w.add(603).await, "/movies/1");
    let (job, folder): (String, String) = tokio::time::timeout(PATIENCE, async {
        let mut poll = tokio::time::interval(Duration::from_millis(25));
        loop {
            poll.tick().await;
            let found = w.db().query_row(
                "SELECT j.nzo_id,j.storage FROM job j JOIN movie_grab g USING(nzo_id)
                 WHERE j.outcome='completed' AND g.tries>0 AND g.settled IS NULL",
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
    let open = format!("/system/recover?job={job}");
    assert!(w.page("/system/status").await.contains(&open));
    assert_eq!(fs::read(&path).unwrap(), b"a file in the way");
    fs::remove_file(&path).unwrap();
    let source = PathBuf::from(folder).join("film.mkv");
    let original = fs::read(&source).unwrap();
    let preview = w.page(&format!("{open}&video=0&target=movie-1")).await;
    let check = preview
        .split_once("name=\"check\" value=\"")
        .unwrap()
        .1
        .split('"')
        .next()
        .unwrap();
    let fields = [
        ("job", job.as_str()),
        ("video", "0"),
        ("target", "movie-1"),
        ("check", check),
    ];
    let saved = w.form("/system/recover", &fields).await;
    assert_eq!(
        (saved.status, saved.header("location")),
        (303, Some("/movies/1"))
    );
    let file = w.stored("file");
    assert!(file.ends_with("[1080p WEB-DL].mkv"), "{file}");
    assert_eq!(fs::read(w.library.root.join(file)).unwrap(), original);
    assert!(!source.exists());
    assert_eq!(w.form("/system/recover", &fields).await.status, 409);
    assert!(!w.page("/system/status").await.contains(&open));
    assert_eq!(
        w.db()
            .query_row("SELECT outcome FROM movie_grab", [], |r| r
                .get::<_, String>(0))
            .unwrap(),
        "imported"
    );
}
