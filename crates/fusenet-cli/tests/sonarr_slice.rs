//! M3's slice: Sonarr, Radarr and Lidarr as clients of the running `fusenet serve`, played from
//! their source (`support/arr.rs`). Each app runs its client test, adds an NZB with
//! `mode=addfile&cat=<its category>&priority=-100` as a multipart part `name`, polls
//! `queue` and `history` for its category the way it does (the queue, then the history, each
//! decoded with its own types) until the job is `Completed`, applies its import rule to
//! `storage`, finds the files of `expected.sha256` in that folder, and removes the job as it does
//! (`history&name=delete&del_files=1&archive=1`, after deleting the folder itself).
//!
//! The server has a real news server behind it (`fusenet-testserver`), the files are the e2e
//! fixture `dod3-obfuscated-rar` (obfuscated names, PAR2, a RAR set), and the first start seeds
//! the categories `tv`, `movies` and `music` itself.
//!
//! The apps poll once a minute. These polls come every 100 ms, which only makes a race between
//! two reads likelier to show.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use fusenet_testserver::{Faults, ServerConfig, TestServer};
use support::arr::{
    Arr, Client, Item, ItemStatus, STATUSES, decode_queue, import_path, version_matches,
};
use support::json::Json;
use support::serve::{Opts, Serve};
use support::{PASSWORD, USER, expected_outputs, fixture_source, tree_hashes};

const CASE: &str = "dod3-obfuscated-rar";
const PART: usize = 10_000;
const POLL: Duration = Duration::from_millis(100);

fn config(news_port: u16) -> String {
    format!(
        "work_dir = \"~/dl/incomplete\"\n\n[web]\nlisten = \"{{listen}}\"\n\n\
         [downloads]\ncomplete_dir = \"~/dl/complete\"\n\n\
         [[server]]\nname = \"news\"\nhost = \"127.0.0.1\"\nport = {news_port}\ntls = false\n\
         username = \"{USER}\"\npassword = \"{PASSWORD}\"\nconnections = 4\n"
    )
}

fn slow() -> Faults {
    Faults {
        slow_bytes_per_sec: Some(40_000),
        ..Faults::default()
    }
}

/// A news server that serves the fixture slowly and holds the last article of every file, so a
/// poll sees the job half done; [`until_completed`] lets the articles go once one has.
async fn news() -> (TestServer, String) {
    let source = fixture_source(CASE, PART);
    let nzb = source.nzb("news.test");
    let last = (0..source.file_count()).map(|file| support::last_article(&source, file));
    let server = TestServer::start(ServerConfig {
        credentials: Some((USER.into(), PASSWORD.into())),
        faults: support::holding(&slow(), last),
        ..ServerConfig::new(source)
    })
    .await
    .unwrap();
    (server, nzb)
}

async fn start(name: &str, news: &TestServer) -> Serve {
    Serve::start(
        name,
        Opts {
            config: Some(config(news.addr().port())),
            ..Opts::default()
        },
    )
    .await
}

fn complete_dir(serve: &Serve) -> PathBuf {
    serve.scratch.root.join("dl/complete")
}

fn work_dir(serve: &Serve) -> PathBuf {
    serve.scratch.root.join("dl/incomplete")
}

/// What the polls of one job showed.
#[derive(Default)]
struct Watched {
    /// The status string of the job at each poll, from either list.
    statuses: Vec<String>,
    /// A queue slot that was downloading with some of it done and some left.
    midway: bool,
    polls: usize,
}

/// Polls as the app does, until the job is `Completed` in the history, and checks along the way
/// that no poll throws, that the job is never in neither list once it was seen, and that
/// `Completed` is never said before the folder is whole. Lets the articles `news` holds go once a
/// poll has seen the job part way. Gives the completed item.
async fn until_completed(client: &Client<'_>, news: &TestServer, id: &str) -> (Item, Watched) {
    let started = Instant::now();
    let mut watched = Watched::default();
    let mut seen = false;
    loop {
        let (queue, history) = client
            .items()
            .await
            .unwrap_or_else(|error| panic!("a poll threw, which fails the whole poll: {error}"));
        watched.polls += 1;
        let mine: Vec<&Item> = queue
            .items
            .iter()
            .chain(&history)
            .filter(|item| item.id == id)
            .collect();
        if mine.is_empty() {
            assert!(
                !seen,
                "the job was in neither list at poll {}: after {:?} it had been {:?}",
                watched.polls,
                started.elapsed(),
                watched.statuses
            );
        }
        seen |= !mine.is_empty();
        for item in &mine {
            assert!(STATUSES.contains(&item.sab_status.as_str()));
            if watched.statuses.last() != Some(&item.sab_status) {
                watched.statuses.push(item.sab_status.clone());
            }
            if !item.from_history
                && item.sab_status == "Downloading"
                && item.mbleft > 0.0
                && item.mbleft < item.mb
                && item.percentage > 0
                && !watched.midway
            {
                watched.midway = true;
                news.set_faults(slow());
            }
            match item.status {
                ItemStatus::Failed | ItemStatus::Warning => {
                    panic!("the job failed: {} ({:?})", item.message, watched.statuses)
                }
                ItemStatus::Completed => {
                    let output = item.output.as_ref().expect("a completed item has storage");
                    assert!(
                        output.is_dir(),
                        "Completed was said while {} did not exist",
                        output.display()
                    );
                    assert_eq!(
                        tree_hashes(output),
                        expected_outputs(CASE),
                        "Completed was said while the folder was not whole"
                    );
                    return ((*item).clone(), watched);
                }
                _ => {}
            }
        }
        assert!(
            started.elapsed() < Duration::from_secs(90),
            "the job never completed: {:?}",
            watched.statuses
        );
        tokio::time::sleep(POLL).await;
    }
}

async fn raw(serve: &Serve, query: &str) -> Json {
    let key = serve.key("api_key");
    let response = serve
        .get(&format!("/api?{query}&apikey={key}&output=json"))
        .await;
    assert_eq!(response.status, 200, "{query}: {}", response.text());
    response.json()
}

fn ids_of(answer: &Json) -> Vec<String> {
    answer
        .get("history")
        .get("slots")
        .arr()
        .iter()
        .map(|slot| slot.get("nzo_id").str().to_owned())
        .collect()
}

/// The whole slice for one app.
async fn the_slice(arr: Arr, title: &str) {
    let (news, nzb) = news().await;
    let serve = start(&format!("slice-{}", arr.category()), &news).await;
    let client = Client::new(&serve, arr);

    client
        .test()
        .await
        .unwrap_or_else(|error| panic!("{arr:?}'s client test failed: {error}"));

    let id = client.add(title, nzb.as_bytes()).await.unwrap();
    assert!(id.starts_with("SABnzbd_nzo_"), "{id}");

    let (done, watched) = until_completed(&client, &news, &id).await;
    println!(
        "{arr:?}: {} polls saw {:?}",
        watched.polls, watched.statuses
    );

    assert!(
        watched.statuses.iter().any(|s| s == "Downloading"),
        "{:?}",
        watched.statuses
    );
    assert!(
        watched.midway,
        "no poll saw the job part way: {:?}",
        watched.statuses
    );
    assert_eq!(
        watched.statuses.last().map(String::as_str),
        Some("Completed")
    );
    assert_eq!(done.title, title, "the history name is the job's name");

    // The import rule: the folder named like the slot, under the category's folder.
    let folder = complete_dir(&serve).join(arr.category()).join(title);
    assert_eq!(
        done.output.as_deref(),
        Some(folder.as_path()),
        "{:?}",
        done.output
    );
    assert_eq!(tree_hashes(&folder), expected_outputs(CASE));
    let storage = raw(&serve, "mode=history&limit=0").await;
    let storage = storage
        .get("history")
        .get("slots")
        .arr()
        .iter()
        .find(|slot| slot.get("nzo_id").str() == id)
        .map(|slot| slot.get("storage").str().to_owned())
        .unwrap();
    assert_eq!(
        import_path(&storage, title),
        folder,
        "storage is the folder, or a path below it"
    );
    assert!(
        std::fs::read_dir(work_dir(&serve)).map_or(0, Iterator::count) == 0,
        "the engine's work directory is gone"
    );

    // Removal: the app deletes the folder of a completed download itself, then asks the client
    // to delete the item with its data.
    std::fs::remove_dir_all(&folder).unwrap();
    client.remove(&done, true).await.unwrap();
    let (queue, history) = client.items().await.unwrap();
    assert!(queue.items.is_empty() && history.is_empty());
    assert!(
        !ids_of(&raw(&serve, "mode=history").await).contains(&id),
        "archive=1 hides the row"
    );
    assert_eq!(
        ids_of(&raw(&serve, "mode=history&archive=1").await),
        [id],
        "and archives it"
    );
    assert!(
        complete_dir(&serve).join(arr.category()).is_dir(),
        "the category's folder stays"
    );
    assert!(!folder.exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn sonarr_adds_an_nzb_polls_it_to_completed_imports_it_and_removes_it() {
    the_slice(Arr::Sonarr, "Some.Show.S01E01.1080p.WEB-DL-GRP").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn radarr_does_the_same_with_the_category_movies() {
    the_slice(Arr::Radarr, "Some.Movie.2020.1080p.BluRay.x264-GRP").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn lidarr_does_the_same_with_the_category_music() {
    the_slice(Arr::Lidarr, "Some Artist - Some Album (2020) [FLAC]-GRP").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_client_test_fails_where_the_apps_fail_it() {
    let (news, _) = news().await;
    let serve = start("slice-negative", &news).await;
    for arr in [Arr::Sonarr, Arr::Radarr, Arr::Lidarr] {
        Client::new(&serve, arr).test().await.unwrap();
    }

    // A category the server lacks: Lidarr's check says so, and the others still pass.
    let file = std::fs::read_to_string(&serve.config).unwrap();
    let kept: Vec<&str> = file
        .split("[[category]]")
        .filter(|block| !block.contains("name = \"music\""))
        .collect();
    assert!(kept.len() < file.split("[[category]]").count());
    std::fs::write(&serve.config, kept.join("[[category]]")).unwrap();
    assert_eq!(serve.reload().await.status, 200);
    let error = Client::new(&serve, Arr::Lidarr).test().await.unwrap_err();
    assert!(error.contains("music"), "{error}");
    Client::new(&serve, Arr::Sonarr).test().await.unwrap();

    // A wrong key is the 403 of 4.5.4, which the apps report as an HTTP failure.
    let mut wrong = Client::new(&serve, Arr::Sonarr);
    wrong.set_key("0123456789abcdef0123456789abcdef");
    let error = wrong.test().await.unwrap_err();
    assert!(error.contains("403"), "{error}");
}

#[test]
fn a_client_test_reads_the_version_the_way_the_apps_do() {
    assert!(version_matches("4.5.0"));
    assert!(!version_matches("develop"));
}

#[test]
fn the_import_rule_takes_the_topmost_ancestor_with_the_name_of_the_slot() {
    let at = |storage: &str, name: &str| import_path(storage, name);
    assert_eq!(
        at("/dl/complete/tv/Show.S01E01", "Show.S01E01"),
        Path::new("/dl/complete/tv/Show.S01E01")
    );
    assert_eq!(
        at("/dl/complete/tv/Show.S01E01/Sub/inner", "Show.S01E01"),
        Path::new("/dl/complete/tv/Show.S01E01")
    );
    assert_eq!(
        at("/Show.S01E01/tv/Show.S01E01/x", "Show.S01E01"),
        Path::new("/Show.S01E01"),
        "the topmost wins, not the nearest"
    );
    assert_eq!(
        at("/dl/complete/tv/Other", "Show.S01E01"),
        Path::new("/dl/complete/tv/Other")
    );
}

#[test]
fn the_version_is_matched_unanchored() {
    for yes in ["4.5.0", "v4.5.4-beta", "0.7.20", "4.5.x"] {
        assert!(version_matches(yes), "{yes}");
    }
    for no in ["develop", "4.5", "4", "", "a.b.c", "3.x.x"] {
        assert!(!version_matches(no), "{no}");
    }
}

#[test]
fn a_slot_that_json_net_would_throw_on_fails_the_decode() {
    let slot = |extra: &str| {
        format!(
            r#"{{"queue":{{"paused":false,"slots":[{{"status":"Queued","index":0,
            "nzo_id":"SABnzbd_nzo_aaaaaaaa","priority":"Normal","cat":"tv","mb":"1.50",
            "mbleft":"1.50","filename":"x","timeleft":"0:00:00","percentage":"0"{extra}}}]}}}}"#
        )
    };
    assert!(decode_queue(&slot(""), "tv").is_ok());
    for (extra, what) in [
        (r#","status":"Idle""#, "a status of none of the 16 names"),
        (r#","timeleft":"soon""#, "a time that is not integers"),
        (r#","timeleft":"1:2""#, "a time of two parts"),
        (r#","priority":null"#, "a null priority"),
        (r#","mb":"big""#, "a size that is no number"),
        (r#","percentage":"12.5""#, "a percentage that is not whole"),
    ] {
        assert!(decode_queue(&slot(extra), "tv").is_err(), "{what}");
    }
    let paused_is_null = r#"{"queue":{"paused":null,"slots":[]}}"#;
    assert!(decode_queue(paused_is_null, "tv").is_err());
}
