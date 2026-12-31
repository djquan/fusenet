//! The Queue page and the live stream behind it, through the real binary: the rows the page
//! shows against what the SABnzbd API says of the same jobs, the actions of each row and of the
//! whole queue, and what `/native/v1/events` sends and when.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::time::Duration;

use fusenet_testserver::Faults;
use rusqlite::Connection;
use support::json::Json;
use support::origin::{Origin, Page};
use support::sab::nzb;
use support::serve::Req;
use support::sse::{Event, Sse};
use support::stack::{Make, Stack};
use support::ui::{HOSTILE, HOSTILE_ESCAPED, Visit, set_password, stack};

/// One row of the page, as text.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Row {
    id: String,
    name: String,
    status: String,
    category: String,
    priority: String,
    note: String,
    html: String,
}

/// The text of the element with `data-f="key"` in `html`, as the page escaped it.
fn field(html: &str, key: &str) -> String {
    let marker = format!("data-f=\"{key}\">");
    // A name may break after its dots (`<wbr>`), which is no part of its text.
    html.replace("<wbr>", "")
        .split(&marker)
        .nth(1)
        .map(|rest| rest.split('<').next().unwrap().to_owned())
        .unwrap_or_default()
}

fn rows(page: &str) -> Vec<Row> {
    page.split("<li class=\"job")
        .skip(1)
        .map(|chunk| {
            let html = chunk.split("</li>").next().unwrap().to_owned();
            let id = html
                .split("id=\"job-")
                .nth(1)
                .unwrap()
                .split('"')
                .next()
                .unwrap()
                .to_owned();
            Row {
                id,
                name: field(&html, "name"),
                status: field(&html, "status"),
                category: field(&html, "category"),
                priority: field(&html, "priority"),
                note: field(&html, "note"),
                html,
            }
        })
        .collect()
}

/// The ids of the queue as the SABnzbd API lists them, in order.
async fn api_order(stack: &Stack) -> Vec<String> {
    let queue = stack.call("mode=queue").await;
    queue
        .get("queue")
        .get("slots")
        .arr()
        .iter()
        .map(|slot| slot.get("nzo_id").str().to_owned())
        .collect()
}

async fn api_slot(stack: &Stack, id: &str) -> Option<Json> {
    let queue = stack.call("mode=queue").await;
    queue
        .get("queue")
        .get("slots")
        .arr()
        .iter()
        .find(|slot| slot.get("nzo_id").str() == id)
        .cloned()
}

async fn add(stack: &Stack, name: &str, tag: &str) -> String {
    stack.add_nzb(name, &nzb(tag, None), "").await
}

fn ids_in(html: &str) -> Vec<String> {
    html.split("id=\"job-")
        .skip(1)
        .map(|rest| rest.split('"').next().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn the_page_lists_the_queue_in_the_order_of_the_api_with_its_state_as_escaped_text() {
    let stack = stack("queue-page", true, "").await;
    let first = add(&stack, "Alpha.S01E01", "alpha").await;
    let hostile = add(&stack, HOSTILE, "hostile").await;
    let third = add(&stack, "Gamma.S01E03", "gamma").await;
    let _ = stack
        .call(&format!("mode=queue&name=priority&value={third}&value2=1"))
        .await;
    let _ = stack
        .call(&format!("mode=queue&name=pause&value={hostile}"))
        .await;
    let visit = Visit::of(&stack).await;

    let response = stack.serve.send(&visit.get("/queue")).await;
    let html = response.text();
    assert!(!html.contains("<img"), "a name is text, never an element");
    assert!(html.contains(HOSTILE_ESCAPED), "{html}");
    let page = rows(&html);
    let order = api_order(&stack).await;
    assert_eq!(
        page.iter().map(|row| row.id.as_str()).collect::<Vec<_>>(),
        order.iter().map(String::as_str).collect::<Vec<_>>(),
        "the page lists the jobs in the order the dispatcher runs them"
    );
    assert_eq!(page.len(), 3);
    for row in &page {
        let slot = api_slot(&stack, &row.id).await.unwrap();
        assert_eq!(row.status, slot.get("status").str(), "{}", row.id);
        assert_eq!(row.priority, slot.get("priority").str(), "{}", row.id);
        assert_eq!(row.category, "tv");
    }
    let by_id = |id: &str| page.iter().find(|row| row.id == id).unwrap().clone();
    assert_eq!(by_id(&first).name, "Alpha.S01E01");
    assert_eq!(by_id(&hostile).name, HOSTILE_ESCAPED);
    assert_eq!(by_id(&hostile).status, "Paused");
    assert_eq!(by_id(&third).priority, "High");
    assert!(
        by_id(&first).note.contains("no news server"),
        "a job that waits for a server says so: {:?}",
        by_id(&first).note
    );
    for row in &page {
        assert!(row.html.contains("<progress"), "{}", row.html);
        assert!(row.html.contains("max=\"1000\""), "{}", row.html);
    }
    assert_eq!(field(&html, "speed"), "0 B/s");
}

#[tokio::test]
async fn an_empty_queue_shows_its_count_and_no_sentence() {
    let stack = stack("queue-empty", false, "").await;
    let visit = Visit::of(&stack).await;
    let html = stack.serve.send(&visit.get("/queue")).await.text();
    assert!(rows(&html).is_empty());
    assert!(html.contains(">0 jobs<"), "{html}");
    assert!(!html.contains("class=\"empty\""), "{html}");
}

#[tokio::test]
async fn each_action_of_a_row_changes_the_job_and_answers_with_what_the_page_should_show() {
    let stack = stack("queue-actions", true, "").await;
    let a = add(&stack, "Alpha", "alpha").await;
    let b = add(&stack, "Bravo", "bravo").await;
    let c = add(&stack, "Charlie", "charlie").await;
    let visit = Visit::of(&stack).await;
    let post = |path: String| {
        let request = visit.htmx(&stack, &path);
        let serve = &stack.serve;
        async move { serve.send(&request).await }
    };

    let paused = post(format!("/queue/{b}/pause")).await;
    assert_eq!(paused.status, 200, "{}", paused.text());
    let row = &rows(&paused.text())[0];
    assert_eq!(
        (row.id.as_str(), row.status.as_str()),
        (b.as_str(), "Paused")
    );
    assert!(
        paused.text().trim_start().starts_with("<li"),
        "one row, to replace the old one"
    );
    assert_eq!(
        api_slot(&stack, &b).await.unwrap().get("status").str(),
        "Paused"
    );
    let resumed = post(format!("/queue/{b}/resume")).await;
    assert_eq!(rows(&resumed.text())[0].status, "Queued");
    assert_eq!(
        api_slot(&stack, &b).await.unwrap().get("status").str(),
        "Queued"
    );

    for (number, name) in [(2, "Force"), (1, "High"), (0, "Normal"), (-1, "Low")] {
        let changed = post(format!("/queue/{c}/priority/{number}")).await;
        assert_eq!(changed.status, 200, "{number}: {}", changed.text());
        assert_eq!(rows(&changed.text())[0].priority, name);
        assert_eq!(
            api_slot(&stack, &c).await.unwrap().get("priority").str(),
            name
        );
    }
    assert_eq!(post(format!("/queue/{c}/priority/0")).await.status, 200);

    assert_eq!(post(format!("/queue/{a}/move/last")).await.status, 200);
    assert_eq!(api_order(&stack).await.last(), Some(&a));
    assert_eq!(post(format!("/queue/{a}/move/first")).await.status, 200);
    assert_eq!(api_order(&stack).await.first(), Some(&a));

    let deleted = post(format!("/queue/{b}/delete")).await;
    assert_eq!(deleted.status, 200);
    assert!(deleted.body.is_empty(), "the row goes: {}", deleted.text());
    assert!(api_slot(&stack, &b).await.is_none());
    let again = post(format!("/queue/{b}/delete")).await;
    assert_eq!(
        (again.status, again.body.len()),
        (200, 0),
        "deleting twice is the same as once"
    );
    let with_files = post(format!("/queue/{c}/delete")).await;
    assert_eq!((with_files.status, with_files.body.len()), (200, 0));
    assert_eq!(api_order(&stack).await, std::slice::from_ref(&a));
}

#[tokio::test]
async fn an_action_on_a_job_that_is_not_there_or_that_is_no_action_is_a_404_and_changes_nothing() {
    let stack = stack("queue-actions-404", true, "").await;
    let a = add(&stack, "Alpha", "alpha").await;
    let visit = Visit::of(&stack).await;
    // A row whose job has left: the answer is nothing, which takes the row away, and a notice.
    for path in [
        "/queue/SABnzbd_nzo_zzzzzzzz/pause",
        "/queue/SABnzbd_nzo_zzzzzzzz/resume",
        "/queue/SABnzbd_nzo_zzzzzzzz/priority/1",
        "/queue/SABnzbd_nzo_zzzzzzzz/move/first",
        "/queue/SABnzbd_nzo_zzzzzzzz/move/up",
        "/queue/SABnzbd_nzo_zzzzzzzz/category",
        "/queue/SABnzbd_nzo_zzzzzzzz/rename",
    ] {
        let response = stack
            .serve
            .send(
                &visit
                    .htmx(&stack, path)
                    .form(&[("value", "*"), ("name", "Gone")]),
            )
            .await;
        assert_eq!(
            (response.status, response.text().as_str()),
            (200, ""),
            "{path}"
        );
        let notice = response.header("hx-trigger").unwrap_or_default();
        assert!(
            notice.contains("\"kind\":\"ok\"")
                && notice.contains("That job has already left the queue."),
            "{path}: {notice}"
        );
    }
    for path in [
        "/queue/not-an-id/pause".to_owned(),
        format!("/queue/{a}/priority/9"),
        format!("/queue/{a}/priority/high"),
        format!("/queue/{a}/priority"),
        format!("/queue/{a}/move/sideways"),
        format!("/queue/{a}/explode"),
        format!("/queue/{a}/delete/files"),
        format!("/queue/{a}"),
        "/queue/pause/0".to_owned(),
        "/queue/pause/abc".to_owned(),
        "/queue/pause/-5".to_owned(),
        "/queue/add/x".to_owned(),
    ] {
        let response = stack.serve.send(&visit.htmx(&stack, &path)).await;
        assert_eq!(response.status, 404, "{path}: {}", response.text());
    }
    assert_eq!(
        api_slot(&stack, &a).await.unwrap().get("status").str(),
        "Queued"
    );
    // A GET never acts.
    for path in [format!("/queue/{a}/pause"), format!("/queue/{a}/delete")] {
        let response = stack.serve.send(&visit.get(&path)).await;
        assert_eq!(response.status, 404, "{path}");
    }
    assert!(api_slot(&stack, &a).await.is_some());
}

#[tokio::test]
async fn the_whole_queue_pauses_resumes_and_pauses_for_a_time() {
    let stack = stack("queue-pause-all", true, "").await;
    let _ = add(&stack, "Alpha", "alpha").await;
    let visit = Visit::of(&stack).await;
    let paused_state = |json: Json| json.get("queue").get("paused").bool();

    let paused = stack.serve.send(&visit.htmx(&stack, "/queue/pause")).await;
    assert_eq!(paused.status, 200, "{}", paused.text());
    let html = paused.text();
    assert!(html.contains("id=\"queue-controls\""), "{html}");
    assert!(
        html.contains("Resume"),
        "a paused queue offers to resume: {html}"
    );
    assert!(paused_state(stack.call("mode=queue").await));

    let resumed = stack.serve.send(&visit.htmx(&stack, "/queue/resume")).await;
    assert!(resumed.text().contains("Pause"), "{}", resumed.text());
    assert!(!paused_state(stack.call("mode=queue").await));

    let timed = stack
        .serve
        .send(&visit.htmx(&stack, "/queue/pause/15"))
        .await;
    assert_eq!(timed.status, 200);
    assert!(timed.text().contains("15 minutes"), "{}", timed.text());
    let queue = stack.call("mode=queue").await;
    assert!(paused_state(queue.clone()));
    assert_ne!(queue.get("queue").get("pause_int").str(), "0", "{queue:?}");
    let page = stack.serve.send(&visit.get("/queue")).await.text();
    assert!(
        page.contains("Resume"),
        "the page shows the pause that was asked for"
    );
}

/// The category and the folder a job's row says it ends in, read from the database the way
/// another tool would.
fn category_and_folder(stack: &Stack, id: &str) -> (String, String) {
    let conn = Connection::open(stack.serve.data_dir().join("fusenet.db")).unwrap();
    conn.query_row(
        "SELECT category, COALESCE(output_dir, '') FROM job WHERE nzo_id = ?1",
        [id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .unwrap()
}

/// The id of the one job the queue lists that is not in `known`, once it is there and fetched.
async fn the_new_job(stack: &Stack, known: &[String]) -> String {
    let started = std::time::Instant::now();
    loop {
        let queue = stack.call("mode=queue").await;
        let fresh = queue
            .get("queue")
            .get("slots")
            .arr()
            .iter()
            .find(|slot| {
                slot.get("status").str() == "Queued"
                    && !known.contains(&slot.get("nzo_id").str().to_owned())
            })
            .map(|slot| slot.get("nzo_id").str().to_owned());
        if let Some(id) = fresh {
            return id;
        }
        assert!(started.elapsed() < Duration::from_secs(20), "{queue:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn a_link_added_from_the_queue_page_takes_the_priority_the_password_and_the_name_of_its_form()
{
    let stack = stack("queue-link-options", true, "").await;
    let origin = Origin::start().await;
    origin.set("/opts.nzb", Page::ok(nzb("opts", None)));
    origin.set("/plain.nzb", Page::ok(nzb("plain", None)));
    let visit = Visit::of(&stack).await;

    let answer = stack
        .serve
        .send(&visit.htmx(&stack, "/queue/add").form(&[
            ("url", &origin.url("/opts.nzb")),
            ("cat", ""),
            ("priority", "1"),
            ("password", "hunter2"),
            ("nzbname", "Chosen.Name"),
        ]))
        .await;
    assert_eq!(answer.status, 200, "{}", answer.text());
    let notice = answer.header("hx-trigger").unwrap_or_default();
    let host = origin.url("/").split('/').nth(2).unwrap().to_owned();
    assert!(
        notice.contains("\"kind\":\"ok\"")
            && notice.contains(&format!("Fetching the NZB from {host}.")),
        "the answer is a notice, not a line in the page, and says what happens: {notice:?}"
    );
    assert!(
        !answer.text().contains("add-result"),
        "no second feedback area: {}",
        answer.text()
    );
    let id = the_new_job(&stack, &[]).await;
    let slot = api_slot(&stack, &id).await.unwrap();
    assert_eq!(slot.get("priority").str(), "High");
    assert_eq!(slot.get("password").str(), "hunter2");
    assert_eq!(slot.get("filename").str(), "Chosen.Name");

    let answer = stack
        .serve
        .send(&visit.htmx(&stack, "/queue/add").form(&[
            ("url", &origin.url("/plain.nzb")),
            ("cat", ""),
            ("priority", ""),
            ("password", ""),
            ("nzbname", ""),
        ]))
        .await;
    assert_eq!(answer.status, 200, "{}", answer.text());
    let second = the_new_job(&stack, std::slice::from_ref(&id)).await;
    let slot = api_slot(&stack, &second).await.unwrap();
    assert_eq!(
        (slot.get("priority").str(), slot.get("password").str()),
        ("Normal", ""),
        "empty options leave the category's say alone"
    );

    let refused = stack
        .serve
        .send(
            &visit
                .htmx(&stack, "/queue/add")
                .form(&[("url", &origin.url("/plain.nzb")), ("priority", "9")]),
        )
        .await;
    assert_eq!(refused.status, 400, "{}", refused.text());
}

#[tokio::test]
async fn a_link_added_from_the_queue_page_goes_into_the_category_the_form_sent() {
    let stack = stack(
        "queue-link-category",
        true,
        "\n[[category]]\nname = \"music\"\ndir = \"music\"\n",
    )
    .await;
    let origin = Origin::start().await;
    origin.set("/one.nzb", Page::ok(nzb("one", None)));
    origin.set("/two.nzb", Page::ok(nzb("two", None)));
    let visit = Visit::of(&stack).await;

    let mut ids = Vec::new();
    for (path, cat) in [("/one.nzb", "music"), ("/two.nzb", "")] {
        let response = stack
            .serve
            .send(
                &visit
                    .htmx(&stack, "/queue/add")
                    .form(&[("url", &origin.url(path)), ("cat", cat)]),
            )
            .await;
        assert_eq!(response.status, 200, "{}", response.text());
        ids.push(the_new_job(&stack, &ids).await);
    }

    let (category, folder) = category_and_folder(&stack, &ids[0]);
    assert_eq!(category, "music", "the category of the form");
    assert!(folder.ends_with("/complete/music"), "{folder}");
    let (category, folder) = category_and_folder(&stack, &ids[1]);
    assert_eq!(category, "*", "no choice is the default category");
    assert!(folder.ends_with("/complete"), "{folder}");
    let queue = stack.call("mode=queue").await;
    let cats: Vec<String> = queue
        .get("queue")
        .get("slots")
        .arr()
        .iter()
        .map(|slot| format!("{}={}", slot.get("nzo_id").str(), slot.get("cat").str()))
        .collect();
    assert!(
        cats.contains(&format!("{}=music", ids[0])),
        "the API says the same: {cats:?}"
    );
}

#[tokio::test]
async fn a_post_that_is_not_htmx_goes_back_to_the_queue_and_one_without_a_way_in_does_not_act() {
    let stack = stack("queue-plain", true, "").await;
    let a = add(&stack, "Alpha", "alpha").await;
    let visit = Visit::of(&stack).await;
    let origin = format!("http://{}", stack.serve.addr);
    let plain = Req::post(&format!("/queue/{a}/pause"))
        .cookie(&visit.session)
        .header("Origin", &origin)
        .form(&[("csrf", &visit.token)]);
    let response = stack.serve.send(&plain).await;
    assert_eq!(response.status, 303);
    assert_eq!(response.header("location"), Some("/queue"));
    assert_eq!(
        api_slot(&stack, &a).await.unwrap().get("status").str(),
        "Paused"
    );

    let paths = [
        format!("/queue/{a}/resume"),
        format!("/queue/{a}/delete"),
        "/queue/resume".to_owned(),
        "/queue/pause".to_owned(),
    ];
    for path in &paths {
        // No token.
        let bare = Req::post(path)
            .cookie(&visit.session)
            .header("Origin", &origin)
            .header("HX-Request", "true");
        assert_eq!(stack.serve.send(&bare).await.status, 403, "{path}");
        // A token of another visit.
        let other = Visit::another(&stack, "/history").await;
        let wrong = Req::post(path)
            .cookie(&visit.session)
            .header("Origin", &origin)
            .header("X-CSRF-Token", &other.token)
            .header("HX-Request", "true");
        assert_eq!(stack.serve.send(&wrong).await.status, 403, "{path}");
        // The token, from another site.
        let foreign = Req::post(path)
            .cookie(&visit.session)
            .header("Origin", "http://evil.example.com")
            .header("X-CSRF-Token", &visit.token)
            .header("HX-Request", "true");
        assert_eq!(stack.serve.send(&foreign).await.status, 403, "{path}");
        // No session: htmx is sent to the login, a form is redirected there.
        let signed_out = Req::post(path)
            .header("Origin", &origin)
            .header("HX-Request", "true");
        let response = stack.serve.send(&signed_out).await;
        assert_eq!(response.status, 401, "{path}");
        assert_eq!(response.header("hx-redirect"), Some("/login"), "{path}");
        let form = Req::post(path)
            .header("Origin", &origin)
            .form(&[("csrf", &visit.token)]);
        let response = stack.serve.send(&form).await;
        assert_eq!(
            (response.status, response.header("location")),
            (303, Some("/login")),
            "{path}"
        );
    }
    assert_eq!(
        api_slot(&stack, &a).await.unwrap().get("status").str(),
        "Paused",
        "nothing of that acted"
    );
}

fn json_of(event: &Event) -> Json {
    Json::parse(&event.data)
}

/// How long a test waits for an event the server is bound to send: only a hang runs it out.
fn within() -> Duration {
    Duration::from_secs(20)
}

async fn stream(stack: &Stack, visit: &Visit) -> Sse {
    let sse = Sse::open(&stack.serve, &visit.get("/native/v1/events")).await;
    assert_eq!(sse.status, 200);
    sse
}

#[tokio::test]
async fn the_stream_needs_a_session_or_the_full_key_and_says_what_it_is() {
    let stack = stack("events-auth", true, "").await;
    let visit = Visit::of(&stack).await;
    let none = stack.serve.send(&Req::get("/native/v1/events")).await;
    assert_eq!(none.status, 401);
    assert_eq!(none.header("content-type"), Some("application/json"));
    let feed = stack
        .serve
        .send(&Req::get("/native/v1/events").header("X-Api-Key", &stack.serve.key("feed_key")))
        .await;
    assert_eq!(feed.status, 401, "the feed key opens feeds, not the UI");
    let bad_cookie = stack
        .serve
        .send(&Req::get("/native/v1/events").cookie(&"0".repeat(64)))
        .await;
    assert_eq!(bad_cookie.status, 401);
    let foreign = Sse::open(
        &stack.serve,
        &visit.get("/native/v1/events").host("evil.example.com"),
    )
    .await;
    assert_eq!(
        foreign.status, 200,
        "with a password set, the Host is not checked"
    );

    for request in [
        visit.get("/native/v1/events"),
        Req::get("/native/v1/events").header("X-Api-Key", &stack.key()),
        Req::get(&format!("/native/v1/events?apikey={}", stack.key())),
    ] {
        let sse = Sse::open(&stack.serve, &request).await;
        assert_eq!(sse.status, 200);
        assert_eq!(
            sse.header("content-type"),
            Some("text/event-stream; charset=utf-8")
        );
        assert_eq!(sse.header("cache-control"), Some("no-store"));
        assert_eq!(sse.header("x-accel-buffering"), Some("no"));
        assert_eq!(sse.header("x-content-type-options"), Some("nosniff"));
    }
    let post = stack
        .serve
        .send(&visit.htmx(&stack, "/native/v1/events"))
        .await;
    assert_eq!(post.status, 405, "{}", post.text());
}

#[tokio::test]
async fn the_stream_sends_the_whole_queue_first_then_only_what_changed() {
    let stack = stack("events-deltas", true, "").await;
    let a = add(&stack, "Alpha", "alpha").await;
    let b = add(&stack, "Bravo", "bravo").await;
    let c = add(&stack, "Charlie", "charlie").await;
    let visit = Visit::of(&stack).await;
    let mut sse = stream(&stack, &visit).await;

    // The snapshot: the list, the controls and the numbers.
    let list = sse.event_named("queue", within()).await.expect("the list");
    assert!(
        list.data
            .starts_with("<ol id=\"queue\" hx-swap-oob=\"innerHTML\">"),
        "{}",
        list.data
    );
    assert_eq!(ids_in(&list.data), [a.clone(), b.clone(), c.clone()]);
    let controls = sse
        .event_named("controls", within())
        .await
        .expect("the controls");
    assert!(
        controls.data.contains("id=\"queue-controls\""),
        "{}",
        controls.data
    );
    assert!(
        controls.data.contains("hx-swap-oob=\"true\""),
        "{}",
        controls.data
    );
    let numbers = sse
        .event_named("numbers", within())
        .await
        .expect("the numbers");
    let numbers = json_of(&numbers);
    for key in ["speed", "left", "size_left", "free"] {
        assert!(!numbers.get(key).str().is_empty(), "{key}: {numbers:?}");
    }
    let rows = numbers.get("rows").arr().iter();
    assert_eq!(
        rows.map(|row| row.arr()[0].str()).collect::<Vec<_>>(),
        [&a, &b, &c],
        "a page keeps the rows it has, whose numbers may be old"
    );

    // Nothing changed: nothing but a keep-alive may come.
    let quiet = sse.events_for(Duration::from_millis(2500)).await;
    assert_eq!(quiet, [], "an idle queue sends no event");

    // One row changes: that row is replaced and nothing else is sent.
    let _ = stack
        .call(&format!("mode=queue&name=pause&value={b}"))
        .await;
    let replaced = sse
        .event_named("queue", within())
        .await
        .expect("a replaced row");
    assert_eq!(
        ids_in(&replaced.data),
        std::slice::from_ref(&b),
        "{}",
        replaced.data
    );
    assert!(
        replaced.data.starts_with("<li class=\"job")
            && replaced.data.contains("hx-swap-oob=\"true\""),
        "{}",
        replaced.data
    );
    assert!(replaced.data.contains("Paused"));

    // A job is added at the end: it is appended, and the list is not sent again.
    let d = add(&stack, "Delta", "delta").await;
    let appended = sse
        .event_named("queue", within())
        .await
        .expect("an appended row");
    assert!(
        appended.data.contains("hx-swap-oob=\"beforeend:#queue\""),
        "{}",
        appended.data
    );
    assert_eq!(ids_in(&appended.data), std::slice::from_ref(&d));
    assert!(!appended.data.contains("innerHTML"));

    // A job is deleted: the ids that left are a message of their own, which the script acts on and
    // which does nothing for a row that is already gone (an htmx delete of a missing row is an error
    // in the console, and the page's own Delete has taken the row away by then).
    let _ = stack
        .call(&format!("mode=queue&name=delete&value={a}"))
        .await;
    let removed = sse
        .event_named("gone", within())
        .await
        .expect("the ids that left");
    assert_eq!(json_of(&removed).arr().len(), 1, "{removed:?}");
    assert_eq!(json_of(&removed).arr()[0].str(), a);
    assert!(
        !removed.data.contains("<"),
        "ids are not markup: {removed:?}"
    );

    // A job moves up in the order: its row is sent as it is now, and a placement says where it
    // goes. The list is not sent again.
    let _ = stack
        .call(&format!("mode=queue&name=priority&value={d}&value2=2"))
        .await;
    let replaced = sse
        .event_named("queue", within())
        .await
        .expect("the moved row");
    assert_eq!(ids_in(&replaced.data), std::slice::from_ref(&d));
    assert!(!replaced.data.contains("innerHTML"), "{}", replaced.data);
    let placed = sse
        .event_named("place", within())
        .await
        .expect("a placement");
    assert_eq!(
        json_of(&placed),
        Json::parse(&format!("[[\"{d}\", null]]")),
        "{placed:?}"
    );
    assert_eq!(api_order(&stack).await[0], d);
}

/// Applies the placements of a `place` event to the order a page has, as `app.js` does.
fn place(order: &mut Vec<String>, placed: &Json) {
    for step in placed.arr() {
        let id = step.arr()[0].str().to_owned();
        let at = order.iter().position(|known| *known == id).unwrap();
        order.remove(at);
        let to = match &step.arr()[1] {
            Json::Null => 0,
            after => order.iter().position(|known| known == after.str()).unwrap() + 1,
        };
        order.insert(to, id);
    }
}

/// What a page that keeps up with the stream holds, from the events of one change: the rows it was
/// sent, put at the end when they are new, and then placed.
async fn follow(sse: &mut Sse, order: &mut Vec<String>, what: &str) {
    let events = sse.events_for(Duration::from_millis(2500)).await;
    for event in events.iter().filter(|event| event.name == "queue") {
        assert!(
            !event.data.contains("innerHTML"),
            "{what}: the list is not sent again: {}",
            event.data
        );
        if let Some((_, appended)) = event.data.split_once("beforeend:#queue") {
            order.extend(ids_in(appended));
        }
    }
    for event in events.iter().filter(|event| event.name == "gone") {
        order.retain(|id| !json_of(event).arr().iter().any(|gone| gone.str() == id));
    }
    for event in events.iter().filter(|event| event.name == "place") {
        place(order, &json_of(event));
    }
}

#[tokio::test]
async fn a_change_of_order_in_a_long_queue_sends_the_rows_that_moved_and_where_they_go() {
    let stack = stack("events-place", true, "").await;
    let mut ids = Vec::new();
    for n in 0..30 {
        ids.push(add(&stack, &format!("Job.{n:02}"), &format!("j{n}")).await);
    }
    let visit = Visit::of(&stack).await;
    let mut sse = stream(&stack, &visit).await;
    sse.event_named("numbers", within())
        .await
        .expect("the snapshot");
    let mut order = api_order(&stack).await;
    assert_eq!(order, ids);

    // A priority change moves one row to the top: one row of markup and one placement.
    let _ = stack
        .call(&format!(
            "mode=queue&name=priority&value={}&value2=2",
            ids[20]
        ))
        .await;
    let queue = sse.event_named("queue", within()).await.expect("the row");
    assert_eq!(ids_in(&queue.data), [ids[20].clone()], "{}", queue.data);
    assert!(!queue.data.contains("innerHTML"), "{}", queue.data);
    let placed = sse.event_named("place", within()).await.expect("the place");
    assert_eq!(
        json_of(&placed),
        Json::parse(&format!("[[\"{}\", null]]", ids[20])),
        "{placed:?}"
    );
    place(&mut order, &json_of(&placed));
    assert_eq!(order, api_order(&stack).await);

    // Move to the bottom, through the button of the page: the placement names the row it follows.
    let moved = stack
        .serve
        .send(&visit.htmx(&stack, &format!("/queue/{}/move/last", ids[3])))
        .await;
    assert_eq!(moved.status, 200, "{}", moved.text());
    let placed = sse.event_named("place", within()).await.expect("the place");
    assert_eq!(
        json_of(&placed),
        Json::parse(&format!("[[\"{}\", \"{}\"]]", ids[3], ids[29])),
        "{placed:?}"
    );
    place(&mut order, &json_of(&placed));
    assert_eq!(order, api_order(&stack).await);

    // A job that joins in the middle is appended with the others and placed: a job of High
    // priority goes after the Force one and before every job of Normal priority.
    let high = stack
        .add_nzb("High.One", &nzb("high", None), "&priority=1")
        .await;
    follow(&mut sse, &mut order, "a job joins at the top").await;
    assert_eq!(order, api_order(&stack).await);
    assert_eq!(order[1], high);

    // Three rows change place in one second: still no list, and the page ends in the API's order.
    for (id, priority) in [(&ids[10], 2), (&ids[11], 1), (&ids[12], -1)] {
        let _ = stack
            .call(&format!(
                "mode=queue&name=priority&value={id}&value2={priority}"
            ))
            .await;
    }
    follow(&mut sse, &mut order, "three rows change place").await;
    assert_eq!(order, api_order(&stack).await);

    // A row that left in the same change as another moved is not a placement to follow.
    let _ = stack
        .call(&format!("mode=queue&name=delete&value={}", ids[5]))
        .await;
    let _ = stack
        .call(&format!(
            "mode=queue&name=priority&value={}&value2=2",
            ids[6]
        ))
        .await;
    follow(&mut sse, &mut order, "a delete and a move").await;
    assert_eq!(order, api_order(&stack).await);
}

#[tokio::test]
async fn a_stream_whose_page_has_the_list_is_sent_the_numbers_and_not_the_list_again() {
    let stack = stack("events-rev", true, "").await;
    let a = add(&stack, "Alpha", "alpha").await;
    let b = add(&stack, "Bravo", "bravo").await;
    let visit = Visit::of(&stack).await;
    let html = stack.serve.send(&visit.get("/queue")).await.text();
    let rev = html
        .split("events?rev=")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap()
        .to_owned();
    assert_eq!(rev.len(), 16, "{rev}");
    assert!(rev.bytes().all(|b| b.is_ascii_hexdigit()));

    // The page's list is the queue's: the stream starts with the numbers of every row.
    let mut sse = Sse::open(
        &stack.serve,
        &visit.get(&format!("/native/v1/events?rev={rev}")),
    )
    .await;
    let first = sse.event(within()).await.unwrap();
    assert_eq!(first.name, "numbers", "{first:?}");
    let numbers = json_of(&first);
    let rows: Vec<&str> = numbers
        .get("rows")
        .arr()
        .iter()
        .map(|row| row.arr()[0].str())
        .collect();
    assert_eq!(rows, [a.as_str(), b.as_str()]);
    assert_eq!(
        sse.events_for(Duration::from_millis(1500)).await,
        [],
        "no list and no controls"
    );

    // A browser that had a stream comes back with the address of the first, and shows by now what
    // that one told.
    let request = visit
        .get(&format!("/native/v1/events?rev={rev}"))
        .header("Last-Event-ID", "1");
    let mut again = Sse::open(&stack.serve, &request).await;
    let list = again.event(within()).await.unwrap();
    assert_eq!(list.name, "queue", "{list:?}");

    // A change after the page was rendered makes the rev stale, and the stream sends it all.
    let _ = stack
        .call(&format!("mode=queue&name=pause&value={a}"))
        .await;
    let mut stale = Sse::open(
        &stack.serve,
        &visit.get(&format!("/native/v1/events?rev={rev}")),
    )
    .await;
    let list = stale.event(within()).await.unwrap();
    assert_eq!(list.name, "queue", "the page is out of date: {list:?}");
    assert!(list.data.contains("Paused"));
    for wrong in ["", "zz", "0", "ffffffffffffffffffff"] {
        let mut sse = Sse::open(
            &stack.serve,
            &visit.get(&format!("/native/v1/events?rev={wrong}")),
        )
        .await;
        assert_eq!(
            sse.event(within()).await.unwrap().name,
            "queue",
            "{wrong:?}"
        );
    }
}

#[tokio::test]
async fn the_controls_are_sent_again_only_when_the_pause_or_the_holds_change() {
    let stack = stack("events-controls", true, "").await;
    let _ = add(&stack, "Alpha", "alpha").await;
    let visit = Visit::of(&stack).await;
    let mut sse = stream(&stack, &visit).await;
    let first = sse.event_named("controls", within()).await.unwrap();
    assert!(
        first.data.contains("no news server"),
        "a queue that waits for a server says so"
    );
    let _ = sse.event_named("numbers", within()).await.unwrap();
    assert_eq!(
        sse.events_for(Duration::from_millis(2200)).await,
        [],
        "the pause and the holds did not change"
    );
    let _ = stack.call("mode=pause").await;
    let paused = sse
        .event_named("controls", within())
        .await
        .expect("the pause");
    assert!(paused.data.contains("Resume"), "{}", paused.data);
    let _ = stack.call("mode=resume").await;
    let resumed = sse
        .event_named("controls", within())
        .await
        .expect("the resume");
    assert!(!resumed.data.contains("Resume"), "{}", resumed.data);
}

#[tokio::test]
async fn hostile_names_in_the_stream_are_escaped_like_those_of_the_page() {
    let stack = stack("events-hostile", true, "").await;
    let visit = Visit::of(&stack).await;
    let mut sse = stream(&stack, &visit).await;
    let _ = sse.event_named("queue", within()).await;
    let id = add(&stack, HOSTILE, "hostile").await;
    let appended = sse.event_named("queue", within()).await.unwrap();
    assert_eq!(ids_in(&appended.data), std::slice::from_ref(&id));
    assert!(!appended.data.contains("<img"), "{}", appended.data);
    assert!(appended.data.contains(HOSTILE_ESCAPED), "{}", appended.data);
    let _ = stack
        .call(&format!("mode=queue&name=pause&value={id}"))
        .await;
    let replaced = sse.event_named("queue", within()).await.unwrap();
    assert!(!replaced.data.contains("<img"), "{}", replaced.data);
    assert!(replaced.data.contains(HOSTILE_ESCAPED));
    // The numbers carry no name.
    let numbers = sse.event_named("numbers", Duration::from_millis(100)).await;
    assert!(numbers.is_none_or(|event| !event.data.contains("img")));
}

#[tokio::test]
async fn changes_within_a_second_are_one_message_and_a_stream_sends_at_most_one_a_second() {
    let stack = stack("events-coalesce", true, "").await;
    let a = add(&stack, "Alpha", "alpha").await;
    let visit = Visit::of(&stack).await;
    let mut sse = stream(&stack, &visit).await;
    let _ = sse.events_for(Duration::from_millis(1500)).await;
    let began = std::time::Instant::now();
    for _ in 0..6 {
        let _ = stack
            .call(&format!("mode=queue&name=pause&value={a}"))
            .await;
        let _ = stack
            .call(&format!("mode=queue&name=resume&value={a}"))
            .await;
    }
    let _ = stack
        .call(&format!("mode=queue&name=pause&value={a}"))
        .await;
    // timing: the stream has a message for each second that the changes took, and one for the second
    // that began before them and the one that ended after. A slow machine takes more seconds.
    let most = 2 + usize::try_from(began.elapsed().as_secs()).unwrap();
    let events = sse.events_for(Duration::from_millis(3200)).await;
    let queue: Vec<&Event> = events
        .iter()
        .filter(|event| event.name == "queue")
        .collect();
    assert!(
        (1..=most).contains(&queue.len()),
        "thirteen changes are {most} frames at most: {events:?}"
    );
    assert!(
        queue.last().unwrap().data.contains("Paused"),
        "what was sent last is how the job ended"
    );
}

#[tokio::test]
async fn a_running_job_sends_its_progress_as_numbers_a_second_and_never_as_markup() {
    // The server holds the last article, so the job runs for as long as the test watches it.
    let files = vec![("a.bin", 1_000_000)];
    let last = support::last_article(&support::files_source(&files, 20_000), 0);
    let stack = Stack::start(
        "events-progress",
        Make {
            files,
            part_size: 20_000,
            faults: Faults {
                slow_bytes_per_sec: Some(20_000),
                hold: [last].into(),
                ..Faults::default()
            },
            ..Make::default()
        },
    )
    .await;
    set_password(&stack);
    let id = stack.add("Alpha").await;
    let visit = Visit::of(&stack).await;
    stack
        .until(&id, "downloading", |list, slot| {
            list == "queue" && slot.get("status").str() == "Downloading"
        })
        .await;
    let mut sse = stream(&stack, &visit).await;
    let _ = sse.event_named("queue", within()).await.expect("the list");
    let mut seen: Vec<(i64, String, String, String, String, String)> = Vec::new();
    let started = std::time::Instant::now();
    // At least three messages, and on until the engine has measured the job's speed, which it
    // does after two seconds of fetching: until then the row says Starting….
    let measured = |seen: &[(i64, String, String, String, String, String)]| {
        seen.len() >= 3 && seen.last().is_some_and(|last| last.3.ends_with("/s"))
    };
    while !measured(&seen) && started.elapsed() < support::PATIENCE {
        let Some(event) = sse.event(Duration::from_secs(3)).await else {
            continue;
        };
        if event.name != "numbers" {
            continue;
        }
        let numbers = json_of(&event);
        let rows = numbers.get("rows").arr().to_vec();
        if let Some(row) = rows.iter().find(|row| row.arr()[0].str() == id) {
            let row = row.arr();
            seen.push((
                row[1].num() as i64,
                row[2].str().to_owned(),
                row[3].str().to_owned(),
                row[4].str().to_owned(),
                row[5].str().to_owned(),
                numbers.get("speed").str().to_owned(),
            ));
        }
    }
    assert!(
        seen.len() >= 3,
        "a number a second for a running job: {seen:?}"
    );
    for pair in seen.windows(2) {
        assert!(pair[1].0 >= pair[0].0, "progress never goes back: {seen:?}");
    }
    assert!(seen.last().unwrap().0 > seen[0].0, "and it moves: {seen:?}");
    assert!(
        seen.iter().all(
            |(_, _, _, speed, eta, _)| speed == "Starting…" && eta.is_empty()
                || speed.ends_with("/s")
        ),
        "a speed is Starting… with no time left, or a rate: {seen:?}"
    );
    let (permille, percent, done, speed, eta, total_speed) = seen.last().unwrap();
    assert!(*permille > 0 && percent.ends_with('%'), "{seen:?}");
    assert!(
        done.contains('B') && speed.ends_with("/s") && !eta.is_empty(),
        "{seen:?}"
    );
    assert!(
        total_speed.ends_with("/s") && total_speed != "0 B/s",
        "{seen:?}"
    );
    // Pausing the running job through the UI suspends it and the stream says so.
    let paused = stack
        .serve
        .send(&visit.htmx(&stack, &format!("/queue/{id}/pause")))
        .await;
    assert_eq!(paused.status, 200, "{}", paused.text());
    let replaced = sse.event_named("queue", within()).await.expect("the row");
    assert!(replaced.data.contains("Paused"), "{}", replaced.data);
}

#[tokio::test]
async fn log_out_everywhere_ends_the_streams_of_the_sessions_it_ended_and_not_a_key_streams() {
    let stack = stack("events-logout", true, "").await;
    let (watching, acting) = (Visit::of(&stack).await, Visit::of(&stack).await);
    let mut by_session = stream(&stack, &watching).await;
    let mut by_key = Sse::open(
        &stack.serve,
        &Req::get("/native/v1/events").header("X-Api-Key", &stack.key()),
    )
    .await;
    let _ = by_session.event_named("queue", within()).await.unwrap();
    let _ = by_key.event_named("queue", within()).await.unwrap();
    let done = stack
        .serve
        .send(
            &Req::post("/logout/everywhere")
                .cookie(&acting.session)
                .header("Origin", &format!("http://{}", stack.serve.addr))
                .form(&[("csrf", &acting.token)]),
        )
        .await;
    assert_eq!(done.status, 303);
    assert!(
        by_session.ends_within(Duration::from_secs(12)).await,
        "the stream of an ended session ends"
    );
    assert!(
        !by_key.ends_within(Duration::from_millis(500)).await,
        "a call by key has no session to end"
    );
    let reconnect = stack
        .serve
        .send(&Req::get("/native/v1/events").cookie(&watching.session))
        .await;
    assert_eq!(reconnect.status, 401, "and it cannot come back");
}

/// A stack whose news server holds the last article of each file, so that a job downloads most of
/// its file and cannot finish: it leaves a work folder behind, which a delete may keep or take.
async fn holding_stack(name: &str, files: usize) -> Stack {
    let files: Vec<(&'static str, usize)> = ["a.bin", "b.bin", "c.bin"]
        .into_iter()
        .take(files)
        .map(|file| (file, 300_000))
        .collect();
    let source = support::files_source(&files, 20_000);
    let held: Vec<String> = (0..files.len())
        .map(|file| support::last_article(&source, file))
        .collect();
    let stack = Stack::start(
        name,
        Make {
            files,
            part_size: 20_000,
            faults: support::holding(
                &Faults {
                    slow_bytes_per_sec: Some(40_000),
                    ..Faults::default()
                },
                held,
            ),
            ..Make::default()
        },
    )
    .await;
    set_password(&stack);
    stack
}

fn work_dirs(stack: &Stack) -> usize {
    std::fs::read_dir(&stack.work).map_or(0, Iterator::count)
}

/// Adds file `file` of the news server as a job and waits until it has most of it, then pauses it.
async fn begun_and_paused(stack: &Stack, name: &str, file: usize) -> String {
    let id = stack.add_nzb(name, &stack.nzb_of(file), "").await;
    stack
        .until(&id, "begun", |list, slot| {
            list == "queue"
                && slot.get("status").str() == "Downloading"
                && slot.get("mbleft").str().parse::<f64>().unwrap()
                    < 0.9 * slot.get("mb").str().parse::<f64>().unwrap()
        })
        .await;
    stack
        .call(&format!("mode=queue&name=pause&value={id}"))
        .await;
    stack
        .until(&id, "paused", |list, slot| {
            list == "queue" && slot.get("status").str() == "Paused"
        })
        .await;
    id
}

#[tokio::test]
async fn deleting_a_job_from_the_queue_page_takes_what_it_downloaded_so_far() {
    let stack = holding_stack("queue-delete-work", 2).await;
    let visit = Visit::of(&stack).await;
    let first = begun_and_paused(&stack, "Half.Done.One", 0).await;
    assert_eq!(work_dirs(&stack), 1, "the job has a work folder");

    let answer = stack
        .serve
        .send(&visit.htmx(&stack, &format!("/queue/{first}/delete")))
        .await;
    assert_eq!((answer.status, answer.body.len()), (200, 0));
    assert!(api_slot(&stack, &first).await.is_none());
    assert_eq!(
        work_dirs(&stack),
        0,
        "one Delete in the page: a hidden folder nobody lists is not left behind"
    );

    let second = begun_and_paused(&stack, "Half.Done.Two", 1).await;
    assert_eq!(work_dirs(&stack), 1);
    let gone = stack
        .serve
        .send(&visit.htmx(&stack, &format!("/queue/{second}/delete/files")))
        .await;
    assert_eq!(
        gone.status, 404,
        "the page has one delete, and no other path"
    );
    assert_eq!(work_dirs(&stack), 1);
}

fn rate_limit_in(stack: &Stack) -> Option<String> {
    std::fs::read_to_string(&stack.serve.config)
        .unwrap()
        .lines()
        .find_map(|line| line.strip_prefix("rate_limit = "))
        .map(|value| value.trim_matches('"').to_owned())
}

#[tokio::test]
async fn the_speed_menu_sets_the_limit_with_a_human_value_in_the_file_and_the_page_says_it() {
    let stack = stack("queue-speed-menu", true, "bandwidth_max = \"10MB/s\"\n").await;
    let visit = Visit::of(&stack).await;
    let page = stack.serve.send(&visit.get("/queue")).await.text();
    assert!(page.contains("Speed: Unlimited"), "{page}");
    for value in ["0", "50%", "25%", "10M", "5M", "1M"] {
        assert!(
            page.contains(&format!("name=\"value\" value=\"{value}\"")),
            "a preset {value}: {page}"
        );
    }
    assert!(page.contains("name=\"mb\""), "a custom speed: {page}");

    let post = async |fields: &[(&str, &str)]| {
        stack
            .serve
            .send(&visit.htmx(&stack, "/queue/speed").form(fields))
            .await
    };
    let limit = async || {
        stack
            .call("mode=queue")
            .await
            .get("queue")
            .get("speedlimit_abs")
            .str()
            .to_owned()
    };

    let answer = post(&[("value", "2M")]).await;
    assert_eq!(answer.status, 200, "{}", answer.text());
    assert!(
        answer.text().contains("id=\"queue-controls\"") && answer.text().contains("Speed: 2 MB/s"),
        "the answer is the controls as they are now: {}",
        answer.text()
    );
    assert_eq!(rate_limit_in(&stack).as_deref(), Some("2MiB/s"));
    assert_eq!(limit().await, "2097152", "the API agrees");
    let page = stack.serve.send(&visit.get("/queue")).await.text();
    assert!(
        page.contains("of 2 MB/s limit"),
        "the speed readout says it: {page}"
    );

    let answer = post(&[("mb", "2.5")]).await;
    assert_eq!(answer.status, 200, "{}", answer.text());
    assert_eq!(rate_limit_in(&stack).as_deref(), Some("2560KiB/s"));
    assert_eq!(limit().await, "2621440");

    let answer = post(&[("value", "50%")]).await;
    assert_eq!(answer.status, 200, "{}", answer.text());
    assert_eq!(
        rate_limit_in(&stack).as_deref(),
        Some("5MB/s"),
        "half of bandwidth_max"
    );

    for bad in [("mb", "fast"), ("mb", "0"), ("mb", "-3"), ("mb", "")] {
        let refused = post(&[bad]).await;
        assert_eq!(refused.status, 400, "{bad:?}: {}", refused.text());
        assert!(
            refused.text().contains("MB"),
            "a sentence that says what to enter: {}",
            refused.text()
        );
    }
    assert_eq!(
        rate_limit_in(&stack).as_deref(),
        Some("5MB/s"),
        "nothing changed"
    );

    let answer = post(&[("value", "0")]).await;
    assert_eq!(answer.status, 200, "{}", answer.text());
    assert_eq!(rate_limit_in(&stack), None, "Unlimited takes the key out");
    assert!(
        answer.text().contains("Speed: Unlimited"),
        "{}",
        answer.text()
    );
    assert_eq!(
        stack.serve.send(&visit.get("/queue/speed")).await.status,
        404,
        "a GET never acts"
    );
}

#[tokio::test]
async fn the_speed_menu_offers_a_percent_only_when_there_is_a_line_speed_to_take_it_of() {
    let stack = stack("queue-speed-no-max", true, "").await;
    let visit = Visit::of(&stack).await;
    let page = stack.serve.send(&visit.get("/queue")).await.text();
    assert!(page.contains("value=\"10M\""), "{page}");
    assert!(!page.contains("value=\"50%\""), "{page}");
}

#[tokio::test]
async fn the_row_menu_edits_a_job_as_the_api_does_and_names_each_choice_with_what_it_does() {
    let stack = stack("queue-row-edits", true, "").await;
    let visit = Visit::of(&stack).await;
    let id = add(&stack, "Edit.Me.S01E01", "editme").await;
    let post = async |path: String, fields: &[(&str, &str)]| {
        stack
            .serve
            .send(&visit.htmx(&stack, &path).form(fields))
            .await
    };

    let page = stack.serve.send(&visit.get("/queue")).await.text();
    for part in [
        "id=\"edit-job\"",
        "data-group=\"cat\" data-value=\"*\"",
        "data-group=\"cat\" data-value=\"movies\"",
        "data-group=\"pp\" data-value=\"0\"",
        "Download only",
        "Repair, unpack, delete archives",
        "starts now, even when paused",
        "Rename or set password",
    ] {
        assert!(page.contains(part), "{part}: {page}");
    }

    let answer = post(format!("/queue/{id}/category"), &[("value", "movies")]).await;
    assert_eq!(answer.status, 200, "{}", answer.text());
    assert_eq!(rows(&answer.text())[0].category, "movies");
    let slot = api_slot(&stack, &id).await.unwrap();
    assert_eq!(slot.get("cat").str(), "movies");
    let (category, folder) = category_and_folder(&stack, &id);
    assert_eq!(category, "movies");
    assert!(folder.ends_with("/complete/movies"), "{folder}");

    let answer = post(format!("/queue/{id}/category"), &[("value", "*")]).await;
    assert_eq!(answer.status, 200, "{}", answer.text());
    assert_eq!(
        rows(&answer.text())[0].category,
        "Default",
        "the default has one name"
    );
    assert_eq!(api_slot(&stack, &id).await.unwrap().get("cat").str(), "*");

    let answer = post(format!("/queue/{id}/pp"), &[("value", "1")]).await;
    assert_eq!(answer.status, 200, "{}", answer.text());
    assert_eq!(
        api_slot(&stack, &id).await.unwrap().get("unpackopts").str(),
        "1"
    );

    let answer = post(
        format!("/queue/{id}/rename"),
        &[("name", "Renamed.S01E01"), ("password", "hunter2")],
    )
    .await;
    assert_eq!(answer.status, 200, "{}", answer.text());
    assert_eq!(rows(&answer.text())[0].name, "Renamed.S01E01");
    let slot = api_slot(&stack, &id).await.unwrap();
    assert_eq!(slot.get("filename").str(), "Renamed.S01E01");
    assert_eq!(slot.get("password").str(), "hunter2");

    let answer = post(
        format!("/queue/{id}/rename"),
        &[("name", HOSTILE), ("password", "")],
    )
    .await;
    assert_eq!(answer.status, 200, "{}", answer.text());
    assert!(answer.text().contains(HOSTILE_ESCAPED) && !answer.text().contains("<img"));
    assert_eq!(
        api_slot(&stack, &id).await.unwrap().get("password").str(),
        "",
        "an empty password is the password taken away"
    );

    for (path, fields) in [
        (
            format!("/queue/{id}/category"),
            vec![("value", "no such one")],
        ),
        (format!("/queue/{id}/category"), vec![]),
        (format!("/queue/{id}/pp"), vec![("value", "9")]),
        (format!("/queue/{id}/pp"), vec![("value", "x")]),
        (format!("/queue/{id}/rename"), vec![("name", "  ")]),
        (format!("/queue/{id}/rename"), vec![]),
    ] {
        let refused = post(path.clone(), &fields).await;
        assert_eq!(refused.status, 400, "{path} {fields:?}: {}", refused.text());
    }
    let gone = post(
        "/queue/SABnzbd_nzo_zzzzzzzz/category".to_owned(),
        &[("value", "movies")],
    )
    .await;
    assert_eq!((gone.status, gone.text().as_str()), (200, ""));
    assert!(
        gone.header("hx-trigger")
            .unwrap_or_default()
            .contains("That job has already left the queue.")
    );
    assert_eq!(
        api_slot(&stack, &id).await.unwrap().get("filename").str(),
        HOSTILE,
        "a refusal changed nothing"
    );
}

#[tokio::test]
async fn a_bulk_action_changes_each_selected_job_the_way_the_api_does_and_says_how_many() {
    let stack = stack("queue-bulk", true, "").await;
    let visit = Visit::of(&stack).await;
    let mut ids = Vec::new();
    for name in ["Bulk.One", "Bulk.Two", "Bulk.Three", "Bulk.Four"] {
        ids.push(add(&stack, name, name).await);
    }
    let post = async |what: &str, fields: Vec<(&str, String)>| {
        let fields: Vec<(&str, &str)> = fields.iter().map(|(k, v)| (*k, v.as_str())).collect();
        stack
            .serve
            .send(
                &visit
                    .htmx(&stack, &format!("/queue/bulk/{what}"))
                    .form(&fields),
            )
            .await
    };
    let three = ids[..3].join(",");
    let notice =
        |answer: &support::serve::Resp| answer.header("hx-trigger").unwrap_or_default().to_owned();

    let answer = post("pause", vec![("ids", three.clone())]).await;
    assert_eq!(answer.status, 200, "{}", answer.text());
    assert!(
        notice(&answer).contains("Paused 3 jobs."),
        "{}",
        notice(&answer)
    );
    for id in &ids[..3] {
        assert_eq!(
            api_slot(&stack, id).await.unwrap().get("status").str(),
            "Paused"
        );
    }
    assert_eq!(
        api_slot(&stack, &ids[3]).await.unwrap().get("status").str(),
        "Queued"
    );

    let answer = post("resume", vec![("ids", three.clone())]).await;
    assert!(
        notice(&answer).contains("Resumed 3 jobs."),
        "{}",
        notice(&answer)
    );
    assert_eq!(
        api_slot(&stack, &ids[0]).await.unwrap().get("status").str(),
        "Queued"
    );

    let answer = post(
        "priority",
        vec![("ids", three.clone()), ("value", "1".into())],
    )
    .await;
    assert_eq!(answer.status, 200, "{}", answer.text());
    for id in &ids[..3] {
        assert_eq!(
            api_slot(&stack, id).await.unwrap().get("priority").str(),
            "High"
        );
    }

    let answer = post(
        "category",
        vec![("ids", three.clone()), ("value", "movies".into())],
    )
    .await;
    assert_eq!(answer.status, 200, "{}", answer.text());
    for id in &ids[..3] {
        assert_eq!(
            api_slot(&stack, id).await.unwrap().get("cat").str(),
            "movies"
        );
    }

    for refused in [
        post(
            "priority",
            vec![("ids", three.clone()), ("value", "9".into())],
        )
        .await,
        post(
            "category",
            vec![("ids", three.clone()), ("value", "nope".into())],
        )
        .await,
        post("pause", vec![("ids", String::new())]).await,
        post("pause", vec![("ids", "not-an-id".into())]).await,
        post("explode", vec![("ids", three.clone())]).await,
    ] {
        assert!((400..=404).contains(&refused.status), "{}", refused.text());
    }

    let answer = post("delete", vec![("ids", three.clone())]).await;
    assert_eq!(answer.status, 200, "{}", answer.text());
    assert!(
        notice(&answer).contains("Deleted 3 jobs."),
        "{}",
        notice(&answer)
    );
    assert_eq!(
        api_order(&stack).await,
        [ids[3].clone()],
        "the job that was not selected stays"
    );
    let answer = post("delete", vec![("ids", ids[3].clone())]).await;
    assert!(
        notice(&answer).contains("Deleted 1 job."),
        "{}",
        notice(&answer)
    );
}

#[tokio::test]
async fn move_up_and_move_down_step_a_job_one_place_and_the_page_has_a_toolbar_and_a_bar_for_a_selection()
 {
    let stack = stack("queue-step", true, "").await;
    let visit = Visit::of(&stack).await;
    let mut ids = Vec::new();
    for name in ["Step.One", "Step.Two", "Step.Three"] {
        ids.push(add(&stack, name, name).await);
    }
    let post = async |path: String| stack.serve.send(&visit.htmx(&stack, &path)).await;
    assert_eq!(
        post(format!("/queue/{}/move/down", ids[0])).await.status,
        200
    );
    assert_eq!(
        api_order(&stack).await,
        [ids[1].clone(), ids[0].clone(), ids[2].clone()]
    );
    assert_eq!(post(format!("/queue/{}/move/up", ids[2])).await.status, 200);
    assert_eq!(
        api_order(&stack).await,
        [ids[1].clone(), ids[2].clone(), ids[0].clone()]
    );
    assert_eq!(
        post(format!("/queue/{}/move/up", ids[1])).await.status,
        200,
        "the top stays the top"
    );
    assert_eq!(api_order(&stack).await[0], ids[1]);
    assert_eq!(
        post(format!("/queue/{}/move/down", ids[0])).await.status,
        200,
        "and so does the bottom"
    );
    assert_eq!(api_order(&stack).await[2], ids[0]);

    let page = stack.serve.send(&visit.get("/queue")).await.text();
    for part in [
        "id=\"queue-count\"",
        ">3 jobs<",
        ">Find</label>",
        "id=\"queue-search\"",
        "id=\"queue-cat\"",
        "id=\"pick-all\"",
        "id=\"bulk\"",
        "data-bulk=\"pause\"",
        "data-bulk=\"resume\"",
        "data-bulk=\"delete\"",
        "data-bulk=\"priority\"",
        "data-bulk=\"category\"",
        "data-act=\"move/up\"",
        "data-act=\"move/down\"",
        "aria-label=\"Select Step.One\"",
    ] {
        assert!(page.contains(part), "{part}: {page}");
    }
}

#[tokio::test]
async fn a_link_that_cannot_be_reached_is_a_row_that_says_so_and_has_no_bar() {
    let stack = stack("queue-grabbing", true, "").await;
    let visit = Visit::of(&stack).await;
    let closed = support::ClosedPort::new();
    let port = closed.port;
    let link = format!("http://127.0.0.1:{port}/get/abc.nzb");
    let answer = stack
        .serve
        .send(
            &visit
                .htmx(&stack, "/queue/add")
                .form(&[("url", link.as_str())]),
        )
        .await;
    assert_eq!(answer.status, 200, "{}", answer.text());

    let started = std::time::Instant::now();
    let row = loop {
        let page = stack.serve.send(&visit.get("/queue")).await.text();
        if let Some(row) = rows(&page)
            .into_iter()
            .find(|row| row.note.contains("Tried 1 of 6"))
        {
            break row;
        }
        assert!(started.elapsed() < Duration::from_secs(20), "{page}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert_eq!(row.status, "Grabbing");
    assert!(
        row.note.contains(&format!(
            "Could not reach 127.0.0.1:{port} (nothing answers)"
        )),
        "{}",
        row.note
    );
    assert!(row.note.contains("next in"), "{}", row.note);
    assert_eq!(
        row.name,
        format!("abc from 127.0.0.1:{port}"),
        "named after the link, not its text"
    );
    assert!(
        !row.html.contains("<progress") && !row.html.contains("data-f=\"done\""),
        "no bar and no bytes for a job that has no NZB yet: {}",
        row.html
    );
    assert!(row.html.contains("data-kind=\"grabbing\""), "{}", row.html);
    let page = stack.serve.send(&visit.get("/queue")).await.text();
    assert!(page.contains("Give up"), "{page}");
}

#[tokio::test]
async fn a_grabbing_row_never_shows_the_key_of_a_link_whose_key_follows_an_ampersand() {
    const KEY: &str = "SECRETKEY";
    let stack = stack("queue-grabbing-key", true, "").await;
    let visit = Visit::of(&stack).await;
    let closed = support::ClosedPort::new();
    let port = closed.port;
    let link = format!("http://127.0.0.1:{port}/getnzb/abc.nzb&i=42&r={KEY}");
    let answer = stack
        .serve
        .send(
            &visit
                .htmx(&stack, "/queue/add")
                .form(&[("url", link.as_str())]),
        )
        .await;
    assert_eq!(answer.status, 200, "{}", answer.text());

    let started = std::time::Instant::now();
    let page = loop {
        let page = stack.serve.send(&visit.get("/queue")).await.text();
        if rows(&page)
            .iter()
            .any(|row| row.status == "Grabbing" && row.note.contains("Tried 1 of 6"))
        {
            break page;
        }
        assert!(started.elapsed() < support::PATIENCE, "{page}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert!(!page.contains(KEY), "{page}");
    let queue = stack.call("mode=queue").await;
    assert!(!format!("{queue:?}").contains(KEY), "{queue:?}");
}

#[tokio::test]
async fn a_row_names_its_buttons_and_its_bar_for_a_screen_reader_and_the_free_space_says_whose() {
    let stack = stack("queue-names", true, "").await;
    let visit = Visit::of(&stack).await;
    add(&stack, "Name.Me.S01E01", "nameme").await;
    let page = stack.serve.send(&visit.get("/queue")).await.text();
    for part in [
        "aria-label=\"Pause Name.Me.S01E01\"",
        "aria-label=\"More actions for Name.Me.S01E01\"",
        "aria-label=\"Progress of Name.Me.S01E01\"",
        "Free space<span class=\"wide\"> (downloads)</span>",
    ] {
        assert!(page.contains(part), "{part}: {page}");
    }
}

#[tokio::test]
async fn an_empty_instance_lists_no_next_steps_and_a_queue_with_no_server_says_so_with_a_button() {
    let stack = stack("queue-welcome", true, "").await;
    let visit = Visit::of(&stack).await;
    let page = stack.serve.send(&visit.get("/queue")).await.text();
    assert!(!page.contains("Next steps"), "{page}");
    for link in ["/settings/indexers", "/settings/apps", "/settings/import"] {
        assert!(
            !page.contains(&format!("href=\"{link}\"")),
            "{link}: {page}"
        );
    }
    assert!(page.contains("Add server"), "{page}");
    assert!(page.contains("href=\"/settings/servers\""), "{page}");

    add(&stack, "Not.Empty", "notempty").await;
    let busy = stack.serve.send(&visit.get("/queue")).await.text();
    assert!(busy.contains("Add server"), "{busy}");
}

/// A job that downloads and does not finish: the news server holds its last article and paces the
/// rest, so the engine measures a speed while the test looks.
async fn downloading_stack(name: &str) -> (Stack, String) {
    let files = vec![("a.bin", 1_000_000)];
    let last = support::last_article(&support::files_source(&files, 20_000), 0);
    let stack = Stack::start(
        name,
        Make {
            files,
            part_size: 20_000,
            faults: Faults {
                slow_bytes_per_sec: Some(20_000),
                hold: [last].into(),
                ..Faults::default()
            },
            ..Make::default()
        },
    )
    .await;
    set_password(&stack);
    let id = stack.add("Alpha").await;
    (stack, id)
}

/// The Queue page as it is now, once its header shows a speed.
async fn page_with_a_speed(stack: &Stack, visit: &Visit) -> String {
    let started = std::time::Instant::now();
    loop {
        let page = stack.serve.send(&visit.get("/queue")).await.text();
        if field(&page, "speed") != "0 B/s" {
            return page;
        }
        assert!(
            started.elapsed() < support::PATIENCE,
            "the header never showed a speed: {page}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test]
async fn after_pause_the_next_render_shows_no_speed_and_no_time_left() {
    let (stack, _) = downloading_stack("queue-pause-zero").await;
    let visit = Visit::of(&stack).await;
    let _ = page_with_a_speed(&stack, &visit).await;
    let paused = stack.serve.send(&visit.htmx(&stack, "/queue/pause")).await;
    assert_eq!(paused.status, 200, "{}", paused.text());
    let page = stack.serve.send(&visit.get("/queue")).await.text();
    assert_eq!(field(&page, "speed"), "0 B/s", "{page}");
    assert_eq!(field(&page, "left"), "-", "{page}");
    let row = &rows(&page)[0];
    assert_eq!(field(&row.html, "speed"), "", "{}", row.html);
    assert_eq!(field(&row.html, "eta"), "", "{}", row.html);
}

#[tokio::test]
async fn a_rename_keeps_the_password_unless_the_form_sends_one() {
    let stack = stack("queue-rename-password", true, "").await;
    let id = stack
        .add_nzb("Alpha", &nzb("alpha", None), "&password=hunter22")
        .await;
    let visit = Visit::of(&stack).await;
    let rename = |fields: Vec<(&'static str, &'static str)>| {
        let request = visit
            .htmx(&stack, &format!("/queue/{id}/rename"))
            .form(&fields);
        let serve = &stack.serve;
        async move { serve.send(&request).await }
    };
    let page = stack.serve.send(&visit.get("/queue")).await.text();
    assert!(
        !page.contains("hunter22"),
        "keep passwords out of the initial page"
    );
    let mut events = stream(&stack, &visit).await;
    let frame = events.event_named("queue", within()).await.unwrap();
    assert!(
        !frame.data.contains("hunter22"),
        "live updates carry no passwords"
    );
    let path = format!("/queue/{id}/password");
    for denied in [
        visit.get(&path),
        Req::post(&path)
            .cookie(&visit.session)
            .header("Origin", &format!("http://{}", stack.serve.addr)),
        Req::post(&path)
            .cookie(&visit.session)
            .header("Origin", "https://other.invalid")
            .header("X-CSRF-Token", &visit.token),
        visit.htmx(&stack, &format!("/history/{id}/password")),
    ] {
        let answer = stack.serve.send(&denied).await;
        assert_ne!(answer.status, 200);
        assert!(!answer.text().contains("hunter22"));
    }
    let answer = stack.serve.send(&visit.htmx(&stack, &path)).await;
    assert_eq!(answer.status, 200);
    assert_eq!(answer.header("cache-control"), Some("no-store"));
    assert_eq!(answer.text(), r#"{"password":"hunter22"}"#);

    let renamed = rename(vec![("name", "Alpha.Renamed")]).await;
    assert_eq!(renamed.status, 200, "{}", renamed.text());
    assert!(!renamed.text().contains("hunter22"));
    let slot = api_slot(&stack, &id).await.unwrap();
    assert_eq!(
        (slot.get("filename").str(), slot.get("password").str()),
        ("Alpha.Renamed", "hunter22")
    );
    let same = rename(vec![("name", "Alpha.Again"), ("password", "hunter22")]).await;
    assert_eq!(same.status, 200);
    assert_eq!(
        api_slot(&stack, &id).await.unwrap().get("password").str(),
        "hunter22"
    );
    let cleared = rename(vec![("name", "Alpha.Again"), ("password", "")]).await;
    assert_eq!(cleared.status, 200);
    assert_eq!(
        api_slot(&stack, &id).await.unwrap().get("password").str(),
        "",
        "an emptied field takes the password away"
    );
}

#[tokio::test]
async fn a_move_to_the_top_or_the_bottom_says_where_the_job_landed() {
    let stack = stack("queue-move-top", true, "").await;
    let high = stack
        .add_nzb("Up.High", &nzb("uphigh", None), "&priority=1")
        .await;
    let _normal = add(&stack, "Bravo", "bravo").await;
    let last = add(&stack, "Charlie.Last", "charlie").await;
    let visit = Visit::of(&stack).await;
    let moved = stack
        .serve
        .send(&visit.htmx(&stack, &format!("/queue/{last}/move/first")))
        .await;
    assert_eq!(moved.status, 200, "{}", moved.text());
    assert_eq!(api_order(&stack).await[..2], [high.clone(), last.clone()]);
    let notice = moved.header("hx-trigger").unwrap_or_default();
    assert!(
        notice.contains("Charlie.Last is first among Normal jobs; High jobs stay above it."),
        "{notice}"
    );

    let low = stack
        .add_nzb("Down.Low", &nzb("downlow", None), "&priority=-1")
        .await;
    for (id, place, said) in [
        (&high, "first", "Up.High is at the top."),
        (&low, "last", "Down.Low is at the bottom."),
        (
            &last,
            "last",
            "Charlie.Last is last among Normal jobs; Low jobs stay below it.",
        ),
    ] {
        let moved = stack
            .serve
            .send(&visit.htmx(&stack, &format!("/queue/{id}/move/{place}")))
            .await;
        let notice = moved.header("hx-trigger").unwrap_or_default();
        assert!(
            notice.contains(said) && notice.contains("\"ok\""),
            "{said}: {notice}"
        );
    }
    let one_up = stack
        .serve
        .send(&visit.htmx(&stack, &format!("/queue/{last}/move/up")))
        .await;
    assert_eq!(
        one_up.header("hx-trigger"),
        None,
        "a step of one place is seen"
    );
}

#[tokio::test]
async fn a_link_that_answers_404_is_an_error_notice_on_the_stream() {
    let stack = stack("queue-link-404", true, "").await;
    let origin = Origin::start().await;
    origin.set("/dead.nzb", Page::status(404));
    let visit = Visit::of(&stack).await;
    let mut sse = stream(&stack, &visit).await;
    let _ = sse.event_named("queue", within()).await.expect("the list");
    let answer = stack
        .serve
        .send(
            &visit
                .htmx(&stack, "/queue/add")
                .form(&[("url", &origin.url("/dead.nzb"))]),
        )
        .await;
    assert_eq!(answer.status, 200, "{}", answer.text());
    let notice = sse
        .event_named("notice", support::PATIENCE)
        .await
        .expect("a notice of the failure");
    let notice = json_of(&notice);
    let host = origin.url("/").split('/').nth(2).unwrap().to_owned();
    assert_eq!(notice.get("kind").str(), "error");
    assert_eq!(
        notice.get("text").str(),
        format!("Could not fetch the NZB from {host}: the server answered 404 Not Found.")
    );
}

#[tokio::test]
async fn an_oversize_bulk_delete_leaves_the_entire_selection_alone() {
    let stack = stack("queue-large-selection", true, "").await;
    let visit = Visit::of(&stack).await;
    let id = add(&stack, "Must.Stay", "stay").await;
    let mut ids = vec![id.clone()];
    ids.extend((0..1000).map(|i| format!("SABnzbd_nzo_{i:08}")));
    let reply = stack
        .serve
        .send(
            &visit
                .htmx(&stack, "/queue/bulk/delete")
                .form(&[("ids", &ids.join(","))]),
        )
        .await;
    assert_eq!(reply.status, 400, "{}", reply.text());
    assert!(reply.text().contains("1,000"));
    assert_eq!(api_order(&stack).await, [id]);
}

#[tokio::test]
async fn bulk_category_counts_only_distinct_jobs_still_in_the_queue() {
    let stack = stack("queue-bulk-count", true, "").await;
    let visit = Visit::of(&stack).await;
    let id = add(&stack, "One.Job", "one").await;
    let ids = format!("{id},SABnzbd_nzo_00000000,{id}");
    let reply = stack
        .serve
        .send(
            &visit
                .htmx(&stack, "/queue/bulk/category")
                .form(&[("ids", &ids), ("value", "movies")]),
        )
        .await;
    assert_eq!(reply.status, 200, "{}", reply.text());
    assert_eq!(category_and_folder(&stack, &id).0, "movies");
    let notice = reply.header("hx-trigger").unwrap();
    assert!(notice.contains("Moved 1 job."), "{notice}");
}

#[tokio::test]
async fn a_bulk_priority_change_rolls_back_on_error_and_skips_jobs_that_left() {
    let stack = stack("queue-bulk-priority", true, "").await;
    let visit = Visit::of(&stack).await;
    let a = add(&stack, "First", "one").await;
    let b = add(&stack, "Second", "two").await;
    let c = add(&stack, "Third", "three").await;
    let db = Connection::open(stack.serve.data_dir().join("fusenet.db")).unwrap();
    db.execute_batch(&format!(
        "CREATE TRIGGER reject_second BEFORE UPDATE OF priority ON job
        WHEN OLD.nzo_id = '{b}' AND NEW.priority <> OLD.priority
        BEGIN SELECT RAISE(ABORT, 'cannot save priority'); END;"
    ))
    .unwrap();
    let ids = format!("{a},SABnzbd_nzo_00000000,{b},{a}");
    let post = |value: &str| {
        visit
            .htmx(&stack, "/queue/bulk/priority")
            .form(&[("ids", ids.as_str()), ("value", value)])
    };
    let before = api_slot(&stack, &a)
        .await
        .unwrap()
        .get("priority")
        .str()
        .to_owned();
    let failed = stack.serve.send(&post("1")).await;
    assert!(failed.status >= 400, "{}", failed.text());
    assert_eq!(
        api_slot(&stack, &a).await.unwrap().get("priority").str(),
        before
    );
    db.execute_batch("DROP TRIGGER reject_second").unwrap();
    let saved = stack.serve.send(&post("1")).await;
    assert_eq!(saved.status, 200);
    assert!(saved.header("hx-trigger").unwrap().contains("2 jobs."));
    assert_eq!(api_order(&stack).await, [a.clone(), b.clone(), c.clone()]);
    assert_eq!(stack.serve.send(&post("2")).await.status, 200);
    assert_eq!(api_order(&stack).await, [b, a, c]);
}

#[tokio::test]
async fn bulk_pause_and_resume_roll_back_on_the_queue_page() {
    pause_selection("queue-bulk-paused", false).await;
}

#[tokio::test]
async fn bulk_pause_and_resume_roll_back_in_the_api() {
    pause_selection("api-bulk-paused", true).await;
}

async fn pause_selection(label: &str, api: bool) {
    let stack = stack(label, true, "").await;
    let visit = Visit::of(&stack).await;
    let a = add(&stack, "First", "one").await;
    let b = add(&stack, "Second", "two").await;
    let c = add(&stack, "Third", "three").await;
    let db = Connection::open(stack.serve.data_dir().join("fusenet.db")).unwrap();
    let paused = |id: &str| {
        db.query_row("SELECT paused FROM job WHERE nzo_id = ?1", [id], |row| {
            row.get::<_, bool>(0)
        })
        .unwrap()
    };
    let ids = format!("{a},SABnzbd_nzo_00000000,{b},{a}");
    for (action, wanted) in [("pause", true), ("resume", false)] {
        let request = if api {
            Req::get(&format!(
                "/api?mode=queue&name={action}&value={ids}&output=json&apikey={}",
                stack.key()
            ))
        } else {
            visit
                .htmx(&stack, &format!("/queue/bulk/{action}"))
                .form(&[("ids", ids.as_str())])
        };
        db.execute_batch(&format!(
            "CREATE TRIGGER reject_second BEFORE UPDATE OF paused ON job
             WHEN OLD.nzo_id = '{b}' AND NEW.paused <> OLD.paused
             BEGIN SELECT RAISE(ABORT, 'cannot save pause'); END;"
        ))
        .unwrap();
        let failed = stack.serve.send(&request).await;
        assert_eq!(failed.status, 500, "{}", failed.text());
        assert_eq!(
            [paused(&a), paused(&b), paused(&c)],
            [!wanted, !wanted, false],
            "{action}"
        );
        db.execute_batch("DROP TRIGGER reject_second").unwrap();
        let saved = stack.serve.send(&request).await;
        assert_eq!(saved.status, 200, "{}", saved.text());
        if api {
            let echoed = saved.json();
            assert_eq!(
                echoed
                    .get("nzo_ids")
                    .arr()
                    .iter()
                    .map(Json::str)
                    .collect::<Vec<_>>()
                    .join(","),
                ids
            );
        } else {
            assert!(saved.header("hx-trigger").unwrap().contains("2 jobs."));
        }
        assert_eq!(
            [paused(&a), paused(&b), paused(&c)],
            [wanted, wanted, false],
            "{action}"
        );
    }
}

#[tokio::test]
async fn an_absolute_pause_has_a_deadline_and_rejects_bad_times_without_changing_it() {
    let stack = stack("queue-pause-until", true, "").await;
    let visit = Visit::of(&stack).await;
    let db = rusqlite::Connection::open(stack.serve.data_dir().join("fusenet.db")).unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let until = (now + 10_800).to_string();
    let post = |value: &str| {
        visit
            .htmx(&stack, "/queue/pause-until")
            .form(&[("until", value)])
    };
    let paused = stack.serve.send(&post(&until)).await;
    assert_eq!(paused.status, 200);
    assert!(paused.text().contains("state--paused"));
    for value in [
        "",
        "0",
        "-1",
        "12:30",
        "9223372036854775807",
        &(now + 8 * 86_400).to_string(),
    ] {
        let refused = stack.serve.send(&post(value)).await;
        assert_eq!(refused.status, 400, "{value}");
        let read: String = db
            .query_row(
                "SELECT CAST(value AS TEXT) FROM meta WHERE key='pause_until'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(read, until);
    }
}
