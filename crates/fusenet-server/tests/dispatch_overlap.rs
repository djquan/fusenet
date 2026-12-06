//! Post-processing overlaps the next download (M13): the dispatcher submits the next job once the
//! last has left its download, the live board holds a download stage and a post stage at once,
//! and a restart that finds two active rows gives the slot first to the one with the least left
//! to fetch, so a job that only needs its recovery volumes does not wait for another's download.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::dispatch_kit;

use std::collections::HashSet;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Duration;

use dispatch_kit::*;
use fusenet::Tuning;
use fusenet_server::domain::{JobRow, LiveStage, Phase, PostStep, QueueState, ScriptName};
use fusenet_testserver::{ArticleSource, Faults};

const FIXTURE: &str = "dod2-repair";
const BIG: usize = 3_000_000;

/// `dod2-repair`'s files as a poster uploads them, payload first and PAR2 files last, each by
/// name, then `big.bin`, in 10000-byte articles.
fn repair_and_big() -> ArticleSource {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/e2e")
        .join(FIXTURE);
    let mut files: Vec<(String, Vec<u8>)> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap())
        .filter(|entry| entry.file_name() != "expected.sha256")
        .map(|entry| {
            (
                entry.file_name().to_string_lossy().into_owned(),
                std::fs::read(entry.path()).unwrap(),
            )
        })
        .collect();
    files.sort_by_key(|(name, _)| (name.ends_with(".par2"), name.clone()));
    files.push(("big.bin".to_owned(), noise(9, BIG)));
    ArticleSource::Files {
        files,
        part_size: 10_000,
    }
}

/// The NZB of the files of `source` whose names `keep` takes.
fn nzb_where(source: &ArticleSource, keep: impl Fn(&str) -> bool) -> Vec<u8> {
    let text = source.nzb("news.test");
    let start = text.find(" <file ").unwrap();
    let end = text.rfind("</nzb>").unwrap();
    let names: Vec<&str> = (0..source.file_count())
        .filter_map(|file| source.file_name(file))
        .filter(|name| keep(name))
        .collect();
    let files: String = text[start..end]
        .split_inclusive(" </file>\n")
        .filter(|file| {
            names
                .iter()
                .any(|name| file.contains(&format!("&quot;{name}&quot;")))
        })
        .collect();
    format!("{}{}{}", &text[..start], files, &text[end..]).into_bytes()
}

fn post(source: &ArticleSource) -> Vec<u8> {
    nzb_where(source, |name| name != "big.bin")
}

fn big(source: &ArticleSource) -> Vec<u8> {
    nzb_where(source, |name| name == "big.bin")
}

/// The first article of each recovery volume: whichever the repair asks for, it waits.
fn recovery_heads(source: &ArticleSource) -> HashSet<String> {
    (0..source.file_count())
        .filter(|&file| {
            source
                .file_name(file)
                .is_some_and(|name| name.contains(".vol"))
        })
        .map(|file| source.message_id(file, 1))
        .collect()
}

/// Two articles of the payload gone, so the post needs two recovery blocks; the recovery volumes
/// held when `hold`; each session paced to `pace` bytes a second when given.
fn faults(source: &ArticleSource, hold: bool, pace: Option<u64>) -> Faults {
    Faults {
        missing: [source.message_id(0, 3), source.message_id(1, 2)].into(),
        hold: if hold {
            recovery_heads(source)
        } else {
            HashSet::new()
        },
        slow_bytes_per_sec: pace,
        ..Faults::default()
    }
}

/// The quick tuning, but patient enough for a held article: its read timeout is what a hold must
/// stay under.
fn patient() -> Tuning {
    let mut tuning = Tuning::quick();
    tuning.read_idle_timeout = Duration::from_secs(30);
    tuning.article_deadline_floor = Duration::from_secs(60);
    tuning.stall_limit = Duration::from_secs(60);
    tuning
}

/// The payload of the post is in job `n`'s folder, byte for byte.
fn assert_repaired(rig: &Rig, n: u32) {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/e2e")
        .join(FIXTURE);
    for name in ["alpha.bin", "beta.bin", "gamma.txt"] {
        assert_eq!(
            sha256(&std::fs::read(rig.folder(n).join(name)).unwrap()),
            sha256(&std::fs::read(dir.join(name)).unwrap()),
            "{name}"
        );
    }
}

fn big_delivered(rig: &Rig, n: u32) {
    assert_eq!(
        sha256(&std::fs::read(rig.folder(n).join("big.bin")).unwrap()),
        sha256(&noise(9, BIG))
    );
}

#[tokio::test]
async fn the_next_job_is_submitted_while_the_last_fetches_its_recovery_volumes() {
    let source = repair_and_big();
    let rig = Rig::with(Setup {
        source: Some(source.clone()),
        faults: faults(&source, true, None),
        tuning: patient(),
        ..Setup::new(&[])
    })
    .await;
    let first = rig.add_nzb(1, post(&source), |_| {}).await;
    let second = rig.add_nzb(2, big(&source), |_| {}).await;
    let heads = recovery_heads(&source);
    rig.eventually("the first job's recovery fetch", async || {
        let stats = rig.server.stats();
        heads.iter().any(|id| stats.body_count(id) > 0)
    })
    .await;
    rig.eventually("the second job is with the engine", async || {
        rig.dispatcher.board().view().job(&second).is_some()
    })
    .await;
    let view = rig.dispatcher.board().view();
    assert_eq!(view.job(&first).unwrap().stage, LiveStage::Fetching);
    assert_eq!(
        view.job(&second).unwrap().stage,
        LiveStage::Submitted,
        "it waits for the slot the recovery fetch borrows"
    );
    assert!(is_active(&rig.row(&second).await));

    rig.server.set_faults(faults(&source, false, None));
    rig.completed(&first).await;
    rig.completed(&second).await;
    assert_repaired(&rig, 1);
    big_delivered(&rig, 2);
}

fn in_script(row: &JobRow) -> bool {
    matches!(
        row.phase,
        Phase::Queued {
            state: QueueState::Active {
                post: Some(PostStep::Running { .. })
            },
            ..
        }
    )
}

#[tokio::test]
async fn a_job_downloads_while_the_last_runs_its_script() {
    let rig = Rig::with(Setup {
        faults: Faults {
            slow_bytes_per_sec: Some(200_000),
            ..Faults::default()
        },
        ..Setup::new(&[("a.bin", 120_000), ("b.bin", 4_000_000)])
    })
    .await;
    let dir = rig.scripts_dir();
    rig.set_scripts(Some(dir.clone()), Duration::from_secs(60));
    let go = rig.places.path().join("go");
    std::fs::write(
        dir.join("post.sh"),
        format!(
            "#!/bin/sh\nwhile [ ! -e '{}' ]; do sleep 0.05; done\n",
            go.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(dir.join("post.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let first = rig
        .add_with(1, 0, |job| job.script = ScriptName::new("post.sh"))
        .await;
    let second = rig.add(2, 1).await;
    rig.until(&first, "runs its script", in_script).await;
    rig.eventually("the second job downloads", async || {
        rig.dispatcher
            .board()
            .view()
            .job(&second)
            .is_some_and(|job| job.stage == LiveStage::Downloading && job.bytes_done > 0)
    })
    .await;
    let view = rig.dispatcher.board().view();
    assert_eq!(view.job(&first).unwrap().stage, LiveStage::Running);
    assert!(in_script(&rig.row(&first).await));

    std::fs::write(&go, b"").unwrap();
    rig.completed(&first).await;
    rig.completed(&second).await;
    rig.assert_delivered(1, 0);
    rig.assert_delivered(2, 1);
}

/// A graceful stop while the first job fetches its recovery volumes and the second has yielded
/// its slot to it leaves two active rows. The start after it gives the slot to the first, which
/// has a few articles left, and not to the second, which has most of its download left: the first
/// completes while the second still downloads.
#[tokio::test]
async fn a_restart_with_two_active_rows_gives_the_slot_to_the_one_with_least_left() {
    let source = repair_and_big();
    let rig = Rig::with(Setup {
        source: Some(source.clone()),
        faults: faults(&source, true, None),
        tuning: patient(),
        ..Setup::new(&[])
    })
    .await;
    let first = rig.add_nzb(1, post(&source), |_| {}).await;
    let second = rig.add_nzb(2, big(&source), |_| {}).await;
    let heads = recovery_heads(&source);
    rig.eventually("the first job's recovery fetch", async || {
        let stats = rig.server.stats();
        heads.iter().any(|id| stats.body_count(id) > 0)
    })
    .await;
    rig.eventually("the second job is with the engine", async || {
        rig.dispatcher.board().view().job(&second).is_some()
    })
    .await;
    let (data, places, mut setup) = rig.stop().await;
    setup.faults = faults(&source, false, Some(150_000));
    let rig = Rig::reopen((data, places, setup)).await;
    assert!(is_active(&rig.row(&first).await) && is_active(&rig.row(&second).await));

    rig.completed(&first).await;
    let second_row = rig.row(&second).await;
    assert!(
        is_active(&second_row),
        "the second job still downloads: {second_row:?}"
    );
    assert!(
        rig.dispatcher
            .board()
            .view()
            .job(&second)
            .is_some_and(|job| job.bytes_done < BIG as u64),
        "with most of its download left"
    );
    rig.completed(&second).await;
    assert_repaired(&rig, 1);
    big_delivered(&rig, 2);
}
