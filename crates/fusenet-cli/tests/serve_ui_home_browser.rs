//! Home and the navigation in headless Chrome: the parts and the six places on the narrowest phone
//! and on a desktop, times said as a person says them, a page that moves nothing while a job ends,
//! and the copied link of the calendar. The photographs are in `target/verify-evidence/home/`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::serve_ui_series::World;
use crate::support;

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use fusenet_testserver::{
    FakeMovie, FakeShow, Faults, HttpFaults, TmdbConfig, TmdbServer, TvmazeConfig, TvmazeServer,
};
use serde_json::json;
use support::browser::Browser;
use support::fleet::{Fleet, Spec};
use support::sab::nzb;
use support::stack::Make;
use support::ui::{Visit, set_password};

const DAY: i64 = 86_400;
const PHONE: (u32, u32, bool) = (360, 740, true);
const DESKTOP: (u32, u32, bool) = (1280, 900, false);

fn now() -> i64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    i64::try_from(now.as_secs()).unwrap()
}

fn base(world: &World) -> String {
    format!("http://{}", world.stack.serve.addr)
}

async fn size(browser: &Browser, (width, height, mobile): (u32, u32, bool)) {
    browser
        .call(json!({"cmd": "viewport", "width": width, "height": height, "mobile": mobile, "scale": 2}))
        .await;
}

async fn shot(browser: &Browser, name: &str) {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/verify-evidence/home");
    std::fs::create_dir_all(&dir).unwrap();
    browser
        .call(json!({"cmd": "screenshot", "path": dir.join(format!("{name}.png"))}))
        .await;
}

/// A server where each part of Home has something: a paused queue of seven, no news server turned
/// on, a season and an episode that arrived, episodes and a movie to come, and some of each wanted.
async fn full(name: &str) -> World {
    let world = World::start(name).await;
    let office = world.add(526, "any", "all").await;
    let severance = world.add(4000, "any", "all").await;
    let db = world.db();
    db.execute(
        "UPDATE episode SET file = 'x', file_quality = '1080p WEB-DL', file_first = ?1, file_at = ?1 \
         WHERE series = ?2 AND season = 1",
        (now() - 7_200, office),
    )
    .unwrap();
    db.execute(
        "UPDATE episode SET file = 'x', file_quality = '1080p WEB-DL', file_first = ?1, file_at = ?1 \
         WHERE series = ?2 AND number = 1",
        (now() - 3 * DAY, severance),
    )
    .unwrap();
    let today = now() / DAY * DAY;
    for (tmdb, title, digital) in [
        (
            1,
            "A Movie With a Title That Is Longer Than Any Phone Is Wide",
            today + 2 * DAY,
        ),
        (2, "Copper Valley", today - DAY),
    ] {
        db.execute(
            "INSERT INTO movie (tmdb, title, year, status, folder, resolution, monitored, added, digital) \
             VALUES (?1, ?2, 2024, 'Released', ?2, 'any', 1, 1, ?3)",
            (tmdb, title, digital),
        )
        .unwrap();
    }
    for n in 0..7 {
        world
            .stack
            .add_nzb(
                &format!("Paper.Comets.S06E0{n}.The.Slow.Machine.1080p.WEB-DL.DDP5.1.H.264-FUSE"),
                &nzb(&format!("waits{n}"), None),
                "",
            )
            .await;
    }
    world
}

#[tokio::test]
async fn home_search_asks_for_titles_and_releases_only_on_submit() {
    let Some(browser) = Browser::start(416, 657, "dark").await else {
        return;
    };
    let maze = TvmazeServer::start(TvmazeConfig::new(vec![
        FakeShow::new(41, "Comets", Some("2025-01-01")).episode(1, 1, "Pilot", None),
        FakeShow::new(42, "Comets Return", Some("2024-01-01")).episode(1, 1, "Return", None),
    ]))
    .await
    .unwrap();
    let key = "00112233445566778899aabbccddeeff";
    let tmdb = TmdbServer::start(TmdbConfig::new(
        key,
        vec![FakeMovie::new(41, "Comets Forever", Some("2030-01-02"))],
    ))
    .await
    .unwrap();
    let fleet = Fleet::start_with(
        "home-search",
        vec![Spec::new(1, "Comets", 1001)],
        Make {
            downloads: format!(
                r#"
[series]
metadata_url = "{}"
[movies]
metadata_url = "{}"
api_key = "{key}"
"#,
                maze.url(),
                tmdb.url()
            ),
            ..Make::default()
        },
    )
    .await;
    let db =
        rusqlite::Connection::open(fleet.stack.serve.config.with_file_name("fusenet.db")).unwrap();
    db.execute("INSERT INTO series (id, tvmaze, title, year, status, folder, resolution, monitored, added, refreshed)
        VALUES (17, 41, 'Comets', 2025, 'Ended', 'Comets', 'any', 0, 1, ?1)", [now()]).unwrap();
    maze.set_faults(HttpFaults {
        hold: true,
        ..HttpFaults::default()
    });
    set_password(&fleet.stack);
    let visit = Visit::of(&fleet.stack).await;
    let url = format!("http://{}", fleet.stack.serve.addr);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/")).await;
    assert_eq!(
        browser
            .eval("document.querySelectorAll('main [role=search] input[type=search]').length")
            .await,
        1
    );
    browser
        .eval(
            "(() => { const q = document.querySelector('main input[type=search]'); \
             q.focus(); q.value = 'Comets'; q.dispatchEvent(new Event('input', {bubbles:true})); return true; })()",
        )
        .await;
    for face in support::browser::FACES {
        browser.face(face).await;
        for width in [320, 924, 416] {
            size(&browser, (width, 740, true)).await;
            let fits = browser.eval(
                r"(() => {
                  const form = document.querySelector('main [role=search]');
                  const q = form.querySelector('input');
                  const box = q.getBoundingClientRect();
                  const button = form.querySelector('button').getBoundingClientRect();
                  const downloads = document.getElementById('home-downloads').getBoundingClientRect();
                  return document.activeElement === q && q.value === 'Comets' && !form.querySelector('select, details') &&
                    box.top === button.top && box.bottom <= downloads.top &&
                    box.left === downloads.left && button.right === downloads.right;
                })()",
            ).await;
            assert_eq!(fits, true, "{face} at {width}");
        }
    }
    assert!(fleet.searches(1).is_empty());
    assert!(maze.requests().is_empty());
    assert!(tmdb.requests().is_empty());
    browser.press("Enter").await;
    browser.wait_for("location.pathname === '/search' && document.querySelector('#results .release') !== null", 30).await;
    assert_eq!(browser.eval("location.search").await, "?q=Comets&scope=all");
    browser
        .wait_for(
            r#"!!document.querySelector('#title-movies form[action="/movies/add/41"]')"#,
            30,
        )
        .await;
    assert_eq!(browser.eval(r#"document.querySelector('#title-library a[href="/series/17"]').innerText.includes('Comets')"#).await, true);
    assert_eq!(
        browser
            .eval("document.querySelectorAll('#title-series form').length")
            .await,
        0
    );
    maze.set_faults(HttpFaults::default());
    browser
        .wait_for(
            r#"!!document.querySelector('#title-series form[action="/series/add/42"]')"#,
            30,
        )
        .await;
    assert_eq!(
        browser
            .eval("document.querySelectorAll('#title-series form').length")
            .await,
        1
    );
    assert!(
        !browser
            .eval("document.body.innerHTML")
            .await
            .as_str()
            .unwrap()
            .contains(key)
    );
    for face in support::browser::FACES {
        browser.face(face).await;
        for width in [320, 854, 416] {
            size(&browser, (width, 740, true)).await;
            browser
                .assert_on_screen("search for a movie, a series and releases")
                .await;
        }
    }
    browser.click("#title-series details summary").await;
    browser
        .eval("document.querySelector('#title-series select[name=monitor]').value = 'none'")
        .await;
    browser.click("#title-series button[type=submit]").await;
    browser
        .wait_for("location.pathname === '/series/18'", 30)
        .await;
    assert_eq!(
        db.query_row(
            "SELECT monitor_new FROM series WHERE tvmaze=42",
            [],
            |row| { row.get::<_, i64>(0) }
        )
        .unwrap(),
        0
    );
    assert_eq!(
        db.query_row("SELECT monitored FROM episode WHERE series=18", [], |row| {
            row.get::<_, i64>(0)
        })
        .unwrap(),
        0
    );
    assert_eq!(fleet.searches(1).len(), 1);
    browser.assert_clean("search from Home").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn home_and_its_six_places_fit_the_narrowest_phone_and_a_desktop() {
    let Some(browser) = Browser::start(1280, 900, "dark").await else {
        return;
    };
    let world = full("home-browser").await;
    let url = base(&world);
    browser.sign_in(&url, &world.visit.session).await;
    for (name, viewport) in [("phone", PHONE), ("desktop", DESKTOP)] {
        size(&browser, viewport).await;
        for path in ["/", "/more", "/series/upcoming", "/settings/security"] {
            browser.goto(&format!("{url}{path}")).await;
            let wide = browser
                .eval("document.documentElement.scrollWidth - document.documentElement.clientWidth")
                .await;
            assert_eq!(wide, 0, "{name} {path} is no wider than the screen");
            let file = path.trim_start_matches('/').replace('/', "-");
            let file = if file.is_empty() { "home" } else { &file };
            shot(&browser, &format!("{file}-{name}")).await;
        }
    }

    size(&browser, PHONE).await;
    browser.goto(&format!("{url}/")).await;
    let tabs = browser
        .eval(
            "[...document.querySelectorAll('.nav a')].filter((a) => a.checkVisibility()).map((a) => { \
             const r = a.getBoundingClientRect(); const words = document.createRange(); words.selectNodeContents(a.firstChild); \
             const w = words.getBoundingClientRect(); \
             return [a.firstChild.data, r.height >= 44 && r.width >= 44 && w.left >= r.left && w.right <= r.right && r.right <= innerWidth && r.bottom <= innerHeight, a.querySelector('.nav-badge')?.textContent ?? '']; })",
        )
        .await;
    assert_eq!(
        tabs,
        json!([
            ["Home", true, ""],
            ["Queue", true, ""],
            ["Search", true, ""],
            ["Series", true, ""],
            ["Movies", true, ""],
            ["More", true, "1"]
        ])
    );
    // Every row is as tall as any other, whatever its name, but for one that says a sentence.
    let heights = browser
        .eval("[...new Set([...document.querySelectorAll('.home-row:not(.home-row--notice)')].map((row) => Math.round(row.getBoundingClientRect().height)))]")
        .await;
    assert_eq!(heights.as_array().unwrap().len(), 1, "{heights}");
    // A finger that hits a row anywhere goes where its name does.
    let whole = browser
        .eval(
            "(() => { const row = document.querySelector('#home-arrived .home-row'); row.scrollIntoView({ block: 'center' }); \
             const r = row.getBoundingClientRect(); \
             return document.elementFromPoint(r.right - 5, r.bottom - 5).closest('a')?.pathname; })()",
        )
        .await;
    assert!(
        whole
            .as_str()
            .is_some_and(|path| path.starts_with("/series/")),
        "{whole}"
    );
    browser.click(".nav a[href=\"/more\"]").await;
    browser
        .wait_for("document.querySelector('h1').textContent === 'More'", 15)
        .await;
    let current = browser
        .eval("document.querySelector('.nav a[aria-current]').textContent")
        .await;
    assert_eq!(current, "More1");
    browser.assert_clean("home and more").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_time_of_the_week_is_said_as_a_person_says_it() {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let world = World::start("home-browser-times").await;
    let url = base(&world);
    browser.sign_in(&url, &world.visit.session).await;
    browser.goto(&format!("{url}/")).await;
    // It is Monday the 21st, five in the afternoon, in whatever zone this machine is.
    let said = browser
        .eval(
            "(() => { const Real = Date, fixed = new Real(2026, 11, 21, 17).getTime(); \
             window.Date = class extends Real { constructor(...a) { super(...(a.length ? a : [fixed])); } static now() { return fixed; } }; \
             const box = document.createElement('div'); document.body.append(box); \
             const at = (...parts) => { const t = document.createElement('time'); t.dataset.week = ''; t.dataset.ts = new Real(2026, 11, ...parts).getTime() / 1000; box.append(t); }; \
             const on = (day) => { const t = document.createElement('time'); t.dataset.week = ''; t.setAttribute('datetime', day); box.append(t); }; \
             at(21, 16, 59, 30); at(21, 14, 50); at(20, 9); at(18, 9); at(14, 17); at(21, 17, 30); at(21, 21); at(22, 1); at(24, 20); at(28, 17); \
             const air = (...parts) => { at(...parts); const t = box.lastChild; delete t.dataset.week; t.dataset.day = ''; }; \
             air(21, 9); air(21, 21); air(24, 20); air(18, 20); \
             on('2026-12-21'); on('2026-12-22'); on('2026-12-24'); on('2026-12-28'); \
             box.dispatchEvent(new CustomEvent('htmx:load', { bubbles: true })); \
             const words = [...box.children].map((t) => t.textContent.replace(/\\u202f/g, ' ')); \
             window.Date = Real; box.remove(); return words; })()",
        )
        .await;
    assert_eq!(
        said,
        json!([
            "just now",
            "2 h ago",
            "Yesterday",
            "Dec 18",
            "Dec 14",
            "Today 5:30 PM",
            "Tonight 9:00 PM",
            "Tomorrow 1:00 AM",
            "Thursday",
            "Dec 28",
            "Today 9:00 AM",
            "Tonight 9:00 PM",
            "Thursday",
            "Dec 18",
            "Today",
            "Tomorrow",
            "Thursday",
            "Dec 28"
        ])
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_job_ends_on_the_page_and_nothing_under_it_moves() {
    let Some(browser) = Browser::start(390, 844, "dark").await else {
        return;
    };
    let world = World::with_news("home-browser-live").await;
    let stack = &world.stack;
    let parts = stack.source.part_count(0).unwrap();
    let last = stack.source.message_id(0, parts);
    stack.news.set_faults(Faults {
        hold: [last.clone()].into(),
        ..Faults::default()
    });
    let url = base(&world);
    let job = stack.add("Harbor.Lights.S02E05").await;
    size(&browser, (390, 844, true)).await;
    browser.sign_in(&url, &world.visit.session).await;
    browser.goto(&format!("{url}/")).await;
    let row = format!("document.getElementById('job-{job}')");
    browser
        .wait_for(&format!("{row}?.querySelector('progress')?.value > 0"), 60)
        .await;
    shot(&browser, "downloading-phone").await;
    browser
        .eval(
            "window.tops = new Set(); window.watch = setInterval(() => window.tops.add(document.getElementById('home-attention').offsetTop), 50); true",
        )
        .await;
    browser
        .eval(&format!("{row}.querySelector('a').focus()"))
        .await;
    stack.news.set_faults(Faults::default());
    browser
        .wait_for(
            &format!("{row}.querySelector('.chip').textContent === 'Completed'"),
            90,
        )
        .await;
    browser
        .wait_for(
            "document.querySelector('#home-downloads .count').textContent === '0'",
            30,
        )
        .await;
    let tops = browser
        .eval("clearInterval(window.watch); window.tops.size")
        .await;
    assert_eq!(tops, 1, "what is under the downloads stayed where it was");
    let focused = browser
        .eval("document.activeElement.closest('li')?.id")
        .await;
    assert_eq!(
        focused,
        format!("job-{job}").as_str(),
        "the focus stayed on the row"
    );
    shot(&browser, "completed-phone").await;

    // The next download takes the row of the one that ended.
    stack.news.set_faults(Faults {
        hold: [last].into(),
        ..Faults::default()
    });
    let next = stack.add("Paper.Comets.S06E03").await;
    browser
        .wait_for(
            &format!("document.querySelector('#home-downloads li').id === 'job-{next}'"),
            60,
        )
        .await;
    assert_eq!(
        browser
            .eval("document.querySelectorAll('#home-downloads li').length")
            .await,
        1
    );
    browser.assert_clean("home while a job ends").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn upcoming_copies_the_link_of_the_calendar_and_does_not_show_it() {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let world = World::start("home-browser-calendar").await;
    let url = base(&world);
    browser
        .call(json!({
            "cmd": "permit",
            "origin": url,
            "permissions": ["clipboardReadWrite", "clipboardSanitizedWrite"],
        }))
        .await;
    browser.sign_in(&url, &world.visit.session).await;
    browser.goto(&format!("{url}/series/upcoming")).await;
    assert_eq!(
        browser
            .eval("document.querySelector('.calendar-link button').textContent")
            .await,
        "Copy link"
    );
    let subscribe = browser
        .eval("document.querySelector('.calendar-link a').href")
        .await;
    let shown = browser
        .eval("(() => { const r = document.querySelector('.calendar-link code').getBoundingClientRect(); return r.width * r.height; })()")
        .await;
    assert_eq!(shown, 1, "the key is not on the screen");
    browser.click(".calendar-link button").await;
    browser
        .wait_for(
            "document.querySelector('.calendar-link button').textContent === 'Copied'",
            10,
        )
        .await;
    let link = browser.eval("navigator.clipboard.readText()").await;
    let path = link
        .as_str()
        .unwrap()
        .strip_prefix(&url)
        .expect("the address of this server")
        .to_owned();
    assert_eq!(world.stack.serve.get(&path).await.status, 200);
    let host = url.strip_prefix("http://").unwrap();
    assert_eq!(subscribe, format!("webcal://{host}{path}"));

    // The old way, where the browser has no clipboard API, as at an http address of the house.
    browser.goto(&format!("{url}/series/upcoming")).await;
    browser
        .eval(
            "Object.defineProperty(navigator, 'clipboard', { value: undefined }); \
             document.addEventListener('copy', () => { window.copied = getSelection().toString(); }); \
             document.querySelector('.calendar-link button').focus(); true",
        )
        .await;
    browser.press("Enter").await;
    browser
        .wait_for(
            "document.querySelector('.calendar-link button').textContent === 'Copied'",
            10,
        )
        .await;
    assert_eq!(browser.eval("window.copied").await, link);

    browser.goto(&format!("{url}/settings/security")).await;
    browser
        .click("form[action$=\"/rotate/calendar\"] button")
        .await;
    browser.confirm().await;
    browser
        .wait_for("location.pathname === '/settings/security' && document.querySelector('[data-done]') !== null", 20)
        .await;
    assert_eq!(world.stack.serve.get(&path).await.status, 401);
    browser.assert_clean("the calendar's link").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_cover_screen_can_sort_both_libraries() {
    let Some(browser) = Browser::start(416, 657, "dark").await else {
        return;
    };
    let world = full("cover-library-sort").await;
    let url = base(&world);
    browser.sign_in(&url, &world.visit.session).await;
    size(&browser, (416, 657, true)).await;
    for path in ["/series", "/movies"] {
        browser.goto(&format!("{url}{path}")).await;
        for face in support::browser::FACES {
            browser.face(face).await;
            let targets = browser.eval(
                "[...document.querySelectorAll('thead a')].filter(link => { \
                 const r = link.getBoundingClientRect(); \
                 return r.height >= 44 && document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2)?.closest('a') === link; \
                 }).length",
            ).await;
            assert_eq!(targets, 4, "{path} {face}");
        }
        let sort = "thead .col-title a";
        let next = browser
            .eval("document.querySelector('thead .col-title a').href")
            .await;
        browser.click(sort).await;
        browser
            .wait_for(&format!("location.href === {next}"), 15)
            .await;
    }
    browser
        .assert_clean("sorting the libraries on the cover")
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn home_uses_the_inner_screen_for_both_lists_and_keeps_each_heading_tappable() {
    let Some(browser) = Browser::start(416, 657, "light").await else {
        return;
    };
    let world = full("home-inner").await;
    let url = base(&world);
    browser.sign_in(&url, &world.visit.session).await;
    browser.goto(&format!("{url}/")).await;
    for face in support::browser::FACES {
        browser.face(face).await;
        for (w, h, together) in [(924, 698, true), (416, 657, false), (976, 737, true)] {
            size(&browser, (w, h, true)).await;
            let seen = browser.eval(
                "(() => { const rect = id => document.getElementById(id).getBoundingClientRect(); \
                 const a = rect('home-arrived'), b = rect('home-coming'); \
                 const targets = [...document.querySelectorAll('.home-head > a')]; \
                 return [a.right <= b.left && a.top === b.top, targets.every(a => a.offsetHeight >= 44)]; })()"
            ).await;
            assert_eq!(seen, json!([together, true]), "{face} at {w}×{h}");
            browser
                .assert_on_screen(&format!("Home, {face} at {w}×{h}"))
                .await;
        }
    }
    browser.assert_clean("folding Home").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_library_row_opens_its_title_and_leaves_its_buttons_alone() {
    let Some(browser) = Browser::start(1280, 900, "light").await else {
        return;
    };
    let world = full("home-library-row").await;
    let url = base(&world);
    browser.sign_in(&url, &world.visit.session).await;
    for path in ["/series", "/movies"] {
        browser.goto(&format!("{url}{path}")).await;
        for face in support::browser::FACES {
            browser.face(face).await;
            for viewport in [PHONE, (924, 698, true), DESKTOP] {
                size(&browser, viewport).await;
                let reached = browser.eval(
                    "(() => { const row = document.querySelector('.show-row, .movie:has(button)'); \
                     const title = row.querySelector('.col-title a'); \
                     row.scrollIntoView({block:'center'}); \
                     const r = row.getBoundingClientRect(); \
                     const link = document.elementFromPoint(r.x + r.width / 2, r.bottom - 5)?.closest('a'); \
                     const controls = [...row.querySelectorAll('button, .col-state a')]; \
                     return [link === title, controls.every(e => { const b = e.getBoundingClientRect(); \
                       return e.contains(document.elementFromPoint(b.x + b.width / 2, b.y + b.height / 2)); })]; })()",
                ).await;
                assert_eq!(reached, json!([true, true]), "{path} {face} {viewport:?}");
            }
        }
    }
    browser.assert_clean("library row links").await;
}

#[tokio::test]
async fn upcoming_groups_by_the_viewers_day_and_keeps_film_dates_whole() {
    let Some(browser) = Browser::start(344, 740, "dark").await else {
        return;
    };
    let world = full("coming-week").await;
    let url = base(&world);
    browser
        .call(json!({"cmd":"timeZone","value":"Pacific/Honolulu"}))
        .await;
    browser.sign_in(&url, &world.visit.session).await;
    // Put a timed episode near midnight UTC, on the same UTC day as the movie.
    let midnight = now() / DAY * DAY + 2 * DAY;
    let db = world.db();
    db.execute("UPDATE episode SET aired = ?1, timed = 1 WHERE number = 1 AND season = 1 AND series IN (SELECT id FROM series WHERE tvmaze = 4000)", [midnight + 600]).unwrap();
    browser.goto(&format!("{url}/")).await;
    browser.click("#home-coming h2 a").await;
    browser
        .wait_for(
            "location.pathname === '/more/upcoming' && !!document.querySelector('#coming-week h2')",
            10,
        )
        .await;
    assert_eq!(browser.eval(r"(() => {
        const days = [...document.querySelectorAll('#coming-week h2')];
        const day = date => [date.getFullYear(),date.getMonth()+1,date.getDate()].join('-');
        const events = [...document.querySelectorAll('#coming-week .home-row')];
        const seen = [];
        for (const row of events) {
            const t = row.querySelector('time');
            const at = t.hasAttribute('data-ts') ? new Date(Number(t.dataset.ts)*1000) : new Date(t.dateTime+'T12:00');
            const heading = row.closest('section').querySelector('h2 time');
            if (!heading || day(new Date(heading.dateTime+'T12:00')) !== day(at)) return false;
            seen.push(heading.dateTime);
        }
        return events.some(e => e.querySelector('a[href*=movies]')) &&
               events.some(e => e.querySelector('time[data-ts]')) &&
               days.length === new Set(seen).size && seen.join() === seen.toSorted().join();
    })()").await,true);
    browser
        .call(json!({"cmd":"timeZone","value":"Asia/Kolkata"}))
        .await;
    browser.eval("window.previousWeek = document.getElementById('coming-week'); document.dispatchEvent(new Event('visibilitychange')); true").await;
    browser
        .wait_for(
            "!window.previousWeek.isConnected && !!document.querySelector('#coming-week h2 time')",
            10,
        )
        .await;
    let clocks = browser
        .eval(
            r"(() => {
        const clock = new Intl.DateTimeFormat(undefined, {timeStyle:'short'});
        const times = [...document.querySelectorAll('#coming-week time[data-ts]')];
        return times.map(t => [t.textContent, clock.format(new Date(Number(t.dataset.ts)*1000))]);
    })()",
        )
        .await;
    let pairs = clocks.as_array().unwrap();
    assert!(!pairs.is_empty());
    for pair in pairs {
        assert_eq!(pair[0], pair[1], "the device time zone changed while away");
    }
    for face in support::browser::FACES {
        browser.face(face).await;
        for width in [320, 344, 768, 855] {
            size(&browser, (width, 740, true)).await;
            browser.assert_on_screen(face).await;
        }
    }
    browser.assert_clean("combined upcoming").await;
}
