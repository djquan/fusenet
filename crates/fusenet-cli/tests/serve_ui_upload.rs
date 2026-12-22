//! The Queue page's Add NZB control, through the real binary: the markup that makes adding a file
//! the first action and a link the second, and `POST /queue/upload`, which the page's script sends
//! each file to. A file is added by the `Adder` the SABnzbd API's `addfile` uses, so each answer
//! is compared with what the API makes of the same bytes.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use support::sab::{added, gzip, nzb, upload, urlencode};
use support::serve::{Req, Resp};
use support::stack::{Make, Stack};
use support::ui::{HOSTILE, Visit, stack};

const CAP: usize = 100 << 20;

fn upload_path(name: &str, cat: Option<&str>) -> String {
    let mut path = format!("/queue/upload?name={}", urlencode(name));
    if let Some(cat) = cat {
        path.push_str(&format!("&cat={}", urlencode(cat)));
    }
    path
}

/// What the page's script sends for one file: the file's bytes as the body, the visitor's token in
/// the header, and the page's own origin.
fn send(stack: &Stack, visit: &Visit, path: &str, bytes: Vec<u8>) -> Req {
    Req::post(path)
        .cookie(&visit.session)
        .header("Origin", &format!("http://{}", stack.serve.addr))
        .header("X-CSRF-Token", &visit.token)
        .header("Content-Type", "application/octet-stream")
        .body(bytes)
}

async fn put(stack: &Stack, visit: &Visit, name: &str, bytes: Vec<u8>) -> Resp {
    stack
        .serve
        .send(&send(stack, visit, &upload_path(name, None), bytes))
        .await
}

async fn slots(stack: &Stack) -> Vec<support::json::Json> {
    stack
        .call("mode=queue")
        .await
        .get("queue")
        .get("slots")
        .arr()
        .to_vec()
}

fn field<'a>(slot: &'a support::json::Json, key: &str) -> &'a str {
    slot.get(key).str()
}

#[tokio::test]
async fn the_page_offers_add_nzb_first_and_a_link_only_behind_a_disclosure() {
    let stack = stack("upload-page", true, "").await;
    let visit = Visit::of(&stack).await;
    let html = stack.serve.send(&visit.get("/queue")).await.text();

    let file = html
        .find("<input id=\"add-file\" type=\"file\" multiple")
        .expect("a file input that takes several files");
    let input = &html[file..html[file..].find('>').unwrap() + file];
    assert!(input.contains("accept=\".nzb,.gz"), "{input}");
    assert!(
        input.contains(" hidden"),
        "the button is the control: {input}"
    );
    let pick = html.find("id=\"add-pick\"").expect("the Add NZB button");
    assert!(
        html[pick..].contains(">Add NZB</button>")
            && html[..pick].ends_with("<button class=\"btn btn--primary\" type=\"button\" "),
        "the button is the primary one"
    );
    assert!(html.contains(&format!("data-csrf=\"{}\"", visit.token)));
    assert!(
        html.contains(&format!("data-max=\"{CAP}\"")),
        "the page knows the cap"
    );
    assert!(html.contains("id=\"upload-problems\""), "{html}");
    assert!(
        !html.contains("add-result"),
        "one place says what happened, the notice: {html}"
    );
    assert!(html.contains("id=\"drop-hint\""), "a drop state to show");

    let details = html
        .find("<details class=\"menu add-link\">")
        .expect("the link and the options are behind a disclosure");
    let end = html[details..].find("</details>").unwrap() + details;
    let inside = &html[details..end];
    assert!(inside.contains("<summary class=\"btn btn--quiet\">Link or options</summary>"));
    for option in ["add-priority", "add-password", "add-name"] {
        assert!(
            inside.contains(&format!("id=\"{option}\"")),
            "{option}: {inside}"
        );
    }
    assert!(inside.contains("id=\"add-form\"") && inside.contains("id=\"add-url\""));
    assert_eq!(html.matches("id=\"add-url\"").count(), 1);
    assert!(
        file < details && pick < details,
        "the file control comes before the link"
    );
    assert!(
        !html.contains("Paste a link above"),
        "the empty queue does not send you to a bar that is gone"
    );
    assert!(
        !html.contains("hx-post=\"/queue/upload"),
        "a file is not posted by htmx"
    );
}

const CATEGORIES: &str = "[[category]]\nname = \"*\"\npriority = \"low\"\n\n\
                          [[category]]\nname = \"tv\"\ndir = \"tv\"\npriority = \"high\"\n\n\
                          [[category]]\nname = \"Movies <b>\"\ndir = \"movies\"\n";

#[tokio::test]
async fn the_category_select_asks_for_no_category_first_then_each_category_but_the_default() {
    let stack = stack("upload-page-cats", true, CATEGORIES).await;
    let visit = Visit::of(&stack).await;
    let html = stack.serve.send(&visit.get("/queue")).await.text();
    let at = html
        .find("<select id=\"add-cat\"")
        .expect("a select of categories");
    let end = html[at..].find("</select>").unwrap() + at;
    let options: Vec<&str> = html[at..end].split("<option value=").skip(1).collect();
    assert!(options[0].starts_with("\"\">Automatic<"), "{options:?}");
    assert!(
        options.iter().any(|o| o.starts_with("\"tv\">tv<")),
        "{options:?}"
    );
    assert!(
        options
            .iter()
            .any(|o| o.starts_with("\"Movies &#60;b&#62;\">Movies &#60;b&#62;<")),
        "a name is escaped: {options:?}"
    );
    assert!(!options.iter().any(|o| o.contains("\"*\"")), "{options:?}");
}

#[tokio::test]
async fn one_file_is_added_as_the_api_adds_it_and_the_job_takes_the_files_name() {
    let stack = stack("upload-one", true, "").await;
    let visit = Visit::of(&stack).await;

    let answer = put(&stack, &visit, "Alpha.S01E01.nzb", nzb("alpha", None)).await;
    assert_eq!(answer.status, 200, "{}", answer.text());
    assert!(
        answer
            .header("content-type")
            .unwrap()
            .starts_with("text/plain"),
        "{:?}",
        answer.headers
    );
    assert_eq!(answer.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(answer.text(), "Added");

    let by_api = stack.add_nzb("Bravo", &nzb("bravo", None), "").await;
    let all = slots(&stack).await;
    assert_eq!(all.len(), 2);
    let page = all
        .iter()
        .find(|s| field(s, "filename") == "Alpha.S01E01")
        .unwrap();
    let api = all.iter().find(|s| field(s, "nzo_id") == by_api).unwrap();
    assert_eq!(field(page, "priority"), field(api, "priority"));
    assert_eq!(field(page, "cat"), "*", "no category was asked for");
    assert_eq!(field(page, "status"), field(api, "status"));
}

#[tokio::test]
async fn several_files_each_get_their_own_answer_and_a_gzip_one_loses_both_extensions() {
    let stack = stack("upload-several", true, "").await;
    let visit = Visit::of(&stack).await;

    let plain = put(&stack, &visit, "One.nzb", nzb("one", None)).await;
    let zipped = put(&stack, &visit, "Two.Show.nzb.gz", gzip(&nzb("two", None))).await;
    let bare = put(&stack, &visit, "three", nzb("three", None)).await;
    for answer in [&plain, &zipped, &bare] {
        assert_eq!((answer.status, answer.text()), (200, "Added".to_owned()));
    }
    let mut names: Vec<String> = slots(&stack)
        .await
        .iter()
        .map(|s| field(s, "filename").to_owned())
        .collect();
    names.sort();
    assert_eq!(names, ["One", "Two.Show", "three"]);
}

#[tokio::test]
async fn a_category_is_taken_as_the_api_takes_it_and_none_is_the_default() {
    let stack = stack("upload-cat", true, CATEGORIES).await;
    let visit = Visit::of(&stack).await;

    let by_api = stack.add_nzb("Api.One", &nzb("api", None), "").await;
    let wanted = put_with(&stack, &visit, "Ui.One.nzb", Some("tv"), nzb("ui", None)).await;
    let cased = put_with(&stack, &visit, "Ui.Case.nzb", Some("TV"), nzb("ui4", None)).await;
    let none = put_with(&stack, &visit, "Ui.Two.nzb", Some(""), nzb("ui2", None)).await;
    let absent = put(&stack, &visit, "Ui.Four.nzb", nzb("ui5", None)).await;
    let unknown = put_with(
        &stack,
        &visit,
        "Ui.Three.nzb",
        Some("no-such"),
        nzb("ui3", None),
    )
    .await;
    for answer in [&wanted, &cased, &none, &absent, &unknown] {
        assert_eq!(answer.status, 200, "{}", answer.text());
    }
    let all = slots(&stack).await;
    let slot = |name: &str| all.iter().find(|s| field(s, "filename") == name).unwrap();
    let api = all.iter().find(|s| field(s, "nzo_id") == by_api).unwrap();
    assert_eq!(field(slot("Ui.One"), "cat"), "tv");
    assert_eq!(field(slot("Ui.One"), "priority"), field(api, "priority"));
    assert_eq!(
        field(slot("Ui.One"), "priority"),
        "High",
        "the category's own priority applies"
    );
    assert_eq!(
        field(slot("Ui.Case"), "cat"),
        "tv",
        "a category is found without regard to case"
    );
    for name in ["Ui.Two", "Ui.Four", "Ui.Three"] {
        assert_eq!(
            field(slot(name), "cat"),
            "*",
            "{name}: an empty, absent or unknown category is the default"
        );
        assert_eq!(
            field(slot(name), "priority"),
            "Low",
            "{name}: the default category's priority"
        );
    }
}

async fn put_with(
    stack: &Stack,
    visit: &Visit,
    name: &str,
    cat: Option<&str>,
    bytes: Vec<u8>,
) -> Resp {
    stack
        .serve
        .send(&send(stack, visit, &upload_path(name, cat), bytes))
        .await
}

#[tokio::test]
async fn a_file_that_is_no_nzb_is_refused_with_its_reason_and_nothing_is_added() {
    let stack = stack("upload-refused", true, "").await;
    let visit = Visit::of(&stack).await;

    let text = put(&stack, &visit, "notes.txt", b"just some notes\n".to_vec()).await;
    let empty = put(&stack, &visit, "empty.nzb", Vec::new()).await;
    let bad_zip = put(
        &stack,
        &visit,
        "broken.nzb.gz",
        [&[0x1f, 0x8b][..], b"not gzip at all"].concat(),
    )
    .await;
    let empty_nzb = put(
        &stack,
        &visit,
        "nothing.nzb",
        b"<?xml version=\"1.0\"?><nzb xmlns=\"http://www.newzbin.com/DTD/2003/nzb\"></nzb>"
            .to_vec(),
    )
    .await;
    for answer in [&text, &empty, &bad_zip, &empty_nzb] {
        assert_eq!(answer.status, 422, "{}", answer.text());
        assert!(
            answer
                .header("content-type")
                .unwrap()
                .starts_with("text/plain"),
            "{:?}",
            answer.headers
        );
    }
    assert_eq!(text.text(), "notes.txt is not an NZB file.");
    assert_eq!(empty.text(), "empty.nzb is empty.");
    assert_eq!(bad_zip.text(), "broken.nzb.gz is not a valid gzip file.");
    assert_eq!(empty_nzb.text(), "nothing.nzb lists no files to download.");
    let cut = put(
        &stack,
        &visit,
        "Broken.Release.S01E01.nzb",
        nzb("cut", None)[..200].to_vec(),
    )
    .await;
    assert_eq!(
        cut.text(),
        "Broken.Release.S01E01.nzb is damaged (it ends too early)."
    );
    for answer in [&text, &empty, &bad_zip, &empty_nzb, &cut] {
        let words = answer.text();
        assert!(
            !words.contains("XML") && !words.contains("byte") && !words.contains("root"),
            "a parser's words are for the log: {words}"
        );
    }
    for answer in [&text, &empty, &bad_zip, &empty_nzb] {
        assert!(!answer.text().is_empty());
        assert!(
            !answer.text().contains("/tmp"),
            "no path of the server: {}",
            answer.text()
        );
    }
    assert_eq!(slots(&stack).await.len(), 0, "a refused file leaves no job");
}

#[tokio::test]
async fn a_request_with_no_file_name_is_refused() {
    let stack = stack("upload-noname", true, "").await;
    let visit = Visit::of(&stack).await;
    for path in [
        "/queue/upload",
        "/queue/upload?name=",
        "/queue/upload?cat=tv",
    ] {
        let answer = stack
            .serve
            .send(&send(&stack, &visit, path, nzb("x", None)))
            .await;
        assert_eq!(answer.status, 400, "{path}: {}", answer.text());
        assert!(answer.text().contains("file name"), "{}", answer.text());
    }
    assert_eq!(slots(&stack).await.len(), 0);
}

#[tokio::test]
async fn a_hostile_file_name_is_a_name_and_never_a_path_or_markup() {
    let stack = stack("upload-hostile", true, "").await;
    let visit = Visit::of(&stack).await;

    let markup = put(&stack, &visit, &format!("{HOSTILE}.nzb"), nzb("h1", None)).await;
    let path = put(&stack, &visit, "../../../etc/passwd.nzb", nzb("h2", None)).await;
    let refused = put(&stack, &visit, &format!("{HOSTILE}.txt"), b"x".to_vec()).await;
    assert_eq!(markup.status, 200, "{}", markup.text());
    assert_eq!(path.status, 200, "{}", path.text());
    assert_eq!(refused.status, 422);
    assert_eq!(
        refused.text(),
        format!("{HOSTILE}.txt is not an NZB file."),
        "the answer names the file, as plain text the page shows with textContent"
    );
    assert!(
        refused
            .header("content-type")
            .unwrap()
            .starts_with("text/plain"),
        "{:?}",
        refused.headers
    );
    let all = slots(&stack).await;
    assert_eq!(all.len(), 2);
    assert!(all.iter().any(|s| field(s, "filename") == HOSTILE));

    // What the add path makes of a name with slashes in it is the API's, for the same file.
    let via_api = added(
        &upload(
            &stack.serve,
            "mode=addfile",
            &stack.key(),
            &[("name", "../../../etc/passwd.nzb", &nzb("h3", None))],
        )
        .await,
    );
    let all = slots(&stack).await;
    let name_of = |id: &str| {
        field(
            all.iter().find(|s| field(s, "nzo_id") == id).unwrap(),
            "filename",
        )
        .to_owned()
    };
    let by_ui = all
        .iter()
        .find(|s| field(s, "filename") == name_of(&via_api) && field(s, "nzo_id") != via_api)
        .unwrap();
    assert_eq!(field(by_ui, "filename"), name_of(&via_api));
    assert!(
        !stack.serve.scratch.root.join("etc").exists(),
        "a file name is never a path"
    );

    let html = stack.serve.send(&visit.get("/queue")).await.text();
    assert!(!html.contains("<img"), "the page prints the name as text");
}

#[tokio::test]
async fn a_name_with_a_plus_a_space_and_non_ascii_text_arrives_as_it_was_written() {
    let stack = stack("upload-decoding", true, "").await;
    let visit = Visit::of(&stack).await;
    let answer = put(&stack, &visit, "A+B C é.nzb", nzb("enc", None)).await;
    assert_eq!(answer.status, 200, "{}", answer.text());
    assert_eq!(field(&slots(&stack).await[0], "filename"), "A+B C é");
}

#[tokio::test]
async fn an_upload_needs_a_session_the_visitors_token_and_the_same_site() {
    let stack = stack("upload-gate", true, "").await;
    let visit = Visit::of(&stack).await;
    let other = Visit::another(&stack, "/history").await;
    let path = upload_path("Gate.nzb", None);
    let origin = format!("http://{}", stack.serve.addr);

    let signed_out = Req::post(&path)
        .header("Origin", &origin)
        .header("X-CSRF-Token", &visit.token)
        .body(nzb("g", None));
    let answer = stack.serve.send(&signed_out).await;
    assert_eq!(
        answer.status, 303,
        "a request with no session goes to the login"
    );
    assert!(answer.header("location").unwrap().ends_with("/login"));

    let no_token = Req::post(&path)
        .cookie(&visit.session)
        .header("Origin", &origin)
        .body(nzb("g", None));
    assert_eq!(stack.serve.send(&no_token).await.status, 403);

    let wrong = Req::post(&path)
        .cookie(&visit.session)
        .header("Origin", &origin)
        .header("X-CSRF-Token", &"0".repeat(64))
        .body(nzb("g", None));
    assert_eq!(stack.serve.send(&wrong).await.status, 403);

    let another_visitors = Req::post(&path)
        .cookie(&visit.session)
        .header("Origin", &origin)
        .header("X-CSRF-Token", &other.token)
        .body(nzb("g", None));
    assert_eq!(stack.serve.send(&another_visitors).await.status, 403);

    let cross_site = Req::post(&path)
        .cookie(&visit.session)
        .header("Origin", "http://evil.test")
        .header("X-CSRF-Token", &visit.token)
        .body(nzb("g", None));
    let answer = stack.serve.send(&cross_site).await;
    assert_eq!(answer.status, 403, "{}", answer.text());

    let by_get = stack.serve.send(&visit.get(&path)).await;
    assert_ne!(by_get.status, 200);
    assert_eq!(slots(&stack).await.len(), 0, "none of them added a job");

    let ok = stack
        .serve
        .send(&send(&stack, &visit, &path, nzb("g", None)))
        .await;
    assert_eq!(ok.status, 200, "{}", ok.text());
}

#[tokio::test]
async fn a_key_is_no_session_the_api_key_does_not_open_the_upload() {
    let stack = stack("upload-key", true, "").await;
    let path = format!("{}&apikey={}", upload_path("Key.nzb", None), stack.key());
    let answer = stack
        .serve
        .send(&Req::post(&path).body(nzb("k", None)))
        .await;
    assert_ne!(answer.status, 200, "{}", answer.text());
    assert_eq!(slots(&stack).await.len(), 0);
}

#[tokio::test]
async fn a_file_over_100_mib_is_refused_before_it_is_read_and_one_of_100_mib_is_read_to_the_end() {
    let stack = stack("upload-cap", true, "").await;
    let visit = Visit::of(&stack).await;

    let over = put(&stack, &visit, "Big.nzb", vec![b' '; CAP + 1]).await;
    assert_eq!(over.status, 413, "{}", over.text());
    assert!(over.text().contains("100 MiB"), "{}", over.text());

    // At the cap the file is taken in, and judged by what it holds: this one is no NZB.
    let at = put(&stack, &visit, "Edge.nzb", vec![b' '; CAP]).await;
    assert_eq!(at.status, 422, "{}", at.text());
    assert_eq!(at.text(), "Edge.nzb is not an NZB file.");
    assert_eq!(slots(&stack).await.len(), 0);

    let staged = stack.serve.data_dir().join("nzb/tmp");
    let leftovers = std::fs::read_dir(&staged).unwrap().count();
    assert_eq!(leftovers, 0, "a refused file is not kept: {staged:?}");
}

#[tokio::test]
async fn a_gzip_file_that_is_over_the_cap_once_unzipped_says_so() {
    let stack = stack("upload-bomb", true, "").await;
    let visit = Visit::of(&stack).await;
    let bomb = gzip(&vec![b' '; CAP + 1024]);
    assert!(bomb.len() < 1 << 20);
    let answer = put(&stack, &visit, "Bomb.nzb.gz", bomb).await;
    assert_eq!(answer.status, 413, "{}", answer.text());
    assert!(answer.text().contains("unzipped"), "{}", answer.text());
    assert_eq!(slots(&stack).await.len(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_duplicates_a_completed_job_is_refused_when_the_settings_discard_duplicates() {
    let stack = Stack::start(
        "upload-dupe",
        Make {
            files: vec![("a.bin", 40_000)],
            part_size: 20_000,
            downloads: "no_dupes = \"discard\"\n".to_owned(),
            ..Make::default()
        },
    )
    .await;
    support::ui::set_password(&stack);
    let visit = Visit::of(&stack).await;
    let id = stack.add("First").await;
    stack.completed(&id).await;

    let again = put(&stack, &visit, "Second.nzb", stack.nzb.clone().into_bytes()).await;
    assert_eq!(again.status, 409, "{}", again.text());
    assert_eq!(
        again.text(),
        "Second.nzb is a duplicate of a job that completed, so it was not added."
    );
    assert_eq!(slots(&stack).await.len(), 0);
}

#[tokio::test]
async fn a_file_takes_the_priority_the_password_and_the_name_the_page_sends_with_it() {
    let stack = stack("upload-options", true, "").await;
    let visit = Visit::of(&stack).await;
    let path = format!(
        "{}&priority=2&password=hunter2&nzbname=Chosen.Name",
        upload_path("whatever.nzb", None)
    );
    let answer = stack
        .serve
        .send(&send(&stack, &visit, &path, nzb("opts", None)))
        .await;
    assert_eq!((answer.status, answer.text()), (200, "Added".to_owned()));
    let all = slots(&stack).await;
    assert_eq!(all.len(), 1);
    assert_eq!(field(&all[0], "priority"), "Force");
    assert_eq!(field(&all[0], "password"), "hunter2");
    assert_eq!(field(&all[0], "filename"), "Chosen.Name");

    let bad = format!("{}&priority=9", upload_path("other.nzb", None));
    let answer = stack
        .serve
        .send(&send(&stack, &visit, &bad, nzb("other", None)))
        .await;
    assert_eq!(answer.status, 400, "{}", answer.text());
    assert_eq!(slots(&stack).await.len(), 1);
}
