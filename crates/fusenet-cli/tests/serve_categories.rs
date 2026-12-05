//! What a category gives the jobs added to it (plan HP13, M5): its `pp` and its `priority`, taken
//! from `*` where the category says nothing, and from `[downloads] default_pp` where `*` says
//! nothing. A priority of -100, which is SABnzbd's "whatever the category says", is resolved when
//! the job is added. The jobs are added through the SABnzbd API of the running binary and read
//! back from the queue, as an app reads them.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use support::origin::{Origin, Page};
use support::sab::{added, api, nzb, slot, upload, urlencode};
use support::serve::{Opts, Req, Serve};

/// A server with no news server, so that what is added waits, and the categories `categories`
/// says, under `[downloads]` with `downloads`.
async fn start(name: &str, downloads: &str, categories: &str) -> Serve {
    let config = format!(
        "work_dir = \"~/incomplete\"\n\n[web]\nlisten = \"{{listen}}\"\n\n\
         [downloads]\ncomplete_dir = \"~/complete\"\naddurl_allowed_hosts = [\"127.0.0.1\"]\n\
         {downloads}\n{categories}"
    );
    Serve::start(
        name,
        Opts {
            config: Some(config),
            ..Opts::default()
        },
    )
    .await
}

/// Adds an NZB with `query` and says the queue slot it got as `(category, pp, priority, status)`.
async fn added_with(serve: &Serve, tag: &str, query: &str) -> (String, String, String, String) {
    let id = added(
        &upload(
            serve,
            &format!("mode=addfile&{query}"),
            &serve.key("nzb_key"),
            &[("name", &format!("{tag}.nzb"), &nzb(tag, None))],
        )
        .await,
    );
    let queue = api(serve, "mode=queue", &serve.key("api_key")).await;
    let slot = slot(&queue, &id);
    (
        slot.get("cat").str().to_owned(),
        slot.get("unpackopts").str().to_owned(),
        slot.get("priority").str().to_owned(),
        slot.get("status").str().to_owned(),
    )
}

/// The slot is `want`: category, `unpackopts`, priority, status.
fn is(found: &(String, String, String, String), want: [&str; 4]) {
    assert_eq!(
        [&found.0, &found.1, &found.2, &found.3].map(String::as_str),
        want
    );
}

const FILLED: &str = "\
[[category]]\nname = \"*\"\npp = 1\npriority = \"low\"\n\n\
[[category]]\nname = \"tv\"\ndir = \"tv\"\npp = 2\npriority = \"high\"\n\n\
[[category]]\nname = \"movies\"\ndir = \"movies\"\n\n\
[[category]]\nname = \"music\"\ndir = \"music\"\npriority = \"force\"\n\n\
[[category]]\nname = \"docs\"\ndir = \"docs\"\npp = 0\npriority = \"normal\"\n";

#[tokio::test]
async fn a_job_takes_pp_and_priority_from_its_category_and_the_client_overrides_them() {
    let serve = start("categories-given", "", FILLED).await;
    let cases: [(&str, [&str; 4]); 11] = [
        ("cat=tv", ["tv", "2", "High", "Queued"]),
        ("cat=tv&priority=-100", ["tv", "2", "High", "Queued"]),
        ("cat=TV", ["tv", "2", "High", "Queued"]),
        ("cat=tv&pp=3&priority=0", ["tv", "3", "Normal", "Queued"]),
        ("cat=tv&pp=0&priority=-1", ["tv", "0", "Low", "Queued"]),
        ("cat=docs", ["docs", "0", "Normal", "Queued"]),
        ("cat=music", ["music", "1", "Force", "Queued"]),
        ("cat=movies&priority=1", ["movies", "1", "High", "Queued"]),
        ("cat=tv&pp=9&priority=7", ["tv", "2", "Normal", "Queued"]),
        // A pause is the flag, and the job's priority is Normal as SABnzbd reads it.
        ("cat=tv&priority=-2", ["tv", "2", "Normal", "Paused"]),
        ("cat=tv&pp=", ["tv", "2", "High", "Queued"]),
    ];
    for (n, (query, want)) in cases.iter().enumerate() {
        let found = added_with(&serve, &format!("given{n}"), query).await;
        assert_eq!(
            [&found.0, &found.1, &found.2, &found.3].map(String::as_str),
            *want,
            "{query}"
        );
    }
}

#[tokio::test]
async fn a_category_that_says_nothing_takes_what_the_star_category_says() {
    let serve = start("categories-star", "", FILLED).await;
    is(
        &added_with(&serve, "bare", "cat=movies").await,
        ["movies", "1", "Low", "Queued"],
    );
    is(
        &added_with(&serve, "none", "").await,
        ["*", "1", "Low", "Queued"],
    );
    is(
        &added_with(&serve, "unknown", "cat=nosuchcat&priority=-100").await,
        ["*", "1", "Low", "Queued"],
    );
    is(
        &added_with(&serve, "default", "cat=Default").await,
        ["*", "1", "Low", "Queued"],
    );
}

#[tokio::test]
async fn with_nothing_said_a_job_gets_default_pp_and_normal_priority() {
    let bare = "[[category]]\nname = \"movies\"\ndir = \"movies\"\n";
    let serve = start("categories-default", "default_pp = 2\n", bare).await;
    is(
        &added_with(&serve, "movies", "cat=movies").await,
        ["movies", "2", "Normal", "Queued"],
    );
    is(
        &added_with(&serve, "none", "priority=-100").await,
        ["*", "2", "Normal", "Queued"],
    );
    is(
        &added_with(&serve, "asked", "pp=0").await,
        ["*", "0", "Normal", "Queued"],
    );

    let star_only = "[[category]]\nname = \"*\"\npp = 1\n";
    let serve = start("categories-star-pp", "default_pp = 3\n", star_only).await;
    is(
        &added_with(&serve, "star", "").await,
        ["*", "1", "Normal", "Queued"],
    );
}

#[tokio::test]
async fn the_category_the_nzb_names_gives_its_pp_and_priority_when_the_client_names_none() {
    let serve = start("categories-meta", "", FILLED).await;
    let bytes = String::from_utf8(nzb("meta", None))
        .unwrap()
        .replace(
            "<file ",
            "<head><meta type=\"category\">tv</meta></head><file ",
        )
        .into_bytes();
    let id = added(
        &upload(
            &serve,
            "mode=addfile",
            &serve.key("nzb_key"),
            &[("name", "meta.nzb", &bytes)],
        )
        .await,
    );
    let queue = api(&serve, "mode=queue", &serve.key("api_key")).await;
    let slot = slot(&queue, &id);
    assert_eq!(slot.get("cat").str(), "tv");
    assert_eq!(slot.get("unpackopts").str(), "2");
    assert_eq!(slot.get("priority").str(), "High");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_link_takes_the_category_s_pp_and_priority_before_its_nzb_arrives() {
    let origin = Origin::start().await;
    origin.set(
        "/slow.nzb",
        Page::ok(nzb("slow", None)).delayed(std::time::Duration::from_secs(30)),
    );
    let serve = start("categories-link", "", FILLED).await;
    let query = format!(
        "mode=addurl&name={}&cat=tv&apikey={}&output=json",
        urlencode(&origin.url("/slow.nzb")),
        serve.key("nzb_key")
    );
    let response = serve.send(&Req::post(&format!("/api?{query}"))).await;
    let id = added(&response.json());
    let queue = api(&serve, "mode=queue", &serve.key("api_key")).await;
    let slot = slot(&queue, &id);
    assert_eq!(slot.get("status").str(), "Grabbing");
    assert_eq!(slot.get("cat").str(), "tv");
    assert_eq!(slot.get("unpackopts").str(), "2");
    assert_eq!(slot.get("priority").str(), "High");
}
