//! What a show is called, on its page and over the wire, and two things of the pages beside it: a
//! Search pressed while the page asks what changed, and an episode that has a day and no time.
//! What the watcher does with a title is `series_titles` of the server.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;

use crate::serve_ui_series::{DAY, World, assert_no_prose, between, now};
use crate::support;

use fusenet_testserver::FakeShow;
use serde_json::json;
use support::browser::Browser;

/// Keeps the next answer to a poller from the page until `heldPoll()`, as a slow line does. One that
/// is given up meanwhile is never heard.
const HOLD_THE_NEXT_POLL: &str = r"(() => {
  const send = XMLHttpRequest.prototype.send;
  XMLHttpRequest.prototype.send = function (...sent) {
    XMLHttpRequest.prototype.send = send;
    const [heard, given] = [this.onload, this.abort];
    let gone = false;
    this.onload = (event) => { window.heldPoll = () => gone || heard.call(this, event); };
    this.abort = () => { gone = true; this.onabort?.(new ProgressEvent('abort')); given.call(this); };
    send.apply(this, sent);
  };
})()";

/// The page asked what changed, a person pressed Search before the answer was there, and the answer,
/// which knew of no search, took the page's poller with it: the button said "Searching…" for ever.
#[tokio::test]
async fn a_search_pressed_while_the_page_asks_what_changed_comes_to_an_end_on_it() {
    let Some(browser) = Browser::start(1280, 900, "dark").await else {
        return;
    };
    let world = World::with_indexer("browser-search-race").await;
    let id = world.add(526, "any", "none").await;
    let pilot = world.episode(id, 1, 1);
    // One more is wanted, and the watcher was just out for it: its search is the button's alone.
    world.searched(world.episode(id, 1, 2));
    world
        .htmx(&format!("/series/{id}/season/1/monitor"), &[])
        .await;
    let release = world.paused_job("Release").await;
    world.grab(id, pilot, &release);
    let url = format!("http://{}", world.stack.serve.addr);
    browser.sign_in(&url, &world.visit.session).await;
    browser.goto(&format!("{url}/series/{id}")).await;
    browser.eval(HOLD_THE_NEXT_POLL).await;
    // The job is over, so the answer that is held says that nothing moves any more.
    world.give_file(pilot, "720p");
    world.settle(&release);
    browser.wait_for("!!window.heldPoll", 20).await;

    let button = format!("#search-series-{id}");
    let says = |word: &str| format!("document.querySelector('{button}').textContent === '{word}'");
    browser.click(&button).await;
    browser.wait_for(&says("Searching…"), 15).await;
    browser.eval("window.heldPoll(); null").await;
    world.finish_search(world.search_id(id, None, None), 0, None);
    browser.wait_for(&says("Search"), 15).await;
    browser
        .wait_for(
            &format!("document.querySelector('#episode-{pilot} .state').textContent === 'Have'"),
            15,
        )
        .await;
    // The browser's log says that the answer on its way was given up.
    let given_up = ["htmx:afterRequest", "htmx:sendAbort"];
    browser.assert_clean_but("the show's page", &given_up).await;
}

/// The other titles as a page or an answer lists them: each with its source and when it matches.
fn titles(html: &str) -> Vec<[String; 3]> {
    let list = between(html, "<div id=\"title-list\">", "</div>").unwrap();
    let cell = |row: &str, class: &str| {
        let cell = between(row, &format!("<td class=\"{class}\""), "</td>").unwrap();
        cell.split_once('>').unwrap().1.to_owned()
    };
    list.split("<tr id=\"title-")
        .skip(1)
        .map(|row| ["col-title", "col-source", "col-match"].map(|class| cell(row, class)))
        .collect()
}

/// An anime with what TVmaze lists for it.
fn frieren() -> FakeShow {
    FakeShow::new(801, "Frieren: Beyond Journey's End", Some("2023-09-29"))
        .network("NTV")
        .country(Some("JP"))
        .genres(&["Anime"])
        .title("Sousou no Frieren", Some("JP"))
        .title("Фрірен, що проводжає в останню путь", Some("UA"))
        .title("SnF", None)
        .title("Sousou no Frieren 2nd Season", Some("JP"))
        .episode(1, 1, "Journey", Some(now() - 30 * DAY))
}

#[tokio::test]
async fn the_page_of_a_show_lists_its_other_titles_and_a_person_adds_and_removes_them() {
    let world = World::start("series-titles").await;
    world.tvmaze.set_shows(vec![frieren()]);
    let id = world.add(801, "any", "none").await;
    let page = world.get(&format!("/series/{id}")).await.text();
    assert_no_prose(&page, "a show with other titles");
    let row =
        |title: &str, source: &str, matches: &str| [title, source, matches].map(str::to_owned);
    let japanese = row("Sousou no Frieren", "TVmaze", "Always");
    assert_eq!(
        titles(&page),
        [
            japanese.clone(),
            row("Фрірен, що проводжає в останню путь", "TVmaze", "Always"),
            row("SnF", "TVmaze", "With ID"),
            row("Sousou no Frieren 2nd Season", "TVmaze", "Never"),
        ]
    );
    let count = |html: &str| {
        let count = between(html, "id=\"title-count\"", "</span>").unwrap();
        count.split_once('>').unwrap().1.to_owned()
    };
    assert_eq!(count(&page), "4");

    let path = format!("/series/{id}/title");
    let hostile = "<b>Frieren & Co</b>";
    let answer = world.htmx(&path, &[("title", hostile)]).await;
    assert_eq!(answer.status, 200, "{}", answer.text());
    let html = answer.text();
    assert_eq!(count(&html), "5");
    assert_eq!(titles(&html)[4][1..], ["Added", "Always"]);
    assert!(!html.contains(hostile), "{html}");
    assert!(html.contains("<input id=\"title-new\"") && html.contains("hx-swap-oob=\"true\""));
    let removes = |html: &str, title: usize| {
        let row = html
            .split("<tr id=\"title-")
            .nth(title + 1)
            .unwrap()
            .to_owned();
        between(&row, "hx-post=\"", "\"").unwrap().to_owned()
    };
    let mut html = html;
    for _ in 1..5 {
        html = world.htmx(&removes(&html, 1), &[]).await.text();
    }
    assert_eq!(titles(&html), [japanese], "the others are gone");
    assert!(
        !html.contains("title-new"),
        "what is typed stays while one is removed"
    );

    let plain = world.form(&path, &[("title", "Funeral Frieren")]).await;
    assert_eq!(
        (plain.status, plain.header("location")),
        (303, Some(format!("/series/{id}").as_str()))
    );
    let page = world.get(&format!("/series/{id}")).await.text();
    assert_eq!(titles(&page).len(), 2);
    for wrong in ["", " ", "...", &"x".repeat(500)] {
        assert_eq!(
            world.htmx(&path, &[("title", wrong)]).await.status,
            400,
            "{wrong:?}"
        );
    }
    assert_eq!(
        world
            .htmx("/series/99/title", &[("title", "X")])
            .await
            .status,
        404
    );
    assert_eq!(
        world.htmx(&format!("{path}/99/remove"), &[]).await.status,
        404
    );
    assert_eq!(world.get("/series/99").await.status, 404);

    // A show with none has its box and its count.
    world
        .tvmaze
        .set_shows(vec![FakeShow::new(802, "Harbour", None)]);
    let id = world.add(802, "any", "none").await;
    let page = world.get(&format!("/series/{id}")).await.text();
    assert_eq!((titles(&page), count(&page).as_str()), (vec![], "0"));
}

/// TVmaze gives a streamed episode the noon of its day in UTC, which is another day in half the
/// world. Such an episode airs on its day, on every page of Series.
#[tokio::test]
async fn an_episode_tvmaze_gives_no_time_shows_its_day_alone() {
    let world = World::start("series-days").await;
    let noon = (now() / DAY + 3) * DAY + 12 * 3_600;
    let (day, evening) = ("2031-02-03", noon + DAY);
    world.tvmaze.set_shows(vec![
        FakeShow::new(803, "Streamed", Some("2026-01-05"))
            .episode(1, 1, "Out", Some(now() - 9 * DAY))
            .untimed()
            .on("2026-02-02")
            .episode(1, 2, "Next", Some(noon))
            .untimed()
            .on(day)
            .episode(1, 3, "Live", Some(evening))
            .special(1, "Extra", Some(noon))
            .untimed()
            .on(day),
    ]);
    let id = world.add(803, "any", "all").await;
    let alone = |day: &str| format!("<time datetime=\"{day}\" data-day>{day}</time>");
    let timed = format!("data-ts=\"{evening}\" data-day>");
    for (path, days) in [
        ("/series/upcoming".to_owned(), 1),
        ("/series".to_owned(), 1),
        (format!("/series/{id}"), 2),
    ] {
        let html = world.get(&path).await.text();
        assert_eq!(html.matches(&alone(day)).count(), days, "{path}: {html}");
        assert!(
            !html.contains(&format!("data-ts=\"{noon}\"")),
            "{path}: the made-up time"
        );
        assert_eq!(
            html.contains(&timed),
            path != "/series",
            "{path}: one with a time has it"
        );
    }
    let wanted = world.get("/series/wanted").await.text();
    assert!(wanted.contains(&alone("2026-02-02")), "{wanted}");
}

#[tokio::test]
async fn a_show_is_added_with_a_lower_resolution_until_the_wanted_one_is_found() {
    let world = World::start("series-add-lower").await;
    let html = world.get("/series/add?q=office").await.text();
    let tick = "<label class=\"show-lower\"><input type=\"checkbox\" name=\"upgrade\" value=\"1\" form=\"add-526\"> Accept lower until it is found</label>";
    assert!(html.contains(tick), "{html}");
    let add = async |tvmaze: u32, fields: &[(&str, &str)]| {
        let answer = world.htmx(&format!("/series/add/{tvmaze}"), fields).await;
        assert_eq!(answer.status, 200, "{}", answer.text());
        let stored: (String, bool) = world
            .db()
            .query_row(
                "SELECT resolution, upgrade FROM series WHERE tvmaze = ?1",
                [tvmaze],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        stored
    };
    let none = ("monitor", "none");
    let lower = add(526, &[("resolution", "1080p"), ("upgrade", "1"), none]).await;
    assert_eq!(lower, ("1080p".to_owned(), true));
    let any = add(527, &[("resolution", "any"), ("upgrade", "1"), none]).await;
    assert_eq!(
        any,
        ("any".to_owned(), false),
        "any resolution has no lower one"
    );
}

#[tokio::test]
async fn titles_days_and_the_tick_in_the_browser_on_a_phone_and_a_desktop() {
    let Some(browser) = Browser::start(1280, 900, "dark").await else {
        return;
    };
    let world = World::start("browser-titles").await;
    let tomorrow = (now() / DAY + 1) * DAY;
    let day = day_of(tomorrow);
    world.tvmaze.set_shows(vec![
        frieren()
            .episode(1, 2, "Magic", Some(tomorrow + 12 * 3_600))
            .untimed()
            .on(&day),
        FakeShow::new(802, "Harbour", None),
        FakeShow::new(804, "Harbour Road", Some("2024-02-01")).network("Nine"),
    ]);
    let id = world.add(801, "1080p", "all").await;
    let bare = world.add(802, "any", "none").await;
    let url = format!("http://{}", world.stack.serve.addr);
    browser.sign_in(&url, &world.visit.session).await;
    let photos = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/verify-evidence/series-titles");
    std::fs::create_dir_all(&photos).unwrap();
    let past = "Array.from(document.querySelectorAll('main :is(button, a, label, select, input, td)')).filter((e) => e.getBoundingClientRect().right > innerWidth).map((e) => e.outerHTML).join()";
    for (width, scheme) in [
        (1280, "dark"),
        (1280, "light"),
        (390, "dark"),
        (390, "light"),
        (360, "dark"),
    ] {
        browser
            .call(json!({"cmd": "viewport", "width": width, "height": if width < 700 { 844 } else { 900 }, "scale": 2, "mobile": width < 700}))
            .await;
        browser
            .call(json!({"cmd": "scheme", "value": scheme}))
            .await;
        for (name, path, before) in [
            ("show", format!("/series/{id}"), ""),
            (
                "open",
                format!("/series/{id}"),
                "document.getElementById('show-titles').open = true;",
            ),
            (
                "empty",
                format!("/series/{bare}"),
                "document.getElementById('show-titles').open = true;",
            ),
            ("upcoming", "/series/upcoming".to_owned(), ""),
            (
                "add",
                "/series/add?q=r".to_owned(),
                "document.querySelectorAll('.hits [name=resolution]').forEach((e) => { e.value = '1080p'; });",
            ),
        ] {
            browser.goto(&format!("{url}{path}")).await;
            browser.eval(&format!("{before} null")).await;
            assert_eq!(
                browser.eval(past).await,
                "",
                "{name}: nothing is past {width} pixels"
            );
            let at = photos.join(format!("{name}-{width}-{scheme}.png"));
            browser.call(json!({"cmd": "screenshot", "path": at})).await;
        }
    }
    // The day is the same day in the east and in the west.
    browser.goto(&format!("{url}/series/upcoming")).await;
    let shown = "document.querySelector('#upcoming tbody time').textContent";
    let local = format!(
        "(() => {{ const at = new Date('{day}T12:00'); const days = Math.round((at - new Date().setHours(12, 0, 0, 0)) / 864e5); return days === 1 ? 'Tomorrow' : days === 0 ? 'Today' : days > 1 && days < 7 ? at.toLocaleDateString(undefined, {{ weekday: 'long' }}) : at.toLocaleDateString(undefined, {{ month: 'short', day: 'numeric' }}); }})()"
    );
    assert_eq!(
        browser.eval(shown).await,
        browser.eval(&local).await,
        "a day and no time"
    );

    browser.goto(&format!("{url}/series/{id}")).await;
    browser.click("#show-titles > summary").await;
    browser
        .eval("(() => { const box = document.getElementById('title-new'); box.focus(); box.value = 'Funeral Frieren'; })()")
        .await;
    browser
        .eval("document.getElementById('title-new').form.requestSubmit(); null")
        .await;
    browser
        .wait_for(
            "document.getElementById('title-count').textContent === '5'",
            15,
        )
        .await;
    assert_eq!(
        browser
            .eval("[document.activeElement.id, document.activeElement.value, document.getElementById('show-titles').open].join()")
            .await,
        "title-new,,true",
        "the box is empty and has the focus for the next one"
    );
    browser
        .click("#title-list tbody tr:first-child button")
        .await;
    browser
        .wait_for(
            "document.getElementById('title-count').textContent === '4'",
            15,
        )
        .await;
    assert_eq!(
        browser
            .eval("document.getElementById('title-list').textContent.includes('Funeral Frieren')")
            .await,
        true
    );
    browser.assert_clean("the titles").await;
}

/// `2024-01-15` of a moment, in UTC.
fn day_of(secs: i64) -> String {
    let (year, month, day) = fusenet_newznab::civil_from_days(secs / DAY);
    format!("{year:04}-{month:02}-{day:02}")
}
