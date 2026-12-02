//! Unpacking a RAR set while the rest of the post downloads, through the real engine and the real
//! test server. The server is slow, so that a job is still downloading when the first volumes
//! have been unpacked, and the tests look at the job's own directory and progress to see it.
//!
//! What matters is twofold: the files come out as they would have after the download whatever
//! happened on the way, and the unpacking really began before the last volume had arrived.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use fusenet::{
    DirectUnpackDiscard, JobError, JobEvent, JobHandle, JobOptions, JobReport, JobState,
    PostProcess, Progress,
};
use fusenet_testserver::{ArticleSource, Faults};
use support::*;

const PART: usize = 10_000;

/// Bytes per second each of the four connections gets.
const SLOW: u64 = 40_000;

fn slow() -> Faults {
    Faults {
        slow_bytes_per_sec: Some(SLOW),
        ..Faults::default()
    }
}

fn read_dir_files(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut files: Vec<(String, Vec<u8>)> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap())
        .filter(|entry| {
            !["expected.sha256", "password.txt", "mapping.txt"]
                .contains(&entry.file_name().to_string_lossy().as_ref())
        })
        .map(|entry| {
            (
                entry.file_name().to_string_lossy().into_owned(),
                std::fs::read(entry.path()).unwrap(),
            )
        })
        .collect();
    files.sort_by_key(|(name, _)| (name.ends_with(".par2"), name.clone()));
    files
}

fn e2e_dir(case: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/e2e")
        .join(case)
}

fn rar_dir(case: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/rar")
        .join(case)
}

fn source_of(files: Vec<(String, Vec<u8>)>) -> ArticleSource {
    ArticleSource::Files {
        files,
        part_size: PART,
    }
}

fn fixture(case: &str, extra: &[(&str, Vec<u8>)]) -> ArticleSource {
    let mut files = read_dir_files(&e2e_dir(case));
    files.extend(
        extra
            .iter()
            .map(|(name, data)| ((*name).to_owned(), data.clone())),
    );
    source_of(files)
}

/// What `expected.sha256` of a fixture lists: SHA-256 by path.
fn expected(dir: &Path) -> BTreeMap<String, [u8; 32]> {
    std::fs::read_to_string(dir.join("expected.sha256"))
        .unwrap()
        .lines()
        .map(|line| {
            let (hash, name) = line.split_once("  ").unwrap();
            let bytes: Vec<u8> = (0..hash.len())
                .step_by(2)
                .map(|at| u8::from_str_radix(&hash[at..at + 2], 16).unwrap())
                .collect();
            (name.to_owned(), bytes.try_into().unwrap())
        })
        .collect()
}

fn ids(source: &ArticleSource, name: &str) -> Vec<String> {
    let file = (0..source.file_count())
        .find(|&file| source.file_name(file) == Some(name))
        .unwrap();
    (1..=source.part_count(file).unwrap())
        .map(|part| source.message_id(file, part))
        .collect()
}

async fn until(what: &str, mut condition: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    while !condition() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// How many files are under `dir`, finished or still being written. The first thing unpacking
/// does for an entry is make the file it writes the entry to, and only unpacking writes here.
fn files_under(dir: &Path) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .filter_map(Result::ok)
        .map(|entry| match entry.file_type() {
            Ok(kind) if kind.is_dir() => files_under(&entry.path()),
            Ok(_) => 1,
            Err(_) => 0,
        })
        .sum()
}

/// The files under `dir` that are finished entries, not the scratch files being written.
fn files_under_except_scratch(dir: &Path) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name() != ".partial")
        .map(|entry| match entry.file_type() {
            Ok(kind) if kind.is_dir() => files_under(&entry.path()),
            Ok(_) => 1,
            Err(_) => 0,
        })
        .sum()
}

fn staging(rig: &Rig, handle: &JobHandle) -> PathBuf {
    rig.scratch
        .work()
        .join(handle.id().to_string())
        .join("extracted")
}

/// Every file of the output holds what the fixture's `expected.sha256` says, and nothing else is
/// in it.
fn assert_output_is(rig: &Rig, expected: &BTreeMap<String, [u8; 32]>) {
    let root = rig.scratch.out().join("job");
    let mut found = BTreeMap::new();
    let mut pending = vec![root.clone()];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
            } else {
                let name = path
                    .strip_prefix(&root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                found.insert(name, sha256_file(&path));
            }
        }
    }
    assert_eq!(&found, expected);
}

fn started(events: &[JobEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|event| match event {
            JobEvent::DirectUnpackStarted { archive } => Some(archive.clone()),
            _ => None,
        })
        .collect()
}

fn discarded(events: &[JobEvent]) -> Vec<DirectUnpackDiscard> {
    events
        .iter()
        .filter_map(|event| match event {
            JobEvent::DirectUnpackDiscarded { reason } => Some(*reason),
            _ => None,
        })
        .collect()
}

/// Where in the events something happened.
fn position(events: &[JobEvent], wanted: impl Fn(&JobEvent) -> bool) -> usize {
    events.iter().position(wanted).unwrap()
}

fn download_ends(event: &JobEvent) -> bool {
    matches!(
        event,
        JobEvent::StateChanged {
            from: JobState::Downloading,
            to: JobState::Verifying
        }
    )
}

/// What a job did, watched from outside.
struct Course {
    result: Result<JobReport, JobError>,
    events: Vec<JobEvent>,
    /// The job's progress at the first moment the unpacker had begun on an entry.
    when_unpacked: Option<Progress>,
    /// The same for the first moment an entry was a finished file, which only some sets have
    /// before their last volume.
    when_an_entry_was_done: Option<Progress>,
}

/// Runs the job on a slow server and looks, until the job is over, for the first file to appear
/// in its staging directory.
async fn watch(rig: &Rig, options: JobOptions) -> Course {
    let handle = rig.engine.submit(rig.nzb(), options).await.unwrap();
    let events = handle.events();
    let progress = handle.progress();
    let staging = staging(rig, &handle);
    let (mut when_unpacked, mut when_an_entry_was_done) = (None, None);
    let result = {
        let finished = handle.wait();
        tokio::pin!(finished);
        let mut tick = tokio::time::interval(Duration::from_millis(2));
        loop {
            tokio::select! {
                result = &mut finished => break result,
                _ = tick.tick() => {
                    let now = || progress.borrow().clone();
                    if when_unpacked.is_none() && files_under(&staging) > 0 {
                        when_unpacked = Some(now());
                    }
                    if when_an_entry_was_done.is_none() && files_under_except_scratch(&staging) > 0 {
                        when_an_entry_was_done = Some(now());
                    }
                }
            }
        }
    };
    Course {
        result,
        events: drain(events).await,
        when_unpacked,
        when_an_entry_was_done,
    }
}

/// Something was already unpacked while the job's state was still `Downloading`. A change of
/// state is published at once, and the job leaves `Downloading` only when every segment is in
/// its file, so the download was not over.
fn assert_before_the_end(when: &Option<Progress>, what: &str) {
    let progress = when
        .as_ref()
        .unwrap_or_else(|| panic!("{what} never happened while the job ran"));
    assert_eq!(
        progress.state,
        JobState::Downloading,
        "{what} while the job still downloaded"
    );
    assert!(
        progress.bytes_done < progress.bytes_total,
        "{what}: {} of {} bytes were down",
        progress.bytes_done,
        progress.bytes_total
    );
}

/// The checks that say a set was unpacked while it downloaded and that is what the job used.
/// With `entry_done`, an entry was a finished file before the download ended too.
fn assert_unpacked_early(course: &Course, archive: &str, entry_done: bool) -> JobReport {
    let report = course.result.as_ref().unwrap().clone();
    assert_before_the_end(&course.when_unpacked, "an entry was begun");
    if entry_done {
        assert_before_the_end(&course.when_an_entry_was_done, "an entry was done");
    }
    assert_eq!(started(&course.events), [archive]);
    assert!(
        position(&course.events, |event| matches!(
            event,
            JobEvent::DirectUnpackStarted { .. }
        )) < position(&course.events, download_ends),
        "unpacking began before the download ended"
    );
    assert!(discarded(&course.events).is_empty());
    assert!(report.direct_unpack);
    report
}

async fn unpacks_while_downloading(case: &str, archive: &str, files: u32, entry_done: bool) {
    let rig = Rig::start(fixture(case, &[]), slow(), false, 4).await;
    let course = watch(&rig, rig.options(PostProcess::Unpack)).await;
    let report = assert_unpacked_early(&course, archive, entry_done);
    assert_eq!(report.extracted_files, files);
    assert_eq!(report.damaged_files, 0);
    assert!(report.repair.is_none());
    assert_output_is(&rig, &expected(&e2e_dir(case)));
    assert!(!rig.scratch.work().join(report.id.to_string()).exists());
}

#[tokio::test]
async fn a_stored_rar5_set_is_unpacked_while_its_last_volume_downloads() {
    unpacks_while_downloading("dod4-stored-multivolume", "archive.part1.rar", 3, false).await;
}

#[tokio::test]
async fn a_compressed_rar5_set_is_unpacked_while_its_last_volume_downloads() {
    unpacks_while_downloading("dod9-rar5-compressed", "archive.part01.rar", 2, true).await;
}

#[tokio::test]
async fn a_solid_rar4_set_is_unpacked_while_its_last_volume_downloads() {
    unpacks_while_downloading("dod9-rar4-solid", "archive.part01.rar", 2, true).await;
}

#[tokio::test]
async fn a_rar4_set_named_the_old_way_is_unpacked_while_its_last_volume_downloads() {
    let dir = rar_dir("rar4-lz-multivolume");
    let mut files = read_dir_files(&dir);
    // The first volume is the one without a number in its name, and a post lists it first.
    files.sort_by_key(|(name, _)| name != "archive.rar");
    let rig = Rig::start(source_of(files), slow(), false, 4).await;
    let course = watch(&rig, rig.options(PostProcess::Unpack)).await;
    let report = assert_unpacked_early(&course, "archive.rar", true);
    assert_eq!(report.extracted_files, 2);
    assert_output_is(&rig, &expected(&dir));
}

#[tokio::test]
async fn the_event_names_the_first_volume_and_the_report_says_the_files_came_from_it() {
    let rig = Rig::start(fixture("dod4-stored-multivolume", &[]), slow(), false, 4).await;
    let (result, events) = rig.run_observed(PostProcess::Unpack).await;
    let report = result.unwrap();
    assert!(report.direct_unpack);
    assert_eq!(started(&events), ["archive.part1.rar"]);
    assert_eq!(report.extracted_files, 3);
    assert_eq!(report.extracted_bytes, 224_000);
    assert_eq!(report.files.len(), 3);
}

#[tokio::test]
async fn without_direct_unpack_the_job_says_nothing_of_it_and_makes_the_same_files() {
    let case = "dod4-stored-multivolume";
    let rig = Rig::plain(fixture(case, &[])).await;
    let options = JobOptions {
        direct_unpack: false,
        ..rig.options(PostProcess::Unpack)
    };
    let handle = rig.engine.submit(rig.nzb(), options).await.unwrap();
    let events = handle.events();
    let report = patiently(handle.wait()).await.unwrap();
    let events = drain(events).await;
    assert!(!report.direct_unpack);
    assert!(started(&events).is_empty() && discarded(&events).is_empty());
    assert_output_is(&rig, &expected(&e2e_dir(case)));
}

#[tokio::test]
async fn only_a_job_that_unpacks_ever_unpacks_early() {
    for mode in [
        PostProcess::DownloadOnly,
        PostProcess::Verify,
        PostProcess::Repair,
    ] {
        let rig = Rig::plain(fixture("dod4-stored-multivolume", &[])).await;
        let (result, events) = rig.run_observed(mode).await;
        let report = result.unwrap();
        assert!(!report.direct_unpack, "{mode:?}");
        assert!(
            started(&events).is_empty() && discarded(&events).is_empty(),
            "{mode:?}"
        );
        assert_eq!(report.extracted_files, 0, "{mode:?}");
    }
}

#[tokio::test]
async fn a_volume_that_lost_an_article_is_repaired_and_the_set_unpacked_after_the_download() {
    let case = "dod4-stored-multivolume";
    let source = fixture(case, &[]);
    let lost = ids(&source, "archive.part3.rar")[2].clone();
    let faults = Faults {
        missing: [lost].into(),
        ..slow()
    };
    let rig = Rig::start(source, faults, false, 4).await;
    let (result, events) = rig.run_observed(PostProcess::Unpack).await;
    let report = result.unwrap();
    assert!(!report.direct_unpack, "a damaged volume is repaired first");
    assert_eq!(report.damaged_files, 1);
    assert!(report.repair.is_some());
    assert_eq!(report.extracted_files, 3);
    assert_output_is(&rig, &expected(&e2e_dir(case)));
    for reason in discarded(&events) {
        assert_eq!(reason, DirectUnpackDiscard::DamagedVolume);
    }
    if !started(&events).is_empty() {
        assert_eq!(discarded(&events), [DirectUnpackDiscard::DamagedVolume]);
    }
}

#[tokio::test]
async fn a_volume_the_download_got_whole_but_par2_finds_changed_is_not_used() {
    // The post's last volume has bytes after the archive's end. Every checksum of the archive
    // passes, unpacking the volumes as they come gives every file, and PAR2 says the volume is
    // not the one it protects.
    let case = "dod4-stored-multivolume";
    let mut files = read_dir_files(&e2e_dir(case));
    let last = files
        .iter_mut()
        .find(|(name, _)| name == "archive.part4.rar")
        .unwrap();
    last.1.extend_from_slice(&[0x5a; 123]);
    let rig = Rig::start(source_of(files), slow(), false, 4).await;
    let (result, events) = rig.run_observed(PostProcess::Unpack).await;
    let report = result.unwrap();
    assert!(!report.direct_unpack);
    assert_eq!(report.damaged_files, 1);
    assert_eq!(report.extracted_files, 3);
    assert_eq!(started(&events), ["archive.part1.rar"]);
    assert_eq!(discarded(&events), [DirectUnpackDiscard::DamagedVolume]);
    assert_output_is(&rig, &expected(&e2e_dir(case)));
}

#[tokio::test]
async fn a_volume_whose_data_is_wrong_is_found_by_the_archive_and_the_set_is_repaired_and_unpacked()
{
    // Bytes of a volume are wrong from the poster's side: the articles are intact, so the
    // download has nothing to say, and the archive's checksum does.
    let case = "dod4-stored-multivolume";
    let mut files = read_dir_files(&e2e_dir(case));
    let second = files
        .iter_mut()
        .find(|(name, _)| name == "archive.part2.rar")
        .unwrap();
    second.1[30_000] ^= 0xff;
    let rig = Rig::start(source_of(files), slow(), false, 4).await;
    let (result, events) = rig.run_observed(PostProcess::Unpack).await;
    let report = result.unwrap();
    assert!(!report.direct_unpack);
    assert_eq!(report.damaged_files, 1);
    assert!(report.repair.is_some());
    assert_eq!(discarded(&events).len(), started(&events).len());
    assert_output_is(&rig, &expected(&e2e_dir(case)));
}

#[tokio::test]
async fn an_obfuscated_post_is_unpacked_after_the_download() {
    let case = "dod3-obfuscated-rar";
    let rig = Rig::plain(fixture(case, &[])).await;
    let (result, events) = rig.run_observed(PostProcess::Unpack).await;
    let report = result.unwrap();
    assert!(!report.direct_unpack);
    assert!(started(&events).is_empty() && discarded(&events).is_empty());
    assert_eq!(report.extracted_files, 3);
    assert_output_is(&rig, &expected(&e2e_dir(case)));
}

#[tokio::test]
async fn a_post_with_two_archives_is_unpacked_after_the_download() {
    let single = std::fs::read(rar_dir("rar5-stored").join("archive.rar")).unwrap();
    let mut files = read_dir_files(&e2e_dir("dod4-stored-multivolume"));
    files.insert(4, ("sample.rar".to_owned(), single));
    let rig = Rig::plain(source_of(files)).await;
    let (result, events) = rig.run_observed(PostProcess::Unpack).await;
    let report = result.unwrap();
    assert!(!report.direct_unpack);
    assert!(started(&events).is_empty() && discarded(&events).is_empty());
    let two_archives = expected(&e2e_dir("dod4-stored-multivolume")).len()
        + expected(&rar_dir("rar5-stored")).len();
    assert_eq!(report.extracted_files as usize, two_archives);
}

#[tokio::test]
async fn a_name_the_unpacked_files_share_with_a_downloaded_file_is_settled_after_the_download() {
    let case = "dod4-stored-multivolume";
    let rig = Rig::start(
        fixture(case, &[("readme.txt", noise(9, 5_000))]),
        slow(),
        false,
        4,
    )
    .await;
    let (result, events) = rig.run_observed(PostProcess::Unpack).await;
    let report = result.unwrap();
    assert!(
        !report.direct_unpack,
        "the unpacked readme.txt is readme.1.txt"
    );
    assert_eq!(started(&events), ["archive.part1.rar"]);
    assert_eq!(discarded(&events), [DirectUnpackDiscard::DifferentSet]);
    let mut want = expected(&e2e_dir(case));
    let readme = want.remove("readme.txt").unwrap();
    want.insert("readme.1.txt".to_owned(), readme);
    want.insert("readme.txt".to_owned(), sha256(&noise(9, 5_000)));
    assert_output_is(&rig, &want);
}

fn password_of(case: &str) -> String {
    std::fs::read_to_string(e2e_dir(case).join("password.txt"))
        .unwrap()
        .trim()
        .to_owned()
}

#[tokio::test]
async fn an_encrypted_set_is_unpacked_early_with_the_password_the_job_has() {
    let case = "dod5-password-data";
    let rig = Rig::start(fixture(case, &[]), slow(), false, 4).await;
    let options = JobOptions {
        password: Some(password_of(case)),
        ..rig.options(PostProcess::Unpack)
    };
    let course = watch(&rig, options).await;
    let report = course.result.as_ref().unwrap();
    assert!(report.direct_unpack);
    assert_eq!(report.extracted_files, 2);
    assert_output_is(&rig, &expected(&e2e_dir(case)));
}

#[tokio::test]
async fn a_wrong_or_missing_password_is_reported_after_the_download_as_it_always_was() {
    let case = "dod5-password-data";
    for password in [Some("not the password".to_owned()), None] {
        let rig = Rig::start(fixture(case, &[]), slow(), false, 4).await;
        let options = JobOptions {
            password: password.clone(),
            ..rig.options(PostProcess::Unpack)
        };
        let handle = rig.engine.submit(rig.nzb(), options).await.unwrap();
        let id = handle.id();
        let events = handle.events();
        let error = patiently(handle.wait()).await.unwrap_err();
        match password {
            Some(_) => assert!(matches!(error, JobError::WrongPassword), "{error:?}"),
            None => assert!(matches!(error, JobError::PasswordRequired), "{error:?}"),
        }
        let events = drain(events).await;
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, JobEvent::Warning(_))),
            "{events:?}"
        );
        let work = rig.scratch.work().join(id.to_string());
        assert!(work.is_dir(), "a failed job keeps its files");
        assert!(
            !work.join("extracted").exists(),
            "nothing the unpacker made is left"
        );
    }
}

#[tokio::test]
async fn the_second_password_that_is_not_wrong_is_found_after_the_download() {
    // The NZB's own passwords are tried in order. The unpacker tries the first only; if that is
    // wrong the others are for post-processing.
    let case = "dod5-password-data";
    let right = password_of(case);
    let rig = Rig::start(fixture(case, &[]), slow(), false, 4).await;
    let options = JobOptions {
        password: Some("first guess".to_owned()),
        source_name: Some(format!("post{{{{{right}}}}}.nzb")),
        ..rig.options(PostProcess::Unpack)
    };
    let handle = rig.engine.submit(rig.nzb(), options).await.unwrap();
    let report = patiently(handle.wait()).await.unwrap();
    assert!(!report.direct_unpack);
    assert_eq!(report.extracted_files, 2);
    assert_output_is(&rig, &expected(&e2e_dir(case)));
}

/// The set is unpacked in full while a plain file after it still downloads, and that file loses
/// an article no PAR2 data covers. The job fails and keeps its download for a rerun, but not the
/// unpacked copy, which only an adopting post-processor may keep.
#[tokio::test]
async fn a_finished_unpack_that_a_failed_job_never_used_is_removed() {
    let case = "dod4-stored-multivolume";
    let source = fixture(case, &[("zzz.bin", noise(7, 400_000))]);
    let lost = ids(&source, "zzz.bin").last().unwrap().clone();
    let faults = Faults {
        missing: [lost].into(),
        ..slow()
    };
    let rig = Rig::start(source, faults, false, 4).await;
    let handle = rig
        .engine
        .submit(rig.nzb(), rig.options(PostProcess::Unpack))
        .await
        .unwrap();
    let work = rig.scratch.work().join(handle.id().to_string());
    let unpacked = staging(&rig, &handle);
    let wanted = expected(&e2e_dir(case));
    until("the whole set to be unpacked during the download", || {
        wanted.iter().all(|(name, hash)| {
            let path = unpacked.join(name);
            path.is_file() && sha256_file(&path) == *hash
        })
    })
    .await;
    assert!(matches!(
        patiently(handle.wait()).await,
        Err(JobError::Incomplete { .. })
    ));
    assert!(work.join("files").is_dir(), "the download is kept");
    assert!(
        !unpacked.exists(),
        "the unpacked copy is not left beside it"
    );
}

#[tokio::test]
async fn a_cancelled_job_leaves_nothing_the_unpacker_made() {
    let case = "dod4-stored-multivolume";
    let rig = Rig::start(fixture(case, &[]), slow(), false, 4).await;
    let handle = rig
        .engine
        .submit(rig.nzb(), rig.options(PostProcess::Unpack))
        .await
        .unwrap();
    let unpacked = staging(&rig, &handle);
    until("an entry to be begun", || files_under(&unpacked) > 0).await;
    let work = rig.scratch.work().join(handle.id().to_string());
    handle.cancel().await;
    assert!(matches!(
        patiently(handle.wait()).await,
        Err(JobError::Cancelled)
    ));
    assert!(!work.exists());
    assert!(!rig.scratch.out().join("job").exists());
}

#[tokio::test]
async fn a_job_cancelled_while_paused_with_the_unpacker_waiting_for_a_volume_ends() {
    let case = "dod4-stored-multivolume";
    let rig = Rig::start(fixture(case, &[]), slow(), false, 4).await;
    let handle = rig
        .engine
        .submit(rig.nzb(), rig.options(PostProcess::Unpack))
        .await
        .unwrap();
    let started = staging(&rig, &handle);
    until("the unpacker to have made its directory", || {
        started.is_dir()
    })
    .await;
    patiently(handle.pause()).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    handle.cancel().await;
    assert!(matches!(
        patiently(handle.wait()).await,
        Err(JobError::Cancelled)
    ));
}

#[tokio::test]
async fn a_paused_job_that_resumes_unpacks_what_it_had_and_finishes() {
    let case = "dod4-stored-multivolume";
    let rig = Rig::start(fixture(case, &[]), slow(), false, 4).await;
    let handle = rig
        .engine
        .submit(rig.nzb(), rig.options(PostProcess::Unpack))
        .await
        .unwrap();
    let unpacked = staging(&rig, &handle);
    until("an entry to be begun", || files_under(&unpacked) > 0).await;
    patiently(handle.pause()).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    patiently(handle.resume()).await;
    let report = patiently(handle.wait()).await.unwrap();
    assert!(report.direct_unpack);
    assert_output_is(&rig, &expected(&e2e_dir(case)));
}

#[tokio::test]
async fn an_interrupted_job_leaves_no_unpacked_files_for_the_next_run_to_trust() {
    let case = "dod4-stored-multivolume";
    let rig = Rig::start(fixture(case, &[]), slow(), false, 4).await;
    let handle = rig
        .engine
        .submit(rig.nzb(), rig.options(PostProcess::Unpack))
        .await
        .unwrap();
    let work = rig.scratch.work().join(handle.id().to_string());
    let unpacked = work.join("extracted");
    until("an entry to be begun", || files_under(&unpacked) > 0).await;
    rig.engine.clone().shutdown().await;
    assert!(matches!(
        patiently(handle.wait()).await,
        Err(JobError::Interrupted { .. })
    ));
    assert!(work.is_dir());
    assert!(!work.join("extracted").exists());
}

#[tokio::test]
async fn a_job_that_was_interrupted_is_finished_by_the_next_run() {
    let case = "dod4-stored-multivolume";
    let rig = Rig::start(fixture(case, &[]), slow(), false, 4).await;
    let first = rig
        .engine
        .submit(rig.nzb(), rig.options(PostProcess::Unpack))
        .await
        .unwrap();
    let unpacked = rig
        .scratch
        .work()
        .join(first.id().to_string())
        .join("extracted");
    until("an entry to be begun", || files_under(&unpacked) > 0).await;
    rig.engine.clone().shutdown().await;
    let _ = patiently(first.wait()).await;

    // A fresh engine on the same work directory continues the job.
    let engine =
        fusenet::Engine::new(engine_config(&rig.server, false, rig.scratch.work(), 4)).unwrap();
    let handle = engine
        .submit(rig.nzb(), rig.options(PostProcess::Unpack))
        .await
        .unwrap();
    let report = patiently(handle.wait()).await.unwrap();
    assert!(report.resumed_segments > 0);
    assert_eq!(report.extracted_files, 3);
    assert_output_is(&rig, &expected(&e2e_dir(case)));
}
