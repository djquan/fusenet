//! The add path of the SABnzbd API through the running binary, with no news server: an NZB
//! added by upload or by link lands as a waiting row that the queue shows, with the answers
//! SABnzbd 4.5.4 gives. The links are served by a real listener on a loopback socket.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::io::Write;

use flate2::Compression;
use flate2::write::GzEncoder;
use rusqlite::Connection;
use std::time::{Duration, Instant};
use support::json::Json;

use support::origin::{Origin, Page};
use support::serve::{Opts, Req, Serve};

/// An NZB with one file of two articles. `tag` makes its bytes, and so its content, its own.
fn nzb(tag: &str, title: Option<&str>) -> Vec<u8> {
    let head = title.map_or_else(String::new, |title| {
        format!("<head><meta type=\"title\">{title}</meta></head>")
    });
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <nzb xmlns=\"http://www.newzbin.com/DTD/2003/nzb\">{head}\
         <file poster=\"a@b.test\" date=\"1\" subject=\"{tag} - &quot;{tag}.bin&quot; yEnc (1/2)\">\
         <groups><group>alt.binaries.test</group></groups>\
         <segments><segment bytes=\"1000\" number=\"1\">{tag}.1@x.test</segment>\
         <segment bytes=\"500\" number=\"2\">{tag}.2@x.test</segment></segments></file></nzb>\n"
    )
    .into_bytes()
}

fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(bytes).unwrap();
    encoder.finish().unwrap()
}

const BOUNDARY: &str = "----fusenettest";

/// A POST to `path` with a multipart body of `(field, file name, bytes)` file parts and
/// `(field, value)` fields.
fn multipart(path: &str, files: &[(&str, &str, &[u8])], fields: &[(&str, &str)]) -> Req {
    let mut body = Vec::new();
    for (name, value) in fields {
        body.extend_from_slice(
            format!(
                "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
            )
            .as_bytes(),
        );
    }
    for (field, file_name, bytes) in files {
        body.extend_from_slice(
            format!(
                "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"{field}\"; \
                 filename=\"{file_name}\"\r\nContent-Type: application/x-nzb\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(bytes);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{BOUNDARY}--\r\n").as_bytes());
    Req::post(path)
        .header(
            "Content-Type",
            &format!("multipart/form-data; boundary={BOUNDARY}"),
        )
        .body(body)
}

/// A server with no news server, and two categories.
async fn start(name: &str, extra: &str) -> Serve {
    let config = format!(
        "work_dir = \"~/incomplete\"\n\n[web]\nlisten = \"{{listen}}\"\n\n\
         [downloads]\ncomplete_dir = \"~/complete\"\n{extra}\n\
         [[category]]\nname = \"tv\"\ndir = \"tv\"\n\n[[category]]\nname = \"movies\"\ndir = \"movies\"\n"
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

/// A call to the SABnzbd API with a key, as JSON.
async fn api(serve: &Serve, query: &str, key: &str) -> Json {
    let response = serve
        .get(&format!("/api?{query}&apikey={key}&output=json"))
        .await;
    assert_eq!(response.status, 200, "{query}: {}", response.text());
    response.json()
}

/// An upload with `query`, answered as JSON.
async fn upload(serve: &Serve, query: &str, key: &str, files: &[(&str, &str, &[u8])]) -> Json {
    let path = format!("/api?{query}&apikey={key}&output=json");
    let response = serve.send(&multipart(&path, files, &[])).await;
    assert_eq!(response.status, 200, "{query}: {}", response.text());
    response.json()
}

/// The one id a successful add answers.
fn added(answer: &Json) -> String {
    assert!(answer.get("status").bool(), "{answer:?}");
    let ids = answer.get("nzo_ids").arr();
    assert_eq!(ids.len(), 1, "{answer:?}");
    ids[0].str().to_owned()
}

fn slot<'a>(queue: &'a Json, id: &str) -> &'a Json {
    queue
        .get("queue")
        .get("slots")
        .arr()
        .iter()
        .find(|slot| slot.get("nzo_id").str() == id)
        .unwrap_or_else(|| panic!("{id} is not in {queue:?}"))
}

/// The columns of a job's row, read from the database the way another tool would.
fn row(serve: &Serve, id: &str) -> (String, String, String, String) {
    let conn = Connection::open(serve.data_dir().join("fusenet.db")).unwrap();
    conn.query_row(
        "SELECT phase, COALESCE(output_dir, ''), COALESCE(folder, ''), name FROM job \
         WHERE nzo_id = ?1",
        [id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )
    .unwrap()
}

fn nzb_files(serve: &Serve) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(serve.data_dir().join("nzb"))
        .unwrap()
        .filter_map(|entry| {
            let name = entry.unwrap().file_name().into_string().unwrap();
            name.ends_with(".nzb").then_some(name)
        })
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn an_upload_lands_as_a_waiting_row_that_the_queue_shows_and_says_why_it_waits() {
    let serve = start("add-upload", "").await;
    let bytes = nzb("show", None);
    let answer = upload(
        &serve,
        "mode=addfile&cat=tv&priority=-100",
        &serve.key("nzb_key"),
        &[("name", "Show.S01E01.720p.nzb", &bytes)],
    )
    .await;
    let id = added(&answer);
    assert!(id.starts_with("SABnzbd_nzo_") && id.len() == 20, "{id}");

    let queue = api(&serve, "mode=queue", &serve.key("api_key")).await;
    let slot = slot(&queue, &id);
    assert_eq!(slot.get("filename").str(), "Show.S01E01.720p");
    assert_eq!(slot.get("cat").str(), "tv");
    assert_eq!(slot.get("status").str(), "Queued");
    assert_eq!(slot.get("priority").str(), "Normal");
    assert_eq!(slot.get("size").str(), "1 KB");
    let labels: Vec<&str> = slot.get("labels").arr().iter().map(Json::str).collect();
    assert_eq!(labels, ["HELD: no news server configured"]);
    assert_eq!(queue.get("queue").get("noofslots").uint(), 1);

    let (phase, output_dir, folder, name) = row(&serve, &id);
    assert_eq!(
        (phase.as_str(), folder.as_str(), name.as_str()),
        ("waiting", "Show.S01E01.720p", "Show.S01E01.720p")
    );
    assert!(output_dir.ends_with("/complete/tv"), "{output_dir}");
    assert_eq!(nzb_files(&serve).len(), 1);
}

/// Polls `check` on the queue until it holds, or panics after 20 s.
async fn until_queue(serve: &Serve, what: &str, check: impl Fn(&Json) -> bool) -> Json {
    let key = serve.key("api_key");
    let started = Instant::now();
    loop {
        let queue = api(serve, "mode=queue", &key).await;
        if check(&queue) {
            return queue;
        }
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "{what}: {queue:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn labels(slot: &Json) -> Vec<&str> {
    slot.get("labels").arr().iter().map(Json::str).collect()
}

mod add_by_upload {
    use super::*;

    #[tokio::test]
    async fn the_answer_is_exactly_the_recorded_shape_with_a_fresh_id() {
        let serve = start("add-answer", "").await;
        let bytes = nzb("answer", None);
        let path = format!(
            "/api?mode=addfile&cat=tv&priority=-100&apikey={}&output=json",
            serve.key("nzb_key")
        );
        let response = serve
            .send(&multipart(&path, &[("name", "Show.nzb", &bytes)], &[]))
            .await;
        assert_eq!(response.status, 200);
        assert_eq!(
            response.header("content-type"),
            Some("application/json;charset=UTF-8")
        );
        let text = response.text();
        let id = text
            .strip_prefix("{\"status\":true,\"nzo_ids\":[\"SABnzbd_nzo_")
            .and_then(|rest| rest.strip_suffix("\"]}"))
            .unwrap_or_else(|| panic!("{text}"));
        assert_eq!(id.len(), 8);
        assert!(
            id.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        );
    }

    #[tokio::test]
    async fn the_nzbfile_part_is_taken_as_the_name_part_is_and_the_name_part_comes_first() {
        let serve = start("add-nzbfile", "").await;
        let key = serve.key("nzb_key");
        let a = nzb("nzbfile", None);
        let b = nzb("name-part", None);
        let one = added(
            &upload(
                &serve,
                "mode=addfile",
                &key,
                &[("nzbfile", "Headphones.nzb", &a)],
            )
            .await,
        );
        let both = added(
            &upload(
                &serve,
                "mode=addfile",
                &key,
                &[("nzbfile", "Second.nzb", &a), ("name", "First.nzb", &b)],
            )
            .await,
        );
        let queue = api(&serve, "mode=queue", &serve.key("api_key")).await;
        assert_eq!(slot(&queue, &one).get("filename").str(), "Headphones");
        assert_eq!(slot(&queue, &both).get("filename").str(), "First");
        let other = upload(&serve, "mode=addfile", &key, &[("file", "Other.nzb", &a)]).await;
        assert_eq!(other.get("error").str(), "expects one parameter");
    }

    #[tokio::test]
    async fn a_gzip_upload_lands_unzipped_and_the_name_loses_both_extensions() {
        let serve = start("add-gzip", "").await;
        let bytes = nzb("gzip", None);
        let id = added(
            &upload(
                &serve,
                "mode=addfile",
                &serve.key("nzb_key"),
                &[("name", "Zipped.Show.nzb.gz", &gzip(&bytes))],
            )
            .await,
        );
        let queue = api(&serve, "mode=queue", &serve.key("api_key")).await;
        assert_eq!(slot(&queue, &id).get("filename").str(), "Zipped.Show");
        let files = nzb_files(&serve);
        assert_eq!(files.len(), 1);
        assert_eq!(
            std::fs::read(serve.data_dir().join("nzb").join(&files[0])).unwrap(),
            bytes
        );
        assert_eq!(row(&serve, &id).0, "waiting");
    }

    #[tokio::test]
    async fn nzbname_password_category_priority_and_pp_are_what_the_client_said() {
        let serve = start("add-params", "").await;
        let id = added(
            &upload(
                &serve,
                "mode=addfile&nzbname=Given.Name%20%7B%7Bs3cret%7D%7D&cat=MOVIES&priority=1&pp=1&password=hunter2",
                &serve.key("nzb_key"),
                &[("name", "File.Name.nzb", &nzb("params", Some("Title")))],
            )
            .await,
        );
        let queue = api(&serve, "mode=queue", &serve.key("api_key")).await;
        let slot = slot(&queue, &id);
        assert_eq!(slot.get("filename").str(), "Given.Name");
        assert_eq!(slot.get("cat").str(), "movies");
        assert_eq!(slot.get("priority").str(), "High");
        assert_eq!(slot.get("unpackopts").str(), "1");
        assert_eq!(slot.get("password").str(), "hunter2");
        let (_, output_dir, folder, _) = row(&serve, &id);
        assert!(output_dir.ends_with("/complete/movies"), "{output_dir}");
        assert_eq!(folder, "Given.Name");
    }

    #[tokio::test]
    async fn priority_minus_two_adds_the_job_paused_and_an_unknown_category_is_the_default() {
        let serve = start("add-paused", "").await;
        let id = added(
            &upload(
                &serve,
                "mode=addfile&cat=nosuchcat&priority=-2",
                &serve.key("nzb_key"),
                &[("name", "Paused.nzb", &nzb("paused", None))],
            )
            .await,
        );
        let queue = api(&serve, "mode=queue", &serve.key("api_key")).await;
        let slot = slot(&queue, &id);
        assert_eq!(slot.get("status").str(), "Paused");
        assert_eq!(slot.get("priority").str(), "Normal");
        assert_eq!(slot.get("cat").str(), "*");
        assert_eq!(queue.get("queue").get("noofslots").uint(), 1);
        assert_eq!(queue.get("queue").get("noofslots_total").uint(), 0);
        assert!(row(&serve, &id).1.ends_with("/complete"));
    }

    #[tokio::test]
    async fn a_file_that_is_no_nzb_answers_false_with_no_ids_and_leaves_no_row_and_no_file() {
        let serve = start("add-garbage", "").await;
        let key = serve.key("nzb_key");
        for (name, bytes) in [
            ("junk.nzb", b"box1\n".to_vec()),
            ("empty.nzb", Vec::new()),
            ("cut.nzb.gz", gzip(&nzb("cut", None))[..24].to_vec()),
        ] {
            let answer = upload(&serve, "mode=addfile", &key, &[("name", name, &bytes)]).await;
            assert_eq!(*answer.get("status"), Json::Bool(false), "{name}");
            assert!(answer.get("nzo_ids").arr().is_empty(), "{name}");
        }
        let queue = api(&serve, "mode=queue", &serve.key("api_key")).await;
        assert_eq!(queue.get("queue").get("noofslots").uint(), 0);
        assert!(nzb_files(&serve).is_empty());
        let tmp = std::fs::read_dir(serve.data_dir().join("nzb/tmp"))
            .unwrap()
            .count();
        assert_eq!(tmp, 0, "nothing is left half added");
    }

    #[tokio::test]
    async fn a_request_with_no_file_is_one_parameter_too_few_and_a_bad_key_is_the_403_of_4_5_4() {
        let serve = start("add-refused", "").await;
        let key = serve.key("nzb_key");
        let empty = serve
            .send(&Req::post(&format!(
                "/api?mode=addfile&apikey={key}&output=json"
            )))
            .await;
        assert_eq!(empty.status, 200);
        assert_eq!(
            empty.text(),
            r#"{"status":false,"error":"expects one parameter"}"#
        );
        let bytes = nzb("refused", None);
        for (query, body) in [
            ("mode=addfile", "API Key Required"),
            ("mode=addfile&apikey=wrong", "API Key Incorrect"),
            ("mode=addfile&apikey=feedfeed", "API Key Incorrect"),
        ] {
            let path = format!("/api?{query}&output=json");
            let response = serve
                .send(&multipart(&path, &[("name", "x.nzb", &bytes)], &[]))
                .await;
            assert_eq!(response.status, 403, "{query}");
            assert_eq!(response.text(), body, "{query}");
        }
        assert!(nzb_files(&serve).is_empty());
    }

    #[tokio::test]
    async fn the_nzb_key_adds_but_cannot_read_the_queue_or_the_history() {
        let serve = start("add-nzb-key-only", "").await;
        let key = serve.key("nzb_key");
        for mode in ["queue", "history"] {
            let response = serve
                .get(&format!("/api?mode={mode}&apikey={key}&output=json"))
                .await;
            assert_eq!(response.status, 403, "{mode}");
            assert_eq!(response.text(), "API Key Incorrect");
        }
    }

    #[tokio::test]
    async fn jobs_that_want_a_name_get_numbered_folders_and_each_nzb_is_one_file() {
        let serve = start("add-numbering", "").await;
        let key = serve.key("nzb_key");
        let mut folders = Vec::new();
        for n in 0..4 {
            let id = added(
                &upload(
                    &serve,
                    "mode=addfile&cat=tv",
                    &key,
                    &[("name", "Same.Name.nzb", &nzb(&format!("n{n}"), None))],
                )
                .await,
            );
            folders.push(row(&serve, &id).2);
        }
        assert_eq!(
            folders,
            ["Same.Name", "Same.Name.1", "Same.Name.2", "Same.Name.3"]
        );
        assert_eq!(nzb_files(&serve).len(), 4);
        // The same bytes again are another job in another folder, sharing the one file.
        let again = nzb("n0", None);
        let id = added(
            &upload(
                &serve,
                "mode=addfile&cat=tv",
                &key,
                &[("name", "Same.Name.nzb", &again)],
            )
            .await,
        );
        assert_eq!(row(&serve, &id).2, "Same.Name.4");
        assert_eq!(nzb_files(&serve).len(), 4);
    }

    #[tokio::test]
    async fn eight_uploads_at_once_each_get_a_folder_and_an_id_of_their_own() {
        let serve = std::sync::Arc::new(start("add-concurrent", "").await);
        let mut tasks = Vec::new();
        for n in 0..8 {
            let serve = std::sync::Arc::clone(&serve);
            tasks.push(tokio::spawn(async move {
                let key = serve.key("nzb_key");
                added(
                    &upload(
                        &serve,
                        "mode=addfile&cat=tv",
                        &key,
                        &[("name", "Race.nzb", &nzb(&format!("race{n}"), None))],
                    )
                    .await,
                )
            }));
        }
        let mut ids = Vec::new();
        for task in tasks {
            ids.push(task.await.unwrap());
        }
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), 8);
        let mut folders: Vec<String> = ids.iter().map(|id| row(&serve, id).2).collect();
        folders.sort();
        let mut expected: Vec<String> = std::iter::once("Race".to_owned())
            .chain((1..8).map(|n| format!("Race.{n}")))
            .collect();
        expected.sort();
        assert_eq!(folders, expected);
    }

    #[tokio::test]
    async fn a_waiting_job_survives_a_restart_with_the_same_id_and_the_same_folder() {
        let mut serve = start("add-restart", "").await;
        let id = added(
            &upload(
                &serve,
                "mode=addfile&cat=tv",
                &serve.key("nzb_key"),
                &[("name", "Survivor.nzb", &nzb("survivor", None))],
            )
            .await,
        );
        assert!(serve.stop().await.success());
        serve.restart().await;
        let queue = api(&serve, "mode=queue", &serve.key("api_key")).await;
        assert_eq!(slot(&queue, &id).get("filename").str(), "Survivor");
        assert_eq!(row(&serve, &id).2, "Survivor");
        assert_eq!(nzb_files(&serve).len(), 1);
    }
}

const ALLOW_LOCAL: &str = "addurl_allowed_hosts = [\"127.0.0.1\"]\n";

/// The answer of a link added by `mode=addurl` in the query, with an empty POST body, as
/// Prowlarr and NZBHydra2 send it.
async fn add_link(serve: &Serve, key: &str, link: &str, extra: &str) -> Json {
    let query = format!(
        "mode=addurl&name={}{extra}&apikey={key}&output=json",
        urlencode(link)
    );
    let response = serve.send(&Req::post(&format!("/api?{query}"))).await;
    assert_eq!(response.status, 200, "{}", response.text());
    response.json()
}

fn urlencode(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                char::from(b).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

async fn history(serve: &Serve, query: &str) -> Json {
    api(
        serve,
        &format!("mode=history&{query}"),
        &serve.key("api_key"),
    )
    .await
}

/// Waits for the history to list `id`, and gives its slot.
async fn failed_slot(serve: &Serve, id: &str) -> Json {
    let started = Instant::now();
    loop {
        let history = history(serve, "").await;
        if let Some(slot) = history
            .get("history")
            .get("slots")
            .arr()
            .iter()
            .find(|slot| slot.get("nzo_id").str() == id)
        {
            return slot.clone();
        }
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "{id} never failed"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn serving(bytes: Vec<u8>) -> Origin {
    let origin = futures_free_block(Origin::start());
    origin.set("/release.nzb", Page::ok(bytes));
    origin
}

/// Runs a future to its end from a test that is not async, for setup that needs no more.
fn futures_free_block<T>(future: impl std::future::Future<Output = T>) -> T {
    tokio::task::block_in_place(|| tokio::runtime::Handle::current().block_on(future))
}

mod add_by_link {
    use super::*;

    #[tokio::test(flavor = "multi_thread")]
    async fn an_empty_post_with_everything_in_the_query_adds_a_job_that_waits_when_fetched() {
        let origin = serving(nzb("prowlarr", Some("Its Title")));
        let serve = start("link-prowlarr", ALLOW_LOCAL).await;
        let answer = add_link(
            &serve,
            &serve.key("nzb_key"),
            &origin.url("/release.nzb?apikey=SECRETKEY123"),
            "&nzbname=From.Prowlarr&cat=tv&priority=-100",
        )
        .await;
        let id = added(&answer);
        let queue =
            until_queue(&serve, "the NZB arrives", |queue| {
                queue.get("queue").get("slots").arr().iter().any(|slot| {
                    slot.get("nzo_id").str() == id && slot.get("status").str() == "Queued"
                })
            })
            .await;
        let slot = slot(&queue, &id);
        assert_eq!(slot.get("filename").str(), "From.Prowlarr");
        assert_eq!(slot.get("cat").str(), "tv");
        assert_eq!(labels(slot), ["HELD: no news server configured"]);
        let (phase, output_dir, folder, _) = row(&serve, &id);
        assert_eq!(
            (phase.as_str(), folder.as_str()),
            ("waiting", "From.Prowlarr")
        );
        assert!(output_dir.ends_with("/complete/tv"));
        let seen = origin.requests();
        assert_eq!(seen, ["GET /release.nzb?apikey=SECRETKEY123 HTTP/1.1"]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_form_body_as_mylar_sends_it_and_a_plain_get_add_the_same_job() {
        let origin = serving(nzb("forms", None));
        let serve = start("link-forms", ALLOW_LOCAL).await;
        let key = serve.key("api_key");
        let link = origin.url("/release.nzb");
        let form = Req::post("/api").form(&[
            ("mode", "addurl"),
            ("name", &link),
            ("nzbname", "Form.Body.Add"),
            ("apikey", &key),
            ("output", "json"),
            ("priority", "-2"),
        ]);
        let response = serve.send(&form).await;
        assert_eq!(response.status, 200);
        let by_form = added(&response.json());
        let by_get = added(
            &api(
                &serve,
                &format!(
                    "mode=addurl&name={}&nzbname=From.Url.Get&priority=-2",
                    urlencode(&link)
                ),
                &key,
            )
            .await,
        );
        let queue = until_queue(&serve, "both arrive", |queue| {
            queue
                .get("queue")
                .get("slots")
                .arr()
                .iter()
                .all(|slot| slot.get("status").str() == "Paused")
                && queue.get("queue").get("noofslots").uint() == 2
        })
        .await;
        assert_eq!(
            slot(&queue, &by_form).get("filename").str(),
            "Form.Body.Add"
        );
        assert_eq!(slot(&queue, &by_get).get("filename").str(), "From.Url.Get");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_gzip_nzb_at_a_link_is_stored_unzipped_and_named_by_its_file() {
        let bytes = nzb("gzlink", None);
        let origin = Origin::start().await;
        origin.set("/Zipped.Link.nzb.gz", Page::ok(gzip(&bytes)));
        let serve = start("link-gzip", ALLOW_LOCAL).await;
        let id = added(
            &add_link(
                &serve,
                &serve.key("api_key"),
                &origin.url("/Zipped.Link.nzb.gz"),
                "",
            )
            .await,
        );
        until_queue(&serve, "fetched", |queue| {
            queue.get("queue").get("slots").arr().iter().any(|slot| {
                slot.get("nzo_id").str() == id && slot.get("filename").str() == "Zipped.Link"
            })
        })
        .await;
        let files = nzb_files(&serve);
        assert_eq!(
            std::fs::read(serve.data_dir().join("nzb").join(&files[0])).unwrap(),
            bytes
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_link_that_is_slow_shows_a_grabbing_slot_with_no_key_in_it_and_then_a_queued_one() {
        let origin = Origin::start().await;
        origin.set(
            "/slow.nzb",
            Page::ok(nzb("slow", None)).delayed(Duration::from_millis(1500)),
        );
        let serve = start("link-slow", ALLOW_LOCAL).await;
        let key = serve.key("api_key");
        let link = origin.url("/slow.nzb?apikey=SECRETKEY123&id=7");
        let id = added(&add_link(&serve, &key, &link, "&cat=tv&priority=2&password=pw1").await);
        let queue = api(&serve, "mode=queue", &key).await;
        let grabbing = slot(&queue, &id);
        assert_eq!(grabbing.get("status").str(), "Grabbing");
        assert_eq!(
            grabbing.get("filename").str(),
            format!(
                "Trying to fetch NZB from {}",
                origin.url("/slow.nzb?apikey=&id=7")
            )
        );
        assert_eq!(
            grabbing.get("priority").str(),
            "Force",
            "a string, as every priority is"
        );
        assert_eq!(grabbing.get("cat").str(), "tv");
        assert_eq!(grabbing.get("password").str(), "pw1");
        assert_eq!(grabbing.get("size").str(), "0 B");
        assert_eq!(grabbing.get("timeleft").str(), "0:00:00");
        assert!(!queue_text(&serve, &key).await.contains("SECRETKEY123"));
        assert_eq!(row(&serve, &id).0, "grabbing");
        assert_eq!(queue.get("queue").get("noofslots").uint(), 1);

        until_queue(&serve, "the NZB arrives", |queue| {
            slot_status(queue, &id) == Some("Queued")
        })
        .await;
        let (phase, ..) = row(&serve, &id);
        assert_eq!(phase, "waiting");
    }

    async fn queue_text(serve: &Serve, key: &str) -> String {
        serve
            .get(&format!("/api?mode=queue&apikey={key}&output=json"))
            .await
            .text()
    }

    fn slot_status<'a>(queue: &'a Json, id: &str) -> Option<&'a str> {
        queue
            .get("queue")
            .get("slots")
            .arr()
            .iter()
            .find(|slot| slot.get("nzo_id").str() == id)
            .map(|slot| slot.get("status").str())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_link_that_answers_404_ends_as_failed_at_once_in_the_history_with_its_key_blanked() {
        let origin = Origin::start().await;
        let serve = start("link-404", ALLOW_LOCAL).await;
        let id = added(
            &add_link(
                &serve,
                &serve.key("api_key"),
                &origin.url("/missing.nzb?apikey=SECRETKEY123"),
                "&cat=tv",
            )
            .await,
        );
        let slot = failed_slot(&serve, &id).await;
        assert_eq!(slot.get("status").str(), "Failed");
        assert_eq!(
            slot.get("fail_message").str(),
            "the server answered 404 Not Found"
        );
        assert_eq!(slot.get("storage"), &Json::Null);
        assert_eq!(slot.get("path").str(), "");
        assert_eq!(slot.get("bytes").uint(), 0);
        assert_eq!(slot.get("category").str(), "tv");
        assert_eq!(slot.get("url").str(), origin.url("/missing.nzb?apikey="));
        assert_eq!(slot.get("retry"), &Json::Bool(true));
        assert_eq!(origin.requests().len(), 1);
        let queue = api(&serve, "mode=queue", &serve.key("api_key")).await;
        assert_eq!(queue.get("queue").get("noofslots").uint(), 0);
        assert!(!serve.log().contains("SECRETKEY123"));
        assert!(!serve.stderr_text().contains("SECRETKEY123"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_answer_that_is_no_nzb_fails_the_job_and_says_so() {
        let origin = Origin::start().await;
        origin.set("/page.nzb", Page::ok(b"<html>log in</html>".to_vec()));
        let serve = start("link-html", ALLOW_LOCAL).await;
        let id =
            added(&add_link(&serve, &serve.key("api_key"), &origin.url("/page.nzb"), "").await);
        let slot = failed_slot(&serve, &id).await;
        assert!(
            slot.get("fail_message").str().starts_with("not an NZB: "),
            "{slot:?}"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_link_that_asks_for_a_wait_is_shown_waiting_between_tries() {
        let origin = Origin::start().await;
        origin.set("/busy.nzb", Page::status(503));
        let serve = start("link-wait", ALLOW_LOCAL).await;
        let key = serve.key("api_key");
        let id = added(&add_link(&serve, &key, &origin.url("/busy.nzb"), "").await);
        let queue = until_queue(&serve, "a wait is shown", |queue| {
            queue
                .get("queue")
                .get("slots")
                .arr()
                .iter()
                .any(|slot| !labels(slot).is_empty())
        })
        .await;
        let slot = slot(&queue, &id);
        assert_eq!(slot.get("status").str(), "Grabbing");
        let wait = labels(slot);
        assert_eq!(wait.len(), 1);
        let seconds: u64 = wait[0]
            .strip_prefix("WAIT ")
            .and_then(|rest| rest.strip_suffix(" sec"))
            .unwrap_or_else(|| panic!("{wait:?}"))
            .parse()
            .unwrap();
        assert!((1..=10).contains(&seconds), "{seconds}");
        assert_eq!(origin.requests().len(), 1);
    }
}

mod addresses {
    use super::*;

    #[tokio::test(flavor = "multi_thread")]
    async fn the_nzb_key_is_refused_every_spelling_of_this_machine_and_the_listener_hears_nothing()
    {
        let origin = serving(nzb("ssrf", None));
        let serve = start("ssrf-nzb-key", "").await;
        let key = serve.key("nzb_key");
        let port = origin.addr.port();
        let mut ids = Vec::new();
        for host in [
            "127.0.0.1".to_owned(),
            "2130706433".to_owned(),
            "0x7f.1".to_owned(),
            "0177.0.0.1".to_owned(),
            "127.1".to_owned(),
            "localhost".to_owned(),
            "[::1]".to_owned(),
            "[::ffff:127.0.0.1]".to_owned(),
            "0.0.0.0".to_owned(),
            "169.254.169.254".to_owned(),
        ] {
            let link = format!("http://{host}:{port}/release.nzb");
            let id = added(&add_link(&serve, &key, &link, "").await);
            ids.push((host, id));
        }
        for (host, id) in &ids {
            let slot = failed_slot(&serve, id).await;
            let message = slot.get("fail_message").str();
            assert!(
                message.contains("is a private address")
                    || message.contains("is an address that is never reached"),
                "{host}: {message}"
            );
            if message.contains("private") {
                assert!(
                    message.contains("addurl_allowed_hosts"),
                    "{host}: {message}"
                );
            }
        }
        assert_eq!(origin.connections(), 0, "the listener was touched");
        assert!(origin.requests().is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_full_key_reaches_this_machine_and_so_does_the_nzb_key_for_a_host_the_file_lists() {
        let origin = serving(nzb("allowed", None));
        let serve = start("ssrf-allowed", "").await;
        let id = added(
            &add_link(
                &serve,
                &serve.key("api_key"),
                &origin.url("/release.nzb"),
                "",
            )
            .await,
        );
        until_queue(&serve, "the full key fetches", |queue| {
            queue
                .get("queue")
                .get("slots")
                .arr()
                .iter()
                .any(|slot| slot.get("nzo_id").str() == id && slot.get("status").str() == "Queued")
        })
        .await;
        assert_eq!(origin.requests().len(), 1);

        let listed = serving(nzb("listed", None));
        let serve = start("ssrf-listed", ALLOW_LOCAL).await;
        let id = added(
            &add_link(
                &serve,
                &serve.key("nzb_key"),
                &listed.url("/release.nzb"),
                "",
            )
            .await,
        );
        until_queue(&serve, "the nzb key fetches", |queue| {
            queue
                .get("queue")
                .get("slots")
                .arr()
                .iter()
                .any(|slot| slot.get("nzo_id").str() == id && slot.get("status").str() == "Queued")
        })
        .await;
        assert_eq!(listed.requests().len(), 1);
    }

    /// Adds a link that answers only after 120 s, kills the server while it waits, and starts it
    /// again with a link that answers at once. Gives the queue once the job left `Grabbing`, and
    /// how many requests the origin saw.
    async fn a_link_that_a_kill_interrupts(
        name: &str,
        key: &str,
        extra: &str,
    ) -> (Json, String, usize) {
        let origin = Origin::start().await;
        origin.set(
            "/release.nzb",
            Page::ok(nzb("restarted", None)).delayed(Duration::from_secs(120)),
        );
        let mut serve = start(name, extra).await;
        let id = added(&add_link(&serve, &serve.key(key), &origin.url("/release.nzb"), "").await);
        let started = Instant::now();
        while origin.requests().is_empty() {
            assert!(
                started.elapsed() < Duration::from_secs(20),
                "no fetch began"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        serve.kill().await;
        origin.set("/release.nzb", Page::ok(nzb("restarted", None)));
        serve.restart().await;
        let queue =
            until_queue(&serve, "the restarted fetch ends", |queue| {
                queue.get("queue").get("slots").arr().iter().any(|slot| {
                    slot.get("nzo_id").str() == id && slot.get("status").str() == "Queued"
                })
            })
            .await;
        (queue, id, origin.requests().len())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_link_that_was_being_fetched_when_the_server_died_is_fetched_after_the_restart() {
        let (queue, id, requests) =
            a_link_that_a_kill_interrupts("grab-restart", "nzb_key", ALLOW_LOCAL).await;
        assert_eq!(slot(&queue, &id).get("filename").str(), "release");
        assert_eq!(requests, 2, "one try before the kill, one after");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_link_added_with_the_full_key_is_fetched_with_the_full_keys_reach_after_a_restart() {
        let (queue, id, requests) =
            a_link_that_a_kill_interrupts("ssrf-restart", "api_key", "").await;
        assert_eq!(slot(&queue, &id).get("filename").str(), "release");
        assert_eq!(
            requests, 2,
            "the second try reached a loopback origin that only the full key may reach"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_scheme_that_is_not_http_or_text_that_is_no_link_fails_the_job_with_no_connection() {
        let origin = Origin::start().await;
        let serve = start("ssrf-schemes", ALLOW_LOCAL).await;
        let key = serve.key("api_key");
        for link in [
            "file:///etc/passwd".to_owned(),
            "ftp://127.0.0.1/x.nzb".to_owned(),
            "gopher://127.0.0.1/x".to_owned(),
            "not a link".to_owned(),
            format!(
                "javascript:fetch('http://127.0.0.1:{}/')",
                origin.addr.port()
            ),
        ] {
            let id = added(&add_link(&serve, &key, &link, "").await);
            let slot = failed_slot(&serve, &id).await;
            assert_eq!(slot.get("status").str(), "Failed", "{link}");
            assert!(!slot.get("fail_message").str().is_empty(), "{link}");
        }
        assert_eq!(origin.connections(), 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_request_for_the_link_with_no_name_is_one_parameter_too_few() {
        let serve = start("link-no-name", "").await;
        let response = serve
            .get(&format!(
                "/api?mode=addurl&apikey={}&output=json",
                serve.key("nzb_key")
            ))
            .await;
        assert_eq!(
            response.text(),
            r#"{"status":false,"error":"expects one parameter"}"#
        );
    }
}

mod queue_and_history {
    use super::*;

    #[tokio::test]
    async fn an_empty_server_answers_an_empty_queue_and_an_empty_history_with_every_field() {
        let serve = start("lists-empty", "").await;
        let key = serve.key("api_key");
        let queue = api(&serve, "mode=queue", &key).await;
        let queue = queue.get("queue");
        assert_eq!(queue.get("status").str(), "Idle");
        assert_eq!(queue.get("noofslots").uint(), 0);
        assert!(queue.get("slots").arr().is_empty());
        assert_eq!(queue.get("version").str(), "4.5.0");
        assert_eq!(*queue.get("paused"), Json::Bool(false));
        let history = history(&serve, "").await;
        let history = history.get("history");
        assert_eq!(history.get("noofslots").uint(), 0);
        assert_eq!(history.get("ppslots").uint(), 0);
        assert!(history.get("slots").arr().is_empty());
        assert_eq!(history.get("total_size").str(), "0");
        let counter = history.get("last_history_update").uint();
        let same = serve
            .get(&format!(
                "/api?mode=history&last_history_update={counter}&apikey={key}&output=json"
            ))
            .await;
        assert_eq!(same.text(), r#"{"history":false}"#);
    }

    #[tokio::test]
    async fn the_queue_filters_and_pages_over_http_as_sonarr_asks() {
        let serve = start("lists-filters", "").await;
        let key = serve.key("nzb_key");
        let mut ids = Vec::new();
        for (n, (file, cat)) in [
            ("Alpha.Show.nzb", "tv"),
            ("Beta.Show.nzb", "movies"),
            ("Gamma.nzb", "tv"),
        ]
        .into_iter()
        .enumerate()
        {
            ids.push(added(
                &upload(
                    &serve,
                    &format!("mode=addfile&cat={cat}"),
                    &key,
                    &[("name", file, &nzb(&format!("f{n}"), None))],
                )
                .await,
            ));
        }
        let full = serve.key("api_key");
        let names = |queue: &Json| -> Vec<String> {
            queue
                .get("queue")
                .get("slots")
                .arr()
                .iter()
                .map(|slot| slot.get("filename").str().to_owned())
                .collect()
        };
        assert_eq!(
            names(&api(&serve, "mode=queue&start=0&limit=0&category=tv", &full).await),
            ["Alpha.Show", "Gamma"]
        );
        assert_eq!(
            names(&api(&serve, "mode=queue&search=SHOW", &full).await),
            ["Alpha.Show", "Beta.Show"]
        );
        assert_eq!(
            names(
                &api(
                    &serve,
                    &format!("mode=queue&nzo_ids={},{}", ids[2], ids[0]),
                    &full
                )
                .await
            ),
            ["Alpha.Show", "Gamma"]
        );
        let page = api(&serve, "mode=queue&start=1&limit=1", &full).await;
        assert_eq!(names(&page), ["Beta.Show"]);
        assert_eq!(page.get("queue").get("noofslots").uint(), 3);
        assert_eq!(page.get("queue").get("finish").uint(), 2);
        let tv = api(&serve, "mode=queue&category=tv", &full).await;
        assert_eq!(
            tv.get("queue").get("noofslots").uint(),
            3,
            "a category does not change the count"
        );
    }
}
