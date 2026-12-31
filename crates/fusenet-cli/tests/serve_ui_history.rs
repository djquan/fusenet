//! The History page and the stream behind it, through the real binary: the rows the page shows
//! against what the SABnzbd API says of the same jobs, its filters and its pages, each button
//! against the same change through the API, and the `history` event that tells a page that its
//! list moved.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::time::Duration;

use support::json::Json;
use support::sab::{added, nzb, upload, urlencode};
use support::serve::Req;
use support::sse::Sse;
use support::stack::Stack;
use support::ui::{HOSTILE, HOSTILE_ESCAPED, Visit, stack};

/// The most rows a page of history shows.
const PAGE: usize = 50;

/// One row of the page, as text.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Row {
    id: String,
    name: String,
    status: String,
    category: String,
    size: String,
    storage: String,
    message: String,
    source: String,
    html: String,
}

/// The text of the element with `data-f="key"` in `html`, as the page escaped it.
fn field(html: &str, key: &str) -> String {
    let marker = format!("data-f=\"{key}\"");
    let html = html.replace("<wbr>", "");
    html.split(&marker)
        .nth(1)
        .and_then(|rest| rest.split_once('>'))
        .map(|(_, rest)| rest.split('<').next().unwrap().to_owned())
        .unwrap_or_default()
}

fn rows(page: &str) -> Vec<Row> {
    page.split("<li class=\"entry")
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
                size: field(&html, "size"),
                storage: field(&html, "storage"),
                message: field(&html, "message"),
                source: field(&html, "source"),
                html,
            }
        })
        .collect()
}

fn ids(page: &str) -> Vec<String> {
    rows(page).into_iter().map(|row| row.id).collect()
}

/// The slots of `mode=history` for `query`, newest first.
async fn api_slots(stack: &Stack, query: &str) -> Vec<Json> {
    stack
        .call(&format!("mode=history&limit=0&{query}"))
        .await
        .get("history")
        .get("slots")
        .arr()
        .to_vec()
}

async fn api_ids(stack: &Stack, query: &str) -> Vec<String> {
    api_slots(stack, query)
        .await
        .iter()
        .map(|slot| slot.get("nzo_id").str().to_owned())
        .collect()
}

async fn api_counter(stack: &Stack) -> u64 {
    stack
        .call("mode=history&limit=1")
        .await
        .get("history")
        .get("last_history_update")
        .uint()
}

/// A job that finishes `Completed`, in category `cat`.
async fn completed_in(stack: &Stack, name: &str, cat: &str) -> String {
    let query = format!("mode=addfile&cat={cat}&nzbname={}", urlencode(name));
    let file = format!("{name}.nzb");
    let id = added(
        &upload(
            &stack.serve,
            &query,
            &stack.key(),
            &[("name", &file, stack.nzb.as_bytes())],
        )
        .await,
    );
    stack.completed(&id).await;
    id
}

/// A job whose articles the news server does not have, so that it ends `Failed`.
async fn failed_in(stack: &Stack, name: &str, tag: &str, cat: &str) -> String {
    let query = format!("mode=addfile&cat={cat}&nzbname={}", urlencode(name));
    let file = format!("{name}.nzb");
    let id = added(
        &upload(
            &stack.serve,
            &query,
            &stack.key(),
            &[("name", &file, &nzb(tag, None))],
        )
        .await,
    );
    stack.failed(&id).await;
    id
}

/// Where the bulk button `kind` of the page `html` posts.
fn act_of(html: &str, kind: &str) -> String {
    let button = html
        .split(&format!("data-bulk=\"{kind}\" data-post=\""))
        .nth(1)
        .unwrap_or_else(|| panic!("no {kind}: {html}"));
    support::markup::unescape(button.split('"').next().unwrap())
}

/// The bulk buttons of the page, by their labels.
fn acts(html: &str) -> Vec<String> {
    html.split("data-bulk=\"")
        .skip(1)
        .map(|button| {
            let text = button.split_once('>').unwrap().1;
            text.split('<').next().unwrap().to_owned()
        })
        .collect()
}

async fn history_stack(name: &str) -> Stack {
    stack(name, false, "").await
}

async fn page(stack: &Stack, visit: &Visit, query: &str) -> String {
    let path = if query.is_empty() {
        "/history".to_owned()
    } else {
        format!("/history?{query}")
    };
    let response = stack.serve.send(&visit.get(&path)).await;
    assert_eq!(response.status, 200, "{path}");
    response.text()
}

#[tokio::test]
async fn the_page_lists_finished_jobs_newest_first_as_the_api_does_with_what_each_one_says() {
    let stack = history_stack("history-page").await;
    let alpha = completed_in(&stack, "Alpha.S01E01", "tv").await;
    let hostile = failed_in(&stack, HOSTILE, "hostile", "tv").await;
    let movie = completed_in(&stack, "Beta.2024", "movies").await;
    let visit = Visit::of(&stack).await;

    let html = page(&stack, &visit, "").await;
    assert!(!html.contains("<img"), "a name is text, never an element");
    assert!(html.contains(HOSTILE_ESCAPED), "{html}");
    let listed = rows(&html);
    assert_eq!(
        listed.iter().map(|row| row.id.clone()).collect::<Vec<_>>(),
        api_ids(&stack, "").await,
        "newest first, as the API lists them"
    );
    assert_eq!(listed.len(), 3);
    for row in &listed {
        let slot = api_slots(&stack, &format!("nzo_ids={}", row.id)).await;
        let slot = &slot[0];
        assert_eq!(row.status, slot.get("status").str(), "{}", row.id);
        assert_eq!(row.category, slot.get("category").str(), "{}", row.id);
        let nothing_arrived = row.id == hostile;
        let storage = if nothing_arrived {
            ""
        } else {
            slot.get("storage").str()
        };
        assert_eq!(
            row.storage, storage,
            "where the files are, as the API says, when there are any: {row:?}"
        );
        assert_eq!(
            row.message.replace("&#38;", "&"),
            slot.get("fail_message").str(),
            "{}",
            row.id
        );
    }
    let by_id = |id: &str| listed.iter().find(|row| row.id == id).unwrap().clone();
    assert_eq!(by_id(&alpha).name, "Alpha.S01E01");
    assert_eq!(by_id(&alpha).status, "Completed");
    assert_eq!(by_id(&movie).category, "movies");
    assert!(by_id(&alpha).size.ends_with("KB"), "{:?}", by_id(&alpha));
    assert_eq!(by_id(&hostile).name, HOSTILE_ESCAPED);
    assert_eq!(by_id(&hostile).status, "Failed");
    assert!(
        !by_id(&hostile).message.is_empty(),
        "a failed job says why it failed"
    );
    assert!(
        by_id(&alpha).html.contains("datetime=\""),
        "the time of a job is a <time> with its own instant: {}",
        by_id(&alpha).html
    );
    assert!(
        by_id(&alpha).source.contains("Alpha.S01E01.nzb"),
        "an upload says which file it came from: {:?}",
        by_id(&alpha).source
    );
    assert!(
        html.contains("<title>History - fusenet</title>"),
        "{}",
        &html[..400]
    );
}

#[tokio::test]
async fn a_failed_row_offers_retry_and_a_completed_one_does_not() {
    let stack = history_stack("history-buttons").await;
    let done = completed_in(&stack, "Done.One", "tv").await;
    let broken = failed_in(&stack, "Broken.One", "broken", "tv").await;
    let visit = Visit::of(&stack).await;
    let listed = rows(&page(&stack, &visit, "").await);
    let by_id = |id: &str| listed.iter().find(|row| row.id == id).unwrap().clone();
    assert!(
        by_id(&broken)
            .html
            .contains(&format!("data-post=\"/history/{broken}/retry\"")),
        "{}",
        by_id(&broken).html
    );
    assert!(
        !by_id(&done).html.contains("/retry"),
        "{}",
        by_id(&done).html
    );
    for row in &listed {
        assert!(
            row.html.contains("data-menu"),
            "every row has the page's menu: {}",
            row.html
        );
        assert!(
            !row.html.contains("hx-post") && !row.html.contains("hx-target"),
            "a row has no htmx attribute to set up: {}",
            row.html
        );
        assert!(!row.html.contains(" style=\""), "{}", row.html);
    }
}

#[tokio::test]
async fn the_filters_keep_the_rows_the_api_keeps_for_the_same_filters() {
    let stack = history_stack("history-filters").await;
    completed_in(&stack, "Alpha.S01E01", "tv").await;
    completed_in(&stack, "Beta.2024", "movies").await;
    failed_in(&stack, "Gamma.Broken", "gamma", "tv").await;
    failed_in(&stack, "ALPHA.Broken", "alphabroken", "movies").await;
    let archived = completed_in(&stack, "Old.Archived", "tv").await;
    let _ = stack
        .call(&format!(
            "mode=history&name=delete&value={archived}&archive=1"
        ))
        .await;
    let visit = Visit::of(&stack).await;

    for (query, api) in [
        ("", ""),
        ("search=alpha", "search=alpha"),
        ("search=ALPHA", "search=ALPHA"),
        ("category=movies", "category=movies"),
        ("category=tv", "category=tv"),
        ("failed=1", "failed_only=1"),
        ("failed=1&category=movies", "failed_only=1&category=movies"),
        ("search=broken&category=tv", "search=broken&category=tv"),
        ("archived=1", "archive=1"),
        ("archived=1&search=old", "archive=1&search=old"),
        ("search=nothing-has-this", "search=nothing-has-this"),
    ] {
        let html = page(&stack, &visit, query).await;
        assert_eq!(
            ids(&html),
            api_ids(&stack, api).await,
            "?{query}: the page keeps what the API keeps for {api}"
        );
    }
    let empty = page(&stack, &visit, "search=nothing-has-this").await;
    assert!(
        empty.contains("data-f=\"total\">0 jobs<") && empty.contains("Clear filters"),
        "an empty result counts 0 and offers to clear the filters: {empty}"
    );
    let filtered = page(&stack, &visit, "search=alpha&category=movies&failed=1").await;
    assert!(
        filtered.contains("value=\"alpha\"")
            && filtered.contains("<option value=\"movies\" selected")
            && filtered.contains("name=\"failed\" value=\"1\" checked"),
        "the form shows what was asked: {filtered}"
    );
    let archive = page(&stack, &visit, "archived=1").await;
    assert!(
        archive.contains("aria-current=\"page\">Archive ("),
        "{archive}"
    );
    assert!(
        !rows(&archive)[0].html.contains("/archive"),
        "an archived row cannot be archived again: {}",
        rows(&archive)[0].html
    );
}

#[tokio::test]
async fn a_hostile_filter_is_text_in_the_form_and_a_category_that_is_no_name_matches_nothing() {
    let stack = history_stack("history-hostile-filter").await;
    completed_in(&stack, "Alpha.S01E01", "tv").await;
    let visit = Visit::of(&stack).await;
    let query = format!(
        "search={}&category={}",
        urlencode(HOSTILE),
        urlencode(HOSTILE)
    );
    let html = page(&stack, &visit, &query).await;
    assert!(!html.contains("<img"), "{html}");
    assert!(html.contains(HOSTILE_ESCAPED), "{html}");
    assert!(rows(&html).is_empty());
    let nowhere = page(&stack, &visit, "category=no-such-category").await;
    assert!(rows(&nowhere).is_empty(), "{nowhere}");
    for odd in [
        "page=0",
        "page=-1",
        "page=abc",
        "page=99999999999999999999",
        "failed=maybe",
        "search=",
        "category=",
    ] {
        let html = page(&stack, &visit, odd).await;
        assert_eq!(
            ids(&html).len(),
            usize::from(!odd.starts_with("category=no")),
            "?{odd} reads as the page it can: {html}"
        );
    }
}

#[tokio::test]
async fn history_is_paged_newest_first_and_a_page_past_the_end_is_the_last() {
    let stack = history_stack("history-paging").await;
    let mut made = Vec::new();
    for n in 0..PAGE + 5 {
        made.push(failed_in(&stack, &format!("Job.{n:03}"), &format!("p{n}"), "tv").await);
    }
    let visit = Visit::of(&stack).await;
    let all = api_ids(&stack, "").await;
    assert_eq!(all.len(), PAGE + 5);

    let first = page(&stack, &visit, "").await;
    assert_eq!(ids(&first), all[..PAGE]);
    assert!(first.contains("Page 1 of 2"), "{first}");
    assert!(
        first.contains("rel=\"next\"") && !first.contains("rel=\"prev\""),
        "{first}"
    );
    let second = page(&stack, &visit, "page=2").await;
    assert_eq!(ids(&second), all[PAGE..]);
    assert!(
        second.contains("Page 2 of 2")
            && second.contains("rel=\"prev\"")
            && !second.contains("rel=\"next\""),
        "{second}"
    );
    let far = page(&stack, &visit, "page=40").await;
    assert_eq!(ids(&far), all[PAGE..], "past the end is the last page");

    // The links keep the filters.
    let filtered = page(&stack, &visit, "failed=1&category=tv&search=job").await;
    let next = filtered
        .split("rel=\"next\"")
        .next()
        .unwrap()
        .rsplit("href=\"")
        .next()
        .unwrap()
        .split('"')
        .next()
        .unwrap()
        .replace("&amp;", "&")
        .replace("&#38;", "&");
    assert!(next.starts_with("/history?"), "{next}");
    for part in ["failed=1", "category=tv", "search=job", "page=2"] {
        assert!(next.contains(part), "{part} in {next}");
    }
    let followed = stack.serve.send(&visit.get(&next)).await.text();
    assert_eq!(
        ids(&followed),
        api_ids(&stack, "failed_only=1&category=tv&search=job").await[PAGE..]
    );
}

#[tokio::test]
async fn an_empty_history_shows_its_count_and_no_sentence() {
    let stack = history_stack("history-empty").await;
    let visit = Visit::of(&stack).await;
    for query in ["", "archived=1", "search=nothing"] {
        let html = page(&stack, &visit, query).await;
        assert!(rows(&html).is_empty(), "{query}");
        assert!(
            html.contains("data-f=\"total\">0 "),
            "{query}: the count says 0: {html}"
        );
        assert!(!html.contains("class=\"empty\""), "{query}: {html}");
    }
}

/// The state of a job through the API: `history` or `queue` and its status, or nothing.
async fn where_is(stack: &Stack, id: &str) -> Option<(&'static str, String)> {
    stack
        .find(id)
        .await
        .map(|(list, slot)| (list, slot.get("status").str().to_owned()))
}

#[tokio::test]
async fn each_button_does_what_the_same_change_through_the_api_does() {
    let stack = history_stack("history-actions").await;
    let visit = Visit::of(&stack).await;

    // Archive: the row leaves the list, and it is in the archive as the API archives it.
    let kept = completed_in(&stack, "Keep.Me", "tv").await;
    let via_api = completed_in(&stack, "Archive.Api", "tv").await;
    let _ = stack
        .call(&format!(
            "mode=history&name=delete&value={via_api}&archive=1"
        ))
        .await;
    let answer = stack
        .serve
        .send(&visit.htmx(&stack, &format!("/history/{kept}/archive")))
        .await;
    assert_eq!(answer.status, 200, "{}", answer.text());
    assert_eq!(answer.text(), "", "the answer is nothing: the row leaves");
    let archive = api_slots(&stack, "archive=1").await;
    let state = |id: &str| {
        archive
            .iter()
            .find(|slot| slot.get("nzo_id").str() == id)
            .map(|slot| {
                (
                    slot.get("archive").bool(),
                    slot.get("status").str().to_owned(),
                )
            })
    };
    assert_eq!(state(&kept), state(&via_api), "archived the same way");
    assert_eq!(state(&kept), Some((true, "Completed".to_owned())));
    assert!(
        !ids(&page(&stack, &visit, "").await).contains(&kept),
        "it left the list"
    );
    assert!(ids(&page(&stack, &visit, "archived=1").await).contains(&kept));

    // Delete, keeping the files: the row is gone and the folder stays.
    let keep_files = completed_in(&stack, "Delete.Keep", "tv").await;
    let folder = std::path::PathBuf::from(
        api_slots(&stack, &format!("nzo_ids={keep_files}")).await[0]
            .get("storage")
            .str(),
    );
    assert!(folder.is_dir());
    let answer = stack
        .serve
        .send(&visit.htmx(&stack, &format!("/history/{keep_files}/delete")))
        .await;
    assert_eq!((answer.status, answer.text().as_str()), (200, ""));
    assert_eq!(where_is(&stack, &keep_files).await, None);
    assert!(folder.is_dir(), "the files stay");

    // Delete with files: the folder goes too.
    let with_files = completed_in(&stack, "Delete.Files", "tv").await;
    let folder = std::path::PathBuf::from(
        api_slots(&stack, &format!("nzo_ids={with_files}")).await[0]
            .get("storage")
            .str(),
    );
    assert!(folder.is_dir());
    let answer = stack
        .serve
        .send(&visit.htmx(&stack, &format!("/history/{with_files}/delete/files")))
        .await;
    assert_eq!((answer.status, answer.text().as_str()), (200, ""));
    assert_eq!(where_is(&stack, &with_files).await, None);
    assert!(!folder.exists(), "the files went with the row");

    // A row that is archived is deleted from the archive.
    let answer = stack
        .serve
        .send(&visit.htmx(&stack, &format!("/history/{kept}/delete")))
        .await;
    assert_eq!(answer.status, 200);
    assert_eq!(where_is(&stack, &kept).await, None);

    // A job that is not there is nothing to delete, and the row goes from the page.
    let answer = stack
        .serve
        .send(&visit.htmx(&stack, "/history/SABnzbd_nzo_zzzzzzzz/delete"))
        .await;
    assert_eq!((answer.status, answer.text().as_str()), (200, ""));
}

#[tokio::test]
async fn removing_a_failed_job_from_history_takes_its_work_folder_and_a_completed_ones_folder_stays()
 {
    let stack = history_stack("history-remove-leftovers").await;
    let visit = Visit::of(&stack).await;

    let failed = failed_in(&stack, "Never.Arrived", "never", "tv").await;
    let work = std::path::PathBuf::from(
        api_slots(&stack, &format!("nzo_ids={failed}")).await[0]
            .get("storage")
            .str(),
    );
    assert!(work.starts_with(&stack.work) && work.is_dir(), "{work:?}");
    let answer = stack
        .serve
        .send(&visit.htmx(&stack, &format!("/history/{failed}/delete")))
        .await;
    assert_eq!((answer.status, answer.text().as_str()), (200, ""));
    assert_eq!(where_is(&stack, &failed).await, None);
    assert!(
        !work.exists(),
        "what a failed job left in the work folder is nobody's: no page lists it, so it goes"
    );

    let done = completed_in(&stack, "Arrived.Whole", "tv").await;
    let folder = std::path::PathBuf::from(
        api_slots(&stack, &format!("nzo_ids={done}")).await[0]
            .get("storage")
            .str(),
    );
    let answer = stack
        .serve
        .send(&visit.htmx(&stack, &format!("/history/{done}/delete")))
        .await;
    assert_eq!((answer.status, answer.text().as_str()), (200, ""));
    assert_eq!(where_is(&stack, &done).await, None);
    assert!(folder.is_dir(), "a completed job's folder is the user's");
}

#[tokio::test]
async fn retry_makes_the_failed_job_a_new_one_and_refuses_what_is_not_a_failure() {
    let stack = history_stack("history-retry").await;
    let visit = Visit::of(&stack).await;
    let broken = failed_in(&stack, "Retry.Me", "retryme", "tv").await;
    let done = completed_in(&stack, "Fine.Job", "tv").await;

    let answer = stack
        .serve
        .send(&visit.htmx(&stack, &format!("/history/{broken}/retry")))
        .await;
    assert_eq!(answer.status, 200);
    assert!(
        answer.text().contains("<li class=\"retrying-line\"")
            && answer.text().contains("hx-swap-oob=\"delete\""),
        "the row goes and a line says where the job went: {}",
        answer.text()
    );
    assert_eq!(
        where_is(&stack, &broken).await,
        None,
        "the old id is gone, as a retry through the API leaves it"
    );
    let mut names = Vec::new();
    let queue = stack.call("mode=queue").await;
    for slot in queue.get("queue").get("slots").arr() {
        names.push(slot.get("filename").str().to_owned());
    }
    for slot in api_slots(&stack, "").await {
        names.push(slot.get("name").str().to_owned());
    }
    assert!(
        names.iter().any(|name| name == "Retry.Me"),
        "the job is there under a new id: {names:?}"
    );

    let answer = stack
        .serve
        .send(&visit.htmx(&stack, &format!("/history/{done}/retry")))
        .await;
    assert_eq!(answer.status, 404, "a completed job is not retried");
    assert!(
        answer.text().contains("cannot be retried"),
        "it says why: {}",
        answer.text()
    );
    assert_eq!(
        where_is(&stack, &done).await,
        Some(("history", "Completed".to_owned()))
    );
}

#[tokio::test]
async fn a_button_that_is_no_action_is_a_404_and_a_get_never_acts() {
    let stack = history_stack("history-404").await;
    let visit = Visit::of(&stack).await;
    let done = completed_in(&stack, "Fine.Job", "tv").await;
    for path in [
        format!("/history/{done}"),
        format!("/history/{done}/"),
        format!("/history/{done}/explode"),
        format!("/history/{done}/delete/everything"),
        format!("/history/{done}/archive/now"),
        "/history/not-an-id/delete".to_owned(),
        "/history/archive".to_owned(),
        "/history/".to_owned(),
    ] {
        let response = stack.serve.send(&visit.htmx(&stack, &path)).await;
        assert_eq!(response.status, 404, "{path}: {}", response.text());
    }
    for path in [
        format!("/history/{done}/delete"),
        format!("/history/{done}/archive"),
        format!("/history/{done}/retry"),
    ] {
        let response = stack.serve.send(&visit.get(&path)).await;
        assert_eq!(response.status, 404, "{path}");
    }
    assert_eq!(
        where_is(&stack, &done).await,
        Some(("history", "Completed".to_owned())),
        "nothing of that acted"
    );
}

#[tokio::test]
async fn a_button_needs_the_visitors_token_and_the_same_origin_and_a_session() {
    let stack = history_stack("history-csrf").await;
    let broken = failed_in(&stack, "Broken.One", "broken", "tv").await;
    let visit = Visit::of(&stack).await;
    let origin = format!("http://{}", stack.serve.addr);
    let other = Visit::another(&stack, "/history").await;
    for action in ["retry", "archive", "delete", "delete/files"] {
        let path = format!("/history/{broken}/{action}");
        let bare = Req::post(&path)
            .cookie(&visit.session)
            .header("Origin", &origin)
            .header("HX-Request", "true");
        assert_eq!(stack.serve.send(&bare).await.status, 403, "{path}");
        let wrong = Req::post(&path)
            .cookie(&visit.session)
            .header("Origin", &origin)
            .header("X-CSRF-Token", &other.token)
            .header("HX-Request", "true");
        assert_eq!(stack.serve.send(&wrong).await.status, 403, "{path}");
        let foreign = Req::post(&path)
            .cookie(&visit.session)
            .header("Origin", "http://evil.example.com")
            .header("X-CSRF-Token", &visit.token)
            .header("HX-Request", "true");
        assert_eq!(stack.serve.send(&foreign).await.status, 403, "{path}");
        let signed_out = Req::post(&path)
            .header("Origin", &origin)
            .header("HX-Request", "true");
        let response = stack.serve.send(&signed_out).await;
        assert_eq!(response.status, 401, "{path}");
        assert_eq!(response.header("hx-redirect"), Some("/login"), "{path}");
        let form = Req::post(&path)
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
        where_is(&stack, &broken).await,
        Some(("history", "Failed".to_owned())),
        "nothing of that acted"
    );
    // A form with the token, no htmx: it goes back to the history.
    let plain = Req::post(&format!("/history/{broken}/archive"))
        .cookie(&visit.session)
        .header("Origin", &origin)
        .form(&[("csrf", &visit.token)]);
    let response = stack.serve.send(&plain).await;
    assert_eq!(
        (response.status, response.header("location")),
        (303, Some("/history"))
    );
    assert!(api_ids(&stack, "archive=1").await.contains(&broken));
}

/// How long a test waits for an event the server is bound to send: only a hang runs it out.
fn within() -> Duration {
    Duration::from_secs(20)
}

async fn history_stream(stack: &Stack, visit: &Visit, seen: Option<u64>) -> Sse {
    let path = match seen {
        Some(seen) => format!("/native/v1/events?page=history&seen={seen}"),
        None => "/native/v1/events?page=history".to_owned(),
    };
    let sse = Sse::open(&stack.serve, &visit.get(&path)).await;
    assert_eq!(sse.status, 200);
    sse
}

#[tokio::test]
async fn the_page_carries_the_counter_it_was_rendered_at_and_its_stream_starts_from_it() {
    let stack = history_stack("history-counter").await;
    completed_in(&stack, "Alpha.S01E01", "tv").await;
    let visit = Visit::of(&stack).await;
    let html = page(&stack, &visit, "").await;
    let url = html
        .split("sse-connect=\"")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap()
        .replace("&amp;", "&")
        .replace("&#38;", "&");
    assert_eq!(
        url,
        format!(
            "/native/v1/events?page=history&seen={}",
            api_counter(&stack).await
        ),
        "the number the API calls last_history_update"
    );
}

#[tokio::test]
async fn the_history_stream_says_when_history_changed_and_nothing_else() {
    let stack = history_stack("history-stream").await;
    let visit = Visit::of(&stack).await;
    let first = completed_in(&stack, "Alpha.S01E01", "tv").await;
    let seen = api_counter(&stack).await;
    let mut sse = history_stream(&stack, &visit, Some(seen)).await;

    // The page has the history as it is: nothing to say, not even the queue.
    assert_eq!(
        sse.events_for(Duration::from_millis(2500)).await,
        [],
        "a stream of a current page is quiet"
    );

    // A job finishes.
    completed_in(&stack, "Beta.S01E01", "tv").await;
    let event = sse
        .event_named("history", within())
        .await
        .expect("a job finished");
    let counter = api_counter(&stack).await;
    assert!(
        event.data.parse::<u64>().unwrap() > seen,
        "{event:?} after {seen}"
    );
    assert!(event.data.parse::<u64>().unwrap() <= counter);

    // History changes without a job finishing: an archive, a delete.
    let before = api_counter(&stack).await;
    let _ = stack
        .call(&format!("mode=history&name=delete&value={first}&archive=1"))
        .await;
    let event = sse
        .event_named("history", within())
        .await
        .expect("a job was archived");
    assert!(event.data.parse::<u64>().unwrap() > before, "{event:?}");

    // A change of the queue that is no change of history says nothing to this stream.
    let _ = stack
        .add_nzb("Queued.Only", &nzb("queuedonly", None), "&priority=-2")
        .await;
    let others = sse.events_for(Duration::from_millis(2500)).await;
    assert!(
        others.iter().all(|event| event.name != "queue"
            && event.name != "numbers"
            && event.name != "controls"
            && event.name != "gone"),
        "a history stream is sent no markup of the queue: {others:?}"
    );
}

#[tokio::test]
async fn a_stream_whose_page_is_out_of_date_is_told_at_once_and_a_queue_stream_never_is() {
    let stack = history_stack("history-stale").await;
    let visit = Visit::of(&stack).await;
    completed_in(&stack, "Alpha.S01E01", "tv").await;
    let now = api_counter(&stack).await;

    let mut stale = history_stream(&stack, &visit, Some(now - 1)).await;
    let told = stale
        .event_named("history", within())
        .await
        .expect("told at once");
    assert_eq!(told.data.parse::<u64>().unwrap(), now);
    assert_eq!(
        stale.events_for(Duration::from_millis(1500)).await,
        [],
        "and told once"
    );

    let mut current = history_stream(&stack, &visit, Some(now)).await;
    assert_eq!(current.events_for(Duration::from_millis(1500)).await, []);

    // A page with no counter asks for the list as it is, which is told too.
    let mut unknown = history_stream(&stack, &visit, None).await;
    assert!(unknown.event_named("history", within()).await.is_some());

    // The Queue page's stream gets no history event, whatever history does.
    let mut queue = Sse::open(&stack.serve, &visit.get("/native/v1/events")).await;
    queue.event_named("numbers", within()).await.unwrap();
    completed_in(&stack, "Beta.S01E01", "tv").await;
    let seen = queue.events_for(Duration::from_millis(2500)).await;
    assert!(seen.iter().all(|event| event.name != "history"), "{seen:?}");
}

#[tokio::test]
async fn a_history_stream_ends_with_its_session() {
    let stack = history_stack("history-stream-end").await;
    let visit = Visit::of(&stack).await;
    let mut sse = history_stream(&stack, &visit, Some(api_counter(&stack).await)).await;
    let out = stack
        .serve
        .send(
            &Req::post("/logout/everywhere")
                .cookie(&visit.session)
                .header("Origin", &format!("http://{}", stack.serve.addr))
                .form(&[("csrf", &visit.token)]),
        )
        .await;
    assert_eq!(out.status, 303);
    assert!(sse.ends_within(Duration::from_secs(12)).await);
}

#[tokio::test]
async fn delete_all_failed_and_clear_completed_take_one_kind_with_a_count_in_the_page() {
    let stack = history_stack("history-bulk").await;
    let visit = Visit::of(&stack).await;
    let page_text = |html: &str| html.to_owned();
    let empty = stack.serve.send(&visit.get("/history")).await.text();
    assert!(
        !page_text(&empty).contains("data-bulk"),
        "with nothing in history there is nothing to clear: {empty}"
    );

    let ok_one = completed_in(&stack, "Whole.One", "tv").await;
    let ok_two = completed_in(&stack, "Whole.Two", "tv").await;
    let bad_one = failed_in(&stack, "Broken.One", "bone", "tv").await;
    let bad_two = failed_in(&stack, "Broken.Two", "btwo", "tv").await;
    let storage = |slot: &Json| std::path::PathBuf::from(slot.get("storage").str());
    let ok_folder = storage(&api_slots(&stack, &format!("nzo_ids={ok_one}")).await[0]);
    let bad_work = storage(&api_slots(&stack, &format!("nzo_ids={bad_one}")).await[0]);

    let page = stack.serve.send(&visit.get("/history")).await.text();
    assert!(page.contains("data-bulk=\"failed\""), "{page}");
    assert!(page.contains("Delete all failed (2)…"), "{page}");
    assert!(page.contains("Remove completed (2)…"), "{page}");
    assert!(page.contains("Delete all 2 failed jobs and what they left in the work folder?"));
    assert!(page.contains("Remove all 2 completed jobs from history? Their files stay."));

    let post = async |what: &str| {
        stack
            .serve
            .send(&visit.htmx(&stack, &act_of(&page, what)))
            .await
    };
    let answer = post("failed").await;
    assert_eq!(answer.status, 200, "{}", answer.text());
    assert!(
        answer
            .header("hx-trigger")
            .unwrap_or_default()
            .contains("Deleted 2 failed jobs."),
        "{:?}",
        answer.headers
    );
    assert_eq!(where_is(&stack, &bad_one).await, None);
    assert_eq!(where_is(&stack, &bad_two).await, None);
    assert!(!bad_work.exists(), "what a failed job left is gone");
    assert!(
        where_is(&stack, &ok_one).await.is_some(),
        "a completed row stays"
    );

    let answer = post("completed").await;
    assert_eq!(answer.status, 200, "{}", answer.text());
    assert_eq!(where_is(&stack, &ok_one).await, None);
    assert_eq!(where_is(&stack, &ok_two).await, None);
    assert!(ok_folder.is_dir(), "a completed job's folder is the user's");
    let unknown = visit.htmx(&stack, "/history/bulk/everything");
    assert_eq!(stack.serve.send(&unknown).await.status, 404);
    assert_eq!(
        stack
            .serve
            .send(&visit.get("/history/bulk/failed"))
            .await
            .status,
        404,
        "a GET never acts"
    );
}

#[tokio::test]
async fn delete_all_failed_and_clear_completed_take_only_the_jobs_they_counted_and_leave_the_archive()
 {
    let stack = history_stack("history-bulk-archive").await;
    let visit = Visit::of(&stack).await;
    let ok_listed = completed_in(&stack, "Whole.Listed", "tv").await;
    let ok_archived = completed_in(&stack, "Whole.Archived", "tv").await;
    let bad_listed = failed_in(&stack, "Broken.Listed", "blisted", "tv").await;
    let bad_archived = failed_in(&stack, "Broken.Archived", "barchived", "tv").await;
    let archived_work = std::path::PathBuf::from(
        api_slots(&stack, &format!("nzo_ids={bad_archived}")).await[0]
            .get("storage")
            .str(),
    );
    assert!(archived_work.is_dir(), "{}", archived_work.display());
    for id in [&ok_archived, &bad_archived] {
        stack
            .call(&format!("mode=history&name=delete&value={id}&archive=1"))
            .await;
    }

    let page = stack.serve.send(&visit.get("/history")).await.text();
    assert!(page.contains("Delete all failed (1)…"), "{page}");
    assert!(page.contains("Remove completed (1)…"), "{page}");
    for what in ["failed", "completed"] {
        let answer = stack
            .serve
            .send(&visit.htmx(&stack, &act_of(&page, what)))
            .await;
        assert_eq!(answer.status, 200, "{}", answer.text());
    }
    assert_eq!(where_is(&stack, &ok_listed).await, None);
    assert_eq!(where_is(&stack, &bad_listed).await, None);
    let mut archive = api_ids(&stack, "archive=1").await;
    archive.sort();
    let mut wanted = vec![ok_archived, bad_archived];
    wanted.sort();
    assert_eq!(
        archive, wanted,
        "the archive is not what the buttons counted"
    );
    assert!(
        archived_work.is_dir(),
        "an archived failed job keeps what it left, so it can still be retried"
    );
}

#[tokio::test]
async fn delete_all_failed_keeps_the_folder_a_failed_script_ran_on() {
    let stack = stack(
        "history-bulk-script",
        false,
        "scripts_dir = \"scripts\"\n\n[[category]]\nname = \"tv\"\ndir = \"tv\"\n\
         script = \"fail.sh\"\n",
    )
    .await;
    let scripts = stack.serve.config.parent().unwrap().join("scripts");
    std::fs::create_dir_all(&scripts).unwrap();
    support::write_executable(
        &scripts.join("fail.sh"),
        "#!/bin/sh\necho 'the notifier is down'\nexit 1\n",
        0o755,
    );
    let visit = Visit::of(&stack).await;
    let query = format!("mode=addfile&cat=tv&nzbname={}", urlencode("Show.S01E01"));
    let id = added(
        &upload(
            &stack.serve,
            &query,
            &stack.key(),
            &[("name", "Show.S01E01.nzb", stack.nzb.as_bytes())],
        )
        .await,
    );
    let slot = stack.failed(&id).await;
    let folder = std::path::PathBuf::from(slot.get("storage").str());
    assert_eq!(folder, stack.folder("Show.S01E01"));
    assert!(folder.join("a.bin").is_file());

    let page = stack.serve.send(&visit.get("/history")).await.text();
    assert!(
        page.contains("Delete the failed job and what it left in the work folder?"),
        "{page}"
    );
    let answer = stack
        .serve
        .send(&visit.htmx(&stack, &act_of(&page, "failed")))
        .await;
    assert_eq!(answer.status, 200, "{}", answer.text());
    assert_eq!(where_is(&stack, &id).await, None);
    assert!(
        folder.join("a.bin").is_file(),
        "the finished files are not what the job left in the work folder"
    );
}

#[tokio::test]
async fn a_row_opens_to_the_stage_log_with_the_servers_name_and_what_the_job_ran_with() {
    let stack = history_stack("history-panel").await;
    let visit = Visit::of(&stack).await;
    let id = completed_in(&stack, "Panel.Whole.S01E01", "tv").await;
    let folder = stack.folder("Panel.Whole.S01E01");
    let html = page(&stack, &visit, "").await;
    let row = html
        .split("<li class=\"entry")
        .find(|chunk| chunk.contains(&id))
        .unwrap()
        .split("</details>\n</li>")
        .next()
        .unwrap()
        .to_owned();
    assert!(row.contains("<details class=\"entry-panel\""), "{row}");
    for part in [
        "Source",
        "Downloaded ",
        "Moving",
        "news: ",
        "data-copy ",
        "Category",
        "Priority",
        "Normal",
    ] {
        assert!(row.contains(part), "{part}: {row}");
    }
    assert!(!row.contains("server 1"), "the server has a name: {row}");
    assert!(
        row.contains(folder.to_str().unwrap())
            || row.contains(&folder.to_str().unwrap().replace('/', "/<wbr>")),
        "the folder is in the panel: {row}"
    );
    let lines = row
        .split_once("<div class=\"entry-id\">")
        .unwrap()
        .1
        .split("<details class=\"entry-panel\"")
        .next()
        .unwrap();
    assert!(
        !lines.contains(folder.to_str().unwrap()),
        "and not in the two lines of the row: {lines}"
    );

    // The API's own stage log says the same.
    let slot = &api_slots(&stack, &format!("nzo_ids={id}")).await[0];
    let log = slot.get("stage_log");
    let servers = log
        .arr()
        .iter()
        .find(|entry| entry.get("name").str() == "Servers")
        .unwrap();
    assert!(
        servers.get("actions").arr()[0].str().starts_with("news: "),
        "{servers:?}"
    );
}

#[tokio::test]
async fn a_failed_row_says_what_went_wrong_in_a_few_words_and_keeps_the_long_message_in_its_panel()
{
    let stack = history_stack("history-headline").await;
    let visit = Visit::of(&stack).await;
    let id = failed_in(&stack, "Nothing.Arrived", "nothing", "tv").await;
    let html = page(&stack, &visit, "").await;
    let row = html
        .split("<li class=\"entry")
        .find(|chunk| chunk.contains(&id))
        .unwrap()
        .split("</details>\n</li>")
        .next()
        .unwrap()
        .to_owned();
    let headline = field(&row, "headline");
    assert_eq!(headline, "Missing articles");
    assert!(
        !headline.contains('/') && !headline.contains("partial files"),
        "no path in the line of the row: {headline}"
    );
    let message = field(&row, "message");
    assert!(
        message.contains("segments are missing") && !message.contains("partial files"),
        "the whole message is in the panel, and the folder is the panel's own line to say: {message}"
    );
    assert!(
        row.find("data-f=\"headline\"").unwrap()
            < row.find("<details class=\"entry-panel\"").unwrap(),
        "the headline is in the row and the message behind it"
    );
    assert!(
        !row.contains("data-f=\"storage\""),
        "nothing was downloaded, so the folder is not offered: {row}"
    );
}

#[tokio::test]
async fn a_retry_answers_with_a_line_that_says_where_the_job_went_and_takes_a_password() {
    let stack = history_stack("history-retry-says").await;
    let visit = Visit::of(&stack).await;
    let page = stack.serve.send(&visit.get("/history")).await.text();
    assert!(
        page.contains("id=\"retrying\""),
        "a place for the line: {page}"
    );
    let broken = failed_in(&stack, "Retry.Plain", "retryplain", "tv").await;
    let answer = stack
        .serve
        .send(&visit.htmx(&stack, &format!("/history/{broken}/retry")))
        .await;
    assert_eq!(answer.status, 200, "{}", answer.text());
    let body = answer.text();
    assert!(
        body.contains("hx-swap-oob=\"beforeend:#retrying\"")
            && body.contains("Retrying Retry.<wbr>Plain")
            && body.contains("href=\"/queue\""),
        "{body}"
    );

    let word = failed_in(&stack, "Retry.Word", "retryword", "tv").await;
    // The job would fail again at once.
    stack.call("mode=pause").await;
    let answer = stack
        .serve
        .send(
            &visit
                .htmx(&stack, &format!("/history/{word}/retry"))
                .form(&[("password", "hunter2")]),
        )
        .await;
    assert_eq!(answer.status, 200, "{}", answer.text());
    let rows = stack
        .call("mode=queue")
        .await
        .get("queue")
        .get("slots")
        .arr()
        .iter()
        .map(|slot| {
            (
                slot.get("filename").str().to_owned(),
                slot.get("password").str().to_owned(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        rows,
        [("Retry.Word".to_owned(), "hunter2".to_owned())],
        "the retried job has the password"
    );

    let page = stack.serve.send(&visit.get("/history")).await.text();
    assert!(page.contains("<dialog id=\"retry-job\""), "{page}");
    assert!(
        !page.contains("Retry with password…"),
        "no failure here needs a password, so none offers one: {page}"
    );
}

#[tokio::test]
async fn the_filters_work_as_you_type_with_no_button_and_the_archive_is_a_tab_that_gives_jobs_back()
{
    let stack = history_stack("history-tabs").await;
    let visit = Visit::of(&stack).await;
    let keep = completed_in(&stack, "Keep.Here", "tv").await;
    let shelved = completed_in(&stack, "Shelved.One", "tv").await;
    stack
        .serve
        .send(&visit.htmx(&stack, &format!("/history/{shelved}/archive")))
        .await;

    let html = page(&stack, &visit, "").await;
    assert!(
        html.contains("input changed delay:300ms"),
        "the list follows the typing: {html}"
    );
    assert!(
        !html.contains(">Filter</button>"),
        "no button to press: {html}"
    );
    assert!(
        !html.contains("id=\"history-archived\""),
        "the archive is no checkbox: {html}"
    );
    assert!(html.contains("Archive (1)"), "{html}");
    assert!(html.contains("aria-current=\"page\">History"), "{html}");
    assert!(
        !html.contains("Clear filters"),
        "nothing is filtered: {html}"
    );
    assert!(
        !html.contains("category=\""),
        "no empty category in the address: {html}"
    );

    let filtered = page(&stack, &visit, "search=keep").await;
    assert!(filtered.contains("Clear filters"), "{filtered}");
    let archive = page(&stack, &visit, "archived=1").await;
    assert!(
        archive.contains("aria-current=\"page\">Archive (1)"),
        "{archive}"
    );
    assert!(archive.contains("data-act=\"unarchive\""), "{archive}");
    assert!(archive.contains("Move back to history"), "{archive}");
    assert_eq!(ids(&archive), std::slice::from_ref(&shelved));

    let back = stack
        .serve
        .send(&visit.htmx(&stack, &format!("/history/{shelved}/unarchive")))
        .await;
    assert_eq!((back.status, back.text().as_str()), (200, ""));
    let listed = ids(&page(&stack, &visit, "").await);
    assert!(
        listed.contains(&shelved) && listed.contains(&keep),
        "{listed:?}"
    );
    assert!(ids(&page(&stack, &visit, "archived=1").await).is_empty());
    assert_eq!(
        stack
            .serve
            .send(&visit.get(&format!("/history/{shelved}/unarchive")))
            .await
            .status,
        404
    );
}

#[tokio::test]
async fn the_pager_is_above_and_below_the_list_the_page_size_is_a_choice_and_totals_are_shown() {
    let stack = history_stack("history-pager").await;
    let visit = Visit::of(&stack).await;
    for n in 0..PAGE + 2 {
        completed_in(&stack, &format!("Pager.Job.{n:03}"), "tv").await;
    }
    let first = page(&stack, &visit, "").await;
    assert_eq!(ids(&first).len(), PAGE);
    assert_eq!(
        first.matches("class=\"pager\"").count(),
        2,
        "above and below"
    );
    for size in ["50", "100", "200"] {
        assert!(
            first.contains(&format!("size={size}")) || size == "50",
            "{size}: {first}"
        );
    }
    let wide = page(&stack, &visit, "size=100").await;
    assert_eq!(
        ids(&wide).len(),
        PAGE + 2,
        "a page of a hundred holds them all"
    );
    assert!(wide.contains("Page 1 of 1"), "{wide}");
    assert_eq!(
        wide.matches("class=\"pager\"").count(),
        2,
        "the size can be changed back"
    );
    let odd = page(&stack, &visit, "size=7").await;
    assert_eq!(
        ids(&odd).len(),
        PAGE,
        "a size that is not offered is the default"
    );
    for part in [
        "<dt>Today</dt>",
        "<dt>This week</dt>",
        "<dt>This month</dt>",
    ] {
        assert!(first.contains(part), "{part}: {first}");
    }
    assert!(
        first.contains(">Default</option>") || !first.contains("No category"),
        "{first}"
    );
}

/// The row of `id` in `page`, up to its panel.
fn row_of(page: &str, id: &str) -> String {
    page.split("<li class=\"entry")
        .find(|row| row.contains(&format!("id=\"job-{id}\"")))
        .unwrap_or_else(|| panic!("no row {id}"))
        .split("<details")
        .next()
        .unwrap()
        .to_owned()
}

/// The page's one row menu.
fn menu_of(page: &str) -> String {
    page.split("<div id=\"row-menu\"")
        .nth(1)
        .unwrap()
        .split("</div>")
        .next()
        .unwrap()
        .to_owned()
}

/// The `data-kind` of the More button of `id`'s row, which picks the menu's items.
fn kind_of(page: &str, id: &str) -> String {
    row_of(page, id)
        .split("data-kind=\"")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap()
        .to_owned()
}

/// The items of the menu that a row of `kind` shows: `(words, act, question)`.
fn items_for(menu: &str, kind: &str) -> Vec<(String, String, String)> {
    menu.split("<button")
        .skip(1)
        .filter(|item| {
            item.split("data-for=\"")
                .nth(1)
                .is_none_or(|rest| rest.starts_with(&format!("{kind}\"")))
        })
        .map(|item| {
            let attribute = |name: &str| {
                item.split(&format!("{name}=\""))
                    .nth(1)
                    .map_or_else(String::new, |rest| {
                        rest.split('"').next().unwrap().to_owned()
                    })
            };
            let words = item.split_once('>').unwrap().1.split('<').next().unwrap();
            (
                words.to_owned(),
                attribute("data-act"),
                attribute("data-confirm"),
            )
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_row_offers_the_retry_its_kind_of_failure_can_use() {
    let case = "dod5-password-data";
    let stack = Stack::start(
        "history-retry-kinds",
        support::stack::Make {
            fixture: Some(case),
            part_size: 10_000,
            ..support::stack::Make::default()
        },
    )
    .await;
    support::ui::set_password(&stack);
    let visit = Visit::of(&stack).await;
    let needs = stack
        .add_nzb("Locked.Needs", stack.nzb.as_bytes(), "")
        .await;
    stack.failed(&needs).await;
    let wrong = stack
        .add_nzb("Locked.Wrong", stack.nzb.as_bytes(), "&password=not-it")
        .await;
    stack.failed(&wrong).await;
    let missing = stack
        .add_nzb("Gone.Articles", &nzb("gonearts", None), "")
        .await;
    stack.failed(&missing).await;

    let html = page(&stack, &visit, "").await;
    assert!(
        !html.contains("not-it"),
        "keep tried passwords out of History"
    );
    for (id, name, headline, tried) in [
        (&needs, "Locked.Needs", "Needs a password", ""),
        (&wrong, "Locked.Wrong", "Wrong password", "not-it"),
    ] {
        let path = format!("/history/{id}/password");
        let response = stack.serve.send(&visit.htmx(&stack, &path)).await;
        assert_eq!(response.status, 200);
        assert_eq!(response.header("cache-control"), Some("no-store"));
        assert_eq!(response.text(), format!(r#"{{"password":"{tried}"}}"#));
        let row = row_of(&html, id);
        assert_eq!(field(&row, "headline"), headline, "{row}");
        assert!(
            row.contains(&format!(
                "data-retry-password aria-label=\"Retry {name} with a password\"><span>Retry<span class=\"wide\"> with password</span>…</span></button>"
            )),
            "the row's own button asks for the password: {row}"
        );
        assert!(
            !row.contains(">Retry</button>"),
            "a Retry with no password fails the same way: {row}"
        );
    }
    let archive = visit.htmx(&stack, &format!("/history/{wrong}/archive"));
    let archived = stack.serve.send(&archive).await;
    assert!((200..300).contains(&archived.status));
    let archived_html = page(&stack, &visit, "archived=1").await;
    assert!(row_of(&archived_html, &wrong).contains("data-retry-password"));
    assert!(!archived_html.contains("not-it"));
    let archived_dialog = stack
        .serve
        .send(&visit.htmx(&stack, &format!("/history/{wrong}/password")))
        .await;
    assert_eq!(
        archived_dialog.status, 200,
        "Archive offers the same Retry dialog"
    );
    let unavailable = stack
        .serve
        .send(&visit.htmx(&stack, &format!("/history/{missing}/password")))
        .await;
    assert_eq!(unavailable.status, 404);
    let row = row_of(&html, &missing);
    assert_eq!(field(&row, "headline"), "Missing articles");
    assert!(
        row.contains(&format!("data-post=\"/history/{missing}/retry\""))
            && row.contains(">Retry</button>")
            && !row.contains("password"),
        "a password changes nothing for missing articles: {row}"
    );
    assert!(
        !menu_of(&html).contains("password"),
        "the menu never asks for a password: {}",
        menu_of(&html)
    );

    // The password the row's dialog sends goes with the retry, and opens the archive.
    let answer = stack
        .serve
        .send(
            &visit
                .htmx(&stack, &format!("/history/{needs}/retry"))
                .form(&[("password", &support::fixture_password(case))]),
        )
        .await;
    assert_eq!(answer.status, 200, "{}", answer.text());
    let new = answer
        .text()
        .split("hx-get=\"/history/")
        .nth(1)
        .unwrap()
        .split('/')
        .next()
        .unwrap()
        .to_owned();
    assert_ne!(new, needs, "the line names the new job: {}", answer.text());
    stack.completed(&new).await;
}

#[tokio::test]
async fn a_job_with_a_published_folder_offers_delete_with_files_whatever_its_outcome() {
    let stack = stack(
        "history-folder-menu",
        false,
        "scripts_dir = \"scripts\"\n\n[[category]]\nname = \"tv\"\ndir = \"tv\"\n\
         script = \"fail.sh\"\n\n[[category]]\nname = \"movies\"\ndir = \"movies\"\n",
    )
    .await;
    let scripts = stack.serve.config.parent().unwrap().join("scripts");
    std::fs::create_dir_all(&scripts).unwrap();
    support::write_executable(
        &scripts.join("fail.sh"),
        "#!/bin/sh\necho 'the notifier is down'\nexit 1\n",
        0o755,
    );
    let visit = Visit::of(&stack).await;
    let scripted = script_failed_in(&stack, "Script.Fails.One", "tv").await;
    let kept = script_failed_in(&stack, "Script.Fails.Two", "tv").await;
    let done = completed_in(&stack, "Whole.Movie", "movies").await;
    let missing = failed_in(&stack, "Never.Arrived", "neverarr", "movies").await;
    let fetch = failed_fetch(&stack).await;

    let html = page(&stack, &visit, "").await;
    let menu = menu_of(&html);
    assert_eq!(kind_of(&html, &scripted), "folder");
    assert_eq!(kind_of(&html, &done), "folder");
    assert_eq!(kind_of(&html, &missing), "partial");
    assert_eq!(kind_of(&html, &fetch), "nothing");
    let remove = |question: &str| {
        (
            "Remove from history".to_owned(),
            "delete".to_owned(),
            question.to_owned(),
        )
    };
    let archive = ("Archive".to_owned(), "archive".to_owned(), String::new());
    assert_eq!(
        items_for(&menu, "folder"),
        [
            archive.clone(),
            remove("Remove {name} from history? Its files stay."),
            (
                "Delete with files".to_owned(),
                "delete/files".to_owned(),
                "Delete {name} and its folder {path}?".to_owned()
            ),
        ]
    );
    assert_eq!(
        items_for(&menu, "partial"),
        [
            archive.clone(),
            remove("Remove {name} from history? Its partial download is deleted.")
        ]
    );
    assert_eq!(
        items_for(&menu, "nothing"),
        [archive, remove("Remove {name} from history?")]
    );
    let folder = stack.folder("Script.Fails.One");
    assert!(
        row_of(&html, &scripted).contains(&format!("data-path=\"{}\"", folder.display())),
        "the question names the folder: {}",
        row_of(&html, &scripted)
    );

    let answer = stack
        .serve
        .send(&visit.htmx(&stack, &format!("/history/{scripted}/delete/files")))
        .await;
    assert_eq!((answer.status, answer.text().as_str()), (200, ""));
    assert_eq!(where_is(&stack, &scripted).await, None);
    assert!(
        !folder.exists(),
        "Delete with files took the published folder"
    );
    let answer = stack
        .serve
        .send(&visit.htmx(&stack, &format!("/history/{kept}/delete")))
        .await;
    assert_eq!((answer.status, answer.text().as_str()), (200, ""));
    assert_eq!(where_is(&stack, &kept).await, None);
    assert!(
        stack.folder("Script.Fails.Two").join("a.bin").is_file(),
        "Remove from history keeps the files, as it says"
    );
}

/// A job in category `cat`, whose script fails it.
async fn script_failed_in(stack: &Stack, name: &str, cat: &str) -> String {
    let query = format!("mode=addfile&cat={cat}&nzbname={}", urlencode(name));
    let id = added(
        &upload(
            &stack.serve,
            &query,
            &stack.key(),
            &[("name", &format!("{name}.nzb"), stack.nzb.as_bytes())],
        )
        .await,
    );
    stack.failed(&id).await;
    id
}

/// A link that answers 404, added and failed: a job that never had an NZB.
async fn failed_fetch(stack: &Stack) -> String {
    let link = format!(
        "http://{}/no/such/Dead.Link.S01E01.nzb?apikey=s3cret",
        stack.serve.addr
    );
    let answer = stack
        .call(&format!("mode=addurl&name={}&cat=tv", urlencode(&link)))
        .await;
    let id = answer.get("nzo_ids").arr()[0].str().to_owned();
    stack.failed(&id).await;
    id
}

#[tokio::test]
async fn the_archive_has_no_bulk_line_its_menu_deletes_and_its_title_names_it() {
    let stack = history_stack("history-archive-tab").await;
    let visit = Visit::of(&stack).await;
    let done = completed_in(&stack, "Archived.Whole", "tv").await;
    let broken = failed_in(&stack, "Archived.Broken", "archbroken", "tv").await;
    completed_in(&stack, "Listed.Whole", "tv").await;
    failed_in(&stack, "Listed.Broken", "listbroken", "tv").await;
    for id in [&done, &broken] {
        let answer = stack
            .serve
            .send(&visit.htmx(&stack, &format!("/history/{id}/archive")))
            .await;
        assert_eq!(answer.status, 200);
    }

    let listed = page(&stack, &visit, "").await;
    assert!(listed.contains("Delete all failed (1)…"), "{listed}");
    assert!(listed.contains("<title>History - fusenet</title>"));
    assert!(listed.contains(">Archive (2)</a>"), "{listed}");

    let archive = page(&stack, &visit, "archived=1").await;
    assert!(
        !archive.contains("data-bulk") && !archive.contains("Delete all failed"),
        "the bulk buttons act on History, which this tab does not show: {archive}"
    );
    assert!(
        archive.contains("<title>Archive - History - fusenet</title>"),
        "{}",
        &archive[..400]
    );
    let menu = menu_of(&archive);
    assert!(
        !menu.contains("Remove from history"),
        "a job in the archive is not in history's list: {menu}"
    );
    assert_eq!(
        items_for(&menu, "folder")
            .iter()
            .map(|(words, act, _)| format!("{words}:{act}"))
            .collect::<Vec<_>>(),
        [
            "Move back to history:unarchive",
            "Delete:delete",
            "Delete with files:delete/files"
        ]
    );
    assert_eq!(
        items_for(&menu, "partial")[1].2,
        "Delete {name}? Its partial download is deleted."
    );
}

#[tokio::test]
async fn a_row_that_is_gone_answers_with_a_notice_and_takes_the_row_away() {
    let stack = history_stack("history-gone").await;
    let visit = Visit::of(&stack).await;
    for action in ["delete", "delete/files", "archive", "retry"] {
        let answer = stack
            .serve
            .send(&visit.htmx(&stack, &format!("/history/SABnzbd_nzo_zzzzzzzz/{action}")))
            .await;
        assert_eq!(
            (answer.status, answer.text().as_str()),
            (200, ""),
            "{action}: an empty answer takes the row away"
        );
        assert_eq!(
            answer.header("hx-trigger"),
            Some(r#"{"notice":{"kind":"ok","text":"That job is no longer in history."}}"#),
            "{action}"
        );
    }
}

#[tokio::test]
async fn the_category_filter_always_offers_default_and_the_totals_show_only_on_the_whole_list() {
    let stack = history_stack("history-default-filter").await;
    let visit = Visit::of(&stack).await;
    let plain = completed_in(&stack, "No.Category", "*").await;
    completed_in(&stack, "In.Tv", "tv").await;
    let html = page(&stack, &visit, "").await;
    let options = html
        .split("id=\"history-category\"")
        .nth(1)
        .unwrap()
        .split("</select>")
        .next()
        .unwrap();
    assert!(
        options.contains(
            "<option value=\"\">All categories</option><option value=\"*\">Default</option>"
        ),
        "Default comes after All categories, as on the Queue: {options}"
    );
    assert_eq!(ids(&page(&stack, &visit, "category=*").await), [plain]);
    assert!(
        html.contains("<label for=\"history-search\">Find</label>"),
        "{html}"
    );
    assert!(html.contains("<dt>Today</dt>"), "{html}");
    for narrowed in ["search=No", "category=tv", "failed=1", "archived=1"] {
        let html = page(&stack, &visit, narrowed).await;
        assert!(
            !html.contains("Today"),
            "{narrowed}: the totals are of all history, not of this list: {html}"
        );
    }
}

#[tokio::test]
async fn each_rows_details_is_named_for_a_screen_reader() {
    let stack = history_stack("history-details-names").await;
    let visit = Visit::of(&stack).await;
    let id = completed_in(&stack, "Named.Details.S01E01", "tv").await;
    let html = page(&stack, &visit, "").await;
    let row = html
        .split("<li class=\"entry")
        .find(|row| row.contains(&id))
        .unwrap();
    assert!(
        row.contains(">Details<span class=\"sr-only\"> of Named.Details.S01E01</span></summary>"),
        "{row}"
    );
}

/// The count on the rail's System entry, on the page at `path`: 0 when it shows none.
async fn badge(stack: &Stack, visit: &Visit, path: &str) -> u32 {
    let html = stack.serve.send(&visit.get(path)).await.text();
    html.split("class=\"nav-badge\"").nth(1).map_or(0, |rest| {
        rest.split_once('>')
            .unwrap()
            .1
            .split('<')
            .next()
            .unwrap()
            .parse()
            .unwrap()
    })
}

#[tokio::test]
async fn a_failure_stays_on_home_until_dismissed_without_removing_its_history() {
    let stack = history_stack("history-attention").await;
    let visit = Visit::of(&stack).await;
    let id = failed_in(
        &stack,
        "Night.Harbor.S02E03.1080p.WEB-GROUP",
        "missing1",
        "tv",
    )
    .await;
    for path in [
        "/history?search=other",
        "/history",
        "/history?archived=1",
        "/queue",
    ] {
        assert_eq!(badge(&stack, &visit, path).await, 1, "{path}");
    }
    let dismiss = format!("/history/{id}/dismiss");
    for path in ["/", "/system/status"] {
        let html = stack.serve.send(&visit.get(path)).await.text();
        assert!(
            html.contains("Night.Harbor.S02E03") && html.contains(&dismiss),
            "{path}"
        );
        assert!(html.contains(&format!("/history/{id}/retry")));
        assert!(
            html.contains("Search similar")
                && html.contains("q=Night+Harbor")
                && html.contains("season=2")
                && html.contains("ep=3")
        );
        assert!(!html.contains("q=Night.Harbor.S02E03.1080p"));
    }
    let history = page(&stack, &visit, "failed=1").await;
    assert!(history.contains("Search similar"));
    let db = rusqlite::Connection::open(stack.serve.data_dir().join("fusenet.db")).unwrap();
    let finished: i64 = db
        .query_row("SELECT finished FROM job WHERE nzo_id = ?1", [&id], |r| {
            r.get(0)
        })
        .unwrap();
    let post = |stamp: i64, csrf: &str| {
        Req::post(&dismiss)
            .cookie(&visit.session)
            .header("Origin", &format!("http://{}", stack.serve.addr))
            .form(&[
                ("csrf", csrf),
                ("finished", &stamp.to_string()),
                ("from", "home"),
            ])
    };
    assert_eq!(stack.serve.send(&post(finished, "wrong")).await.status, 403);
    let _ = stack.serve.send(&post(finished - 1, &visit.token)).await;
    assert_eq!(badge(&stack, &visit, "/").await, 1);
    let second = failed_in(
        &stack,
        "The.Glass.Orchard.2023.1080p.BluRay",
        "missing2",
        "movies",
    )
    .await;
    assert_eq!(badge(&stack, &visit, "/").await, 2);
    let result = stack.serve.send(&post(finished, &visit.token)).await;
    assert_eq!(result.status, 303);
    assert_eq!(badge(&stack, &visit, "/").await, 1);
    let home = stack.serve.send(&visit.get("/")).await.text();
    assert!(!home.contains(&dismiss));
    assert!(
        home.contains(&format!("/history/{second}/dismiss"))
            && home.contains("q=The+Glass+Orchard+2023")
    );
    assert!(page(&stack, &visit, "failed=1").await.contains(&id));
}

#[tokio::test]
async fn a_failed_row_says_why_in_one_sentence_and_shows_the_engines_words_once() {
    let stack = stack(
        "history-reasons",
        false,
        "scripts_dir = \"scripts\"\n\n[[category]]\nname = \"tv\"\ndir = \"tv\"\n\
         script = \"fail.sh\"\n\n[[category]]\nname = \"movies\"\ndir = \"movies\"\n",
    )
    .await;
    let scripts = stack.serve.config.parent().unwrap().join("scripts");
    std::fs::create_dir_all(&scripts).unwrap();
    support::write_executable(
        &scripts.join("fail.sh"),
        "#!/bin/sh\necho 'HTTP 401: the token was refused'\nexit 2\n",
        0o755,
    );
    let visit = Visit::of(&stack).await;
    let missing = failed_in(&stack, "Ironwood.S01E04", "ironwood", "movies").await;
    let scripted = script_failed_in(&stack, "Lantern.Bay.S02E06", "tv").await;
    let html = page(&stack, &visit, "").await;

    let panel = |id: &str| {
        html.split("<li class=\"entry")
            .find(|row| row.contains(&format!("id=\"job-{id}\"")))
            .unwrap()
            .split("</li>")
            .next()
            .unwrap()
            .to_owned()
    };
    let row = panel(&missing);
    let raw = api_slots(&stack, &format!("nzo_ids={missing}")).await[0]
        .get("fail_message")
        .str()
        .to_owned();
    assert!(raw.contains("no PAR2 data covers the loss"), "{raw}");
    assert_eq!(
        field(&row, "reason"),
        "Articles are missing and the repair data cannot cover them."
    );
    assert_eq!(
        row.matches(&raw).count(),
        1,
        "the engine's words show once, under the sentence: {row}"
    );
    assert!(
        row.contains("class=\"entry-message\" data-f=\"message\""),
        "{row}"
    );
    assert_eq!(
        row.matches("<dt>Source</dt>").count() + row.matches("<b>Source</b>").count(),
        1,
        "one Source: {row}"
    );

    let row = panel(&scripted);
    assert_eq!(field(&row, "reason"), "The script ended with exit code 2.");
    assert_eq!(
        row.matches("Exit(2): HTTP 401: the token was refused")
            .count(),
        1,
        "the script's line shows once, in its own row: {row}"
    );
}

#[tokio::test]
async fn a_link_that_never_brought_an_nzb_is_named_by_its_file_or_id_and_where_from() {
    let stack = history_stack("history-link-names").await;
    let visit = Visit::of(&stack).await;
    let host = stack.serve.addr.to_string();
    let mut ids = Vec::new();
    for link in [
        format!("http://{host}/no/such/Dead.Link.S01E01.nzb?apikey=s3cret"),
        format!("http://{host}/api?t=get&id=tvdb81189s1e7&apikey=s3cret"),
    ] {
        let answer = stack
            .call(&format!("mode=addurl&name={}&cat=tv", urlencode(&link)))
            .await;
        let id = answer.get("nzo_ids").arr()[0].str().to_owned();
        stack.failed(&id).await;
        ids.push(id);
    }
    let html = page(&stack, &visit, "").await;
    assert!(!html.contains("apikey="), "{html}");
    assert!(!html.contains("s3cret"));
    assert!(
        !html.contains("Search similar"),
        "a failed URL has no safe search terms"
    );
    assert!(html.contains("href=\"/search\">Search</a>"));
    for (id, name) in ids.iter().zip([
        format!("Dead.Link.S01E01 from {host}"),
        format!("tvdb81189s1e7 from {host}"),
    ]) {
        let row = row_of(&html, id);
        assert_eq!(field(&row, "name"), name, "{row}");
        assert!(row.contains(&format!("title=\"{name}\"")), "{row}");
    }
    assert!(
        row_of(&html, &ids[0]).contains("Dead.<wbr>Link.<wbr>S01E01"),
        "a name may break after its dots: {}",
        row_of(&html, &ids[0])
    );
}

#[tokio::test]
async fn find_takes_words_in_any_order_and_the_apis_search_stays_one_text() {
    let stack = history_stack("history-find-words").await;
    let visit = Visit::of(&stack).await;
    let mill = completed_in(&stack, "Midnight.at.the.Paper.Mill.S01E04", "tv").await;
    completed_in(&stack, "Paper.Lanterns.2022", "tv").await;
    for query in [
        "search=paper+mill",
        "search=mill++PAPER+",
        "search=paper.mill",
    ] {
        let html = page(&stack, &visit, query).await;
        assert_eq!(ids(&html), std::slice::from_ref(&mill), "{query}");
        assert!(html.contains(">1 job</span>"), "{query}");
    }
    assert_eq!(api_ids(&stack, "search=paper%20mill").await, [""; 0]);
    assert_eq!(api_ids(&stack, "search=paper.mill").await, [mill]);
}

#[tokio::test]
async fn the_bulk_acts_count_and_take_what_the_filters_show_and_nothing_else() {
    let stack = history_stack("history-bulk-filter").await;
    let visit = Visit::of(&stack).await;
    let marsh = completed_in(&stack, "Salt.Marsh.S01E01", "tv").await;
    let film = completed_in(&stack, "Salt.Marsh.The.Film", "movies").await;
    let other = completed_in(&stack, "Quarry.S01E01", "tv").await;
    let broken = failed_in(&stack, "Salt.Marsh.S01E02", "marsh2", "tv").await;
    let broken_other = failed_in(&stack, "Quarry.S01E02", "quarry2", "tv").await;

    assert_eq!(
        acts(&page(&stack, &visit, "").await),
        [
            "Retry all failed (2)…",
            "Delete all failed (2)…",
            "Remove completed (3)…"
        ]
    );
    assert_eq!(
        acts(&page(&stack, &visit, "failed=1").await),
        ["Retry all failed (2)…", "Delete all failed (2)…"],
        "a button that would take nothing is not there"
    );
    assert_eq!(
        acts(&page(&stack, &visit, "search=quarry+marsh").await),
        [""; 0]
    );
    let shown = page(&stack, &visit, "search=marsh+salt&category=tv").await;
    assert_eq!(
        acts(&shown),
        [
            "Retry all failed (1)…",
            "Delete all failed (1)…",
            "Remove completed (1)…"
        ]
    );
    for kind in ["completed", "failed"] {
        let answer = stack
            .serve
            .send(&visit.htmx(&stack, &act_of(&shown, kind)))
            .await;
        assert_eq!(answer.status, 200, "{kind}: {}", answer.text());
    }
    for (id, left) in [
        (&marsh, false),
        (&broken, false),
        (&film, true),
        (&other, true),
        (&broken_other, true),
    ] {
        assert_eq!(where_is(&stack, id).await.is_some(), left, "{id}");
    }
}

#[tokio::test]
async fn a_bulk_act_takes_the_jobs_the_reader_saw_counted_and_is_refused_when_one_of_them_changed()
{
    let stack = history_stack("history-bulk-changed").await;
    let visit = Visit::of(&stack).await;
    let first = failed_in(&stack, "Broken.One", "changed1", "tv").await;
    let second = failed_in(&stack, "Broken.Two", "changed2", "tv").await;
    let seen = page(&stack, &visit, "").await;
    assert!(seen.contains("Delete all 2 failed jobs and what they left"));

    stack
        .call(&format!("mode=history&name=delete&value={first}&archive=1"))
        .await;
    let post = async |path: &str| stack.serve.send(&visit.htmx(&stack, path)).await;
    for (kind, said) in [
        ("failed", "Nothing was deleted: history has changed."),
        ("retry", "Nothing was retried: history has changed."),
    ] {
        let answer = post(&act_of(&seen, kind)).await;
        assert_eq!((answer.status, answer.text().as_str()), (409, said));
    }
    for path in [
        "/history/bulk/failed",
        "/history/bulk/failed?counted=1.2.3",
        "/history/bulk/failed?counted=all",
    ] {
        assert_eq!(post(path).await.status, 409, "{path}");
    }
    let archived = act_of(&page(&stack, &visit, "").await, "failed") + "&archived=1";
    assert_eq!(
        post(&archived).await.status,
        409,
        "the archive has no bulk act"
    );
    assert!(where_is(&stack, &second).await.is_some());
}

#[tokio::test]
async fn retry_all_failed_leaves_out_what_needs_a_password_and_says_how_many_run() {
    let stack = Stack::start(
        "history-retry-all",
        support::stack::Make {
            fixture: Some("dod5-password-data"),
            part_size: 10_000,
            ..support::stack::Make::default()
        },
    )
    .await;
    support::ui::set_password(&stack);
    let visit = Visit::of(&stack).await;
    let locked = stack.add_nzb("Locked.One", stack.nzb.as_bytes(), "").await;
    stack.failed(&locked).await;
    let html = page(&stack, &visit, "").await;
    assert_eq!(
        acts(&html),
        ["Delete all failed (1)…"],
        "a retry with no password would fail the same way"
    );
    let mut broken = Vec::new();
    for n in 1..=3 {
        broken.push(failed_in(&stack, &format!("Broken.{n}"), &format!("all{n}"), "tv").await);
    }
    let html = page(&stack, &visit, "").await;
    assert!(
        html.contains("data-confirm=\"Retry 3 failed jobs? 1 more needs a password.\""),
        "{html}"
    );
    stack.call("mode=pause").await;
    let answer = stack
        .serve
        .send(&visit.htmx(&stack, &act_of(&html, "retry")))
        .await;
    assert_eq!(answer.status, 200, "{}", answer.text());
    let said = answer.header("hx-trigger").unwrap_or_default();
    assert!(said.contains("Retrying 3 jobs."), "{said}");
    for id in &broken {
        assert_eq!(where_is(&stack, id).await, None, "{id} is a new job now");
    }
    assert!(where_is(&stack, &locked).await.is_some());
    let queue = stack.call("mode=queue").await;
    let names: Vec<&str> = queue
        .get("queue")
        .get("slots")
        .arr()
        .iter()
        .map(|slot| slot.get("filename").str())
        .collect();
    assert_eq!(names, ["Broken.3", "Broken.2", "Broken.1"]);
}

#[tokio::test]
async fn the_line_of_a_retry_asks_how_the_job_ended_and_is_told_once_it_has() {
    let stack = history_stack("history-ended").await;
    let visit = Visit::of(&stack).await;
    let done = completed_in(&stack, "Ended.Whole", "tv").await;
    let broken = failed_in(&stack, "Ended.Broken", "endedbroken", "tv").await;
    stack.call("mode=pause").await;
    let waiting = stack.add_nzb("Ended.Not", &nzb("endednot", None), "").await;
    let ask = async |id: &str| {
        stack
            .serve
            .send(&visit.htmx_get(&format!("/history/{id}/ended")))
            .await
    };
    let runs = ask(&waiting).await;
    assert_eq!(runs.status, 204, "nothing to swap yet: {}", runs.text());
    for (id, said) in [
        (&done, "\"kind\":\"ok\",\"text\":\"Ended.Whole completed.\""),
        (
            &broken,
            "\"kind\":\"error\",\"text\":\"Ended.Broken failed. Articles are missing and the repair data cannot cover them.\"",
        ),
    ] {
        let answer = ask(id).await;
        assert_eq!((answer.status, answer.text().as_str()), (200, ""));
        let notice = answer.header("hx-trigger").unwrap_or_default();
        assert!(notice.contains(said), "{notice}");
    }
    let gone = ask("SABnzbd_nzo_abcd1234").await;
    assert_eq!((gone.status, gone.header("hx-trigger")), (200, None));
    let stranger = stack
        .serve
        .send(&Req::get(&format!("/history/{done}/ended")))
        .await;
    assert_eq!(stranger.status, 303, "{}", stranger.text());
}

#[tokio::test]
async fn checking_availability_in_history_is_explicit_and_leaves_the_job_alone() {
    let stack = history_stack("history-availability").await;
    let done = completed_in(&stack, "Done.One", "tv").await;
    let broken = failed_in(&stack, "Broken.One", "broken", "tv").await;
    let visit = Visit::of(&stack).await;
    let before = stack.news.stats();
    let html = page(&stack, &visit, "").await;
    let listed = rows(&html);
    let offers = |id: &str| {
        listed
            .iter()
            .find(|row| row.id == id)
            .unwrap()
            .html
            .contains("data-check-availability")
    };
    assert!(offers(&broken));
    assert!(!offers(&done));
    let path = format!("/history/{broken}/availability");
    let no_token = Req::post(&path)
        .cookie(&visit.session)
        .header("Origin", &format!("http://{}", stack.serve.addr));
    assert_eq!(stack.serve.send(&no_token).await.status, 403);
    let complete = visit.htmx(&stack, &format!("/history/{done}/availability"));
    assert_eq!(stack.serve.send(&complete).await.status, 404);
    assert_eq!(stack.news.stats().stats, before.stats);
    let reply = stack.serve.send(&visit.htmx(&stack, &path)).await;
    assert_eq!(reply.status, 200);
    assert_eq!(reply.header("cache-control"), Some("no-store"));
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&reply.text()).unwrap(),
        serde_json::json!({"sampled":2,"available":0,"missing":2,"unknown":0})
    );
    let after = stack.news.stats();
    assert_eq!(after.bodies_read, before.bodies_read);
    for id in ["broken.1@x.test", "broken.2@x.test"] {
        assert_eq!(
            after.stats[id],
            before.stats.get(id).copied().unwrap_or(0) + 1
        );
    }
    assert_eq!(ids(&page(&stack, &visit, "").await), ids(&html));
}

#[tokio::test]
async fn a_second_availability_check_does_not_open_another_connection() {
    use fusenet_testserver::Faults;
    let stack = history_stack("sample-busy").await;
    let id = failed_in(&stack, "Busy.One", "busy", "tv").await;
    let visit = Visit::of(&stack).await;
    let article = "busy.1@x.test";
    let asks = || stack.news.stats().stats.get(article).copied().unwrap_or(0);
    let before = asks();
    stack.news.set_faults(Faults {
        hold: [article.into()].into(),
        ..Faults::default()
    });
    let request = visit.htmx(&stack, &format!("/history/{id}/availability"));
    let (first, second) = tokio::join!(stack.serve.send(&request), async {
        support::eventually("the check reaches the server", || asks() > before).await;
        let result = stack.serve.send(&request).await;
        stack.news.set_faults(Faults::default());
        result
    });
    assert_eq!(second.status, 429);
    assert_eq!(first.status, 200);
    assert_eq!(asks(), before + 1);
}

#[tokio::test]
async fn a_download_interrupts_a_pending_sample_and_blocks_a_new_one() {
    use fusenet_testserver::Faults;
    let stack = history_stack("sample-yields").await;
    let id = failed_in(&stack, "Broken.One", "yield", "tv").await;
    let visit = Visit::of(&stack).await;
    let request = visit.htmx(&stack, &format!("/history/{id}/availability"));
    let sample = "yield.1@x.test";
    let before = stack.news.stats();
    let asks = || stack.news.stats().stats.get(sample).copied().unwrap_or(0);
    let initial = asks();
    // Hold the first STAT and the last BODY independently. Neither operation
    // can finish of its own accord before the other starts.
    stack.news.set_faults(Faults {
        hold: [sample.into(), support::last_article(&stack.source, 0)].into(),
        ..Faults::default()
    });
    let (interrupted, running) = tokio::join!(stack.serve.send(&request), async {
        support::eventually("a pending STAT", || asks() > initial).await;
        let running = stack.add("Foreground.Job").await;
        support::eventually("the download starts", || {
            stack.news.stats().bodies_read > before.bodies_read
        })
        .await;
        running
    });
    let blocked = stack.serve.send(&request).await;
    stack.news.set_faults(Faults::default());
    stack.completed(&running).await;
    assert_eq!(interrupted.status, 409);
    assert_eq!(blocked.status, 409);
    assert_eq!(asks(), initial + 1);
}

#[tokio::test]
async fn attention_retries_only_the_reviewed_unresolved_failures_of_one_kind() {
    let stack = history_stack("attention-retry").await;
    let visit = Visit::of(&stack).await;
    let mut ids = Vec::new();
    for n in 1..=6 {
        ids.push(
            failed_in(
                &stack,
                &format!("Network.{n}"),
                &format!("network{n}"),
                "tv",
            )
            .await,
        );
    }
    stack.call("mode=pause").await;
    let db = rusqlite::Connection::open(stack.serve.data_dir().join("fusenet.db")).unwrap();
    db.busy_timeout(Duration::from_secs(5)).unwrap();
    db.execute("UPDATE job SET fail_kind='server_failure',finished=100", [])
        .unwrap();
    db.execute(
        "UPDATE job SET fail_kind='wrong_password' WHERE nzo_id=?1",
        [&ids[5]],
    )
    .unwrap();
    let html = stack.serve.send(&visit.get("/system/status")).await.text();
    let path = "/history/bulk/retry-shown";
    let form = html
        .split_once(&format!("action=\"{path}\""))
        .expect("retry this group")
        .1
        .split_once("</form>")
        .unwrap()
        .0;
    assert!(form.contains("Retry 5"), "{form}");
    let shown: Vec<_> = form
        .split("name=\"occurrence\" value=\"")
        .skip(1)
        .map(|s| s.split('"').next().unwrap())
        .collect();
    assert_eq!(shown.len(), 5);
    let send = |rows: &[&str]| {
        let mut fields = vec![
            ("csrf", visit.token.as_str()),
            ("from", "system"),
            ("cause", "server_failure"),
        ];
        fields.extend(rows.iter().map(|row| ("occurrence", *row)));
        Req::post(path)
            .cookie(&visit.session)
            .header("Origin", &format!("http://{}", stack.serve.addr))
            .form(&fields)
    };
    assert_eq!(
        stack.serve.send(&send(&[shown[0], shown[0]])).await.status,
        400
    );
    assert_eq!(stack.serve.send(&send(&[])).await.status, 400);
    db.execute(
        "UPDATE job SET dismissed_failure=finished WHERE nzo_id=?1",
        [&ids[0]],
    )
    .unwrap();
    db.execute("UPDATE job SET finished=101 WHERE nzo_id=?1", [&ids[1]])
        .unwrap();
    db.execute(
        "UPDATE job SET fail_kind='disk_full' WHERE nzo_id=?1",
        [&ids[2]],
    )
    .unwrap();
    db.execute("UPDATE job SET archived=1 WHERE nzo_id=?1", [&ids[3]])
        .unwrap();
    let mut changed = shown.clone();
    let password = format!("{}:100", ids[5]);
    changed.push(&password);
    let response = stack.serve.send(&send(&changed)).await;
    assert_eq!(response.status, 303, "{}", response.text());
    let location = "/system/status?retried=1&skipped=5#health";
    assert_eq!(response.header("location"), Some(location));
    let status = stack
        .serve
        .send(&visit.get(location.trim_end_matches("#health")))
        .await
        .text();
    assert!(status.contains("Retrying · 1") && status.contains("Skipped · 5"));
    let stale = stack.serve.send(&send(&changed)).await;
    assert_eq!(stale.status, 303);
    assert_eq!(
        stale.header("location"),
        Some("/system/status?retried=0&skipped=6#health")
    );
    let queue = stack.call("mode=queue").await;
    let names: Vec<_> = queue
        .get("queue")
        .get("slots")
        .arr()
        .iter()
        .map(|slot| slot.get("filename").str())
        .collect();
    assert_eq!(names, ["Network.5"]);
    assert_eq!(
        db.query_row("SELECT count(*) FROM job WHERE outcome='failed'", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        5
    );
}

#[tokio::test]
async fn retrying_matching_fetch_failures_requests_the_same_link_only_once() {
    let stack = history_stack("attention-fetch").await;
    let visit = Visit::of(&stack).await;
    let ids = [failed_fetch(&stack).await, failed_fetch(&stack).await];
    let html = stack.serve.send(&visit.get("/system/status")).await.text();
    let path = "/history/bulk/retry-shown";
    let form = html
        .split_once(&format!("action=\"{path}\""))
        .unwrap()
        .1
        .split_once("</form>")
        .unwrap()
        .0;
    assert!(
        form.contains("Retry 2") && html.contains(">Indexers<"),
        "{form}"
    );
    assert!(!html.contains("s3cret"));
    let mut fields = vec![
        ("csrf", visit.token.as_str()),
        ("from", "system"),
        ("cause", "fetch_failed"),
    ];
    for row in form.split("name=\"occurrence\" value=\"").skip(1) {
        fields.push(("occurrence", row.split('"').next().unwrap()));
    }
    assert_eq!(fields.len(), 5);
    let req = Req::post(path)
        .cookie(&visit.session)
        .header("Origin", &format!("http://{}", stack.serve.addr))
        .form(&fields);
    let answer = stack.serve.send(&req).await;
    assert_eq!(answer.status, 303);
    let db = rusqlite::Connection::open(stack.serve.data_dir().join("fusenet.db")).unwrap();
    let kept: i64 = db
        .query_row(
            "SELECT count(*) FROM job WHERE nzo_id IN (?1, ?2)",
            rusqlite::params![&ids[0], &ids[1]],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(kept, 1);
    assert_eq!(
        answer.header("location"),
        Some("/system/status?retried=1&skipped=1#health")
    );
}

#[tokio::test]
async fn a_failure_cause_limits_the_page_archive_links_and_every_bulk_action() {
    let stack = history_stack("history-cause").await;
    let visit = Visit::of(&stack).await;
    let disk = failed_in(&stack, "Bay.One", "bay1", "tv").await;
    let other = failed_in(&stack, "Bay.Two", "bay2", "tv").await;
    completed_in(&stack, "Bay.Three", "tv").await;
    let db = rusqlite::Connection::open(stack.serve.data_dir().join("fusenet.db")).unwrap();
    db.execute(
        "UPDATE job SET fail_kind='disk_full' WHERE nzo_id=?1",
        [&disk],
    )
    .unwrap();
    let link = "/history?failed=1&amp;cause=disk_full";
    for path in ["/", "/system/status", "/history"] {
        let html = stack.serve.send(&visit.get(path)).await.text();
        assert!(html.contains(link), "{path}");
    }
    let narrowed = page(
        &stack,
        &visit,
        "search=Bay&category=tv&failed=1&cause=disk_full",
    )
    .await;
    assert_eq!(ids(&narrowed), std::slice::from_ref(&disk));
    assert!(support::markup::unescape(&narrowed).contains("cause=disk_full&archived=1"));
    assert!(narrowed.contains("value=\"disk_full\" selected"));
    assert_eq!(acts(&narrowed).len(), 2);
    for kind in ["failed", "retry"] {
        assert!(act_of(&narrowed, kind).contains("cause=disk_full"));
    }
    let invalid = page(&stack, &visit, "cause=unknown").await;
    assert!(ids(&invalid).is_empty() && acts(&invalid).is_empty());
    let action = act_of(&narrowed, "failed");
    let invalid = action.replace("disk_full", "unknown");
    let response = stack.serve.send(&visit.htmx(&stack, &invalid)).await;
    assert_ne!(response.status, 200);
    assert!(where_is(&stack, &disk).await.is_some());
    let response = stack.serve.send(&visit.htmx(&stack, &action)).await;
    assert_eq!(response.status, 200);
    assert_eq!(ids(&page(&stack, &visit, "failed=1").await), [other]);
}

#[tokio::test]
async fn only_the_dismissed_occurrence_can_return_to_attention_from_history() {
    let stack = history_stack("history-restore-alert").await;
    let visit = Visit::of(&stack).await;
    let id = failed_in(&stack, "Drift.One", "drift1", "tv").await;
    let db = rusqlite::Connection::open(stack.serve.data_dir().join("fusenet.db")).unwrap();
    let finished: i64 = db
        .query_row("SELECT finished FROM job WHERE nzo_id=?1", [&id], |row| {
            row.get(0)
        })
        .unwrap();
    let post = |action: &str, stamp: i64, csrf: &str| {
        Req::post(&format!("/history/{id}/{action}"))
            .cookie(&visit.session)
            .header("Origin", &format!("http://{}", stack.serve.addr))
            .form(&[
                ("csrf", csrf),
                ("finished", &stamp.to_string()),
                ("from", "history"),
            ])
    };
    let path = format!("/history/{id}/restore-attention");
    assert!(!page(&stack, &visit, "").await.contains(&path));
    let dismiss = stack
        .serve
        .send(&post("dismiss", finished, &visit.token))
        .await;
    assert_eq!(dismiss.status, 303);
    assert_eq!(badge(&stack, &visit, "/").await, 0);
    let hidden = page(&stack, &visit, "failed=1&cause=dismissed").await;
    assert_eq!(ids(&hidden), std::slice::from_ref(&id));
    assert!(hidden.contains(&path));
    assert!(page(&stack, &visit, "").await.contains(&path));
    let bad = stack
        .serve
        .send(&post("restore-attention", finished, "wrong"))
        .await;
    assert_eq!(bad.status, 403);
    let counter = api_counter(&stack).await;
    for at in [finished - 1, finished + 1] {
        stack
            .serve
            .send(&post("restore-attention", at, &visit.token))
            .await;
        assert_eq!(badge(&stack, &visit, "/").await, 0);
    }
    let restored = stack
        .serve
        .send(&post("restore-attention", finished, &visit.token))
        .await;
    assert_eq!(restored.status, 303);
    assert_eq!(restored.header("location"), Some("/history?failed=1"));
    assert_eq!(badge(&stack, &visit, "/").await, 1);
    assert_eq!(api_counter(&stack).await, counter);
    assert!(!page(&stack, &visit, "").await.contains(&path));
    assert!(ids(&page(&stack, &visit, "cause=dismissed").await).is_empty());
    assert_eq!(ids(&page(&stack, &visit, "cause=pending").await), [id]);
}
