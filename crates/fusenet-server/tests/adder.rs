//! The add path against a real store, real settings and real listeners: an upload becomes a
//! waiting row with the name, category, folder and password the plan gives it, and a link becomes
//! a grabbing row that a task fetches, retries, or ends as failed (M3, HP4, HP12, HP21).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;
use crate::outbound_support;

use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use common::TempDir;
use flate2::Compression;
use flate2::write::GzEncoder;
use fusenet::JobId;
use fusenet_config::{ConfigFile, Env};
use fusenet_server::add::{AddError, Adder, Credential, IntakeError, RetryPolicy, Wake, Wanted};
use fusenet_server::domain::{
    CategoryName, FailKind, FetchUrl, JobRow, NzoId, Outcome, Phase, PhaseKind, Pp, Priority,
    Source, Timestamp,
};
use fusenet_server::redact::Redactor;
use fusenet_server::settings::Live;
use fusenet_server::store::{NewGrab, Store};
use outbound_support::{Answer, Origin};

fn nzb(tag: &str, title: Option<&str>, category: Option<&str>) -> Vec<u8> {
    let mut head = String::new();
    if let Some(title) = title {
        head.push_str(&format!("<meta type=\"title\">{title}</meta>"));
    }
    if let Some(category) = category {
        head.push_str(&format!("<meta type=\"category\">{category}</meta>"));
    }
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <nzb xmlns=\"http://www.newzbin.com/DTD/2003/nzb\"><head>{head}</head>\
         <file poster=\"a@b.test\" date=\"1\" subject=\"{tag} &quot;{tag}.bin&quot; yEnc (1/2)\">\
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

struct Rig {
    dir: TempDir,
    store: Store,
    live: Arc<Live>,
    adder: Adder,
    wakes: Arc<AtomicUsize>,
}

fn rig(extra: &str, waits: &[u32]) -> Rig {
    let dir = TempDir::new("adder");
    let root = dir.path().display();
    let text = format!(
        "work_dir = \"{root}/incomplete\"\n\n[web]\nlisten = \"127.0.0.1:7272\"\n\n\
         [downloads]\ncomplete_dir = \"{root}/complete\"\n{extra}\n\
         [[category]]\nname = \"tv\"\ndir = \"tv\"\n\n[[category]]\nname = \"movies\"\ndir = \"movies\"\n"
    );
    let env = Env::fixed(Some(dir.path().to_owned()), None, None);
    let mut file = ConfigFile::create(dir.path().join("config.toml"), env, &text).unwrap();
    file.ensure_keys().unwrap();
    let store = Store::open(crate::common::lock(dir.path())).unwrap();
    let live = Arc::new(Live::start(&file, Redactor::new()).unwrap());
    let wake = Wake::new();
    let wakes = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&wakes);
    assert!(wake.set(Arc::new(move || {
        counter.fetch_add(1, Ordering::SeqCst);
    })));
    let adder = Adder::with_policy(
        store.clone(),
        Arc::clone(&live),
        wake,
        RetryPolicy {
            waits: waits.to_vec(),
        },
    );
    Rig {
        dir,
        store,
        live,
        adder,
        wakes,
    }
}

impl Rig {
    fn complete(&self) -> PathBuf {
        self.dir.path().join("complete")
    }

    fn wakes(&self) -> usize {
        self.wakes.load(Ordering::SeqCst)
    }

    /// `bytes` as an uploaded file named `file_name`.
    async fn add_file(
        &self,
        file_name: &str,
        bytes: &[u8],
        wanted: &Wanted,
    ) -> Result<NzoId, AddError> {
        let upload = self.dir.path().join("upload.tmp");
        std::fs::write(&upload, bytes).unwrap();
        self.adder
            .file(&self.live.snapshot(), &upload, file_name, wanted)
            .await
    }

    async fn add_url(&self, url: &str, wanted: &Wanted, credential: Credential) -> NzoId {
        self.adder
            .url(&self.live.snapshot(), url, wanted, credential)
            .await
            .unwrap()
    }

    async fn row(&self, id: &NzoId) -> JobRow {
        self.store.job(id).await.unwrap().unwrap()
    }

    /// Waits until the job is in `phase`, and gives its row.
    async fn until(&self, id: &NzoId, phase: PhaseKind) -> JobRow {
        let started = Instant::now();
        loop {
            let row = self.row(id).await;
            if row.kind() == phase {
                return row;
            }
            assert!(
                started.elapsed() < Duration::from_secs(20),
                "{id} is {:?}, not {phase:?}",
                row.kind()
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// How often the dispatcher was woken, once no link is being fetched: a fetch stores its job first
    /// and wakes after it.
    async fn wakes_when_fetched(&self) -> usize {
        let fetched = async {
            while self.adder.grabber().running() > 0 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        let fetched = tokio::time::timeout(Duration::from_secs(20), fetched).await;
        assert!(fetched.is_ok(), "a link is still being fetched");
        self.wakes()
    }

    /// The `nzb` directory's published files and what waits in `nzb/tmp`.
    fn nzb_files(&self) -> (usize, usize) {
        let count = |dir: PathBuf, suffix: &str| {
            std::fs::read_dir(dir)
                .unwrap()
                .filter(|entry| {
                    entry
                        .as_ref()
                        .unwrap()
                        .file_name()
                        .to_string_lossy()
                        .ends_with(suffix)
                })
                .count()
        };
        (
            count(self.dir.path().join("nzb"), ".nzb"),
            count(self.dir.path().join("nzb/tmp"), ""),
        )
    }

    fn column(&self, id: &NzoId, column: &str) -> Option<String> {
        let conn = rusqlite::Connection::open(self.dir.path().join("fusenet.db")).unwrap();
        conn.query_row(
            &format!("SELECT {column} FROM job WHERE nzo_id = ?1"),
            [id.as_str()],
            |row| row.get(0),
        )
        .unwrap()
    }
}

fn wanted() -> Wanted {
    Wanted::default()
}

fn target_of(row: &JobRow) -> (PathBuf, String) {
    let nzb = row.nzb().unwrap();
    (nzb.target.output_dir.clone(), nzb.target.folder.clone())
}

mod uploads {
    use super::*;

    #[tokio::test]
    async fn an_upload_is_a_waiting_job_with_everything_the_plan_gives_it() {
        let rig = rig("", &[]);
        let bytes = nzb("show", Some("The Title"), None);
        let id = rig
            .add_file(
                "Show.S01E01.720p.nzb",
                &bytes,
                &Wanted {
                    cat: Some("TV".into()),
                    priority: Some(-100),
                    ..wanted()
                },
            )
            .await
            .unwrap();
        let row = rig.row(&id).await;
        assert_eq!(row.kind(), PhaseKind::Waiting);
        assert_eq!(row.name, "Show.S01E01.720p");
        assert_eq!(row.category, CategoryName::new("tv").unwrap());
        assert_eq!(row.priority, Priority::Normal);
        assert_eq!(row.pp, Pp::UnpackDelete);
        assert!(!row.paused);
        assert!(row.passwords.is_empty());
        assert_eq!(
            row.source,
            Source::Upload {
                file_name: "Show.S01E01.720p.nzb".into()
            }
        );
        assert_eq!((row.bytes_total, row.files_total), (1500, 1));
        assert!(Timestamp::now().secs() - row.added.secs() < 60);
        assert_eq!(
            target_of(&row),
            (rig.complete().join("tv"), "Show.S01E01.720p".to_owned())
        );
        let stored = rig.store.nzb_path(&JobId::from_nzb_bytes(&bytes));
        assert_eq!(std::fs::read(stored).unwrap(), bytes);
        assert_eq!(rig.nzb_files(), (1, 0));
        assert_eq!(rig.wakes(), 1);
    }

    #[tokio::test]
    async fn the_name_is_nzbname_then_the_file_name_then_the_title() {
        let rig = rig("", &[]);
        let titled = nzb("a", Some("From The Title"), None);
        let name_of = |file_name: &'static str, nzbname: Option<&'static str>, bytes: Vec<u8>| {
            let rig = &rig;
            async move {
                let id = rig
                    .add_file(
                        file_name,
                        &bytes,
                        &Wanted {
                            nzbname: nzbname.map(str::to_owned),
                            ..wanted()
                        },
                    )
                    .await
                    .unwrap();
                rig.row(&id).await.name
            }
        };
        assert_eq!(
            name_of("File.Name.nzb", Some("Given.Name"), titled.clone()).await,
            "Given.Name"
        );
        assert_eq!(
            name_of("File.Name.nzb", None, nzb("b", Some("T"), None)).await,
            "File.Name"
        );
        assert_eq!(
            name_of("File.Name.nzb.gz", None, nzb("c", None, None)).await,
            "File.Name"
        );
        assert_eq!(name_of(".nzb", None, titled).await, "From The Title");
        assert_eq!(
            name_of("", Some("  "), nzb("d", Some("T2"), None)).await,
            "T2"
        );
    }

    #[tokio::test]
    async fn a_name_nothing_can_make_a_folder_of_falls_back_through_the_title_to_the_id() {
        let rig = rig("", &[]);
        let bytes = nzb("e", None, None);
        let id = rig.add_file("___.nzb", &bytes, &wanted()).await.unwrap();
        let row = rig.row(&id).await;
        assert_eq!(row.name, "___");
        let hex = JobId::from_nzb_bytes(&bytes).to_string();
        assert_eq!(target_of(&row).1, format!("job-{}", &hex[..12]));

        let bytes = nzb("f", Some("Usable Title"), None);
        let id = rig.add_file("___.nzb", &bytes, &wanted()).await.unwrap();
        assert_eq!(target_of(&rig.row(&id).await).1, "Usable Title");
    }

    #[tokio::test]
    async fn the_passwords_are_the_param_then_the_one_in_the_name_and_never_reach_the_name_or_folder()
     {
        let rig = rig("", &[]);
        let mut cases = Vec::new();
        for (n, (file_name, param, expected)) in [
            (
                "Pw.Release {{s3cret}}.nzb",
                Some("hunter2"),
                vec!["hunter2", "s3cret"],
            ),
            ("Name.Pw {{abc123}}.nzb", None, vec!["abc123"]),
            ("Slash.Pw password=xyz.nzb", None, vec!["xyz"]),
            ("Name.Slash / pw9.nzb", None, vec!["pw9"]),
            ("No.Password.nzb", None, vec![]),
            ("No.Password.Param.nzb", Some("given"), vec!["given"]),
            ("Empty.Param.nzb", Some(""), vec![]),
            ("Same.Pw {{twice}}.nzb", Some("twice"), vec!["twice"]),
        ]
        .into_iter()
        .enumerate()
        {
            let id = rig
                .add_file(
                    file_name,
                    &nzb(&format!("pw{n}"), None, None),
                    &Wanted {
                        password: param.map(str::to_owned),
                        ..wanted()
                    },
                )
                .await
                .unwrap();
            cases.push((file_name, id, expected));
        }
        for (file_name, id, expected) in cases {
            let row = rig.row(&id).await;
            let expected: Vec<String> = expected.into_iter().map(str::to_owned).collect();
            assert_eq!(row.passwords, expected, "{file_name}");
            for secret in ["{{", "s3cret", "abc123", "password=", "pw9", "/"] {
                assert!(!row.name.contains(secret), "{file_name}: {}", row.name);
                assert!(!target_of(&row).1.contains(secret), "{file_name}");
            }
        }
    }

    #[tokio::test]
    async fn the_category_is_the_clients_then_the_nzbs_and_an_unknown_one_is_the_default() {
        let rig = rig("", &[]);
        let category = |cat: Option<&'static str>, in_nzb: Option<&'static str>, n: u32| {
            let rig = &rig;
            async move {
                let id = rig
                    .add_file(
                        "x.nzb",
                        &nzb(&format!("c{n}"), None, in_nzb),
                        &Wanted {
                            cat: cat.map(str::to_owned),
                            ..wanted()
                        },
                    )
                    .await
                    .unwrap();
                let row = rig.row(&id).await;
                (row.category.to_string(), target_of(&row).0)
            }
        };
        let complete = rig.complete();
        assert_eq!(
            category(Some("movies"), Some("tv"), 1).await,
            ("movies".into(), complete.join("movies"))
        );
        assert_eq!(
            category(None, Some("tv"), 2).await,
            ("tv".into(), complete.join("tv"))
        );
        assert_eq!(
            category(Some("nosuchcat"), Some("tv"), 3).await,
            ("*".into(), complete.clone())
        );
        assert_eq!(category(None, None, 4).await, ("*".into(), complete));
    }

    #[tokio::test]
    async fn priority_minus_two_adds_the_job_paused_and_pp_is_the_clients_or_the_default() {
        let rig = rig("default_pp = 1\n", &[]);
        let id = rig
            .add_file(
                "p.nzb",
                &nzb("p1", None, None),
                &Wanted {
                    priority: Some(-2),
                    pp: Some(2),
                    ..wanted()
                },
            )
            .await
            .unwrap();
        let row = rig.row(&id).await;
        assert!(row.paused);
        assert_eq!((row.priority, row.pp), (Priority::Normal, Pp::Unpack));
        let id = rig
            .add_file(
                "q.nzb",
                &nzb("p2", None, None),
                &Wanted {
                    priority: Some(2),
                    ..wanted()
                },
            )
            .await
            .unwrap();
        let row = rig.row(&id).await;
        assert!(!row.paused);
        assert_eq!((row.priority, row.pp), (Priority::Force, Pp::Repair));
    }

    #[tokio::test]
    async fn jobs_that_want_one_name_get_numbered_folders_and_the_same_nzb_makes_two_jobs() {
        let rig = rig("", &[]);
        let mut folders = Vec::new();
        for n in 0..3 {
            let id = rig
                .add_file(
                    "Same.Name.nzb",
                    &nzb(&format!("n{n}"), None, None),
                    &wanted(),
                )
                .await
                .unwrap();
            folders.push(target_of(&rig.row(&id).await).1);
        }
        assert_eq!(folders, ["Same.Name", "Same.Name.1", "Same.Name.2"]);

        let bytes = nzb("same", None, None);
        let a = rig.add_file("Twice.nzb", &bytes, &wanted()).await.unwrap();
        let b = rig.add_file("Twice.nzb", &bytes, &wanted()).await.unwrap();
        assert_ne!(a, b);
        assert_eq!(target_of(&rig.row(&a).await).1, "Twice");
        assert_eq!(target_of(&rig.row(&b).await).1, "Twice.1");
        let (published, staged) = rig.nzb_files();
        assert_eq!((published, staged), (4, 0), "one file for the one content");
    }

    #[tokio::test]
    async fn adds_that_race_for_a_name_each_get_a_folder_of_their_own() {
        let rig = Arc::new(rig("", &[]));
        let mut tasks = Vec::new();
        for n in 0..16 {
            let rig = Arc::clone(&rig);
            tasks.push(tokio::spawn(async move {
                let upload = rig.dir.path().join(format!("upload-{n}.tmp"));
                std::fs::write(&upload, nzb(&format!("r{n}"), None, None)).unwrap();
                let id = rig
                    .adder
                    .file(
                        &rig.live.snapshot(),
                        &upload,
                        "Race.nzb",
                        &Wanted::default(),
                    )
                    .await
                    .unwrap();
                target_of(&rig.row(&id).await).1
            }));
        }
        let mut folders = Vec::new();
        for task in tasks {
            folders.push(task.await.unwrap());
        }
        folders.sort();
        let mut expected: Vec<String> = std::iter::once("Race".to_owned())
            .chain((1..16).map(|n| format!("Race.{n}")))
            .collect();
        expected.sort();
        assert_eq!(folders, expected);
        assert_eq!(rig.wakes(), 16);
    }

    #[tokio::test]
    async fn a_gzip_upload_is_stored_unzipped_under_the_hash_of_the_unzipped_bytes() {
        let rig = rig("", &[]);
        let bytes = nzb("gz", None, None);
        let id = rig
            .add_file("Zipped.nzb.gz", &gzip(&bytes), &wanted())
            .await
            .unwrap();
        let row = rig.row(&id).await;
        assert_eq!(row.name, "Zipped");
        let content = JobId::from_nzb_bytes(&bytes);
        assert_eq!(row.nzb().unwrap().content, content);
        assert_eq!(std::fs::read(rig.store.nzb_path(&content)).unwrap(), bytes);
        let source = Source::Upload {
            file_name: "Zipped.nzb.gz".into(),
        };
        assert_eq!(row.source, source);
    }

    #[tokio::test]
    async fn a_file_that_is_no_nzb_adds_nothing_leaves_nothing_and_wakes_nobody() {
        let rig = rig("", &[]);
        for (name, bytes) in [
            ("garbage.nzb", b"box1\n".to_vec()),
            ("empty.nzb", Vec::new()),
            ("cut.nzb.gz", gzip(&nzb("z", None, None))[..20].to_vec()),
            ("nofiles.nzb", b"<nzb></nzb>".to_vec()),
        ] {
            let refused = rig.add_file(name, &bytes, &wanted()).await;
            assert!(
                matches!(
                    refused,
                    Err(AddError::Invalid(
                        IntakeError::NotNzb(_) | IntakeError::Gzip(_)
                    ))
                ),
                "{name}: {refused:?}"
            );
        }
        assert!(rig.store.queue(0, 10).await.unwrap().is_empty());
        assert_eq!(rig.nzb_files(), (0, 0));
        assert_eq!(rig.wakes(), 0);
    }

    #[tokio::test]
    async fn a_file_name_that_climbs_out_makes_a_name_and_one_folder_and_nothing_else() {
        let rig = rig("", &[]);
        let id = rig
            .add_file("../../etc/passwd.nzb", &nzb("h", None, None), &wanted())
            .await
            .unwrap();
        let row = rig.row(&id).await;
        let (output_dir, folder) = target_of(&row);
        assert_eq!(output_dir, rig.complete());
        assert!(!folder.contains('/') && !folder.contains('\\'), "{folder}");
        assert_eq!(folder, ".._.._etc_passwd");
        let long = format!("{}.nzb", "x".repeat(5000));
        let id = rig
            .add_file(&long, &nzb("i", None, None), &wanted())
            .await
            .unwrap();
        let row = rig.row(&id).await;
        assert!(row.name.len() <= 1024);
        assert!(target_of(&row).1.len() <= fusenet::MAX_FOLDER_BYTES);
        let Source::Upload { file_name } = row.source else {
            panic!()
        };
        assert!(file_name.chars().count() <= 256);
    }
}

mod links {
    use super::*;

    /// An origin that serves `bytes` at `/get/release.nzb`, whatever the query.
    fn serving(bytes: Vec<u8>) -> Origin {
        Origin::start(move |seen| {
            if seen.path() == "/get/release.nzb" {
                Answer::ok(bytes.clone())
            } else {
                Answer::status(404, "")
            }
        })
    }

    #[tokio::test]
    async fn a_link_is_a_grabbing_job_whose_task_makes_it_a_waiting_one_and_drops_the_link() {
        let bytes = nzb("url", Some("Its Title"), None);
        let origin = serving(bytes.clone());
        let rig = rig("", &[]);
        let url = origin.url("/get/release.nzb?id=7&apikey=S3CRET");
        let id = rig
            .add_url(
                &url,
                &Wanted {
                    cat: Some("tv".into()),
                    ..wanted()
                },
                Credential::Full,
            )
            .await;
        let row = rig.until(&id, PhaseKind::Waiting).await;
        assert_eq!(row.name, "release");
        assert_eq!(row.category.as_str(), "tv");
        assert_eq!(
            target_of(&row),
            (rig.complete().join("tv"), "release".to_owned())
        );
        assert_eq!((row.bytes_total, row.files_total), (1500, 1));
        let Source::Url { url: shown } = &row.source else {
            panic!("{:?}", row.source)
        };
        assert_eq!(shown, &origin.url("/get/release.nzb?id=7&apikey="));
        assert_eq!(
            rig.column(&id, "fetch_url"),
            None,
            "the link goes with the fetch"
        );
        assert_eq!(rig.column(&id, "source_name").unwrap(), *shown);
        assert_eq!(
            std::fs::read(rig.store.nzb_path(&JobId::from_nzb_bytes(&bytes))).unwrap(),
            bytes
        );
        let seen = origin.seen();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].target, "/get/release.nzb?id=7&apikey=S3CRET");
        assert_eq!(seen[0].header("referer"), None);
        assert_eq!(rig.wakes_when_fetched().await, 1);
        assert_eq!(rig.nzb_files(), (1, 0));
    }

    #[tokio::test]
    async fn the_secret_of_a_link_is_in_no_column_once_the_fetch_is_done() {
        let origin = serving(nzb("secret", None, None));
        let rig = rig("", &[]);
        let id = rig
            .add_url(
                &origin.url("/get/release.nzb?apikey=S3CRET&password=P4SS&token=T0KEN"),
                &wanted(),
                Credential::Full,
            )
            .await;
        rig.until(&id, PhaseKind::Waiting).await;
        let conn = rusqlite::Connection::open(rig.dir.path().join("fusenet.db")).unwrap();
        let columns: Vec<String> = conn
            .prepare("SELECT name FROM pragma_table_info('job')")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        for column in columns {
            let value: Option<String> = conn
                .query_row(
                    &format!("SELECT hex({column}) FROM job WHERE nzo_id = ?1"),
                    [id.as_str()],
                    |row| row.get(0),
                )
                .unwrap();
            let value = value.unwrap_or_default();
            for secret in ["S3CRET", "P4SS", "T0KEN"] {
                let hex: String = secret.bytes().map(|b| format!("{b:02X}")).collect();
                assert!(!value.contains(&hex), "{secret} is in the column {column}");
            }
        }
    }

    #[tokio::test]
    async fn the_name_is_nzbname_then_the_header_then_the_file_in_the_link_then_the_title() {
        let bytes = nzb("names", Some("Title Name"), None);
        let origin = {
            let bytes = bytes.clone();
            Origin::start(move |seen| match seen.path() {
                "/with-header" => Answer::ok(bytes.clone()).with(
                    "Content-Disposition",
                    "attachment; filename=\"From.Header.nzb\"",
                ),
                _ => Answer::ok(bytes.clone()),
            })
        };
        let rig = rig("", &[]);
        let cases = [
            ("/with-header", Some("Given"), "Given"),
            ("/with-header", None, "From.Header"),
            ("/in/the/Link.Name.nzb", None, "Link.Name"),
            ("/download?id=3", None, "Title Name"),
        ];
        let mut ids = Vec::new();
        for (path, nzbname, _) in cases {
            ids.push(
                rig.add_url(
                    &origin.url(path),
                    &Wanted {
                        nzbname: nzbname.map(str::to_owned),
                        ..wanted()
                    },
                    Credential::Full,
                )
                .await,
            );
        }
        for (id, (path, _, name)) in ids.iter().zip(cases) {
            assert_eq!(rig.until(id, PhaseKind::Waiting).await.name, name, "{path}");
        }
    }

    #[tokio::test]
    async fn the_password_of_the_name_a_fetched_nzb_brings_goes_on_the_list_after_the_clients() {
        let bytes = nzb("fetched-pw", None, None);
        let origin = {
            let bytes = bytes.clone();
            Origin::start(move |seen| match seen.path() {
                "/with-header" => Answer::ok(bytes.clone()).with(
                    "Content-Disposition",
                    "attachment; filename=\"From.Header {{head1}}.nzb\"",
                ),
                _ => Answer::ok(bytes.clone()),
            })
        };
        let rig = rig("", &[]);
        let cases = [
            // The file name in the header, with a parameter before it, and the same twice.
            (
                "/with-header",
                None,
                Some("given"),
                "From.Header",
                vec!["given", "head1"],
            ),
            (
                "/with-header",
                None,
                Some("head1"),
                "From.Header",
                vec!["head1"],
            ),
            // The file in the link.
            (
                "/in/the/Link.Name%20%7B%7Blink1%7D%7D.nzb",
                None,
                None,
                "Link.Name",
                vec!["link1"],
            ),
            // A name the client gave is the job's, and the file's passwords are not looked for.
            (
                "/with-header",
                Some("Given {{own}}"),
                Some("given"),
                "Given",
                vec!["given", "own"],
            ),
            ("/with-header", Some("Given"), None, "Given", vec![]),
        ];
        let mut ids = Vec::new();
        for (path, nzbname, password, _, _) in &cases {
            ids.push(
                rig.add_url(
                    &origin.url(path),
                    &Wanted {
                        nzbname: nzbname.map(str::to_owned),
                        password: password.map(str::to_owned),
                        ..wanted()
                    },
                    Credential::Full,
                )
                .await,
            );
        }
        for (id, (path, _, _, name, passwords)) in ids.iter().zip(cases) {
            let row = rig.until(id, PhaseKind::Waiting).await;
            assert_eq!(row.name, name, "{path}");
            assert_eq!(row.passwords, passwords, "{path}");
        }
    }

    #[tokio::test]
    async fn a_gzip_nzb_is_unzipped_and_the_password_of_nzbname_is_the_jobs() {
        let bytes = nzb("gzurl", None, None);
        let zipped = gzip(&bytes);
        let origin = Origin::start(move |_| Answer::ok(zipped.clone()));
        let rig = rig("", &[]);
        let id = rig
            .add_url(
                &origin.url("/x.nzb.gz"),
                &Wanted {
                    nzbname: Some("Zipped.Release {{pw1}}".into()),
                    ..wanted()
                },
                Credential::Full,
            )
            .await;
        let row = rig.until(&id, PhaseKind::Waiting).await;
        assert_eq!(row.name, "Zipped.Release");
        assert_eq!(row.passwords, ["pw1"]);
        assert_eq!(row.nzb().unwrap().content, JobId::from_nzb_bytes(&bytes));
    }

    #[tokio::test]
    async fn a_link_that_fails_to_answer_is_tried_again_and_counts_its_tries() {
        let bytes = nzb("flaky", None, None);
        let hits = Arc::new(AtomicUsize::new(0));
        let origin = {
            let hits = Arc::clone(&hits);
            Origin::start(move |_| {
                if hits.fetch_add(1, Ordering::SeqCst) < 2 {
                    Answer::status(503, "busy")
                } else {
                    Answer::ok(bytes.clone())
                }
            })
        };
        let rig = rig("", &[0, 0, 0]);
        let id = rig
            .add_url(&origin.url("/flaky.nzb"), &wanted(), Credential::Full)
            .await;
        rig.until(&id, PhaseKind::Waiting).await;
        assert_eq!(origin.seen().len(), 3);
        assert_eq!(rig.wakes_when_fetched().await, 1);
    }

    /// The data directory cannot take the NZB as it arrives, as when its disk is full for a
    /// while. The job does not stay grabbing until the next restart: its NZB is kept once there is
    /// room, and the link is not asked again for it.
    #[tokio::test]
    async fn an_nzb_that_could_not_be_kept_is_kept_when_the_data_directory_takes_it() {
        let rig = rig("", &[0]);
        let staging = rig.dir.path().join("nzb/tmp");
        let away = rig.dir.path().join("away");
        let bytes = nzb("late", None, None);
        let origin = {
            let (staging, away) = (staging.clone(), away.clone());
            Origin::start(move |_| {
                std::fs::rename(&staging, &away).unwrap();
                Answer::ok(bytes.clone())
            })
        };
        let id = rig
            .add_url(&origin.url("/late.nzb"), &wanted(), Credential::Full)
            .await;
        // The task has met the failure by now: it ended, or it waits to try again.
        for _ in 0..50 {
            if away.exists() && rig.adder.grabber().running() == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(away.exists(), "the link was fetched");
        assert_eq!(rig.row(&id).await.kind(), PhaseKind::Grabbing);
        std::fs::rename(&away, &staging).unwrap();
        rig.until(&id, PhaseKind::Waiting).await;
        assert_eq!(origin.seen().len(), 1);
        assert_eq!(rig.wakes_when_fetched().await, 1);
    }

    #[tokio::test]
    async fn a_link_that_never_answers_ends_as_failed_after_its_last_try_and_keeps_its_link() {
        let origin = Origin::start(|_| Answer::status(502, "bad gateway"));
        let rig = rig("", &[0, 0]);
        let url = origin.url("/gone.nzb?apikey=S3CRET");
        let id = rig.add_url(&url, &wanted(), Credential::Full).await;
        let row = rig.until(&id, PhaseKind::Finished).await;
        let shown = origin.url("/gone.nzb?apikey=");
        let Phase::Finished(Outcome::Failed {
            kind,
            message,
            nzb,
            fetch_url,
            storage,
            report,
            ..
        }) = row.phase
        else {
            panic!("{:?}", row.phase)
        };
        assert_eq!(kind, FailKind::FetchFailed);
        let log = report.expect("history shows a failed fetch too").stage_log;
        assert_eq!(log[0].name, "Source");
        assert_eq!(log[0].actions, [shown], "the link with its key blanked");
        assert_eq!(log[1].name, "Download");
        assert_eq!(log[1].actions, std::slice::from_ref(&message));
        assert!(message.starts_with("gave up after 3 tries:"), "{message}");
        assert!(message.contains("502"), "{message}");
        assert!(!message.contains("S3CRET"), "{message}");
        assert!(nzb.is_none() && storage.is_none());
        assert_eq!(fetch_url, Some(FetchUrl::new(url, Credential::Full)));
        assert_eq!(origin.seen().len(), 3);
        assert_eq!(rig.wakes(), 0);
    }

    #[tokio::test]
    async fn an_answer_that_no_try_will_change_fails_the_job_at_once() {
        let html = Origin::start(|seen| match seen.path() {
            "/html" => Answer::ok("<html>no</html>"),
            "/forbidden" => Answer::status(403, ""),
            "/gone" => Answer::status(410, ""),
            "/empty" => Answer::ok(""),
            _ => Answer::status(404, ""),
        });
        let rig = rig("", &[0, 0, 0, 0]);
        for (path, kind) in [
            ("/html", FailKind::InvalidNzb),
            ("/empty", FailKind::InvalidNzb),
            ("/forbidden", FailKind::FetchFailed),
            ("/gone", FailKind::FetchFailed),
            ("/missing", FailKind::FetchFailed),
        ] {
            let id = rig
                .add_url(&html.url(path), &wanted(), Credential::Full)
                .await;
            let row = rig.until(&id, PhaseKind::Finished).await;
            let Phase::Finished(Outcome::Failed { kind: got, .. }) = row.phase else {
                panic!()
            };
            assert_eq!(got, kind, "{path}");
        }
        assert_eq!(html.seen().len(), 5, "one try each");
    }

    #[tokio::test]
    async fn a_server_that_asks_for_time_is_waited_for() {
        let bytes = nzb("slow-down", None, None);
        let hits = Arc::new(AtomicUsize::new(0));
        let origin = {
            let hits = Arc::clone(&hits);
            Origin::start(move |_| {
                if hits.fetch_add(1, Ordering::SeqCst) == 0 {
                    Answer::status(429, "").with("Retry-After", "2")
                } else {
                    Answer::ok(bytes.clone())
                }
            })
        };
        let rig = rig("", &[0]);
        let started = Instant::now();
        let id = rig
            .add_url(&origin.url("/x.nzb"), &wanted(), Credential::Full)
            .await;
        rig.until(&id, PhaseKind::Waiting).await;
        // timing: the retry waits out `Retry-After` from a try made after `started`; load only adds.
        assert!(
            started.elapsed() >= Duration::from_secs(1),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(origin.seen().len(), 2);
    }

    #[tokio::test]
    async fn the_nzb_key_is_refused_a_private_address_at_once_with_the_listener_never_touched() {
        let origin = serving(nzb("ssrf", None, None));
        let rig = rig("", &[0, 0]);
        let id = rig
            .add_url(&origin.url("/get/release.nzb"), &wanted(), Credential::Nzb)
            .await;
        let row = rig.until(&id, PhaseKind::Finished).await;
        let Phase::Finished(Outcome::Failed { kind, message, .. }) = row.phase else {
            panic!()
        };
        assert_eq!(kind, FailKind::AddressRefused);
        assert!(message.contains("addurl_allowed_hosts"), "{message}");
        assert!(origin.untouched(), "the listener was connected to");
        assert!(origin.seen().is_empty());
    }

    #[tokio::test]
    async fn the_full_key_reaches_a_private_address_and_so_does_a_listed_host_with_the_nzb_key() {
        let bytes = nzb("allowed", None, None);
        let origin = serving(bytes);
        let rig = rig("", &[]);
        let id = rig
            .add_url(&origin.url("/get/release.nzb"), &wanted(), Credential::Full)
            .await;
        rig.until(&id, PhaseKind::Waiting).await;
        assert_eq!(origin.seen().len(), 1);

        let listed = Origin::start(|_| Answer::ok(nzb("listed", None, None)));
        let rig = rig_with_hosts("addurl_allowed_hosts = [\"127.0.0.1\"]\n");
        let id = rig
            .add_url(&listed.url("/a.nzb"), &wanted(), Credential::Nzb)
            .await;
        rig.until(&id, PhaseKind::Waiting).await;
        assert_eq!(listed.seen().len(), 1);
    }

    fn rig_with_hosts(extra: &str) -> Rig {
        rig(extra, &[])
    }

    #[tokio::test]
    async fn a_link_that_is_no_url_or_not_http_fails_without_a_connection() {
        let rig = rig("", &[0]);
        for url in [
            "not a url",
            "ftp://127.0.0.1/x.nzb",
            "file:///etc/passwd",
            "gopher://h/x",
        ] {
            let id = rig.add_url(url, &wanted(), Credential::Full).await;
            let row = rig.until(&id, PhaseKind::Finished).await;
            let Phase::Finished(Outcome::Failed { kind, .. }) = row.phase else {
                panic!()
            };
            assert!(
                matches!(kind, FailKind::FetchFailed | FailKind::AddressRefused),
                "{url}: {kind:?}"
            );
        }
    }

    #[tokio::test]
    async fn a_link_with_control_characters_names_its_job_without_them_as_any_other_name() {
        let rig = rig("", &[0]);
        for (url, name) in [
            ("ftp://127.0.0.1/Bad%0AName%1B[2J.nzb", "Bad Name [2J"),
            ("not\ta\nurl\x07", "not a url"),
        ] {
            let id = rig.add_url(url, &wanted(), Credential::Full).await;
            let row = rig.until(&id, PhaseKind::Finished).await;
            assert_eq!(row.name, name, "{url:?}");
        }
    }

    #[tokio::test]
    async fn a_link_whose_name_is_only_control_characters_or_spaces_names_its_job_as_a_nameless_one()
     {
        let rig = rig("", &[0]);
        let nameless = format!(
            "job-{}",
            &JobId::from_nzb_bytes(b"\x01\x02").to_string()[..12]
        );
        for (url, name) in [
            ("ftp://127.0.0.1/%01.nzb", "ftp://127.0.0.1/%01.nzb"),
            ("ftp://127.0.0.1/%20.nzb", "ftp://127.0.0.1/%20.nzb"),
            ("\x01\x02", nameless.as_str()),
        ] {
            let id = rig.add_url(url, &wanted(), Credential::Full).await;
            let row = rig.until(&id, PhaseKind::Finished).await;
            assert_eq!(row.name, name, "{url:?}");
        }
    }

    #[tokio::test]
    async fn rows_left_grabbing_by_a_restart_are_fetched_when_resumed() {
        let origin = serving(nzb("resume", None, None));
        let rig = rig("addurl_allowed_hosts = [\"127.0.0.1\"]\n", &[]);
        let url = origin.url("/get/release.nzb");
        let mut ids = Vec::new();
        for n in 0..2 {
            let id = NzoId::generate().unwrap();
            rig.store
                .add_grab(NewGrab {
                    nzo_id: id.clone(),
                    name: format!("left-{n}"),
                    category: CategoryName::none(),
                    priority: Priority::Normal,
                    pp: Pp::UnpackDelete,
                    script: None,
                    paused: false,
                    passwords: Vec::new(),
                    shown_url: url.clone(),
                    fetch_url: FetchUrl::new(url.clone(), Credential::Nzb),
                    added: Timestamp::now(),
                })
                .await
                .unwrap();
            ids.push(id);
        }
        assert_eq!(origin.connections(), 0, "nothing fetches before the resume");
        assert_eq!(rig.adder.grabber().resume_grabs().await.unwrap(), 2);
        for id in &ids {
            let row = rig.until(id, PhaseKind::Waiting).await;
            assert_eq!(
                row.name,
                format!("left-{}", ids.iter().position(|i| i == id).unwrap())
            );
        }
        assert_eq!(rig.adder.grabber().resume_grabs().await.unwrap(), 0);
    }

    #[tokio::test]
    async fn a_resumed_row_is_fetched_with_the_key_it_was_added_with() {
        let origin = serving(nzb("kept-key", None, None));
        let rig = rig("", &[]);
        let url = origin.url("/get/release.nzb");
        let mut ids = Vec::new();
        for credential in [Credential::Nzb, Credential::Full] {
            let id = NzoId::generate().unwrap();
            rig.store
                .add_grab(NewGrab {
                    nzo_id: id.clone(),
                    name: "left".into(),
                    category: CategoryName::none(),
                    priority: Priority::Normal,
                    pp: Pp::UnpackDelete,
                    script: None,
                    paused: false,
                    passwords: Vec::new(),
                    shown_url: url.clone(),
                    fetch_url: FetchUrl::new(url.clone(), credential),
                    added: Timestamp::now(),
                })
                .await
                .unwrap();
            ids.push(id);
        }
        assert_eq!(rig.adder.grabber().resume_grabs().await.unwrap(), 2);
        let narrow = rig.until(&ids[0], PhaseKind::Finished).await;
        let Phase::Finished(Outcome::Failed {
            kind, fetch_url, ..
        }) = narrow.phase
        else {
            panic!("{:?}", narrow.phase)
        };
        assert_eq!(
            kind,
            FailKind::AddressRefused,
            "the NZB key does not reach this machine"
        );
        assert_eq!(
            fetch_url.map(|url| url.credential()),
            Some(Credential::Nzb),
            "a failed fetch keeps the key for its retry"
        );
        rig.until(&ids[1], PhaseKind::Waiting).await;
        assert_eq!(
            origin.seen().len(),
            1,
            "only the full key's link reached the origin"
        );
    }

    #[tokio::test]
    async fn a_job_deleted_while_its_link_is_fetched_leaves_no_file_and_no_row() {
        let bytes = nzb("deleted", None, None);
        let origin = Origin::start(move |_| {
            std::thread::sleep(Duration::from_millis(600));
            Answer::ok(bytes.clone())
        });
        let rig = rig("", &[]);
        let id = rig
            .add_url(&origin.url("/slow.nzb"), &wanted(), Credential::Full)
            .await;
        while origin.connections() == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let removed = rig
            .store
            .delete_queued(std::slice::from_ref(&id))
            .await
            .unwrap();
        assert_eq!(removed.len(), 1);
        let started = Instant::now();
        while rig.adder.grabber().running() > 0 {
            assert!(
                started.elapsed() < Duration::from_secs(20),
                "the grab never ended"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(rig.store.job(&id).await.unwrap().is_none());
        let (published, staged) = rig.nzb_files();
        assert_eq!(staged, 0, "nothing is left half added");
        assert!(published <= 1, "at most the one file the prune will remove");
        assert_eq!(rig.wakes(), 0);
    }

    #[tokio::test]
    async fn the_one_name_two_links_want_is_numbered_as_uploads_are() {
        let origin = Origin::start(|seen| Answer::ok(nzb(seen.path(), None, None)));
        let rig = rig("", &[]);
        let wanted = Wanted {
            nzbname: Some("Same.Release".into()),
            ..wanted()
        };
        let a = rig
            .add_url(&origin.url("/a.nzb"), &wanted, Credential::Full)
            .await;
        let b = rig
            .add_url(&origin.url("/b.nzb"), &wanted, Credential::Full)
            .await;
        let (a, b) = (
            rig.until(&a, PhaseKind::Waiting).await,
            rig.until(&b, PhaseKind::Waiting).await,
        );
        let mut folders = [target_of(&a).1, target_of(&b).1];
        folders.sort();
        assert_eq!(folders, ["Same.Release", "Same.Release.1"]);
    }
}
