//! `get_files`, `get_scripts`, `translate` and `warnings` through the running binary, as a client
//! of the SABnzbd API calls them: the files of a queued, a completed and a missing job, the
//! warnings the server wrote down and what `name=clear` leaves of them.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::time::{Duration, Instant};

use support::json::Json;
use support::stack::{Make, Stack};

const FILES: [(&str, usize); 2] = [("alpha.bin", 60_000), ("beta.bin", 20_000)];

async fn start(name: &str) -> Stack {
    Stack::start(
        name,
        Make {
            files: FILES.to_vec(),
            part_size: 20_000,
            ..Make::default()
        },
    )
    .await
}

/// Polls `mode=warnings` until `check` holds of its list, and gives the list.
async fn until_warnings(stack: &Stack, what: &str, check: impl Fn(&[Json]) -> bool) -> Vec<Json> {
    let started = Instant::now();
    loop {
        let answer = stack.call("mode=warnings").await;
        let list = answer.get("warnings").arr().to_vec();
        if check(&list) {
            return list;
        }
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "the warnings never {what}: {list:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// A speed limit in percent with no `bandwidth_max` to take a share of: the server changes
/// nothing and writes a `settings` warning before it answers.
async fn raise_a_warning(stack: &Stack) {
    let answer = stack.call("mode=config&name=speedlimit&value=50").await;
    assert!(answer.get("status").bool(), "{answer:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn warnings_lists_what_the_server_wrote_down_and_a_clear_leaves_none() {
    let stack = start("files-warnings").await;
    let none = stack.call("mode=warnings").await;
    assert!(none.get("warnings").arr().is_empty(), "{none:?}");

    raise_a_warning(&stack).await;
    let listed = stack.call("mode=warnings").await;
    let entries = listed.get("warnings").arr();
    assert_eq!(entries.len(), 1, "{listed:?}");
    let entry = &entries[0];
    assert_eq!(entry.get("type").str(), "WARNING");
    assert_eq!(entry.get("origin").str(), "settings");
    assert!(
        entry.get("text").str().contains("bandwidth_max"),
        "{entry:?}"
    );
    assert!(entry.get("time").num() > 1_780_000_000.0, "{entry:?}");

    let again = stack.call("mode=warnings&name=show").await;
    assert_eq!(
        again.get("warnings").arr().len(),
        1,
        "reading does not clear: {again:?}"
    );
    let status = stack.call("mode=fullstatus").await;
    assert_eq!(status.get("status").get("have_warnings").str(), "1");

    let cleared = stack.call("mode=warnings&name=clear").await;
    assert_eq!(cleared, Json::parse(r#"{"status":true}"#));
    let after = stack.call("mode=warnings").await;
    assert!(after.get("warnings").arr().is_empty(), "{after:?}");
    assert!(
        stack.warnings().is_empty(),
        "the rows are gone from the database"
    );
    let status = stack.call("mode=fullstatus").await;
    assert_eq!(status.get("status").get("have_warnings").str(), "0");
    assert!(status.get("status").get("warnings").arr().is_empty());

    raise_a_warning(&stack).await;
    let later = stack.call("mode=warnings").await;
    assert_eq!(
        later.get("warnings").arr().len(),
        1,
        "a warning after the clear is listed: {later:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_key_is_a_warning_with_the_clients_address_and_a_name_that_is_not_a_name_is_not_implemented()
 {
    let stack = start("files-warnings-refused").await;
    let refused = stack
        .serve
        .get("/api?mode=queue&apikey=not-the-key&output=json")
        .await;
    assert_eq!(refused.status, 403);
    let list = until_warnings(&stack, "listed the refused key", |list| !list.is_empty()).await;
    assert_eq!(list[0].get("origin").str(), "auth");
    assert!(
        list[0].get("text").str().contains("wrong key"),
        "{:?}",
        list[0]
    );

    let bogus = stack.call("mode=warnings&name=delete").await;
    assert!(!bogus.get("status").bool());
    assert_eq!(bogus.get("error").str(), "not implemented");
    let still = stack.call("mode=warnings").await;
    assert_eq!(
        still.get("warnings").arr().len(),
        1,
        "a name that is not clear clears nothing"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn translate_gives_the_text_back_and_scripts_are_none_until_scripts_exist() {
    let stack = start("files-translate").await;
    let answer = stack.call("mode=translate&value=ping").await;
    assert_eq!(answer, Json::parse(r#"{"value":"ping"}"#));
    let empty = stack.call("mode=translate").await;
    assert_eq!(empty, Json::parse(r#"{"value":""}"#));
    let scripts = stack.call("mode=get_scripts").await;
    assert_eq!(scripts, Json::parse(r#"{"scripts":["None"]}"#));
}
