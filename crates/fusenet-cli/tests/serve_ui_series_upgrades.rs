//! Upgrades and Replace on a show's page, through the real binary: the tick beside the resolution,
//! the row of an episode that has a file and gets another, and the Replace and Keep of its Details.
//! What the watcher does with them is `series_upgrades` of the server.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::serve_ui_series::{
    World, assert_no_prose, between, notice, poller, resolution, state_cell,
};
use crate::support;

use rusqlite::params;
use serde_json::json;
use support::browser::Browser;

/// The act of the row `episode`: its Details with what is in them.
fn act(html: &str, episode: i64) -> String {
    let row = between(html, &format!("id=\"episode-{episode}\""), "</tr>").unwrap();
    between(row, "<td class=\"col-act\">", "</td>")
        .unwrap()
        .to_owned()
}

/// Where the button in the Details of the row posts, and its word.
fn button(html: &str, episode: i64) -> Option<(String, String)> {
    let act = act(html, episode);
    let button = between(&act, &format!("<button id=\"replace-{episode}\""), "<span")?.to_owned();
    let path = between(&button, "hx-post=\"", "\"").unwrap().to_owned();
    let word = button.rsplit_once('>').unwrap().1.to_owned();
    Some((path, word))
}

impl World {
    /// Whether the store has the show take a lower resolution.
    fn accepts_lower(&self, show: i64) -> bool {
        self.db()
            .query_row("SELECT upgrade FROM series WHERE id = ?1", [show], |row| {
                row.get(0)
            })
            .unwrap()
    }

    /// The release the file of the episode came from.
    fn came_from(&self, episode: i64, release: &str) {
        self.db()
            .execute(
                "UPDATE episode SET file_release = ?2 WHERE id = ?1",
                params![episode, release],
            )
            .unwrap();
    }
}

#[tokio::test]
async fn a_lower_resolution_is_accepted_by_a_tick_that_any_resolution_has_no_use_for() {
    let world = World::start("series-lower").await;
    let id = world.add(526, "1080p", "none").await;
    let path = format!("/series/{id}/resolution");
    let page = || async { world.get(&format!("/series/{id}")).await.text() };
    let ticked = |html: &str| {
        let form = between(html, "<form id=\"resolution-form\"", "</form>").unwrap();
        let tick = between(
            form,
            "<input type=\"checkbox\" name=\"upgrade\"",
            "</label>",
        )
        .unwrap();
        assert!(tick.ends_with("> Accept lower until it is found"), "{tick}");
        tick.contains(" checked>")
    };
    assert!(!ticked(&page().await), "off for a new show");

    let on = world
        .htmx(&path, &[("resolution", "1080p"), ("upgrade", "1")])
        .await;
    assert_eq!(on.status, 204);
    assert_eq!(
        notice(&on),
        json!({"notice": {"kind": "ok", "text": "Resolution: up to 1080p"}})
    );
    let html = page().await;
    assert!(ticked(&html) && world.accepts_lower(id));
    assert_eq!(resolution(&html), "1080p");
    assert_no_prose(&html, "a show with upgrades");

    world
        .htmx(&path, &[("resolution", "any"), ("upgrade", "1")])
        .await;
    assert!(!world.accepts_lower(id), "nothing is lower than any");
    world
        .form(&path, &[("resolution", "720p"), ("upgrade", "1")])
        .await;
    assert!(world.accepts_lower(id), "with no script too");
    let off = world.htmx(&path, &[("resolution", "720p")]).await;
    assert_eq!(
        notice(&off),
        json!({"notice": {"kind": "ok", "text": "Resolution: 720p"}})
    );
    assert!(!world.accepts_lower(id));
    assert_eq!(world.searches(), [], "nothing is searched for");
}

#[tokio::test]
async fn replace_blocks_the_release_searches_at_once_and_keep_takes_it_back() {
    let world = World::with_indexer("series-replace").await;
    let id = world.add(526, "720p", "none").await;
    let (pilot, diversity) = (world.episode(id, 1, 1), world.episode(id, 1, 2));
    world.give_file(pilot, "720p WEB-DL");
    world.came_from(pilot, "The.Office.S01E01.720p-BAD");
    let html = world.get(&format!("/series/{id}")).await.text();
    let base = format!("/series/{id}/episode/{pilot}");
    assert_eq!(
        button(&html, pilot),
        Some((format!("{base}/replace"), "Replace".to_owned()))
    );
    assert_eq!(
        button(&html, diversity),
        None,
        "an episode that is not here"
    );
    assert_eq!(state_cell(&html, pilot), "Have | 720p |  WEB-DL");
    let (idle, _) = poller(&html).unwrap();

    let asked = world.htmx(&format!("{base}/replace"), &[]).await;
    assert_eq!(asked.status, 200, "{}", asked.text());
    assert_eq!(
        asked.header("hx-trigger-after-swap"),
        Some("{\"series-asked\":true}")
    );
    let html = asked.text();
    assert_eq!(
        state_cell(&html, pilot),
        "Have | 720p |  WEB-DL | Replacing"
    );
    assert_eq!(
        button(&html, pilot),
        Some((format!("{base}/keep"), "Keep".to_owned()))
    );
    assert_eq!(
        world.block_reason(id, "The.Office.S01E01.720p-BAD"),
        Some("replaced".to_owned())
    );
    assert_eq!(world.searches(), [(id, None, Some(pilot))]);
    world.htmx(&format!("{base}/replace"), &[]).await;
    assert_eq!(world.searches().len(), 1, "a second tap asks nothing more");

    // The page follows the search, and says that it found nothing.
    let moving = world.htmx_get(&idle).await.text();
    let (url, _) = poller(&moving).unwrap();
    world.searched(pilot);
    world.finish_search(
        world.search_id(id, None, Some(pilot)),
        0,
        Some("nothing found"),
    );
    let over = world.htmx_get(&url).await;
    assert_eq!(
        notice(&over),
        json!({"notice": {"kind": "ok", "text": "S01E01 Pilot: nothing found"}})
    );
    let said = state_cell(&over.text(), pilot);
    assert!(
        said.starts_with("Have | 720p |  WEB-DL | Replacing | Not found"),
        "{said}"
    );
    let page = world.get(&format!("/series/{id}")).await.text();
    assert_no_prose(&page, "a show with a file to replace");

    let kept = world.htmx(&format!("{base}/keep"), &[]).await;
    assert_eq!(state_cell(&kept.text(), pilot), "Have | 720p |  WEB-DL");
    assert_eq!(world.block_reason(id, "The.Office.S01E01.720p-BAD"), None);

    let plain = world.form(&format!("{base}/replace"), &[]).await;
    assert_eq!(plain.status, 303);
    for (path, status) in [
        (format!("/series/{id}/episode/{diversity}/replace"), 404),
        (format!("/series/{id}/episode/9999/replace"), 404),
        (format!("/series/{id}/episode/9999/keep"), 404),
        (format!("/series/999/episode/{pilot}/replace"), 404),
        (format!("/series/{id}/season/1/replace"), 404),
    ] {
        assert_eq!(world.htmx(&path, &[]).await.status, status, "{path}");
    }
}

#[tokio::test]
async fn a_row_that_is_here_shows_the_job_that_brings_a_better_file_and_offers_no_replace() {
    let world = World::with_indexer("series-better").await;
    let id = world.add(526, "1080p", "none").await;
    let pilot = world.episode(id, 1, 1);
    world.give_file(pilot, "720p");
    let release = world.paused_job("Release").await;
    world.grab(id, pilot, &release);
    let html = world.get(&format!("/series/{id}")).await.text();
    assert_eq!(
        state_cell(&html, pilot),
        format!("Have | 720p | Paused -> /queue#job-{release}")
    );
    assert_eq!(button(&html, pilot), None);
    assert!(act(&html, pilot).contains("Season 01/<wbr>a.mkv"));
    let refused = world
        .htmx(&format!("/series/{id}/episode/{pilot}/replace"), &[])
        .await;
    assert_eq!(refused.status, 409);
    assert!(
        refused.text().contains("The episode is being fetched."),
        "{}",
        refused.text()
    );

    // The poller follows the job of a row that is here.
    let (url, _) = poller(&html).unwrap();
    assert_eq!(world.htmx_get(&url).await.status, 204);
    world.give_file(pilot, "1080p");
    world.settle(&release);
    let html = world.htmx_get(&url).await.text();
    assert_eq!(state_cell(&html, pilot), "Have | 1080p");
}

#[tokio::test]
async fn replace_with_no_indexer_on_is_refused_and_changes_nothing() {
    let world = World::start("series-replace-none").await;
    let id = world.add(526, "any", "none").await;
    let pilot = world.episode(id, 1, 1);
    world.give_file(pilot, "720p");
    let refused = world
        .htmx(&format!("/series/{id}/episode/{pilot}/replace"), &[])
        .await;
    assert_eq!(refused.status, 409);
    let html = world.get(&format!("/series/{id}")).await.text();
    assert_eq!(state_cell(&html, pilot), "Have | 720p");
}

async fn photograph(browser: &Browser, name: &str, width: u32) {
    browser
        .call(json!({"cmd": "viewport", "width": width, "height": 800, "scale": 2, "mobile": width < 700}))
        .await;
    assert_eq!(
        browser
            .eval(&format!(
                "Array.from(document.querySelectorAll('.show :is(button, a, label, select, .chip)')).filter((e) => e.getBoundingClientRect().right > {width}).map((e) => e.textContent.trim()).join()"
            ))
            .await,
        "",
        "{name}: nothing is past {width} pixels"
    );
    assert_eq!(
        browser
            .eval("(() => { const tick = document.querySelector('.show-lower').getBoundingClientRect(); return tick.width > 100 && tick.height >= 24; })()")
            .await,
        true,
        "{name}: the tick is seen at {width} pixels"
    );
    assert_eq!(
        browser
            .eval("Array.from(document.querySelectorAll('.state-next')).every((e) => e.getBoundingClientRect().right <= e.closest('tr').querySelector('.toggle').getBoundingClientRect().left)")
            .await,
        true,
        "{name}: no chip runs under the box at {width} pixels"
    );
    let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/verify-evidence/series-upgrades");
    std::fs::create_dir_all(&dir).unwrap();
    browser
        .call(json!({"cmd": "screenshot", "path": dir.join(format!("{name}-{width}.png"))}))
        .await;
}

#[tokio::test]
async fn a_bad_file_is_replaced_with_one_tap_in_the_browser_on_a_phone_and_a_desktop() {
    let Some(browser) = Browser::start(1280, 900, "dark").await else {
        return;
    };
    let world = World::with_indexer("browser-replace").await;
    let id = world.add(526, "1080p", "all").await;
    let (pilot, diversity) = (world.episode(id, 1, 1), world.episode(id, 1, 2));
    world.give_file(pilot, "720p WEB-DL");
    world.give_file(diversity, "720p WEB-DL");
    let release = world.paused_job("Release").await;
    world.grab(id, diversity, &release);
    let url = format!("http://{}", world.stack.serve.addr);
    browser.sign_in(&url, &world.visit.session).await;
    browser.goto(&format!("{url}/series/{id}")).await;

    let shown = |selector: &str| {
        format!("getComputedStyle(document.querySelector('{selector}')).display !== 'none'")
    };
    assert_eq!(browser.eval(&shown(".show-lower")).await, true);
    browser.click(".show-lower input").await;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !world.accepts_lower(id) {
        assert!(
            std::time::Instant::now() < deadline,
            "the tick is not saved"
        );
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    browser
        .eval(
            "(() => { const s = document.getElementById('show-resolution'); s.value = 'any'; })()",
        )
        .await;
    assert_eq!(
        browser.eval(&shown(".show-lower")).await,
        false,
        "any resolution has no lower one"
    );
    browser
        .eval("(() => { document.getElementById('show-resolution').value = '1080p'; })()")
        .await;

    let button = format!("#replace-{pilot}");
    let word = format!("document.querySelector('{button}').firstChild.textContent");
    browser
        .eval(&format!(
            "document.getElementById('season-1').open = true; document.getElementById('details-{pilot}').open = true; null"
        ))
        .await;
    assert_eq!(browser.eval(&word).await, "Replace");
    browser
        .eval(&format!("document.querySelector('{button}').focus()"))
        .await;
    browser.press("Enter").await;
    browser.wait_for(&format!("{word} === 'Keep'"), 15).await;
    assert_eq!(
        browser
            .eval(&format!(
                "[document.getElementById('details-{pilot}').open, document.activeElement.id].join()"
            ))
            .await,
        format!("true,replace-{pilot}"),
        "the Details stay open and the focus stays on the button"
    );
    assert_eq!(
        browser
            .eval(&format!(
                "document.querySelector('#episode-{pilot} .state-next').textContent"
            ))
            .await,
        "Replacing"
    );
    for width in [1280, 390, 360] {
        photograph(&browser, "replacing", width).await;
        let tall = browser
            .eval(&format!(
                "document.querySelector('{button}').getBoundingClientRect().height"
            ))
            .await;
        assert!(
            width > 700 || tall.as_f64().unwrap() >= 44.0,
            "a finger's height on a phone: {tall}"
        );
    }
    browser.click(&button).await;
    browser.wait_for(&format!("{word} === 'Replace'"), 15).await;
    browser.assert_clean("after Replace and Keep").await;
}
