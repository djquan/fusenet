//! The numbering of a show on its page, through the real binary: the select, what a post of it
//! writes, and that no answer of TVmaze changes a person's choice. What the watcher does with it is
//! `series_numbering` of the server.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::{Duration, Instant};

use crate::serve_ui_series::{World, assert_no_prose, between, notice};
use crate::support;

use fusenet_testserver::FakeShow;
use serde_json::json;
use support::browser::Browser;

const DAILY: u32 = 701;
const ANIME: u32 = 702;
const PLAIN: u32 = 703;

/// A talk show, an anime and a drama, with two aired episodes each.
fn shows() -> Vec<FakeShow> {
    let show = |id, name: &str| {
        FakeShow::new(id, name, Some("2020-01-06"))
            .network("Nine")
            .episode(1, 1, "One", Some(1_578_340_800))
            .episode(1, 2, "Two", Some(1_578_427_200))
    };
    vec![
        show(DAILY, "Late Desk").kind("Talk Show"),
        show(ANIME, "Star Kitchen")
            .genres(&["Anime"])
            .episode(2, 1, "Three", Some(1_609_459_200)),
        show(PLAIN, "Harbour"),
    ]
}

/// The select's choices as the page has them, and the one that is chosen.
fn choices(html: &str) -> (Vec<String>, String) {
    let form = between(html, "<form id=\"numbering-form\"", "</form>").unwrap();
    let select = between(form, "<select id=\"show-numbering\"", "</select>").unwrap();
    let options: Vec<&str> = select.split("<option ").skip(1).collect();
    let label = |option: &str| between(option, ">", "<").unwrap().to_owned();
    let chosen: Vec<String> = (options.iter())
        .filter(|option| option.split('>').next().unwrap().ends_with(" selected"))
        .map(|option| label(option))
        .collect();
    assert_eq!(chosen.len(), 1, "{select}");
    (
        options.iter().map(|option| label(option)).collect(),
        chosen[0].clone(),
    )
}

impl World {
    fn numbering(&self, show: i64) -> String {
        self.db()
            .query_row(
                "SELECT numbering FROM series WHERE id = ?1",
                [show],
                |row| row.get(0),
            )
            .unwrap()
    }
}

#[tokio::test]
async fn the_page_of_a_show_says_how_it_is_numbered_and_a_choice_of_another_is_kept() {
    let world = World::start("series-numbering").await;
    world.tvmaze.set_shows(shows());
    let mut ids = Vec::new();
    for (tvmaze, label) in [
        (DAILY, "By air date"),
        (ANIME, "By absolute number"),
        (PLAIN, "By season"),
    ] {
        let id = world.add(tvmaze, "any", "none").await;
        let html = world.get(&format!("/series/{id}")).await.text();
        let (all, chosen) = choices(&html);
        assert_eq!(all, ["By season", "By air date", "By absolute number"]);
        assert_eq!(chosen, label, "as TVmaze tells of it");
        assert!(html.contains("<label for=\"show-numbering\">Numbering</label>"));
        assert_no_prose(&html, "a show with a numbering");
        ids.push(id);
    }
    let [daily, anime, plain] = ids[..] else {
        panic!("{ids:?}");
    };
    let path = |id: i64| format!("/series/{id}/numbering");
    let set = world.htmx(&path(daily), &[("numbering", "seasons")]).await;
    assert_eq!(set.status, 200);
    assert!(set.text().contains("id=\"seasons\""));
    assert_eq!(
        notice(&set),
        json!({"notice": {"kind": "ok", "text": "Numbering: By season"}})
    );
    assert_eq!(world.numbering(daily), "seasons");
    let with_no_script = world.form(&path(plain), &[("numbering", "daily")]).await;
    assert_eq!(with_no_script.status, 303);
    assert_eq!(
        with_no_script.header("location"),
        Some(format!("/series/{plain}").as_str())
    );
    assert_eq!(world.numbering(plain), "daily");
    assert_eq!(world.numbering(anime), "absolute", "and no other show's");
    let html = world.get(&format!("/series/{daily}")).await.text();
    assert_eq!(choices(&html).1, "By season");
    assert_eq!(world.searches(), [], "nothing is searched for");

    // An episode says the number its releases have, beside its own when that is another.
    let third = "<td class=\"col-number\">1 <span>(3)</span></td>";
    let html = world.get(&format!("/series/{anime}")).await.text();
    assert_eq!(html.matches("<span>(").count(), 1);
    assert!(html.contains(third));
    let plainly = world.htmx(&path(anime), &[("numbering", "seasons")]).await;
    assert!(!plainly.text().contains("<span>("));
    let counted = world.htmx(&path(anime), &[("numbering", "absolute")]).await;
    assert!(counted.text().contains(third));

    for wrong in ["", "anime", "Daily"] {
        let refused = world.htmx(&path(daily), &[("numbering", wrong)]).await;
        assert_eq!(refused.status, 400, "{wrong:?}");
    }
    assert_eq!(world.numbering(daily), "seasons");
    let nobody = world.htmx(&path(999), &[("numbering", "daily")]).await;
    assert_eq!(nobody.status, 404);
}

#[tokio::test]
async fn the_numbering_is_chosen_in_the_browser_on_a_phone_and_a_desktop() {
    let Some(browser) = Browser::start(1280, 900, "dark").await else {
        return;
    };
    let world = World::start("browser-numbering").await;
    world.tvmaze.set_shows(shows());
    let id = world.add(DAILY, "1080p", "all").await;
    let url = format!("http://{}", world.stack.serve.addr);
    browser.sign_in(&url, &world.visit.session).await;
    let photos = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/verify-evidence/series-numbering");
    std::fs::create_dir_all(&photos).unwrap();
    for width in [1280, 390, 360] {
        browser
            .call(json!({"cmd": "viewport", "width": width, "height": if width < 700 { 844 } else { 900 }, "scale": 2, "mobile": width < 700}))
            .await;
        browser.goto(&format!("{url}/series/{id}")).await;
        assert_eq!(
            browser
                .eval(&format!(
                    "Array.from(document.querySelectorAll('.show :is(button, a, label, select)')).filter((e) => e.getBoundingClientRect().right > {width}).map((e) => e.textContent.trim()).join()"
                ))
                .await,
            "",
            "nothing is past {width} pixels"
        );
        assert_eq!(
            browser
                .eval("(() => { const box = document.getElementById('show-numbering').getBoundingClientRect(); return box.width > 80 && box.height >= 24; })()")
                .await,
            true,
            "the select is seen at {width} pixels"
        );
        browser
            .call(json!({"cmd": "screenshot", "path": photos.join(format!("show-{width}.png"))}))
            .await;
    }
    browser
        .eval("(() => { const s = document.getElementById('show-numbering'); s.focus(); s.value = 'absolute'; s.dispatchEvent(new Event('change', { bubbles: true })); })()")
        .await;
    let deadline = Instant::now() + Duration::from_secs(20);
    while world.numbering(id) != "absolute" {
        assert!(Instant::now() < deadline, "the choice is not saved");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    browser
        .wait_for(
            "document.body.textContent.includes('Numbering: By absolute number')",
            15,
        )
        .await;
    assert_eq!(
        browser
            .eval("[document.activeElement.id, document.getElementById('show-numbering').value].join()")
            .await,
        "show-numbering,absolute",
        "the focus and the choice stay"
    );
    browser.assert_clean("the show's page").await;
}
