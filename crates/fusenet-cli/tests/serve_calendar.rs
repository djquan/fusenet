//! `GET /calendar.ics` through the real binary: what is in the feed, the key that opens it and
//! nothing else, a client that polls it, and that the key is in no log.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::serve_ui_series::World;
use crate::support;

use std::time::{SystemTime, UNIX_EPOCH};

use support::markup::unescape;
use support::serve::{Opts, Req, Resp, Serve, config_text};
use support::ui::PASSWORD;

const DAY: i64 = 86_400;

fn today() -> i64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    i64::try_from(now.as_secs()).unwrap() / DAY * DAY
}

/// The link the Upcoming page copies, as a path of this server.
async fn link(world: &World) -> String {
    let page = world
        .stack
        .serve
        .send(&world.visit.get("/series/upcoming"))
        .await
        .text();
    let at = page.find("class=\"calendar-link\"").expect("the link");
    let code = &page[at + page[at..].find("<code").unwrap()..];
    let address = unescape(&code[code.find('>').unwrap() + 1..code.find("</code>").unwrap()]);
    address
        .strip_prefix(&format!("http://{}", world.stack.serve.addr))
        .unwrap_or_else(|| panic!("{address}"))
        .to_owned()
}

/// How many warnings say that a calendar was refused.
fn refusals(world: &World) -> i64 {
    let count = "SELECT count(*) FROM warning WHERE text LIKE 'a calendar request%'";
    world.db().query_row(count, [], |row| row.get(0)).unwrap()
}

/// What a calendar gets, which has no cookie.
async fn fetch(world: &World, path: &str) -> Resp {
    world.stack.serve.get(path).await
}

/// The feed's lines, unfolded.
fn lines(feed: &str) -> Vec<String> {
    feed.replace("\r\n ", "")
        .split("\r\n")
        .map(str::to_owned)
        .collect()
}

/// The events, each as its `UID`, its `DTSTART` and its `SUMMARY`.
fn events(feed: &str) -> Vec<(String, String, String)> {
    let lines = lines(feed);
    lines
        .split(|line| line == "BEGIN:VEVENT")
        .skip(1)
        .map(|event| {
            let value = |name: &str| {
                let line = event.iter().find(|line| line.starts_with(name)).unwrap();
                line[name.len()..].trim_start_matches([':', ';']).to_owned()
            };
            (value("UID"), value("DTSTART"), value("SUMMARY"))
        })
        .collect()
}

#[tokio::test]
async fn the_feed_has_the_monitored_episodes_and_the_days_of_movies_and_a_moved_date_moves() {
    let world = World::start("calendar-feed").await;
    let show = world.add(4000, "any", "all").await;
    let db = world.db();
    db.execute_batch(&format!(
        "INSERT INTO movie (tmdb, title, year, status, folder, resolution, monitored, added, cinemas, digital) \
         VALUES (77, 'Salt, Pepper; and 🚀', 2024, 'Released', 'a', 'any', 1, 1, {}, {});",
        today() - 31 * DAY,
        today() + 40 * DAY
    ))
    .unwrap();
    let link = link(&world).await;
    let answer = fetch(&world, &link).await;
    assert_eq!(answer.status, 200);
    assert_eq!(
        answer.header("content-type"),
        Some("text/calendar; charset=utf-8")
    );
    assert_eq!(answer.header("cache-control"), Some("private, no-cache"));
    let found = events(&answer.text());
    let summaries: Vec<&str> = found.iter().map(|(.., summary)| summary.as_str()).collect();
    // The episode with no date is in no calendar, and neither is the day in cinemas, 31 days ago.
    assert_eq!(
        summaries,
        [
            r"Severance S02E01 Hello\, Ms. Cobel",
            r"Severance S02E02 Goodbye\, Mrs. Selvig",
            "Severance S02E03 Who Is Alive?",
            "Severance S02E04 Woe's Hollow",
            r"Salt\, Pepper\; and 🚀 (2024) at home",
        ]
    );
    assert_eq!(found[4].0, "tmdb-77-home@fusenet");
    let day: String = db
        .query_row(
            "SELECT strftime('%Y%m%d', ?1, 'unixepoch')",
            [today() + 40 * DAY],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(found[4].1, format!("VALUE=DATE:{day}"));
    assert!(
        found[0].1.ends_with('Z') && found[0].1.contains('T'),
        "{found:?}"
    );
    assert!(
        !answer.text().contains("URL:"),
        "no address of fusenet is known"
    );

    let second = world.episode(show, 2, 2);
    db.execute(
        "UPDATE episode SET aired = aired + 86400 WHERE id = ?1",
        [second],
    )
    .unwrap();
    db.execute(
        "UPDATE episode SET monitored = 0 WHERE season = 2 AND number = 3",
        [],
    )
    .unwrap();
    let after = events(&fetch(&world, &link).await.text());
    assert_eq!(after.len(), 4);
    assert_eq!(after[1].0, found[1].0, "the same event");
    assert_ne!(after[1].1, found[1].1, "on another day");
}

#[tokio::test]
async fn a_client_that_polls_is_sent_the_feed_again_only_once_it_changed() {
    let world = World::start("calendar-poll").await;
    world.add(4000, "any", "all").await;
    let link = link(&world).await;
    let first = fetch(&world, &link).await;
    let etag = first.header("etag").unwrap().to_owned();
    let again = Req::get(&link).header("If-None-Match", &etag);
    let poll = || world.stack.serve.send(&again);
    let same = poll().await;
    assert_eq!((same.status, same.text().as_str()), (304, ""));
    assert_eq!(same.header("etag"), Some(etag.as_str()));
    // The show is read from TVmaze again, and nothing in it changed.
    let db = world.db();
    db.execute("UPDATE series SET refreshed = refreshed + 3600", [])
        .unwrap();
    assert_eq!(poll().await.status, 304);
    db.execute(
        "UPDATE episode SET title = 'Another' WHERE season = 2 AND number = 4",
        [],
    )
    .unwrap();
    let changed = poll().await;
    assert_eq!(changed.status, 200);
    assert_ne!(changed.header("etag"), Some(etag.as_str()));
}

#[tokio::test]
async fn the_key_opens_the_feed_and_nothing_else_and_a_new_one_closes_the_old_link() {
    let world = World::start("calendar-key").await;
    let serve = &world.stack.serve;
    let link = link(&world).await;
    let key = link.split_once("key=").unwrap().1.to_owned();
    assert_eq!(fetch(&world, &link).await.status, 200);

    for path in [
        "/".to_owned(),
        "/queue".to_owned(),
        "/series/upcoming".to_owned(),
        format!("/?key={key}"),
        format!("/queue?apikey={key}"),
    ] {
        let answer = serve.send(&Req::get(&path).header("X-Api-Key", &key)).await;
        assert_eq!(answer.status, 303, "{path}");
        assert!(
            answer.header("location").unwrap().starts_with("/login"),
            "{path}"
        );
    }
    for path in [
        format!("/api?mode=queue&output=json&apikey={key}"),
        format!("/newznab/api?t=search&q=x&apikey={key}"),
        format!("/api/v1/indexer?apikey={key}"),
        format!("/native/v1/status?apikey={key}"),
        format!("/native/v1/events?apikey={key}&key={key}"),
        format!("/metrics?apikey={key}"),
    ] {
        let answer = serve.send(&Req::get(&path).header("X-Api-Key", &key)).await;
        let body = answer.text();
        let refused = matches!(answer.status, 401 | 403)
            || body.contains("API Key Incorrect")
            || body.contains("<error code=\"100\"");
        assert!(refused, "{path}: {} {body}", answer.status);
    }
    for other in [String::new(), world.stack.key(), "x".repeat(32)] {
        let answer = fetch(&world, &format!("/calendar.ics?key={other}")).await;
        assert_eq!((answer.status, answer.text().as_str()), (401, ""));
    }
    assert_eq!(fetch(&world, "/calendar.ics").await.status, 401);
    // A session opens it no more than any other key: the address is for a calendar.
    let session = serve.send(&world.visit.get("/calendar.ics")).await;
    assert_eq!(session.status, 401);

    let rotate = world
        .visit
        .htmx(&world.stack, "/settings/security/rotate/calendar")
        .form(&[]);
    let done = serve.send(&rotate).await;
    assert_eq!(done.status, 200, "{}", done.text());
    assert!(
        done.session_cookie().is_none(),
        "the session is the one there was"
    );
    assert_eq!(
        fetch(&world, &link).await.status,
        401,
        "the old link is closed"
    );
    // The calendar goes on asking, and System says it once.
    tokio::time::timeout(std::time::Duration::from_secs(60), async {
        while refusals(&world) == 0 {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    for _ in 0..3 {
        assert_eq!(fetch(&world, &link).await.status, 401);
    }
    assert_eq!(refusals(&world), 1);
    let new = self::link(&world).await;
    assert_ne!(new, link);
    assert_eq!(fetch(&world, &new).await.status, 200);
    let page = serve.send(&world.visit.get("/queue")).await;
    assert_eq!(page.status, 200, "no session ended");
}

#[tokio::test]
async fn the_key_is_in_no_log_whichever_way_it_came() {
    let serve = Serve::start(
        "calendar-log",
        Opts {
            config: Some(config_text("")),
            password: Some(PASSWORD),
            verbose: 2,
            ..Opts::default()
        },
    )
    .await;
    let config = std::fs::read_to_string(&serve.config).unwrap()
        + &std::fs::read_to_string(serve.config.with_file_name("secrets.toml")).unwrap_or_default();
    let key = config
        .lines()
        .find_map(|line| line.strip_prefix("calendar_key = \""))
        .expect("the server made a key")
        .trim_end_matches('"')
        .to_owned();
    let link = format!("/calendar.ics?key={key}");
    assert_eq!(serve.get(&link).await.status, 200);
    // What is not the calendar's address, a name that is not its parameter's, and a header.
    serve.get(&format!("/nothing?key={key}")).await;
    serve.get(&format!("/calendar.ics?k={key}")).await;
    serve
        .send(&Req::get("/calendar.ics").header("X-Api-Key", &key))
        .await;
    let mut read = 0;
    let mut folders = vec![serve.data_dir()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else if path.extension().is_some_and(|ext| ext == "log") {
                let log = String::from_utf8_lossy(&std::fs::read(&path).unwrap()).into_owned();
                assert!(!log.contains(&key), "{}", path.display());
                read += log.matches("/calendar.ics").count();
            }
        }
    }
    assert!(read >= 3, "the requests are in the log, without the key");
}
