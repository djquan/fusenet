//! Home and More through the real binary: each part of Home full and empty, what its poller and its
//! stream are told, a job that keeps its row, and the addresses that led to the queue or asked for
//! a login before Home was the first page.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::serve_ui::assert_nothing_inline;
use crate::serve_ui_series::World;
use crate::support;

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use support::markup::unescape;
use support::sab::nzb;
use support::sse::Sse;
use support::stack::Stack;
use support::ui::{HOSTILE, HOSTILE_ESCAPED, Visit, stack};

const DAY: i64 = 86_400;

/// How long something that is to happen may take on a slow machine.
const PATIENCE: Duration = Duration::from_secs(60);

fn now() -> i64 {
    i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs(),
    )
    .unwrap()
}

/// The markup of the part `id` of a page.
fn part<'a>(html: &'a str, id: &str) -> &'a str {
    let from = html
        .find(&format!("<section id=\"home-{id}\""))
        .unwrap_or_else(|| panic!("no part {id}: {html}"));
    let to = from + html[from..].find("</section>").unwrap();
    &html[from..to]
}

/// The heading of a part with its count, as a reader has it.
fn heading(part: &str) -> String {
    let from = part.find("<h2").unwrap();
    let to = part.find("</h2>").unwrap();
    text(&part[from..to])
}

/// The text of some markup, with one space for each run of tags and spaces.
fn text(markup: &str) -> String {
    let mut out = String::new();
    let mut inside = false;
    for c in markup.chars() {
        match c {
            '<' => {
                inside = true;
                out.push(' ');
            }
            '>' => inside = false,
            c if !inside => out.push(c),
            _ => {}
        }
    }
    unescape(&out)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// What each row of a part says.
fn rows(part: &str) -> Vec<String> {
    part.split("<li")
        .skip(1)
        .map(|row| text(&format!("<li{row}")))
        .collect()
}

/// Where the page's poller asks next.
fn poll(html: &str) -> String {
    let at = html.find("id=\"home-poll\"").expect("the poller");
    let from = at + html[at..].find("hx-get=\"").unwrap() + "hx-get=\"".len();
    let to = from + html[from..].find('"').unwrap();
    unescape(&html[from..to])
}

async fn get(stack: &Stack, visit: &Visit, path: &str) -> String {
    let answer = stack.serve.send(&visit.get(path)).await;
    assert_eq!(answer.status, 200, "{path}");
    answer.text()
}

#[tokio::test]
async fn an_empty_part_is_its_heading_and_a_zero() {
    let stack = stack("home-empty", false, "").await;
    let visit = Visit::of(&stack).await;
    let html = get(&stack, &visit, "/").await;
    assert_nothing_inline(&html, "/");
    assert!(html.contains("<title>Home - fusenet</title>"));
    let mut seen = Vec::new();
    for id in ["downloads", "attention", "arrived", "coming", "wanted"] {
        let part = part(&html, id);
        assert_eq!(
            text(&format!("{part}>")).trim(),
            heading(part),
            "nothing but the heading"
        );
        seen.push(heading(part));
    }
    assert_eq!(
        seen,
        [
            "Downloads 0",
            "Needs attention 0",
            "Arrived 0",
            "Coming 0",
            "Wanted 0"
        ]
    );
}

#[tokio::test]
async fn each_part_lists_what_it_is_of_and_leads_to_it() {
    let world = World::start("home-full").await;
    let stack = &world.stack;
    // Of The Office two episodes that aired are wanted, and one came today. Severance airs in three
    // days, and in ten.
    let office = world.add(526, "any", "all").await;
    let severance = world.add(4000, "any", "all").await;
    let pilot = world.episode(office, 1, 1);
    world.give_file(pilot, "1080p WEB-DL");
    let db = world.db();
    db.execute(
        "UPDATE episode SET file_first = ?1, file_at = ?1 WHERE id = ?2",
        (now() - 7_200, pilot),
    )
    .unwrap();
    let movie = |tmdb: i64, title: &str, digital: i64, came: Option<i64>| {
        db.execute(
            "INSERT INTO movie (tmdb, title, year, status, folder, resolution, monitored, added, \
             digital, file, file_quality, file_first, file_at) \
             VALUES (?1, ?2, 2024, 'Released', ?2, 'any', 1, 1, ?3, \
             CASE WHEN ?4 IS NULL THEN NULL ELSE 'x' END, '2160p WEB-DL', ?4, ?4)",
            (tmdb, title, digital, came),
        )
        .unwrap();
    };
    let today = now() / DAY * DAY;
    movie(1, HOSTILE, today - 30 * DAY, Some(now() - 60));
    movie(2, "Glass Orchard", today + 2 * DAY, None);
    // Yesterday is over in New York six hours after it is in UTC, and still to come until then.
    movie(3, "Copper Valley", today - 2 * DAY, None);
    let waiting = stack
        .add_nzb("Paper.Comets.S06E03", &nzb("waits", None), "")
        .await;

    let html = get(stack, &world.visit, "/").await;
    let downloads = part(&html, "downloads");
    assert_eq!(heading(downloads), "Downloads 1");
    assert!(
        downloads.contains(&format!("href=\"/queue#job-{waiting}\"")),
        "{downloads}"
    );
    assert_eq!(rows(downloads).len(), 1);

    let attention = part(&html, "attention");
    assert_eq!(heading(attention), "Needs attention 1");
    assert_eq!(
        rows(attention),
        ["No news server is turned on, so downloads wait. Add server"]
    );

    let arrived = part(&html, "arrived");
    assert_eq!(heading(arrived), "Arrived 2");
    let found = rows(arrived);
    assert!(
        found[0].starts_with(&format!("{HOSTILE} (2024)")),
        "{found:?}"
    );
    assert!(found[0].ends_with("Movie 2160p WEB-DL"), "{found:?}");
    assert!(found[1].starts_with("The Office"), "{found:?}");
    assert!(found[1].ends_with("S01E01 Pilot"), "{found:?}");
    assert!(arrived.contains(HOSTILE_ESCAPED) && !arrived.contains("<img"));
    assert!(arrived.contains(&format!("href=\"/series/{office}#episode-{pilot}\"")));

    let coming = part(&html, "coming");
    assert_eq!(heading(coming), "Coming 2");
    let found = rows(coming);
    assert!(found[0].starts_with("Glass Orchard (2024)") && found[0].ends_with("At home"));
    assert!(found[1].starts_with("Severance"), "{found:?}");
    assert!(coming.contains(&format!("href=\"/series/{severance}#episode-")));
    // A day has no moment for the script to move into another day.
    let day = &coming[coming.find("<time").unwrap()..];
    assert!(!day[..day.find('>').unwrap()].contains("data-ts"), "{day}");

    let wanted = part(&html, "wanted");
    let count: u32 = heading(wanted)
        .strip_prefix("Wanted ")
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(
        rows(wanted),
        [format!("{} episodes", count - 1), "1 movie".to_owned()]
    );
    let list = get(stack, &world.visit, "/series/wanted").await;
    assert!(
        list.contains(&format!(">{} wanted<", count - 1)),
        "Home counts what Wanted lists"
    );
}

#[tokio::test]
async fn the_poller_is_sent_the_parts_that_changed_and_nothing_while_none_did() {
    let world = World::start("home-poll").await;
    let stack = &world.stack;
    let show = world.add(526, "any", "all").await;
    let html = get(stack, &world.visit, "/").await;
    let url = poll(&html);
    let same = stack.serve.send(&world.visit.htmx_get(&url)).await;
    assert_eq!((same.status, same.text().as_str()), (204, ""));

    let episode = world.episode(show, 1, 2);
    world.give_file(episode, "1080p WEB-DL");
    world
        .db()
        .execute(
            "UPDATE episode SET file_at = ?1 WHERE id = ?2",
            (now(), episode),
        )
        .unwrap();
    let answer = stack.serve.send(&world.visit.htmx_get(&url)).await;
    assert_eq!(answer.status, 200);
    let html = answer.text();
    assert_eq!(heading(part(&html, "arrived")), "Arrived 1");
    assert_eq!(
        html.matches("<section").count(),
        2,
        "what arrived and what is wanted: {html}"
    );
    assert!(!html.contains("<nav") && !html.contains("<html"));
    let next = poll(&html);
    assert_ne!(next, url);
    let same = stack.serve.send(&world.visit.htmx_get(&next)).await;
    assert_eq!(same.status, 204);

    // What needs attention is counted in the navigation too, which goes with it.
    let whole = stack
        .serve
        .send(&world.visit.htmx_get("/?seen=0.0.0.0.0"))
        .await
        .text();
    assert_eq!(whole.matches("<section").count(), 5);
    assert!(whole.contains("<nav class=\"nav\"") && whole.contains("hx-swap-oob=\"true\""));

    // The address by itself is the page, whatever it says it saw.
    let page = get(stack, &world.visit, &next).await;
    assert!(page.contains("<title>Home - fusenet</title>"));
}

#[tokio::test]
async fn a_job_that_ends_keeps_its_row_while_the_page_is_open() {
    let stack = stack("home-slot", false, "").await;
    let visit = Visit::of(&stack).await;
    let done = stack.add("Harbor.Lights.S02E05").await;
    stack.completed(&done).await;
    let failed = stack.add_nzb("Gone.S01E01", &nzb("gone", None), "").await;
    stack.failed(&failed).await;
    let shown = format!("/?jobs={done},{failed},nonsense,SABnzbd_nzo_zzzzzzzz&seen=0.0.0.0.0");
    let html = stack.serve.send(&visit.htmx_get(&shown)).await.text();
    let downloads = part(&html, "downloads");
    assert_eq!(heading(downloads), "Downloads 0", "the queue has none");
    assert_eq!(
        rows(downloads),
        ["Harbor.Lights.S02E05 Completed", "Gone.S01E01 Failed"]
    );
    assert!(downloads.contains(&format!("href=\"/history?job={done}#job-{done}\"")));
    let page = get(&stack, &visit, "/").await;
    assert_eq!(
        rows(part(&page, "downloads")).len(),
        0,
        "a new page starts anew"
    );
}

#[tokio::test]
async fn the_stream_of_home_says_that_the_queue_changed_and_sends_none_of_its_markup() {
    let stack = stack("home-stream", true, "").await;
    let visit = Visit::of(&stack).await;
    let html = get(&stack, &visit, "/").await;
    let from = html.find("sse-connect=\"").unwrap() + "sse-connect=\"".len();
    let path = unescape(&html[from..from + html[from..].find('"').unwrap()]);
    let mut stream = Sse::open(&stack.serve, &visit.get(&path)).await;
    assert_eq!(stream.status, 200);
    let job = stack
        .add_nzb("Paper.Comets.S06E03", &nzb("waits", None), "")
        .await;
    let told = loop {
        let event = stream.event(PATIENCE).await.expect("an event");
        assert!(
            ["home", "numbers"].contains(&event.name.as_str()),
            "{}",
            event.name
        );
        if event.name == "home" {
            break event;
        }
    };
    assert!(told.data.parse::<u64>().is_ok(), "{}", told.data);

    // The queue is again what the page was made from, and not what it shows: a stream that comes
    // back says so at once.
    stack
        .call(&format!("mode=queue&name=delete&value={job}"))
        .await;
    let mut again = Sse::open(&stack.serve, &visit.get(&path)).await;
    let first = again.event(PATIENCE).await.expect("an event");
    assert_eq!(first.name, "home");
}

#[tokio::test]
async fn the_addresses_that_worked_before_still_do() {
    let stack = stack("home-addresses", true, "").await;
    let visit = Visit::of(&stack).await;
    let serve = &stack.serve;
    // A stranger is sent to the login from the first page as before, and from the queue comes back
    // to the queue, which is not where a login goes by itself any more.
    for (path, to) in [
        ("/", "/login"),
        ("/queue", "/login?next=%2Fqueue"),
        ("/more", "/login?next=%2Fmore"),
        ("/history", "/login?next=%2Fhistory"),
    ] {
        let answer = serve.get(path).await;
        assert_eq!(
            (answer.status, answer.header("location")),
            (303, Some(to)),
            "{path}"
        );
    }
    let head = serve.send(&visit.get("/").method("HEAD")).await;
    assert_eq!((head.status, head.text().as_str()), (200, ""));
    for path in ["/", "/queue", "/history", "/series", "/more"] {
        let answer = serve.send(&visit.get(path)).await;
        assert_eq!(answer.status, 200, "{path}");
        assert_eq!(answer.header("cache-control"), Some("no-store"), "{path}");
    }
    let queue = get(&stack, &visit, "/queue").await;
    assert!(queue.contains("<title>Queue - fusenet</title>"));
}

#[tokio::test]
async fn more_lists_the_places_a_phone_has_no_room_for_with_the_count() {
    let stack = stack("home-more", true, "").await;
    let visit = Visit::of(&stack).await;
    let html = get(&stack, &visit, "/more").await;
    let main = &html[html.find("<main").unwrap()..html.find("</main>").unwrap()];
    assert_eq!(rows(main), ["History", "Settings", "System 1"]);
    for path in ["/history", "/settings/servers", "/system/status"] {
        assert!(main.contains(&format!("href=\"{path}\"")), "{path}");
    }
    // More carries the count of System, and is where its places are on a phone.
    let history = get(&stack, &visit, "/history").await;
    let more = &history[history.find("href=\"/more\"").unwrap()..];
    let more = &more[..more.find("</a>").unwrap()];
    assert!(more.contains("aria-current=\"true\""), "{more}");
    assert!(
        more.contains("<span class=\"nav-badge\">1</span>"),
        "{more}"
    );
}

#[tokio::test]
async fn title_search_finds_aliases_without_an_indexer_and_release_links_stay_private() {
    let world = World::start("titles-offline").await;
    let office = world.add(526, "any", "none").await;
    let db = world.db();
    db.execute("INSERT INTO series_title (series, key, title, source) VALUES (?1, 'buro', 'Büro', 'person')", [office]).unwrap();
    db.execute("INSERT INTO movie (tmdb, title, original, year, status, folder, resolution, monitored, added)
        VALUES (3, 'The Desk', 'Büro', 2001, 'Released', 'The Desk', 'any', 0, 1)", []).unwrap();
    let html = get(&world.stack, &world.visit, "/search?q=Buro&scope=all").await;
    assert!(html.contains("id=\"title-library\""));
    assert!(html.contains(&format!("href=\"/series/{office}\"")));
    assert!(html.contains("The Desk"));
    assert!(html.contains("id=\"title-series\""));
    assert!(!html.contains("id=\"title-movies\""));
    assert!(html.contains("data-f=\"closed\""));
    assert!(!html.contains("<fieldset class=\"search-set\" disabled"));
    for query in [
        "q=Buro",
        "q=Buro&scope=all&compare=series:1",
        "q=Buro&scope=all&cat=3000",
        "q=Buro&scope=all&indexer=1",
        "q=https%3A%2F%2Fhost%2Fsecret&scope=all",
        "q=Title%7B%7Bpassword%7D%7D&scope=all",
        "q=%20%20&scope=all",
    ] {
        let html = get(&world.stack, &world.visit, &format!("/search?{query}")).await;
        assert!(!html.contains("id=\"title-series\""), "{query}");
    }
}

#[tokio::test]
async fn a_number_can_be_part_of_a_title_or_the_year_of_a_remake() {
    let world = World::start("titles-with-years").await;
    let db = world.db();
    for (id, title, year) in [
        (1, "Harbor 1999", 2017),
        (2, "Harbor", 1994),
        (3, "Harbor", 2001),
    ] {
        db.execute(
            "INSERT INTO movie (tmdb, title, year, status, folder, resolution, monitored, added)
             VALUES (?1, ?2, ?3, 'Released', ?2 || ?3, 'any', 0, 1)",
            (id, title, year),
        )
        .unwrap();
    }
    for (query, id) in [
        ("Harbor+1999", 1),
        ("1999", 1),
        ("Harbor+1999+%282017%29", 1),
        ("Harbor+%281994%29", 2),
        ("Harbor+2001", 3),
    ] {
        let html = get(
            &world.stack,
            &world.visit,
            &format!("/search?q={query}&scope=all"),
        )
        .await;
        assert_eq!(html.matches("class=\"title-match\"").count(), 1, "{query}");
        assert!(html.contains(&format!("href=\"/movies/{id}\"")), "{query}");
    }
}

#[tokio::test]
async fn an_episode_number_limits_local_matches_to_series_too() {
    let world = World::start("titles-tv").await;
    let office = world.add(526, "any", "none").await;
    world
        .db()
        .execute(
            "INSERT INTO movie (tmdb, title, year, status, folder, resolution, monitored, added)
         VALUES (3, 'The Office', 2023, 'Released', 'The Office', 'any', 0, 1)",
            [],
        )
        .unwrap();
    let html = get(
        &world.stack,
        &world.visit,
        "/search?q=Office+S01E02&scope=all",
    )
    .await;
    assert!(html.contains(&format!("href=\"/series/{office}\"")));
    assert!(!html.contains("href=\"/movies/1\""));
    assert!(!html.contains("id=\"title-movies\""));
}

#[tokio::test]
async fn the_coming_heading_includes_films_and_shows_beyond_the_home_preview() {
    let world = World::start("combined-upcoming").await;
    let show = world.add(4000, "any", "all").await;
    let today = now() / DAY * DAY;
    let db = world.db();
    for n in 1..=12 {
        db.execute(
            "INSERT INTO movie (tmdb, title, year, status, folder, resolution, monitored, added, digital) \
             VALUES (?1, ?2, 2024, 'Released', ?2, 'any', 1, 1, ?3)",
            (n, format!("Release {n:02}"), today + DAY * 2),
        ).unwrap();
    }
    db.execute(
        "INSERT INTO movie (tmdb, title, year, status, folder, resolution, monitored, added, digital) \
         VALUES (13, ?1, 2024, 'Released', 'last', 'any', 1, 1, ?2)",
        (HOSTILE, today + DAY * 5),
    ).unwrap();
    let home = get(&world.stack, &world.visit, "/").await;
    let coming = part(&home, "coming");
    assert!(coming.contains("href=\"/more/upcoming\""));
    assert_eq!(heading(coming), "Coming 14");
    assert!(rows(coming).len() < 14);
    let page = get(&world.stack, &world.visit, "/more/upcoming").await;
    assert_nothing_inline(&page.replace(HOSTILE_ESCAPED, "title"), "/more/upcoming");
    assert!(page.contains(&format!("href=\"/series/{show}#episode-")));
    assert_eq!(page.matches("class=\"home-row\"").count(), 14);
    assert!(page.contains(HOSTILE_ESCAPED) && !page.contains("<img"));
    assert!(page.find("Release 12").unwrap() < page.find("Severance").unwrap());
    assert!(page.find("Severance").unwrap() < page.find(HOSTILE_ESCAPED).unwrap());
    for path in ["/series/upcoming", "/movies/upcoming"] {
        assert!(page.contains(&format!("href=\"{path}\"")));
    }
}
