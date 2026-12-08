//! The add of an NZB the server itself holds, which `add_orphan` makes: the job a work directory's
//! `job.nzb` becomes. It is named as an upload is named (by the NZB's title, else `job-` and the
//! start of its id), takes the category and folder the add path gives, and is added only when the
//! bytes are the ones the directory is named for, because the engine resumes a directory only for
//! the NZB it was made for.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::common;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use common::TempDir;
use fusenet::JobId;
use fusenet_config::{ConfigFile, Env};
use fusenet_server::add::{AddError, Adder, IntakeError, Wake};
use fusenet_server::domain::{JobRow, NzoId, Phase, PhaseKind, QueueState, Source};
use fusenet_server::redact::Redactor;
use fusenet_server::settings::Live;
use fusenet_server::store::Store;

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

struct Rig {
    dir: TempDir,
    store: Store,
    live: Arc<Live>,
    adder: Adder,
    wakes: Arc<AtomicUsize>,
}

fn rig() -> Rig {
    let dir = TempDir::new("add-stored");
    let root = dir.path().display();
    let text = format!(
        "work_dir = \"{root}/incomplete\"\n\n[web]\nlisten = \"127.0.0.1:7272\"\n\n\
         [downloads]\ncomplete_dir = \"{root}/complete\"\n\n\
         [[category]]\nname = \"*\"\ndir = \"\"\n\n\
         [[category]]\nname = \"tv\"\ndir = \"tv\"\n"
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
    let adder = Adder::new(store.clone(), Arc::clone(&live), wake);
    Rig {
        dir,
        store,
        live,
        adder,
        wakes,
    }
}

impl Rig {
    /// A `job.nzb` in a directory named for `named`, as the engine leaves one.
    fn job_nzb(&self, named: JobId, bytes: &[u8]) -> PathBuf {
        let dir = self.dir.path().join("incomplete").join(named.to_string());
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("job.nzb"), bytes).unwrap();
        dir.join("job.nzb")
    }

    async fn stored(&self, path: &std::path::Path, content: JobId) -> Result<NzoId, AddError> {
        self.adder
            .stored(&self.live.snapshot(), path, content)
            .await
    }

    async fn row(&self, id: &NzoId) -> JobRow {
        self.store.job(id).await.unwrap().unwrap()
    }

    fn wakes(&self) -> usize {
        self.wakes.load(Ordering::SeqCst)
    }
}

#[tokio::test]
async fn the_nzb_of_a_work_directory_is_a_waiting_job_named_by_its_title_from_a_file_of_the_server()
{
    let rig = rig();
    let bytes = nzb("one", Some("Some Show S01E01"), None);
    let content = JobId::from_nzb_bytes(&bytes);
    let path = rig.job_nzb(content, &bytes);

    let id = rig.stored(&path, content).await.unwrap();

    let row = rig.row(&id).await;
    assert_eq!(row.name, "Some Show S01E01");
    assert_eq!(row.kind(), PhaseKind::Waiting);
    assert_eq!(row.category.as_str(), "*");
    assert_eq!(row.source, Source::Local { path: path.clone() });
    assert_eq!((row.bytes_total, row.files_total), (1_500, 1));
    let Phase::Queued { nzb, state } = &row.phase else {
        panic!("{row:?}");
    };
    assert_eq!(*state, QueueState::Waiting);
    assert_eq!(
        nzb.content, content,
        "the engine resumes the directory of this id"
    );
    assert_eq!(
        nzb.target.output_dir,
        rig.dir.path().join("complete"),
        "the folder the add path gives the default category"
    );
    assert!(
        rig.store.nzb_path(&content).is_file(),
        "the server keeps the NZB as for any add"
    );
    assert_eq!(rig.wakes(), 1, "the dispatcher is told");
}

#[tokio::test]
async fn an_nzb_with_no_title_is_named_by_the_start_of_its_id_and_one_with_a_category_takes_it() {
    let rig = rig();
    let bare = nzb("two", None, None);
    let content = JobId::from_nzb_bytes(&bare);
    let path = rig.job_nzb(content, &bare);
    let id = rig.stored(&path, content).await.unwrap();
    assert_eq!(
        rig.row(&id).await.name,
        format!("job-{}", &content.to_string()[..12])
    );

    let tv = nzb("three", Some("Show.S02E05"), Some("tv"));
    let content = JobId::from_nzb_bytes(&tv);
    let path = rig.job_nzb(content, &tv);
    let id = rig.stored(&path, content).await.unwrap();
    let row = rig.row(&id).await;
    assert_eq!(row.category.as_str(), "tv");
    let Phase::Queued { nzb, .. } = &row.phase else {
        panic!("{row:?}");
    };
    assert_eq!(
        nzb.target.output_dir,
        rig.dir.path().join("complete").join("tv")
    );
}

#[tokio::test]
async fn bytes_that_are_not_the_ones_the_directory_is_named_for_are_refused_and_add_nothing() {
    let rig = rig();
    let bytes = nzb("four", Some("Four"), None);
    let named = JobId::from_nzb_bytes(&nzb("another", None, None));
    let path = rig.job_nzb(named, &bytes);

    let refused = rig.stored(&path, named).await;

    assert!(
        matches!(refused, Err(AddError::Invalid(IntakeError::Read(_)))),
        "{refused:?}"
    );
    assert!(
        rig.store
            .jobs_in(&[PhaseKind::Waiting])
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        rig.store
            .held_contents(vec![named])
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(rig.wakes(), 0);
}

#[tokio::test]
async fn a_file_that_is_no_nzb_or_is_not_there_is_refused_and_adds_nothing() {
    let rig = rig();
    let garbage = b"this is not an NZB".to_vec();
    let content = JobId::from_nzb_bytes(&garbage);
    let path = rig.job_nzb(content, &garbage);
    let refused = rig.stored(&path, content).await;
    assert!(
        matches!(refused, Err(AddError::Invalid(IntakeError::NotNzb(_)))),
        "{refused:?}"
    );

    let gone = rig
        .dir
        .path()
        .join("incomplete")
        .join("no-such")
        .join("job.nzb");
    let refused = rig.stored(&gone, content).await;
    assert!(
        matches!(refused, Err(AddError::Invalid(IntakeError::Read(_)))),
        "{refused:?}"
    );
    assert!(
        rig.store
            .jobs_in(&[PhaseKind::Waiting])
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(rig.wakes(), 0);
}
