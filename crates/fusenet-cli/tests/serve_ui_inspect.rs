//! Browse a selection on a cover screen, move it to the right as the phone
//! opens, and fold back without losing the row or its working controls.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::serve_ui_series::{World, now};
use crate::support::{
    browser::{Browser, FACES},
    fleet::{Fleet, Spec},
    sab::nzb,
    ui::{Visit, set_password},
};
use serde_json::json;

async fn resize(browser: &Browser, width: u32) {
    browser
        .call(json!({"cmd":"viewport", "width":width, "height":770, "mobile":true}))
        .await;
}

async fn inspect(browser: &Browser, selector: &str) {
    assert_eq!(
        browser
            .eval(&format!(
                "!!document.querySelector('{selector} [data-peek]')"
            ))
            .await,
        true,
        "{selector}"
    );
    let button = format!("{selector} [data-peek]");
    browser.click(&button).await;
    let title = browser
        .wait_for("document.querySelector('#reader h2')?.textContent", 10)
        .await;
    for face in FACES {
        browser.face(face).await;
        for width in [344, 720, 854, 980, 320] {
            resize(browser, width).await;
            browser
                .wait_for(
                    &format!(
                        "!!document.querySelector('.browse-list[data-reader={}] > #reader')",
                        if width >= 680 { "side" } else { "tray" }
                    ),
                    10,
                )
                .await;
            // Device emulation returns before the resize event and layout
            // of rows with content-visibility: auto have settled.
            let layout = browser.eval(r#"(async () => {
                await new Promise(requestAnimationFrame);
                await new Promise(requestAnimationFrame);
                const panel = document.querySelector('#reader');
                const selected = document.querySelector('[data-reading] [data-peek]');
                if (!selected || !panel) return 'missing selection';
                const row = selected.getBoundingClientRect(), detail = panel.getBoundingClientRect();
                if (document.documentElement.clientWidth < document.documentElement.scrollWidth) return 'page too wide';
                const marked = selected.closest('[data-reading]');
                if (getComputedStyle(marked).boxShadow.includes('inset')) {
                    const edge = marked.getBoundingClientRect().left + 3;
                    for (const el of marked.querySelectorAll('a, button, input, .chip')) {
                        const b = el.getBoundingClientRect();
                        if (b.width > 1 && b.left < edge) return ['selection covers content', el.outerHTML.slice(0, 80)];
                    }
                }
                const facts = selected.closest('.job')?.querySelector('.row-facts');
                if (facts && innerWidth >= 680) {
                    const words = [...facts.querySelectorAll('[data-f=status], [data-f=category], [data-f=priority]')]
                        .map(el => el.getBoundingClientRect()).filter(b => b.width > 1 && b.height);
                    if (words.length < 2 || words.slice(1).some((b, i) => b.left <= words[i].right)) return ['labels', facts.innerText];
                }
                if (row.bottom < 0 || row.top >= innerHeight || row.right>innerWidth+1) return ['row',row.toJSON()];
                if (detail.top < -1 || detail.bottom > innerHeight+1 || detail.width < 200 ||
                    detail.right > innerWidth+1 || detail.left < -1) return ['pane',detail.toJSON()];
                if (innerWidth>=680 ? row.right>detail.left+1 : row.bottom>detail.top+1) return ['overlap',row.toJSON(),detail.toJSON()];
                if (document.documentElement.scrollWidth > innerWidth+1 || panel.scrollWidth>panel.clientWidth+1) return 'overflow';
                for (const control of panel.querySelectorAll('a,button')) {
                    const b = control.getBoundingClientRect();
                    if (b.height<43 || b.width<43 || b.left < 0 || b.right>innerWidth+1) return ['control',control.outerHTML,b.toJSON()];
                }
                return panel.querySelector('h2').textContent;
            })()"#).await;
            assert_eq!(layout, title, "{selector}, {face}, {width}");
            assert_eq!(
                browser
                    .eval(&format!(
                        "document.querySelector('{button}').getAttribute('aria-expanded')"
                    ))
                    .await,
                "true"
            );
        }
    }
    resize(browser, 854).await;
}

async fn neighbors(browser: &Browser) {
    let title = browser
        .eval("document.querySelector('#reader h2').textContent")
        .await;
    browser.click("#reader [data-step=next]").await;
    assert_ne!(
        browser
            .eval("document.querySelector('#reader h2').textContent")
            .await,
        title
    );
    browser.click("#reader [data-step=previous]").await;
    assert_eq!(
        browser
            .eval("document.querySelector('#reader h2').textContent")
            .await,
        title
    );
    browser.press("Escape").await;
    assert_eq!(browser.eval("!document.querySelector('#reader, [data-reader]') && document.activeElement.matches('[data-peek]')").await,true);
}

#[tokio::test]
async fn release_details_and_the_grab_follow_the_highlighted_result() {
    let Some(browser) = Browser::start(344, 770, "dark").await else {
        return;
    };
    let fleet = Fleet::start(
        "read-results",
        vec![Spec::new(1, "Northlight", 101).dates(34, now(), 3600)],
    )
    .await;
    set_password(&fleet.stack);
    let visit = Visit::of(&fleet.stack).await;
    let url = format!("http://{}", fleet.stack.serve.addr);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/search?q=Northlight")).await;
    browser
        .wait_for("document.querySelectorAll('tr.release').length === 34", 30)
        .await;
    inspect(&browser, "tr.release:nth-child(23)").await;
    assert_eq!(
        browser
            .eval("document.querySelector('#reader').innerText.includes('Fake 1')")
            .await,
        true
    );
    neighbors(&browser).await;
    browser.press("Enter").await;
    browser.click("#reader [data-act=grab]").await;
    browser
        .wait_for(
            "!!document.querySelector('tr.release:nth-child(23) [data-f=mark]')",
            30,
        )
        .await;
    assert_eq!(
        browser
            .eval("document.querySelectorAll('tr.release [data-f=mark]').length")
            .await,
        1
    );
    browser.assert_clean("release details").await;
}

#[tokio::test]
async fn queue_selection_tracks_a_live_job_and_closes_when_that_job_leaves() {
    let Some(browser) = Browser::start(344, 770, "dark").await else {
        return;
    };
    let fleet = Fleet::start("read-queue", vec![]).await;
    let stack = &fleet.stack;
    set_password(stack);
    let visit = Visit::of(stack).await;
    let url = format!("http://{}", stack.serve.addr);
    for n in 0..18 {
        stack.add_nzb(&format!("Paper.Comets.S06E{n:02}.Long.Long.Long.Long.Title.1080p.WEB-DL.DDP5.1.H.264-FUSE"),
            &nzb(&format!("held{n}"), None), "&priority=-2").await;
    }
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/queue")).await;
    inspect(&browser, "#queue li:nth-child(11)").await;
    let id = browser
        .eval("document.querySelector('#queue [data-reading]').id.slice(4)")
        .await;
    let id = id.as_str().unwrap();
    browser
        .call(json!({"cmd":"viewport", "width":344, "height":560, "mobile":true}))
        .await;
    for face in FACES {
        browser.face(face).await;
        assert_eq!(
            browser
                .eval(
                    r"(() => {
            const bar = document.querySelector('#reader .reader-actions');
            const frame = bar.getBoundingClientRect();
            return bar.children.length > 0 && [...bar.children].every(control => {
                const box = control.getBoundingClientRect();
                return box.height >= 44 && box.top >= frame.top && box.bottom <= frame.bottom;
            });
        })()"
                )
                .await,
            true,
            "live queue controls clipped with {face} text"
        );
    }
    browser.face("large").await;
    let scroll = "document.querySelector('#reader .reader-content').scrollTop";
    browser.eval(&format!("{scroll} = 80")).await;
    assert_eq!(browser.eval(&format!("{scroll} > 0")).await, true);
    stack
        .call(&format!("mode=queue&name=rename&value={id}&value2=Renamed"))
        .await;
    browser
        .wait_for(
            "document.querySelector('#reader h2')?.textContent === 'Renamed'",
            30,
        )
        .await;
    assert_eq!(
        browser.eval(&format!("{scroll} > 0")).await,
        true,
        "rename jumped to the start of the same job"
    );
    resize(&browser, 854).await;
    browser
        .wait_for(
            "!!document.querySelector('[data-reader=side] #reader h2')",
            10,
        )
        .await;
    neighbors(&browser).await;
    browser.press("Enter").await;
    stack
        .call(&format!("mode=queue&name=delete&value={id}"))
        .await;
    browser.wait_for("!document.querySelector('#reader, [data-reader]') && document.querySelectorAll('#queue > li').length === 17", 30).await;
    browser.assert_clean("queue details").await;
}

#[tokio::test]
async fn both_wanted_lists_and_cutoff_files_keep_their_title_links_on_a_fold() {
    let Some(browser) = Browser::start(344, 770, "dark").await else {
        return;
    };
    let world = World::start("read-wanted").await;
    let id = world.add(526, "1080p", "all").await;
    let db = world.db();
    db.execute("UPDATE series SET upgrade=1 WHERE id=?1", [id])
        .unwrap();
    db.execute("UPDATE episode SET searched = ?1", [now()])
        .unwrap();
    world.give_file(world.episode(id, 2, 1), "720p WEB-DL");
    for n in 1..=12 {
        db.execute("INSERT INTO movie (tmdb, title, year, status, folder, resolution, monitored, added, digital)
            VALUES (?1, ?2, 2024, 'Released', ?2, 'any', 1, 1, 12000)",
            (n, format!("A Copper Valley Mystery With a Very Long Title {n}"))).unwrap();
    }
    let url = format!("http://{}", world.stack.serve.addr);
    browser.sign_in(&url, &world.visit.session).await;
    for (path, row) in [
        ("/series/wanted", "#wanted .episode"),
        ("/movies/wanted", "#movies .movie:nth-child(6)"),
        ("/series/wanted?cutoff=1", ".cutoff-table tbody tr"),
    ] {
        browser.goto(&format!("{url}{path}")).await;
        inspect(&browser, row).await;
        assert_eq!(browser.eval(r#"!!document.querySelector('#reader a[href*="/series/"], #reader a[href*="/movies/"]')"#).await,true);
        if path == "/series/wanted" {
            assert_eq!(browser.eval(r#"(() => {
                const state = document.querySelector('[data-reading] .col-state');
                const words = [...state.querySelectorAll('.state, .state-note')].map(e => e.textContent.trim());
                const info = document.querySelector('#reader dl').textContent;
                return words.length > 1 && info.includes(words.join(' · ')) || [words, info];
            })()"#).await, true);
        }
        if !path.contains("cutoff") {
            neighbors(&browser).await;
        }
    }
    browser.assert_clean("wanted details").await;
}

#[tokio::test]
async fn attention_keeps_retry_and_search_tied_to_the_selected_failure() {
    let Some(browser) = Browser::start(344, 770, "dark").await else {
        return;
    };
    let fleet = Fleet::start("read-failures", vec![]).await;
    let stack = &fleet.stack;
    for n in 1..=3 {
        let id = stack
            .add_nzb(
                &format!("Night.Harbor.S02E{n:02}.1080p.WEB-GROUP"),
                &nzb(&format!("gone{n}"), None),
                "",
            )
            .await;
        stack.failed(&id).await;
    }
    set_password(stack);
    let visit = Visit::of(stack).await;
    let url = format!("http://{}", stack.serve.addr);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/system/status")).await;
    inspect(&browser, "#health li.failure-notice").await;
    assert_eq!(
        browser
            .eval(
                r#"(() => {
        const selected=document.querySelector('[data-reading]');
        const search = root => root.querySelector('a[href*="/search?"]').href;
        return search(selected)===search(document.querySelector('#reader')) &&
               !!document.querySelector('#reader [data-act=retry]') &&
               document.querySelectorAll('form[action$="/retry"]').length===3;
    })()"#
            )
            .await,
        true
    );
    neighbors(&browser).await;
    browser.assert_clean("attention details").await;
}

#[tokio::test]
async fn the_home_attention_tray_survives_a_live_failure_and_dismisses_only_its_selection() {
    let Some(browser) = Browser::start(344, 770, "light").await else {
        return;
    };
    let fleet = Fleet::start("home-attention-reader", vec![]).await;
    let stack = &fleet.stack;
    let first = stack
        .add_nzb("A.Lost.Movie.2026", &nzb("gone-one", None), "")
        .await;
    stack.failed(&first).await;
    set_password(stack);
    let visit = Visit::of(stack).await;
    let url = format!("http://{}", stack.serve.addr);
    browser.sign_in(&url, &visit.session).await;
    browser.goto(&format!("{url}/")).await;
    inspect(&browser, "#home-attention li.failure-notice").await;
    assert_eq!(browser.eval(r"Array.from(document.querySelectorAll('#reader a[href*=cause]'), link => link.textContent)").await,json!(["Same cause"]));
    let second = stack
        .add_nzb("B.Lost.Movie.2026", &nzb("gone-two", None), "")
        .await;
    stack.failed(&second).await;
    browser
        .wait_for(
            "document.querySelectorAll('#home-attention li.failure-notice').length === 2 &&
         document.querySelector('#reader h2')?.textContent === 'A.Lost.Movie.2026' &&
         document.querySelector('[data-reading] strong')?.textContent === 'A.Lost.Movie.2026'",
            30,
        )
        .await;
    browser.click("#reader [data-act=dismiss]").await;
    browser.wait_for(
        "document.querySelectorAll('#home-attention li.failure-notice').length === 1 &&
         document.querySelector('#home-attention li.failure-notice strong')?.textContent === 'B.Lost.Movie.2026' &&
         !document.querySelector('#reader')",30).await;
    browser.assert_clean("home failure details").await;
}

#[tokio::test]
async fn folding_at_the_profile_editor_keeps_offscreen_seasons_inside_the_page() {
    let Some(browser) = Browser::start(344, 800, "dark").await else {
        return;
    };
    let world = World::start("read-show-options").await;
    let id = world.add(526, "1080p", "all").await;
    let url = format!("http://{}", world.stack.serve.addr);
    browser.sign_in(&url, &world.visit.session).await;
    browser.goto(&format!("{url}/series/{id}")).await;
    browser.click("#profile-editor > summary").await;
    browser.click("#profile-editor [data-preview]").await;
    browser
        .wait_for(
            "!!document.querySelector('#profile-preview .profile-impact')",
            10,
        )
        .await;
    for face in FACES {
        browser.face(face).await;
        for width in [344, 320, 854, 344] {
            resize(&browser, width).await;
            let actual = browser
                .eval(
                    r#"(async () => {
                await new Promise(requestAnimationFrame);
                await new Promise(requestAnimationFrame);
                document.querySelector('#profile-preview').scrollIntoView({block: 'center'});
                await new Promise(requestAnimationFrame);
                await new Promise(requestAnimationFrame);
                return document.documentElement.scrollWidth;
            })()"#,
                )
                .await;
            assert_eq!(actual, width, "{width}px, {face}");
        }
    }
    browser.assert_clean("folding at profile preview").await;
}
