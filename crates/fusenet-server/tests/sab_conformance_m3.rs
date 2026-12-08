//! The SABnzbd conformance replay for M3 through the mapping: every recorded 4.5.4 request that
//! adds a job (`addfile`, `addurl`) or lists the queue or the history goes through `sab::plan`
//! and then what the handler runs for it (the real adder over a real store, and the same store
//! reads the handler makes), and each answer is compared with the recording by status, content
//! type and JSON type tree. The only differences allowed are those of `sab-deviations.toml`,
//! each with its reason. The actions of `queue` and `history` are the next lane's.
//!
//! Values are never compared, so a recording whose point is a value (the duplicate policies of
//! M5) matches by shape alone.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;
use crate::sab_support;
use crate::support;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use axum::http::HeaderMap;
use common::TempDir;
use fusenet_config::{ConfigFile, Env};
use fusenet_server::add::{Adder, Credential, RetryPolicy, Wake};
use fusenet_server::domain::Storage;
use fusenet_server::domain::{
    CategoryName, Completion, FailKind, Failure, FetchUrl, NzoId, Pp, Priority, Progress, Report,
    Source, StageEntry, Target, Timestamp,
};
use fusenet_server::http::body::Params;
use fusenet_server::http::key::Presented;
use fusenet_server::http::read;
use fusenet_server::http::sab::{self, Need, Plan, SabAnswer, SabError, SabParams};
use fusenet_server::redact::Redactor;
use fusenet_server::settings::Live;
use fusenet_server::store::{NewGrab, NewJob, Store};
use sab_support::{RecordedKeys, World};
use support::curl::{CurlRequest, FormPart};
use support::replay;
use support::shape::Response;

const CONFIG: &str = r#"
work_dir = "/tmp/sabrun/dl/incomplete"

[downloads]
complete_dir = "/tmp/sabrun/dl/complete"
addurl_allowed_hosts = ["127.0.0.1"]

[[server]]
name = "unreachable"
host = "127.0.0.1"
port = 1
tls = false

[[category]]
name = "tv"
dir = "tv"
"#;

struct Rig {
    dir: TempDir,
    file: ConfigFile,
    store: Store,
    live: Arc<Live>,
    adder: Adder,
    world: World,
    running: sab::LiveProgress,
}

fn nzb(n: u32) -> Vec<u8> {
    format!(
        "<nzb><file poster=\"a@b.test\" date=\"1\" subject=\"s{n} &quot;f{n}.bin&quot; yEnc (1/1)\">\
         <groups><group>alt.binaries.test</group></groups>\
         <segments><segment bytes=\"{}\" number=\"1\">s{n}@x.test</segment></segments></file></nzb>",
        300_000 + n
    )
    .into_bytes()
}

fn id(text: &str) -> NzoId {
    NzoId::parse(&format!("SABnzbd_nzo_{text}")).unwrap()
}

impl Rig {
    /// The settings, the store and the adder of the recording's session, with no job in it yet.
    async fn empty() -> Self {
        let dir = TempDir::new("conformance-m3");
        let env = Env::fixed(Some(dir.path().to_owned()), None, None);
        let mut file = ConfigFile::create(dir.path().join("config.toml"), env, CONFIG).unwrap();
        file.ensure_keys().unwrap();
        let store = Store::open(crate::common::lock(dir.path())).unwrap();
        let live = Arc::new(Live::start(&file, Redactor::new()).unwrap());
        let adder = Adder::with_policy(
            store.clone(),
            Arc::clone(&live),
            Wake::new(),
            RetryPolicy { waits: vec![3600] },
        );
        Self {
            dir,
            file,
            store,
            live,
            adder,
            world: World::new(CONFIG),
            running: sab::LiveProgress {
                engine: true,
                ..sab::LiveProgress::default()
            },
        }
    }

    /// As [`empty`](Self::empty), with the jobs the recordings had in the queue and the history.
    async fn new() -> Self {
        let mut rig = Self::empty().await;
        rig.populate().await;
        rig
    }

    /// Takes `no_dupes = policy` as the settings, as a reload of the file does.
    fn set_policy(&mut self, policy: &str) {
        self.file
            .edit(|document| {
                document["downloads"]["no_dupes"] = fusenet_config::toml_edit::value(policy);
            })
            .unwrap();
        self.live.apply(&self.file).unwrap();
    }

    /// A job as the recorded run had it: waiting, with the recorded id.
    async fn add(&self, text: &str, name: &str, category: &str, n: u32) -> NzoId {
        self.add_from(
            text,
            name,
            category,
            n,
            Source::Upload {
                file_name: format!("{name}.nzb"),
            },
        )
        .await
    }

    /// As [`add`](Self::add), for a job that came from a link.
    async fn add_linked(&self, text: &str, name: &str, category: &str, n: u32) -> NzoId {
        let url = format!("http://127.0.0.1:18091/{name}.nzb");
        self.add_from(text, name, category, n, Source::Url { url })
            .await
    }

    async fn add_from(
        &self,
        text: &str,
        name: &str,
        category: &str,
        n: u32,
        source: Source,
    ) -> NzoId {
        let nzo_id = id(text);
        let staged = self.store.stage(nzb(n)).await.unwrap();
        self.store
            .add_job(NewJob {
                nzo_id: nzo_id.clone(),
                name: name.into(),
                category: CategoryName::new(category).unwrap(),
                priority: Priority::Normal,
                pp: Pp::UnpackDelete,
                script: None,
                paused: false,
                passwords: Vec::new(),
                source,
                target: Target {
                    output_dir: PathBuf::from("/tmp/sabrun/dl/complete/tv"),
                    folder: name.into(),
                },
                bytes_total: 300_000 + u64::from(n),
                files_total: 2,
                added: Timestamp::now(),
                nzb: staged,
                dupes: fusenet_config::NoDupes::Off,
            })
            .await
            .unwrap();
        nzo_id
    }

    async fn finish(&self, id: &NzoId, failed: Option<(&str, bool)>) {
        let now = Timestamp::now();
        self.store.submit(id, now).await.unwrap();
        let report = Report {
            download_secs: 3,
            postproc_secs: 1,
            bytes_fetched: 306_704,
            stage_log: vec![
                StageEntry {
                    name: "Source".into(),
                    actions: vec!["Show.S01E01.720p.nzb".into()],
                },
                StageEntry {
                    name: "Download".into(),
                    actions: vec![String::new()],
                },
            ],
            script: None,
        };
        match failed {
            None => {
                self.store
                    .begin_moving(id, fusenet_server::domain::PostInput::default())
                    .await
                    .unwrap();
                self.store
                    .complete(
                        id,
                        Completion {
                            storage: PathBuf::from("/tmp/sabrun/dl/complete/tv/Done"),
                            finished: now,
                            report,
                        },
                    )
                    .await
                    .unwrap();
            }
            Some((message, with_files)) => {
                self.store
                    .fail(
                        id,
                        Failure {
                            kind: FailKind::Incomplete,
                            message: message.into(),
                            storage: with_files.then(|| {
                                Storage::Work(PathBuf::from("/tmp/sabrun/dl/incomplete/x"))
                            }),
                            finished: now,
                            report: Some(report),
                        },
                    )
                    .await
                    .unwrap();
            }
        }
    }

    /// The jobs the recordings had in them when the queue and the history were read: every kind
    /// of slot a recording lists, with the ids that its requests name.
    async fn populate(&mut self) {
        // The queue.
        self.add("63jseyib", "Show.S01E01.720p", "tv", 1).await;
        self.add("iyb3p50y", "Renamed.By.Client", "*", 2).await;
        for (text, name, n) in [("forceone", "Force.One", 3), ("forcetwo", "Force.Two", 4)] {
            let force = self.add(text, name, "*", n).await;
            self.store
                .set_priority(&force, Priority::Force)
                .await
                .unwrap();
        }
        let running = self.add("running0", "Running.Now", "*", 5).await;
        self.store.submit(&running, Timestamp::now()).await.unwrap();
        self.running.speed = 1_048_576;
        self.running.jobs.insert(
            running,
            sab::JobProgress {
                stage: fusenet_server::domain::LiveStage::Downloading,
                bytes_done: 100_000,
            },
        );
        let alternative = self.add("dupheld0", "Dup.Test.Alternative", "*", 6).await;
        let hold = fusenet_server::domain::Hold::Servers {
            since: Timestamp::now(),
            next_probe: Timestamp::now(),
        };
        self.store
            .hold(
                &alternative,
                hold,
                Progress {
                    bytes_done: 0,
                    strikes: 0,
                },
            )
            .await
            .unwrap();
        let grabbing = id("zsodgk_h");
        self.store
            .add_grab(NewGrab {
                nzo_id: grabbing.clone(),
                name: "nope".into(),
                category: CategoryName::none(),
                priority: Priority::Normal,
                pp: Pp::UnpackDelete,
                script: None,
                paused: false,
                passwords: Vec::new(),
                shown_url: "http://127.0.0.1:9/nope.nzb".into(),
                fetch_url: FetchUrl::new("http://127.0.0.1:9/nope.nzb", Credential::Nzb),
                added: Timestamp::now(),
            })
            .await
            .unwrap();
        self.store
            .fetch_again(
                &grabbing,
                Timestamp::from_secs(Timestamp::now().secs() + 56),
            )
            .await
            .unwrap();
        // The history.
        let shown = self.add("shown000", "Show.S01E01.720p", "*", 8).await;
        self.finish(&shown, None).await;
        let broken = self.add_linked("g6i9e6rz", "Form.Body.Add", "*", 9).await;
        self.finish(
            &broken,
            Some(("Download failed - Not on your server(s)", true)),
        )
        .await;
        let dup_ok = self.add("dupdone0", "Dup.Test", "*", 10).await;
        self.finish(&dup_ok, None).await;
        let from_url = self.add_linked("vjooqceu", "From.Url", "tv", 7).await;
        self.finish(&from_url, None).await;
        // The newest row of the history, which `limit=1` shows: an episode, as the recording's
        // was, so that its series key is a string there and here.
        let dup_again = self.add("dupagain", "Show.S01E01.720p", "*", 11).await;
        self.finish(&dup_again, None).await;
        let archived = self.add_linked("archive0", "Archived.Job", "*", 12).await;
        self.finish(&archived, None).await;
        self.store
            .delete_history(
                std::slice::from_ref(&archived),
                fusenet_server::store::Removal::Archive,
            )
            .await
            .unwrap();
    }

    /// What the request says once the body is merged into the query, as `Routed::params` holds it.
    fn merged(&self, name: &str, request: &CurlRequest, counter: u64) -> String {
        let mut pairs: Vec<String> = Vec::new();
        if let Some((_, query)) = request.target.split_once('?') {
            pairs.push(query.to_owned());
        }
        for (key, value) in &request.urlencoded {
            pairs.push(format!("{key}={}", encode(value)));
        }
        for part in &request.form {
            if let FormPart::Text { name, value } = part {
                pairs.push(format!("{name}={}", encode(value)));
            }
        }
        let merged = pairs.join("&");
        if name == "history_last_update_same" {
            // The recording's counter was 24 when it was read; this store's is what it is.
            return merged.replace(
                "last_history_update=24",
                &format!("last_history_update={counter}"),
            );
        }
        merged
    }

    async fn answer(&self, name: &str, request: &CurlRequest) -> Response {
        let counter = self.store.history_counter().await.unwrap();
        let query = self.merged(name, request, counter);
        let params = Params::from_query(Some(&query));
        let presented = Presented::of(&RecordedKeys, params.get("apikey"), &HeaderMap::new());
        let facts = self.world.facts();
        let answer = match sab::plan(&params, presented, &RecordedKeys, &facts) {
            Plan::Answer(answer) => answer,
            Plan::Needs { need, level } => match need {
                Need::Queue(query) => read::queue(&self.store, &facts, &query, &self.running)
                    .await
                    .unwrap(),
                Need::History(request) => {
                    read::history(&self.store, &facts, &request, &self.running)
                        .await
                        .unwrap()
                }
                Need::AddFile(wanted) => {
                    let file = request.form.iter().find_map(|part| match part {
                        FormPart::File {
                            name: field,
                            path,
                            filename,
                            ..
                        } if field == "name" || field == "nzbfile" => Some((path, filename)),
                        _ => None,
                    });
                    match file {
                        None => SabAnswer::error(SabError::NoValue),
                        Some((path, filename)) => {
                            let upload = self.dir.path().join("upload.tmp");
                            std::fs::write(&upload, support::curl::stand_in_file(path)).unwrap();
                            sab::add::answer(
                                self.adder
                                    .file(&self.live.snapshot(), &upload, filename, &wanted)
                                    .await,
                            )
                        }
                    }
                }
                Need::AddUrl { url, wanted } => sab::add::answer(
                    self.adder
                        .url(
                            &self.live.snapshot(),
                            &url,
                            &wanted,
                            Credential::of(level.unwrap()),
                        )
                        .await,
                ),
                Need::FullStatus { .. }
                | Need::AddLocal { .. }
                | Need::Act(_)
                | Need::Surface(_)
                | Need::Edit(_)
                | Need::ServerStats
                | Need::EditConfig(_)
                | Need::Warnings { .. }
                | Need::Files { .. }
                | Need::RotateKey(_)
                | Need::TestServer(_)
                | Need::CreateBackup
                | Need::Stop(_)
                | Need::ShowLog
                | Need::PurgeLogs
                | Need::Browse(_)
                | Need::Scripts => panic!("not an M3 fixture"),
            },
        };
        let answer = answer.formatted(&SabParams::new(&params));
        Response {
            status: answer.status().as_u16(),
            content_type: Some(answer.content_type().to_owned()),
            body: answer.body().to_vec(),
            body_not_recorded: false,
        }
    }
}

fn encode(value: &str) -> String {
    value
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                char::from(b).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[tokio::test]
async fn every_m3_fixture_matches_its_recording_or_deviates_on_purpose() {
    let rig = Rig::new().await;
    let mut answers = BTreeMap::new();
    for (fixture, request) in replay::selected_m3() {
        let answer = rig.answer(&fixture.name, &request).await;
        if std::env::var("SHOW").is_ok_and(|name| name == fixture.name) {
            println!("{}", String::from_utf8_lossy(&answer.body));
        }
        answers.insert(fixture.name.clone(), answer);
    }
    replay::judge_m3(&answers).assert_clean("through the mapping, M3");
}

/// The one id an add answered.
fn id_of(answer: &Response) -> NzoId {
    let body: serde_json::Value = serde_json::from_slice(&answer.body).unwrap();
    NzoId::parse(body["nzo_ids"][0].as_str().unwrap()).unwrap()
}

#[tokio::test]
async fn the_duplicate_fixtures_get_their_recorded_answers_under_each_policy_through_the_mapping() {
    let mut rig = Rig::empty().await;
    let recorded = replay::selected_duplicates();
    let send = |name: &'static str| {
        let (fixture, request) = recorded[name].clone();
        (fixture, request)
    };
    // The same replay as the running binary's, in the same order, against a real adder and store.
    rig.set_policy("discard");
    let (fixture, request) = send("addfile_dup_first");
    let answer = rig.answer(&fixture.name, &request).await;
    judge(&fixture, &answer);
    let first = id_of(&answer);
    let (fixture, request) = send("addfile_dup_discard");
    let answer = rig.answer(&fixture.name, &request).await;
    judge(&fixture, &answer);
    let second = id_of(&answer);
    rig.set_policy("pause");
    let (fixture, request) = send("addfile_dup_pause");
    let answer = rig.answer(&fixture.name, &request).await;
    judge(&fixture, &answer);
    let third = id_of(&answer);
    rig.set_policy("fail");
    let (fixture, request) = send("addfile_dup_fail");
    let answer = rig.answer(&fixture.name, &request).await;
    judge(&fixture, &answer);
    let fourth = id_of(&answer);
    let (fixture, request) = send("queue_dups");
    judge(&fixture, &rig.answer(&fixture.name, &request).await);

    rig.store
        .delete_queued(&[second, third, fourth])
        .await
        .unwrap();
    let (fixture, request) = send("history_dups");
    judge(&fixture, &rig.answer(&fixture.name, &request).await);
    rig.store.set_paused(&first, false).await.unwrap();
    rig.finish(&first, None).await;

    rig.set_policy("discard");
    let (fixture, request) = send("addfile_dup_of_history_discard");
    judge(&fixture, &rig.answer(&fixture.name, &request).await);
    rig.set_policy("fail");
    let (fixture, request) = send("addfile_dup_of_history_fail");
    judge(&fixture, &rig.answer(&fixture.name, &request).await);
    let (fixture, request) = send("history_dups_after");
    judge(&fixture, &rig.answer(&fixture.name, &request).await);
}

/// The answer has the recording's status, content type and type tree, and its values where the
/// recording's point is a value.
fn judge(fixture: &support::fixtures::Fixture, answer: &Response) {
    let found = support::shape::compare(&fixture.response, answer, support::shape::Mode::Exact);
    assert!(found.is_empty(), "{}: {found:?}", fixture.name);
    replay::assert_same_values(&fixture.name, &fixture.response, answer);
}
