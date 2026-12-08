//! `get_files` as `build_file_list` of SABnzbd 4.5.4 answers it, from the NZB a job stores: the
//! answer's shape is `get_files` and `get_files_missing` of `fixtures/sabnzbd-api/`, and the
//! jobs it lists are those on the queue, as `NzbQueue.get_nzo` finds them.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;
use crate::sab_support;

use std::collections::HashSet;
use std::sync::mpsc;
use std::task::Poll;

use common::{TempDir, new_job, nzo, poll_once};
use fusenet::JobId;
use fusenet_server::add::Parses;
use fusenet_server::domain::{FailKind, Failure, Hold, NzoId, PostInput, Progress, Timestamp};
use fusenet_server::http::body::Params;
use fusenet_server::http::key::{KeyLevel, Presented};
use fusenet_server::http::read;
use fusenet_server::http::sab::{
    self, Need, Plan, SabAnswer, SabError, SabParams, SabRequest, files,
};
use fusenet_server::store::Store;
use sab_support::{Keys, World};
use serde_json::{Value, json};

const NOW: i64 = 1_800_000_000;

fn request(query: &str) -> SabRequest {
    SabRequest::parse(&SabParams::new(&Params::from_query(Some(query))))
}

fn json_of(answer: &SabAnswer) -> Value {
    assert_eq!(answer.status(), axum::http::StatusCode::OK);
    assert_eq!(answer.content_type(), "application/json;charset=UTF-8");
    serde_json::from_slice(answer.body()).unwrap()
}

/// One file of an NZB: the subject's name part, its date, and the size of each article.
struct File {
    subject: &'static str,
    date: Option<i64>,
    articles: &'static [u64],
}

fn nzb(tag: &str, files: &[File]) -> Vec<u8> {
    let mut text = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<nzb>\n");
    for (index, file) in files.iter().enumerate() {
        let date = file
            .date
            .map_or_else(String::new, |date| format!(" date=\"{date}\""));
        text.push_str(&format!(
            "<file poster=\"a@b.test\"{date} subject=\"{}\"><groups><group>alt.binaries.test</group></groups><segments>",
            file.subject
        ));
        for (number, bytes) in file.articles.iter().enumerate() {
            text.push_str(&format!(
                "<segment bytes=\"{bytes}\" number=\"{}\">{tag}.{index}.{number}@x.test</segment>",
                number + 1
            ));
        }
        text.push_str("</segments></file>\n");
    }
    text.push_str("</nzb>\n");
    text.into_bytes()
}

/// The post of the recording: a 305,286 byte file and a 1,418 byte one.
fn show(tag: &str) -> Vec<u8> {
    nzb(
        tag,
        &[
            File {
                subject: "Show.S01E01 - &quot;Show.S01E01.720p.mkv&quot; yEnc (1/2)",
                date: Some(NOW - 1_116 * 86_400 - 100),
                articles: &[200_000, 105_286],
            },
            File {
                subject: "Show.S01E01 - &quot;Show.S01E01.nfo&quot; yEnc (1/1)",
                date: Some(NOW - 1_116 * 86_400 - 100),
                articles: &[1_418],
            },
        ],
    )
}

fn parsed(bytes: &[u8]) -> fusenet::nzb::Nzb {
    fusenet::nzb::parse(bytes).unwrap()
}

fn answer_of(bytes: &[u8]) -> Value {
    let content = JobId::from_nzb_bytes(bytes);
    json_of(&files::answer(
        &content,
        &parsed(bytes).files,
        Timestamp::from_secs(NOW),
    ))
}

mod request {
    use super::*;

    #[test]
    fn the_value_is_the_job_and_none_is_expects_one_parameter() {
        assert_eq!(
            request("mode=get_files&value=SABnzbd_nzo_63jseyib"),
            SabRequest::Files {
                value: "SABnzbd_nzo_63jseyib".to_owned()
            }
        );
        for query in ["mode=get_files", "mode=get_files&value="] {
            assert_eq!(
                request(query),
                SabRequest::Error(SabError::NoValue),
                "{query}"
            );
        }
    }

    #[test]
    fn a_value_that_is_no_id_is_still_asked_about_and_found_to_name_no_job() {
        for value in ["SABnzbd_nzo_nonexistent", "nope", "a,b", "..%2F..%2Fetc"] {
            let decoded = value.replace("%2F", "/");
            assert_eq!(
                request(&format!("mode=get_files&value={value}")),
                SabRequest::Files { value: decoded }
            );
        }
    }

    #[test]
    fn it_is_a_need_of_the_store_for_the_full_key_only() {
        let world = World::default();
        let params = Params::from_query(Some("mode=get_files&value=SABnzbd_nzo_63jseyib"));
        let plan = |presented| sab::plan(&params, presented, &Keys, &world.facts());
        assert!(matches!(
            plan(Presented::Key(KeyLevel::Full)),
            Plan::Needs {
                need: Need::Files { .. },
                ..
            }
        ));
        for presented in [
            Presented::Nothing,
            Presented::Wrong,
            Presented::Key(KeyLevel::Nzb),
        ] {
            assert!(
                matches!(plan(presented), Plan::Answer(denied) if denied.status() == axum::http::StatusCode::FORBIDDEN),
                "{presented:?}"
            );
        }
    }
}

mod answer {
    use super::*;

    #[test]
    fn a_file_is_filename_mbleft_mb_bytes_age_nzf_id_and_status_in_the_recorded_order() {
        let bytes = show("order");
        let content = JobId::from_nzb_bytes(&bytes);
        let answer = files::answer(&content, &parsed(&bytes).files, Timestamp::from_secs(NOW));
        let first = files::nzf_id(&content, 0);
        let second = files::nzf_id(&content, 1);
        assert_eq!(
            std::str::from_utf8(answer.body()).unwrap(),
            format!(
                r#"{{"files":[{{"filename":"Show.S01E01.720p.mkv","mbleft":"0.29","mb":"0.29","bytes":"305286.00","age":"1116d","nzf_id":"{first}","status":"active"}},{{"filename":"Show.S01E01.nfo","mbleft":"0.00","mb":"0.00","bytes":"1418.00","age":"1116d","nzf_id":"{second}","status":"active"}}]}}"#
            )
        );
    }

    #[test]
    fn mb_is_the_size_in_mebibytes_with_two_decimals_and_bytes_is_the_size_with_two_decimals() {
        let bytes = nzb(
            "sizes",
            &[
                File {
                    subject: "x - &quot;one.bin&quot; yEnc (1/1)",
                    date: None,
                    articles: &[1_048_576],
                },
                File {
                    subject: "x - &quot;two.bin&quot; yEnc (1/3)",
                    date: None,
                    articles: &[750_000, 750_000, 750_001],
                },
            ],
        );
        let listed = answer_of(&bytes);
        let entries = listed["files"].as_array().unwrap();
        assert_eq!(entries[0]["mb"], "1.00");
        assert_eq!(entries[0]["mbleft"], "1.00");
        assert_eq!(entries[0]["bytes"], "1048576.00");
        assert_eq!(entries[1]["mb"], "2.15");
        assert_eq!(entries[1]["bytes"], "2250001.00");
    }

    #[test]
    fn age_is_days_then_hours_then_minutes_and_a_date_that_is_missing_or_ahead_is_none() {
        let bytes = nzb(
            "ages",
            &[
                File {
                    subject: "x - &quot;days.bin&quot; yEnc (1/1)",
                    date: Some(NOW - 3 * 86_400 - 5),
                    articles: &[10],
                },
                File {
                    subject: "x - &quot;hours.bin&quot; yEnc (1/1)",
                    date: Some(NOW - 5 * 3_600 - 59),
                    articles: &[10],
                },
                File {
                    subject: "x - &quot;minutes.bin&quot; yEnc (1/1)",
                    date: Some(NOW - 12 * 60),
                    articles: &[10],
                },
                File {
                    subject: "x - &quot;undated.bin&quot; yEnc (1/1)",
                    date: None,
                    articles: &[10],
                },
                File {
                    subject: "x - &quot;future.bin&quot; yEnc (1/1)",
                    date: Some(NOW + 7 * 86_400),
                    articles: &[10],
                },
            ],
        );
        let ages: Vec<String> = answer_of(&bytes)["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["age"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(ages, ["3d", "5h", "12m", "0m", "0m"]);
    }

    #[test]
    fn a_date_at_either_end_of_the_range_is_no_age_and_no_panic() {
        let bytes = nzb(
            "extremes",
            &[
                File {
                    subject: "x - &quot;first.bin&quot; yEnc (1/1)",
                    date: Some(i64::MIN),
                    articles: &[10],
                },
                File {
                    subject: "x - &quot;last.bin&quot; yEnc (1/1)",
                    date: Some(i64::MAX),
                    articles: &[10],
                },
            ],
        );
        let ages: Vec<String> = answer_of(&bytes)["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["age"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(ages, ["0m", "0m"]);
    }

    #[test]
    fn a_subject_with_no_name_in_it_is_the_filename_as_it_stands() {
        let bytes = nzb(
            "nameless",
            &[File {
                subject: "just some words and no file",
                date: Some(NOW),
                articles: &[10],
            }],
        );
        assert_eq!(
            answer_of(&bytes)["files"][0]["filename"],
            "just some words and no file"
        );
    }

    #[test]
    fn every_file_is_active_and_the_list_keeps_the_order_of_the_nzb() {
        let bytes = nzb(
            "order",
            &[
                File {
                    subject: "x - &quot;c.bin&quot; yEnc (1/1)",
                    date: None,
                    articles: &[10],
                },
                File {
                    subject: "x - &quot;a.bin&quot; yEnc (1/1)",
                    date: None,
                    articles: &[10],
                },
                File {
                    subject: "x - &quot;b.bin&quot; yEnc (1/1)",
                    date: None,
                    articles: &[10],
                },
            ],
        );
        let listed = answer_of(&bytes);
        let names: Vec<&str> = listed["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["filename"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["c.bin", "a.bin", "b.bin"]);
        for entry in listed["files"].as_array().unwrap() {
            assert_eq!(entry["status"], "active");
        }
    }

    #[test]
    fn no_files_is_an_empty_list_and_nothing_else() {
        assert_eq!(
            std::str::from_utf8(files::none().body()).unwrap(),
            r#"{"files":[]}"#
        );
    }

    #[test]
    fn an_nzf_id_is_the_prefix_and_eight_of_a_to_z_and_0_to_9() {
        let content = JobId::from_nzb_bytes(b"a post");
        for index in 0..500 {
            let id = files::nzf_id(&content, index);
            let suffix = id.strip_prefix("SABnzbd_nzf_").expect(&id);
            assert_eq!(suffix.len(), 8, "{id}");
            assert!(
                suffix
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit()),
                "{id}"
            );
        }
    }

    #[test]
    fn an_nzf_id_is_the_same_for_the_same_file_of_the_same_content_every_time() {
        let content = JobId::from_nzb_bytes(b"a post");
        for index in [0, 1, 7, 4_000] {
            assert_eq!(
                files::nzf_id(&content, index),
                files::nzf_id(&content, index)
            );
        }
        // A client may keep an id across a restart and an upgrade, so the derivation is pinned:
        // SHA-256 of `nzf`, the content's digest and the index as 4 little-endian bytes, each of
        // the first 8 bytes taken modulo 36 into `a-z0-9`.
        assert_eq!(files::nzf_id(&content, 0), "SABnzbd_nzf_g4ucc7rk");
        assert_eq!(files::nzf_id(&content, 1), "SABnzbd_nzf_9mxpzxta");
        assert_eq!(files::nzf_id(&content, 7), "SABnzbd_nzf_cic2t3yy");
    }

    #[test]
    fn the_files_of_a_job_and_the_files_of_two_jobs_have_ids_of_their_own() {
        let one = JobId::from_nzb_bytes(b"a post");
        let other = JobId::from_nzb_bytes(b"another post");
        let ids: HashSet<String> = (0..300)
            .flat_map(|index| [files::nzf_id(&one, index), files::nzf_id(&other, index)])
            .collect();
        assert_eq!(ids.len(), 600);
    }
}

async fn open(dir: &TempDir) -> Store {
    Store::open(crate::common::lock(dir.path())).unwrap()
}

/// A job `n` with `bytes` as its NZB, waiting.
async fn add(store: &Store, n: u32, bytes: Vec<u8>) -> NzoId {
    let staged = store.stage(bytes).await.unwrap();
    store.add_job(new_job(nzo(n), staged)).await.unwrap();
    nzo(n)
}

fn failure() -> Failure {
    Failure {
        kind: FailKind::Incomplete,
        message: "it did not work".into(),
        storage: None,
        finished: Timestamp::from_secs(NOW),
        report: None,
    }
}

async fn files_of(store: &Store, id: &NzoId) -> Value {
    let answer = read::files(store, &Parses::default(), id, Timestamp::from_secs(NOW))
        .await
        .unwrap();
    json_of(&answer)
}

fn names(listed: &Value) -> Vec<String> {
    listed["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["filename"].as_str().unwrap().to_owned())
        .collect()
}

mod read_of_the_store {
    use super::*;

    #[tokio::test]
    async fn a_job_on_the_queue_lists_the_files_of_its_nzb() {
        let dir = TempDir::new("files-queued");
        let store = open(&dir).await;
        let bytes = show("queued");
        let id = add(&store, 1, bytes.clone()).await;
        let listed = files_of(&store, &id).await;
        assert_eq!(names(&listed), ["Show.S01E01.720p.mkv", "Show.S01E01.nfo"]);
        let content = JobId::from_nzb_bytes(&bytes);
        assert_eq!(
            listed["files"][0]["nzf_id"],
            files::nzf_id(&content, 0),
            "the id is the content's and the file's position"
        );
        assert_eq!(listed["files"][0]["age"], "1116d");
        store.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn a_paused_a_held_and_an_active_job_list_their_files_too() {
        let dir = TempDir::new("files-queue-states");
        let store = open(&dir).await;
        let paused = add(&store, 1, show("paused")).await;
        store.set_paused(&paused, true).await.unwrap();
        let held = add(&store, 2, show("held")).await;
        store
            .submit(&held, Timestamp::from_secs(NOW))
            .await
            .unwrap();
        store
            .hold(
                &held,
                Hold::Busy {
                    since: Timestamp::from_secs(NOW),
                    next_try: Timestamp::from_secs(NOW + 30),
                },
                Progress {
                    bytes_done: 0,
                    strikes: 0,
                },
            )
            .await
            .unwrap();
        let active = add(&store, 3, show("active")).await;
        store
            .submit(&active, Timestamp::from_secs(NOW))
            .await
            .unwrap();
        for id in [&paused, &held, &active] {
            assert_eq!(
                files_of(&store, id).await["files"]
                    .as_array()
                    .unwrap()
                    .len(),
                2,
                "{id}"
            );
        }
        store.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn a_job_the_server_is_moving_a_completed_a_failed_and_an_archived_job_have_none() {
        let dir = TempDir::new("files-history");
        let store = open(&dir).await;
        let now = Timestamp::from_secs(NOW);

        let moving = add(&store, 1, show("moving")).await;
        store.submit(&moving, now).await.unwrap();
        store
            .begin_moving(&moving, PostInput::default())
            .await
            .unwrap();

        let completed = add(&store, 2, show("completed")).await;
        store.submit(&completed, now).await.unwrap();
        store
            .begin_moving(&completed, PostInput::default())
            .await
            .unwrap();
        store
            .complete(
                &completed,
                fusenet_server::domain::Completion {
                    storage: "/data/complete/tv/Show".into(),
                    finished: now,
                    report: fusenet_server::domain::Report::default(),
                },
            )
            .await
            .unwrap();

        let failed = add(&store, 3, show("failed")).await;
        store.fail(&failed, failure()).await.unwrap();

        let archived = add(&store, 4, show("archived")).await;
        store.fail(&archived, failure()).await.unwrap();
        store
            .delete_history(
                std::slice::from_ref(&archived),
                fusenet_server::store::Removal::Archive,
            )
            .await
            .unwrap();

        for id in [&moving, &completed, &failed, &archived] {
            assert_eq!(files_of(&store, id).await, json!({"files": []}), "{id}");
        }
        store.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn a_job_that_is_still_fetching_its_nzb_has_none() {
        let dir = TempDir::new("files-grabbing");
        let store = open(&dir).await;
        store
            .add_grab(fusenet_server::store::NewGrab {
                nzo_id: nzo(1),
                name: "Fetching".into(),
                category: fusenet_server::domain::CategoryName::new("tv").unwrap(),
                priority: fusenet_server::domain::Priority::Normal,
                pp: fusenet_server::domain::Pp::UnpackDelete,
                script: None,
                paused: false,
                passwords: Vec::new(),
                shown_url: "https://indexer.example/get?id=1&apikey=".into(),
                fetch_url: fusenet_server::domain::FetchUrl::new(
                    "https://indexer.example/get?id=1&apikey=s3cret",
                    fusenet_server::domain::Credential::Nzb,
                ),
                added: Timestamp::from_secs(NOW),
            })
            .await
            .unwrap();
        assert_eq!(files_of(&store, &nzo(1)).await, json!({"files": []}));
        store.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn an_id_no_job_has_and_an_nzb_that_is_gone_or_damaged_have_none_and_no_error() {
        let dir = TempDir::new("files-missing");
        let store = open(&dir).await;
        assert_eq!(files_of(&store, &nzo(99)).await, json!({"files": []}));

        let gone_bytes = show("gone");
        let gone = add(&store, 1, gone_bytes.clone()).await;
        assert_eq!(
            files_of(&store, &gone).await["files"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        std::fs::remove_file(store.nzb_path(&JobId::from_nzb_bytes(&gone_bytes))).unwrap();
        assert_eq!(files_of(&store, &gone).await, json!({"files": []}));

        let damaged_bytes = show("damaged");
        let damaged = add(&store, 2, damaged_bytes.clone()).await;
        std::fs::write(
            store.nzb_path(&JobId::from_nzb_bytes(&damaged_bytes)),
            b"<nzb><file",
        )
        .unwrap();
        assert_eq!(files_of(&store, &damaged).await, json!({"files": []}));
        store.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn two_jobs_of_one_nzb_list_the_same_ids_and_a_second_read_lists_them_again() {
        let dir = TempDir::new("files-same-content");
        let store = open(&dir).await;
        let bytes = show("twice");
        let one = add(&store, 1, bytes.clone()).await;
        let two = add(&store, 2, bytes).await;
        let first = files_of(&store, &one).await;
        assert_eq!(first, files_of(&store, &one).await);
        assert_eq!(first, files_of(&store, &two).await);
        store.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn a_read_is_one_of_the_two_parses_the_server_allows_at_once() {
        let dir = TempDir::new("files-parse-limit");
        let store = open(&dir).await;
        let id = add(&store, 1, show("limit")).await;
        let parses = Parses::default();

        let (started, mut running) = tokio::sync::mpsc::unbounded_channel::<()>();
        let mut releases = Vec::new();
        let mut holders = Vec::new();
        for _ in 0..2 {
            let (release, wait) = mpsc::channel::<()>();
            let started = started.clone();
            let parses = parses.clone();
            releases.push(release);
            holders.push(tokio::spawn(async move {
                parses
                    .run(move || {
                        started.send(()).unwrap();
                        let _ = wait.recv();
                    })
                    .await
            }));
        }
        running.recv().await.unwrap();
        running.recv().await.unwrap();

        let mut read = Box::pin(read::files(&store, &parses, &id, Timestamp::from_secs(NOW)));
        assert!(
            matches!(poll_once(&mut read).await, Poll::Pending),
            "both places are held"
        );
        for release in releases {
            release.send(()).unwrap();
        }
        let answer = read.await.unwrap();
        assert_eq!(json_of(&answer)["files"].as_array().unwrap().len(), 2);
        for holder in holders {
            holder.await.unwrap();
        }
        store.shutdown().await.unwrap();
    }
}
